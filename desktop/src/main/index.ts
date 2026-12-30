import { spawnSync } from 'node:child_process';
import { join } from 'node:path';
import { homedir } from 'node:os';
import { BrowserWindow, Menu, Notification, app, dialog, ipcMain, nativeTheme, shell } from 'electron';
import type { ChatCommand, Command, Draft, FayEvent } from '../shared/types';
import { fayExecutable, loadNative, type NativeFay } from './native';

/** fay 命令行的各种模式：hook、MCP、后台服务和编排子命令；参数格式见 src/app/main.rs 和 src/core/daemon/cli.rs */
const CLI_MODES = new Set(['--external-claude-event', '--agent-event', '--prompt-hint', '--daemon', '--mcp', 'spawn', 'send', 'wait', 'read', 'ls']);

// 应用的可执行文件也叫 fay，旧会话的 hook 和 MCP 配置里写的就是它的路径：带着命令行参数被调用时交给包里的 fay，不开窗口
if (app.isPackaged && CLI_MODES.has(process.argv[1] ?? '')) {
  app.dock?.hide();
  const result = spawnSync(fayExecutable(), process.argv.slice(1), { stdio: 'inherit' });
  process.exit(result.status ?? 1);
}

// Chromium 的缓存默认放在以应用名命名的目录，和 Fay 的数据目录同名，必须分开
app.setPath('userData', join(app.getPath('appData'), app.isPackaged ? 'fay-electron' : 'fay-electron-dev-chromium'));

// 同一时间只有一个窗口占有后台服务；再打开一次时回到已有的窗口
if (!app.requestSingleInstanceLock()) app.exit(0);
app.on('second-instance', () => {
  window?.show();
  window?.focus();
});

let window: BrowserWindow | null = null;
let fay: NativeFay | null = null;
let released = false;
/** 后台服务版本切换只在打开窗口后做一次 */
let settled = false;
/** 按会话通知的 tag 记下已弹出的通知，读过或归档时要收回 */
const notices = new Map<string, Notification>();
/** 没发出去的通知，窗口回到前台时再发一次；会话读过或归档后会被收回 */
const unsent = new Map<string, Extract<FayEvent, { kind: 'notice' }>>();

/** 开发时默认用独立数据目录，不碰正在用的 Fay；打包后用默认目录 */
function dataRoot(): string | null {
  if (process.env.FAY_DATA) return process.env.FAY_DATA;
  return app.isPackaged ? null : join(homedir(), 'Library/Application Support/fay-electron-dev');
}

function send(channel: string, ...args: unknown[]) {
  if (window && !window.isDestroyed()) window.webContents.send(channel, ...args);
}

function command(value: Command) {
  send('fay:command', value);
}

function notify(event: Extract<FayEvent, { kind: 'notice' }>) {
  notices.get(event.tag)?.close();
  unsent.delete(event.tag);
  const notice = new Notification({ title: event.title, body: event.body });
  notice.on('click', () => {
    window?.show();
    window?.focus();
    command({ kind: 'open', id: event.id });
  });
  notice.on('failed', (_e, reason) => {
    unsent.set(event.tag, event);
    send('fay:event', {
      kind: 'error',
      message: `无法发送系统通知：${reason}。请在系统设置 → 通知中允许 Fay 通知；返回 Fay 后会重试未读任务的通知`,
    });
  });
  notice.on('show', () => send('fay:event', { kind: 'notificationShown' }));
  notice.show();
  notices.set(event.tag, notice);
}

function onEvent(json: string) {
  const event = JSON.parse(json) as FayEvent;
  if (event.kind === 'notice') {
    notify(event);
    return;
  }
  if (event.kind === 'dismiss') {
    notices.get(event.tag)?.close();
    notices.delete(event.tag);
    unsent.delete(event.tag);
  }
  send('fay:event', event);
}

/** napi 抛出的错误经过 ipcMain.handle 会被包上一层前缀，这里只把原话交给界面 */
function handle<A extends unknown[], R>(channel: string, run: (...args: A) => R | Promise<R>) {
  ipcMain.handle(channel, async (_event, ...args) => {
    try {
      return { ok: true, value: await run(...(args as A)) };
    } catch (error) {
      return { ok: false, error: error instanceof Error ? error.message : String(error) };
    }
  });
}

function controller(): NativeFay {
  if (!fay) throw new Error('Fay 还没有准备好');
  return fay;
}

function registerIpc() {
  handle('snapshot', () => JSON.parse(controller().snapshot()));
  handle('attach', (id: string) => controller().attach(id));
  // 终端进程退出或后台服务断开后写入会失败：原因显示在那个终端下面，不能变成主进程的未捕获异常
  const failing = new Set<string>();
  const terminal = (key: string, run: () => void) => {
    try {
      run();
      if (failing.delete(key)) send('fay:event', { kind: 'terminalError', key, message: null });
    } catch (error) {
      failing.add(key);
      send('fay:event', { kind: 'terminalError', key, message: error instanceof Error ? error.message : String(error) });
    }
  };
  ipcMain.on('write', (_e, id: string, data: string, binary: boolean) =>
    terminal(id, () => fay?.write(id, Buffer.from(data, binary ? 'latin1' : 'utf8'))),
  );
  ipcMain.on('resize', (_e, id: string, cols: number, rows: number) => terminal(id, () => fay?.resize(id, cols, rows)));
  ipcMain.on('wheel', (_e, key: string, lines: number, row: number, col: number, shift: boolean, alt: boolean, control: boolean) =>
    terminal(key, () => fay?.wheel(key, lines, row, col, (shift ? 1 : 0) | (alt ? 2 : 0) | (control ? 4 : 0))),
  );
  ipcMain.on('click', (_e, key: string, row: number, col: number) => terminal(key, () => fay?.click(key, row, col)));
  ipcMain.on('setPalette', (_e, fg: number, bg: number, ansi: number[]) => {
    fay?.setPalette(fg, bg, ansi);
    // 换后台服务会马上重启 Agent，CLI 启动时会问终端背景色；必须等界面发来真实的主题颜色之后再换
    if (!settled) {
      settled = true;
      fay?.settleDaemon().catch((error: Error) => onEvent(JSON.stringify({ kind: 'error', message: error.message })));
    }
  });
  ipcMain.on('openConversation', (_e, id: string, resume: boolean) => fay?.openConversation(id, resume));
  ipcMain.on('resume', (_e, id: string) => fay?.resume(id));
  ipcMain.on('setPending', (_e, id: string, pending: boolean) => fay?.setPending(id, pending));
  ipcMain.on('rename', (_e, id: string, title: string) => fay?.rename(id, title));
  ipcMain.on('hideBanner', () => fay?.hideBanner());
  ipcMain.on('selectConversation', (_e, id: string) => fay?.selectConversation(id));
  ipcMain.on('setPinned', (_e, id: string, pinned: boolean) => fay?.setPinned(id, pinned));
  ipcMain.on('movePin', (_e, id: string, to: number) => fay?.movePin(id, to));
  handle('addProject', (directory: string) => controller().addProject(directory));
  handle('removeProject', (path: string) => controller().removeProject(path));
  handle('renameProject', (path: string, name: string) => controller().renameProject(path, name));
  handle('archiveProject', (path: string, archived: boolean) => controller().archiveProject(path, archived));
  handle('setProjectInstructions', (path: string, text: string) => controller().setProjectInstructions(path, text));
  handle('addProjectFiles', (path: string, files: string[]) => controller().addProjectFiles(path, files));
  handle('addProjectText', (path: string, title: string, text: string) => controller().addProjectText(path, title, text));
  handle('removeProjectFile', (path: string, file: string) => controller().removeProjectFile(path, file));
  handle('rememberProject', (path: string, text: string, replaces?: number) => controller().rememberProject(path, text, replaces));
  handle('forgetProject', (path: string, id: number) => controller().forgetProject(path, id));
  handle('moveToProject', (id: string, path: string | null) => controller().moveToProject(id, path));
  handle('archiveConfirmation', (id: string, closure: string) => {
    const json = controller().archiveConfirmation(id, closure);
    return json ? JSON.parse(json) : null;
  });
  handle('archive', (id: string, closure: string) => controller().archive(id, closure));
  handle('unarchive', (id: string) => controller().unarchive(id));
  handle('create', (d: Draft, variant: number | null) => controller().create(d, variant));
  handle('checkDraft', (d: Draft) => {
    const json = controller().checkDraft(d);
    return json ? JSON.parse(json) : null;
  });
  handle('startInDirectory', (dir: string, agent: string, exe: string) => controller().startInDirectory(dir, agent, exe));
  handle('discover', (agent: string) => controller().discover(agent));
  handle('transcript', (id: string) => controller().transcript(id));
  handle('mergeRequests', async (id: string) => JSON.parse(await controller().mergeRequests(id)));
  handle('reviews', async () => JSON.parse(await controller().reviews()));
  handle('setReviewSites', (gitlab: string, github: boolean) => controller().setReviewSites(gitlab, github));
  handle('reviewDetail', async (url: string, mine: boolean) => JSON.parse(await controller().reviewDetail(url, mine)));
  handle('mergeReview', async (url: string, sha: string, method: string) => void (await controller().mergeReview(url, sha, method)));
  handle('reviewOwners', async () => JSON.parse(await controller().reviewOwners()));
  handle('preview', (id: string) => controller().preview(id));
  handle('search', async (query: string) => JSON.parse(await controller().search(query)));
  handle('importHistory', () => controller().importHistory());
  handle('refreshSearchIndex', () => controller().refreshSearchIndex());
  handle('switchDaemon', () => controller().switchDaemon());
  handle('pickDirectory', async (title: string) => {
    const result = await dialog.showOpenDialog(window!, { title, properties: ['openDirectory'] });
    return result.canceled ? null : (result.filePaths[0] ?? null);
  });
  handle('pickPaths', async (title: string) => {
    const result = await dialog.showOpenDialog(window!, { title, properties: ['openFile', 'openDirectory', 'multiSelections'] });
    return result.canceled ? [] : result.filePaths;
  });
  ipcMain.on('revealPath', (_e, path: string) => shell.showItemInFolder(path));
  // 终端和页面里的链接都可能来自 CLI 输出，只放行网页链接
  ipcMain.on('openExternal', (_e, url: string) => {
    if (/^https?:\/\//i.test(url)) shell.openExternal(url);
  });
  handle('quitConfirmation', (stopAgents: boolean) => JSON.parse(controller().quitConfirmation(stopAgents)));
  ipcMain.on('finishQuit', (_e, stopAgents: boolean) => {
    release(stopAgents);
    app.quit();
  });
  handle('appearance', () => controller().appearance());
  handle('openShell', (id: string) => controller().openShell(id));
  handle('files', async (id: string) => JSON.parse(await controller().files(id)));
  handle('searchFiles', async (id: string, query: string) => JSON.parse(await controller().searchFiles(id, query)));
  handle('changes', async (id: string) => JSON.parse(await controller().changes(id)));
  handle('fileDiff', async (id: string, base: string, path: string, oldPath: string | null, untracked: boolean) =>
    JSON.parse(await controller().fileDiff(id, base, path, oldPath, untracked)),
  );
  handle('openFile', (id: string, relative: string) => controller().openFile(id, relative));
  handle('saveFile', (id: string, text: string) => controller().saveFile(id, text));
  handle('voiceAuthorize', async () => {
    await controller().voiceAuthorize();
  });
  handle('voiceStart', (id: number) => controller().voiceStart(id));
  ipcMain.on('voiceFinish', () => fay?.voiceFinish());
  ipcMain.on('voiceCancel', () => fay?.voiceCancel());
  handle('externalConfirmation', () => {
    const json = controller().externalConfirmation();
    return json ? JSON.parse(json) : null;
  });
  handle('toggleExternal', () => controller().toggleExternal());
  handle('channels', () => JSON.parse(controller().channels()).channels);
  handle('slackFollow', (id: string) => JSON.parse(controller().slackFollow(id)));
  handle('stopSlackFollow', (id: string, channel: string, postedTs: string) => controller().stopSlackFollow(id, channel, postedTs));
  handle('setOverseer', (id: string, goal: string, acceptance: string) => controller().setOverseer(id, goal, acceptance));
  handle('pauseOverseer', (id: string, paused: boolean) => controller().pauseOverseer(id, paused));
  handle('checkOverseer', () => controller().checkOverseer());
  handle('setOverseerExcluded', (id: string, excluded: boolean) => controller().setOverseerExcluded(id, excluded));
  handle('todos', () => JSON.parse(controller().todos()));
  ipcMain.on('openTodos', () => fay?.openTodos());
  ipcMain.on('refreshTodos', () => fay?.refreshTodos());
  handle('setTrackerSite', (typed: string) => {
    const json = controller().setTrackerSite(typed);
    return json ? JSON.parse(json) : null;
  });
  handle('setSlackWatch', (enable: boolean) => controller().setSlackWatch(enable));
  handle('finishSlackTodo', (key: string) => controller().finishSlackTodo(key));
  handle('startFromTodo', async (key: string) => JSON.parse(await controller().startFromTodo(key)));
  ipcMain.on('holdTodo', (_e, key: string) => fay?.holdTodo(key));
  ipcMain.on('releaseTodo', (_e, slack: boolean, all: boolean) => fay?.releaseTodo(slack, all));
  handle('createWorkItem', async (id: string, title: string, description: string, template: string) =>
    JSON.parse(await controller().createWorkItem(id, title, description, template)),
  );
  handle('linkWorkItem', async (id: string, url: string) => {
    await controller().linkWorkItem(id, url);
  });
  handle('unlinkWorkItem', (id: string, key: string) => controller().unlinkWorkItem(id, key));
  handle('chat', (id: string, command: ChatCommand) => controller().chat(id, JSON.stringify(command)));
  handle('chatHistory', async (id: string) => JSON.parse(await controller().chatHistory(id)));
  handle('chatShell', (id: string, shell: string) => controller().chatShell(id, shell));
  handle('chatAgent', async (id: string, toolUse: string) => JSON.parse(await controller().chatAgent(id, toolUse)));
  handle('switchView', (id: string, chat: boolean) => controller().switchView(id, chat));
  handle('chatView', () => controller().chatView());
  handle('setChatView', (chat: boolean) => controller().setChatView(chat));
  handle('setAppearance', (key: string) => controller().setAppearance(key));
}

function menu() {
  const item = (label: string, accelerator: string | undefined, value: Command): Electron.MenuItemConstructorOptions => ({
    label,
    accelerator,
    click: () => command(value),
  });
  const template: Electron.MenuItemConstructorOptions[] = [
    {
      label: app.name,
      submenu: [
        item('新会话', 'CmdOrCtrl+N', { kind: 'new' }),
        item('保存文件', 'CmdOrCtrl+S', { kind: 'save' }),
        item('搜索会话…', 'CmdOrCtrl+K', { kind: 'search' }),
        item('在文件中搜索…', 'CmdOrCtrl+Shift+F', { kind: 'searchFiles' }),
        item('查看改动', 'CmdOrCtrl+Shift+D', { kind: 'review' }),
        item('外部 Claude Code 同步…', undefined, { kind: 'externalSync' }),
        // ⌘⇧Space 由界面自己处理：要分清按住和松开，菜单快捷键只有按下
        item('语音输入（⌘⇧Space）', undefined, { kind: 'voice' }),
        // macOS 上 Ctrl+Tab 的菜单快捷键不可靠，还要分清松开 Ctrl 的时机，按键由界面处理，菜单里只显示
        { ...item('切换到上一个查看的会话', 'Ctrl+Tab', { kind: 'recent' }), registerAccelerator: false },
        { type: 'separator' },
        {
          label: '外观',
          submenu: [
            item('跟随系统', undefined, { kind: 'appearance', value: 'system' }),
            item('浅色', undefined, { kind: 'appearance', value: 'light' }),
            item('深色', undefined, { kind: 'appearance', value: 'dark' }),
          ],
        },
        { type: 'separator' },
        { role: 'hide', label: '隐藏 Fay' },
        { role: 'hideOthers', label: '隐藏其他' },
        { type: 'separator' },
        item('退出', 'CmdOrCtrl+Q', { kind: 'quit', stopAgents: false }),
        item('退出并停止所有任务', undefined, { kind: 'quit', stopAgents: true }),
      ],
    },
    {
      label: '编辑',
      submenu: [
        { role: 'undo', label: '撤销' },
        { role: 'redo', label: '重做' },
        { type: 'separator' },
        { role: 'cut', label: '剪切' },
        { role: 'copy', label: '拷贝' },
        { role: 'paste', label: '粘贴' },
        { role: 'selectAll', label: '全选' },
      ],
    },
    {
      label: '窗口',
      submenu: [
        { role: 'minimize', label: '最小化' },
        { role: 'zoom', label: '缩放' },
        {
          label: '打开置顶的会话',
          submenu: Array.from({ length: 9 }, (_, index) => item(`第 ${index + 1} 个`, `CmdOrCtrl+${index + 1}`, { kind: 'pinned', index })),
        },
        ...(app.isPackaged ? [] : [{ type: 'separator' as const }, { role: 'toggleDevTools' as const }, { role: 'reload' as const }]),
      ],
    },
  ];
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
}

function createWindow(appearance: string) {
  // 和渲染进程用同一个保存值，窗口出现前的底色也对得上
  const dark = appearance === 'dark' || (appearance === 'system' && nativeTheme.shouldUseDarkColors);
  window = new BrowserWindow({
    width: 1440,
    height: 920,
    minWidth: 1080,
    minHeight: 720,
    show: false,
    titleBarStyle: 'hiddenInset',
    trafficLightPosition: { x: 14, y: 14 },
    backgroundColor: dark ? '#1b1b1d' : '#f7f7f8',
    webPreferences: {
      preload: join(__dirname, '../preload/index.js'),
      contextIsolation: true,
      sandbox: true,
    },
  });
  window.once('ready-to-show', () => window?.show());
  // 页面里的 target=_blank 链接交给默认浏览器，不在应用里开新窗口
  window.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:\/\//i.test(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
  // 文件拖到终端以外的地方时 Chromium 默认会打开这个文件，把整个界面换掉；同一个地址的重新加载照常放行
  window.webContents.on('will-navigate', (event) => {
    if (event.url !== window?.webContents.getURL()) event.preventDefault();
  });
  // 关窗口和 ⌘Q 走同一个确认流程，确认后由 finishQuit 真正退出
  window.on('close', (event) => {
    if (released) return;
    event.preventDefault();
    command({ kind: 'quit', stopAgents: false });
  });
  window.on('focus', () => {
    for (const event of [...unsent.values()]) notify(event);
  });
  window.on('closed', () => (window = null));
  if (process.env.ELECTRON_RENDERER_URL) window.loadURL(`${process.env.ELECTRON_RENDERER_URL}?appearance=${appearance}`);
  else window.loadFile(join(__dirname, '../renderer/index.html'), { query: { appearance } });
}

/** 先写完状态再把事件交还后台服务，之后这个进程不再写数据库 */
function release(stopAgents: boolean) {
  if (released || !fay) return;
  released = true;
  fay.quit(stopAgents);
}

app.whenReady().then(() => {
  const native = loadNative();
  fay = native.Fay.open(dataRoot(), fayExecutable(), onEvent, (id, data) => send('fay:output', id, data));
  registerIpc();
  menu();
  createWindow(fay.appearance());
});

app.on('window-all-closed', () => app.quit());
app.on('will-quit', () => release(false));
