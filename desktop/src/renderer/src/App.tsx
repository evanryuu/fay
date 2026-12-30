import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { AgentKind, Appearance, Closure, Command, Conversation, Draft, NoticeText } from '@shared/types';
import { ActionsContext, TodosContext, type Actions } from './actions';
import { fay } from './api';
import { archiving, useChannels, useDarkMode, useMinuteClock, useSnapshot, useTodos } from './store';
import * as editors from './editors';
import * as chats from './chats';
import * as terminals from './terminals';
import { Banner } from './components/Banner';
import { ConversationPage, type Panels } from './components/ConversationPage';
import { useDialogs } from './components/dialogs';
import { Inbox } from './components/Inbox';
import { NewConversation, runsInPlace } from './components/NewConversation';
import { ProjectPage } from './components/ProjectPage';
import { Search } from './components/Search';
import { Sidebar, type Page } from './components/Sidebar';
import { pinnedTasks } from './pins';
import { TodosPage, todoCount } from './components/TodosPage';
import { EMPTY_HIRE, OverseerPage } from './components/OverseerPage';
import { ReviewsPage } from './components/ReviewsPage';
import { Button } from './components/ui';
import { Welcome } from './components/Welcome';
import { bucket, useReviews } from './reviews';
import { VoiceBar, VoiceButton, useVoice } from './voice';

/** 侧栏宽度，标题栏左段和侧栏共用这一个值才能对齐 */
const SIDEBAR_WIDTH = 264;

const CLOSED: Panels = { code: false, review: false, terminal: false };

const initialAppearance: Appearance = (() => {
  const value = new URLSearchParams(location.search).get('appearance');
  return value === 'system' || value === 'dark' ? value : 'light';
})();

export function App() {
  const { snapshot, error, setError } = useSnapshot();
  const todos = useTodos();
  const channels = useChannels();
  const reviews = useReviews();
  const voice = useVoice(setError);
  const [createRequirement, setCreateRequirement] = useState(false);
  const [copies, setCopies] = useState(1);
  const dialogs = useDialogs();
  const now = useMinuteClock();
  const systemDark = useDarkMode();
  const [page, setPage] = useState<Page>('conversation');
  const [projectPath, setProjectPath] = useState('');
  const [hire, setHire] = useState(EMPTY_HIRE);
  /** 搜索盖在哪一页上面，Esc 回到那一页 */
  const [underSearch, setUnderSearch] = useState<Page>('conversation');
  const [selected, setSelected] = useState<string | null>(null);
  const [archivedView, setArchivedView] = useState(false);
  const [openProjects, setOpenProjects] = useState<Set<string>>(new Set());
  const [projectFilter, setProjectFilter] = useState<string | null>(null);
  // 主进程在网址里带上保存的外观，第一帧就用对的颜色，深色用户不会先看到一下浅色
  const [appearance, setAppearanceState] = useState<Appearance>(initialAppearance);
  const [searchKey, setSearchKey] = useState(0);
  const [daemonErrorHidden, setDaemonErrorHidden] = useState(false);
  const [draft, setDraftState] = useState<Draft>({
    repository: '',
    prompt: '',
    title: '',
    base: 'HEAD',
    agent: 'Claude',
    executable: '',
  });
  const [panels, setPanels] = useState<Record<string, Panels>>({});
  const [dirty, setDirty] = useState<Set<string>>(new Set());
  const [saving, setSaving] = useState<Set<string>>(new Set());
  const [fileFocus, setFileFocus] = useState(0);
  /** 从按钮打开工作目录终端时给它一个新标记，它就拿到焦点 */
  const [shellFocus, setShellFocus] = useState<Record<string, string>>({});
  const loadingFiles = useRef(new Set<string>());
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [formFocus, setFormFocus] = useState(0);
  const startingInDirectory = useRef(false);
  const setDraft = useCallback((update: Partial<Draft>) => setDraftState((current) => ({ ...current, ...update })), []);

  const tasks = snapshot?.tasks;
  const find = useCallback((id: string | null) => tasks?.find((task) => task.id === id), [tasks]);
  const latest = useRef({ snapshot, selected, page, draft, projectFilter, panels, saving, todos, copies });
  /** 最近查看的会话，最近的在前；Ctrl+Tab 按这个顺序往回切 */
  const recent = useRef<string[]>([]);
  /** 按住 Ctrl 连按 Tab 时冻结的顺序和走到第几个；松开 Ctrl 才把停下的会话挪到最前 */
  const cycle = useRef<{ ids: string[]; at: number } | null>(null);
  latest.current = { snapshot, selected, page, draft, projectFilter, panels, saving, todos, copies };

  useEffect(() => {
    fay.appearance().then(setAppearanceState).catch(() => {});
    // 窗口打开时同步一次本机 Claude Code 和 Codex 的会话，再更新搜索用的正文
    fay
      .importHistory()
      .then(() => fay.refreshSearchIndex())
      .catch((failure: Error) => setError(failure.message));
    fay.discover('Claude').then((path) => setDraft({ executable: path ?? '' })).catch(() => {});
  }, [setDraft, setError]);

  const dark = appearance === 'dark' || (appearance === 'system' && systemDark);
  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark);
    terminals.applyTheme();
  }, [dark]);

  useEffect(() => {
    if (!tasks) return;
    const keep = new Set<string>();
    const all = snapshot?.overseer ? [...tasks, snapshot.overseer] : tasks;
    for (const task of all) {
      if (task.attached) keep.add(task.id);
      if (task.shellAttached) keep.add(`${task.id}#shell`);
    }
    terminals.forget(keep);
    chats.forget(new Set(all.filter((task) => task.attached && task.chat).map((task) => task.id)));
    editors.forget(new Set(tasks.filter((task) => !task.archived).map((task) => task.id)));
  }, [tasks, snapshot?.overseer]);

  useEffect(
    () =>
      editors.onDirtyChange((id, value) =>
        setDirty((current) => {
          const next = new Set(current);
          if (value) next.add(id);
          else next.delete(id);
          return next;
        }),
      ),
    [],
  );

  const actions = useMemo<Actions>(() => {
    const showError = (message: string) => setError(message);
    const lookup = (id: string) => latest.current.snapshot?.tasks.find((task) => task.id === id);
    const focusConversation = (id: string, resume: boolean) => {
      if (id === latest.current.snapshot?.overseer?.id) {
        setPage('overseer');
        return;
      }
      // 新建的会话可能比带着它的那份状态先到，找不到时照样选中
      const task = lookup(id);
      if (task) {
        setArchivedView(task.archived);
        setProjectFilter(task.repository);
      } else {
        setArchivedView(false);
      }
      fay.selectConversation(id);
      if (!cycle.current) recent.current = [id, ...recent.current.filter((item) => item !== id)];
      setSelected(id);
      setPage('conversation');
      fay.openConversation(id, resume);
    };
    const select = (id: string) => focusConversation(id, false);
    return {
      select,
      openConversation: (id) => focusConversation(id, true),
      newConversation: (project) => {
        // 正在新建会话时 ⌘N 和欢迎页按钮都不起作用
        if (latest.current.snapshot?.creating) return;
        // 表单已经开着时（比如在侧栏换项目）保留待关联的待办；新打开的表单不带旧关联
        if (latest.current.page !== 'new') fay.releaseTodo(false, true);
        if (project !== undefined) setProjectFilter(project);
        const repository = project ?? latest.current.projectFilter;
        if (repository) setDraft({ repository });
        setError(null);
        setPage('new');
        setFormFocus((value) => value + 1);
      },
      startInDirectory: async (directory) => {
        if (startingInDirectory.current || latest.current.snapshot?.creating) return;
        const { agent, executable } = latest.current.draft;
        startingInDirectory.current = true;
        try {
          const project = directory ?? (await fay.pickDirectory('选择项目文件夹'));
          if (!project) return;
          // 只是把项目加进侧栏；CLI 仍在选中的文件夹里启动，选的是子目录也不换成仓库根目录
          if (!directory) await fay.addProject(project).catch(() => {});
          const id = await fay.startInDirectory(project, agent, executable);
          setError(null);
          focusConversation(id, false);
        } catch (failure) {
          showError((failure as Error).message);
        } finally {
          startingInDirectory.current = false;
        }
      },
      addProject: async () => {
        const picked = await fay.pickDirectory('添加项目');
        if (!picked) return;
        try {
          const project = await fay.addProject(picked);
          setOpenProjects((current) => new Set(current).add(project));
          setError(null);
          actions.openProject(project);
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      openProject: (path) => {
        setProjectPath(path);
        setPage('project');
      },
      openSearch: () => {
        const { page } = latest.current;
        if (page !== 'search') setUnderSearch(page === 'new' || page === 'todos' ? 'conversation' : page);
        // 已经在搜索页时再按 ⌘K 清空关键词、重新聚焦并更新正文
        setSearchKey((value) => value + 1);
        setPage('search');
      },
      openInbox: () => setPage('inbox'),
      requestCreateWorkItem: async (id) => {
        const todos = latest.current.todos;
        const task = lookup(id);
        if (!task) return;
        if (!todos?.meegle) {
          await dialogs.notice({ title: 'Meegle 还不能用', body: todos?.setup ?? '' });
          return;
        }
        const values = await dialogs.form({
          title: '在 Meegle 建需求单',
          confirm: '建单',
          fields: [
            { name: 'title', label: '标题', value: task.title, required: true },
            { name: 'description', label: '描述', value: task.prompt, rows: 6, placeholder: '背景、目标和验收标准' },
            { name: 'template', label: '需求模板', value: todos.template ?? '', placeholder: '粘贴需求模板的 Meegle 链接', required: true },
          ],
          help: '标题和需求模板必填。复制模板的选项、标签和优先级，换上这里的标题和描述，规划迭代取最近一期，模板里有人的角色设为你。建好后同事都能看到。',
        });
        if (!values) return;
        try {
          await dialogs.notice(await fay.createWorkItem(id, values.title, values.description, values.template));
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      externalSettings: async () => {
        const ask = await fay.externalConfirmation();
        if (!ask || !(await dialogs.confirm(ask))) return;
        try {
          await fay.toggleExternal();
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      requestLinkWorkItem: async (id) => {
        const todos = latest.current.todos;
        if (!todos?.ready) {
          await dialogs.notice({ title: 'Meegle 还不能用', body: todos?.setup ?? '' });
          return;
        }
        const values = await dialogs.form({
          title: '关联 Meegle 工作项',
          confirm: '关联',
          fields: [{ name: 'url', label: '工作项链接', placeholder: '粘贴 Meegle 工作项链接' }],
        });
        if (!values) return;
        const url = values.url;
        try {
          await fay.linkWorkItem(id, url);
        } catch (failure) {
          await dialogs.notice({ title: '关联失败', body: (failure as Error).message });
        }
      },
      unlinkWorkItem: (id, key) =>
        fay.unlinkWorkItem(id, key).catch((failure: Error) => dialogs.notice({ title: '取消关联失败', body: failure.message })),
      requestArchive: async (task: Conversation, closure: Closure) => {
        if (editors.file(task.id).dirty || loadingFiles.current.has(task.id) || latest.current.saving.has(task.id)) {
          showError('请先保存或放弃当前编辑，并等待文件操作完成后再归档。');
          return;
        }
        const ask = await fay.archiveConfirmation(task.id, closure);
        if (ask && !(await dialogs.confirm(ask))) return;
        setError(null);
        try {
          await fay.archive(task.id, closure);
          // 归档后代码面板和终端都收起，取消归档时从会话本身开始
          setPanels((all) => ({ ...all, [task.id]: CLOSED }));
          if (latest.current.selected === task.id) setArchivedView(true);
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      unarchive: async (id) => {
        try {
          await fay.unarchive(id);
          setError(null);
          if (latest.current.selected === id) setArchivedView(false);
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      rename: async (task) => {
        const title = await dialogs.prompt({ title: '重命名会话', label: '会话名称', value: task.title, confirm: '重命名' });
        if (title !== null) fay.rename(task.id, title);
      },
      setPending: (id, pending) => fay.setPending(id, pending),
      resume: (id) => fay.resume(id),
      resumeExternal: async (id) => {
        const ok = await dialogs.confirm({
          title: '在 Fay 中继续此会话？',
          message: '请先在原应用中停止同一会话，避免两个 Agent 同时修改文件。Fay 会在原目录恢复 Claude Code。',
          confirm: '在 Fay 中继续',
          cancel: '取消',
        });
        if (ok) fay.resume(id);
      },
      showError,
      openFile: async (id, relative, line) => {
        const current = editors.file(id);
        if (line && current.relative === relative) {
          editors.jump(id, line);
          return;
        }
        if (current.dirty) {
          showError('当前文件有未保存的编辑。请先保存，或点击“放弃编辑”。');
          return;
        }
        const task = lookup(id);
        if (!task || task.archiving || task.archived || loadingFiles.current.has(id) || latest.current.saving.has(id)) return;
        loadingFiles.current.add(id);
        try {
          editors.load(id, relative, await fay.openFile(id, relative), line);
          setPanels((all) => ({ ...all }));
        } catch (failure) {
          showError((failure as Error).message);
        } finally {
          loadingFiles.current.delete(id);
        }
      },
      saveFile: async (id) => {
        const task = lookup(id);
        if (!task || task.archiving || task.archived || latest.current.saving.has(id) || !editors.file(id).relative) return;
        const text = editors.value(id);
        setSaving((current) => new Set(current).add(id));
        try {
          editors.saved(id, await fay.saveFile(id, text));
          setError(null);
        } catch (failure) {
          showError((failure as Error).message);
        } finally {
          setSaving((current) => {
            const next = new Set(current);
            next.delete(id);
            return next;
          });
        }
      },
      discardFile: async (id) => {
        const ok = await dialogs.confirm({
          title: '放弃未保存的编辑？',
          message: '磁盘上的文件会保留，编辑器将重新读取该文件。',
          confirm: '放弃编辑',
          cancel: '继续编辑',
        });
        const relative = editors.file(id).relative;
        if (!ok || !relative) return;
        try {
          editors.load(id, relative, await fay.openFile(id, relative));
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      toggleCode: (id) =>
        setPanels((all) => ({ ...all, [id]: { ...(all[id] ?? CLOSED), code: !all[id]?.code, review: false } })),
      toggleReview: (id) =>
        setPanels((all) => ({ ...all, [id]: { ...(all[id] ?? CLOSED), review: !all[id]?.review, code: false } })),
      hideTerminal: (id) => {
        setPanels((all) => ({ ...all, [id]: { ...(all[id] ?? CLOSED), terminal: false } }));
        // 隐藏的终端仍持有焦点时快捷键会落空，把焦点交还给 Agent 终端
        if (lookup(id)?.chat) chats.focus(id);
        else terminals.focus(id);
      },
      toggleTerminal: async (id) => {
        const task = lookup(id);
        if (!task) return;
        const shown = latest.current.panels[id]?.terminal;
        if (task.shell && shown) {
          actions.hideTerminal(id);
          return;
        }
        if (task.archiving || task.archived) return;
        if (!task.shell) {
          try {
            await fay.openShell(id);
          } catch (failure) {
            showError((failure as Error).message);
            return;
          }
        }
        setShellFocus((all) => ({ ...all, [id]: Math.random().toString(36) }));
        setPanels((all) => ({ ...all, [id]: { ...(all[id] ?? CLOSED), terminal: true } }));
      },
    };
  }, [dialogs, setError, setDraft]);

  /** 新会话表单勾了「同时建需求单」：有保存的模板就直接建，没有就弹出建单窗口让用户填模板 */
  const requirementFor = useCallback(
    async (id: string) => {
      const todos = latest.current.todos;
      if (todos?.creatingItem) {
        await dialogs.notice({
          title: '这个会话没有建需求单',
          body: '上一张需求单还在创建中。等它建好后，在侧边栏这个会话的右键菜单里选「建需求单」。',
        });
        return;
      }
      // fay.create 返回时新会话已经在控制器里，直接读一份最新的状态
      const task = (await fay.snapshot()).tasks.find((item) => item.id === id);
      if (todos?.template && task) {
        await dialogs.notice(await fay.createWorkItem(id, task.title, task.prompt, todos.template));
      } else {
        actions.requestCreateWorkItem(id);
      }
    },
    [actions, dialogs],
  );

  const todoActions = useMemo(() => {
    const showNotice = (failure: unknown) => {
      const message = (failure as Error).message;
      try {
        dialogs.notice(JSON.parse(message) as NoticeText);
      } catch {
        setError(message);
      }
    };
    return {
      start: async (key: string) => {
        if (latest.current.snapshot?.creating) return;
        let filled: { prompt: string; title: string } | null;
        try {
          filled = await fay.startFromTodo(key);
        } catch (failure) {
          setError((failure as Error).message);
          return;
        }
        // 读的时候用户离开了待办页或在建别的会话，就不抢表单，也不挂关联
        if (!filled || latest.current.page !== 'todos' || latest.current.snapshot?.creating) return;
        actions.newConversation();
        setDraft({ prompt: filled.prompt, title: filled.title });
        fay.holdTodo(key);
      },
      site: async () => {
        const values = await dialogs.form({
          title: 'Meegle 地址',
          confirm: '保存',
          fields: [{ name: 'site', label: 'Meegle 地址', value: latest.current.todos?.site ?? '', placeholder: 'https://project.example.com' }],
          help: '以 https:// 开头。也可以直接粘贴一条工作项链接，只会保存其中的网站地址。',
        });
        if (!values) return;
        try {
          const notice = await fay.setTrackerSite(values.site);
          if (notice) await dialogs.notice(notice);
        } catch (failure) {
          showNotice(failure);
        }
      },
      slackWatch: (enable: boolean) => fay.setSlackWatch(enable).catch(showNotice),
      finishSlack: (key: string) => fay.finishSlackTodo(key).catch(showNotice),
      finishSlackAll: async (keys: string[], group: string) => {
        const ok = await dialogs.confirm({
          title: `把「${group}」里的 ${keys.length} 条标为完成？`,
          message: '这些讨论里之后有新消息时，会自动回到待办。',
          confirm: '全部完成',
          cancel: '取消',
        });
        if (!ok) return;
        try {
          for (const key of keys) await fay.finishSlackTodo(key);
        } catch (failure) {
          showNotice(failure);
        }
      },
    };
  }, [actions, dialogs, setDraft, setError]);

  const form = useMemo(
    () => ({
      cancel: () => {
        const { selected } = latest.current;
        setCopies(1);
        setPage('conversation');
        if (selected) actions.select(selected);
      },
      pickRepository: async () => {
        const picked = await fay.pickDirectory('选择项目文件夹');
        if (!picked) return;
        const repository = await fay.addProject(picked).catch((failure: Error) => {
          setError(failure.message);
          return null;
        });
        if (!repository) return;
        setProjectFilter(repository);
        setDraft({ repository });
        setError(null);
        setFormFocus((value) => value + 1);
      },
      chooseAgent: async (agent: AgentKind) => {
        const path = (await fay.discover(agent)) ?? '';
        if (!path) setOptionsOpen(true);
        setDraft({ agent, executable: path });
        setError(null);
      },
      submit: async () => {
        const { draft, todos } = latest.current;
        if (latest.current.snapshot?.creating) return;
        // 从待办开始的会话已经关联了那条需求，不需要再建单
        const requirement = createRequirement && !todos?.pending;
        const invalid = await fay.checkDraft(draft);
        if (invalid) {
          if (invalid.field === 'executable') setOptionsOpen(true);
          setError(invalid.message);
          return;
        }
        setError(null);
        const snapshot = latest.current.snapshot;
        const count = snapshot && runsInPlace(snapshot, draft.repository) ? 1 : latest.current.copies;
        // 几份依次建：中途失败时，已经建好的照样打开，错误留在表单上
        const ids: string[] = [];
        try {
          for (let n = 1; n <= count; n++) ids.push(await fay.create(draft, count > 1 ? n : undefined));
        } catch (failure) {
          const message = (failure as Error).message;
          setError(ids.length > 0 ? `已经建好 ${ids.length} 份；第 ${ids.length + 1} 份没有建成：${message}` : message);
        }
        if (ids.length === 0) return;
        // 建成了至少一份就清空表单，免得再点一次又从方案 1 建起
        setDraft({ title: '', prompt: '' });
        setCopies(1);
        setCreateRequirement(false);
        actions.select(ids[0]);
        // 需求单只建一张，挂在第一份上
        if (requirement) await requirementFor(ids[0]);
      },
    }),
    [actions, setDraft, setError, createRequirement, requirementFor],
  );

  const setAppearance = useCallback(
    (value: Appearance) => {
      setAppearanceState(value);
      fay.setAppearance(value).catch((failure: Error) => setError(failure.message));
    },
    [setError],
  );

  const requestQuit = useCallback(
    async (stopAgents: boolean) => {
      if (latest.current.snapshot && archiving(latest.current.snapshot)) {
        setError('正在归档会话，请完成后再退出。');
        return;
      }
      // 没有未保存的编辑时直接退出，Agent 在后台继续运行
      if ((stopAgents || editors.anyDirty()) && !(await dialogs.confirm(await fay.quitConfirmation(stopAgents)))) return;
      fay.finishQuit(stopAgents);
    },
    [dialogs, setError],
  );

  /** Ctrl+Tab 的候选：最近查看过的在前，还不够时按最近活动补上没归档的会话 */
  const recentIds = useCallback(() => {
    const tasks = latest.current.snapshot?.tasks ?? [];
    const exists = new Set(tasks.map((task) => task.id));
    const byActivity = tasks
      .filter((task) => !task.archived)
      .sort((a, b) => b.lastActivityMs - a.lastActivityMs)
      .map((task) => task.id);
    return [...new Set([...recent.current.filter((id) => exists.has(id)), ...byActivity])];
  }, []);

  useEffect(
    () =>
      fay.onCommand(async (command: Command) => {
        switch (command.kind) {
          case 'open':
            if (command.id === latest.current.snapshot?.overseer?.id || latest.current.snapshot?.tasks.some((task) => task.id === command.id)) actions.openConversation(command.id);
            break;
          case 'new':
            actions.newConversation();
            break;
          case 'search':
            actions.openSearch();
            break;
          case 'recent': {
            const ids = recentIds();
            const id = ids.find((item) => item !== latest.current.selected);
            if (id) actions.openConversation(id);
            break;
          }
          case 'pinned': {
            const snapshot = latest.current.snapshot;
            const task = snapshot && pinnedTasks(snapshot)[command.index];
            if (task) actions.openConversation(task.id);
            break;
          }
          case 'save': {
            const { selected, page } = latest.current;
            if (page === 'conversation' && selected) actions.saveFile(selected);
            break;
          }
          case 'searchFiles': {
            const { selected, page } = latest.current;
            const task = latest.current.snapshot?.tasks.find((item) => item.id === selected);
            if (page !== 'conversation' || !task || task.archived || task.archiving || task.external) break;
            setPanels((all) => ({ ...all, [task.id]: { ...(all[task.id] ?? CLOSED), code: true, review: false } }));
            setFileFocus((value) => value + 1);
            break;
          }
          case 'review': {
            const { selected, page } = latest.current;
            const task = latest.current.snapshot?.tasks.find((item) => item.id === selected);
            if (page !== 'conversation' || !task || task.archived || task.archiving || task.external) break;
            actions.toggleReview(task.id);
            break;
          }
          case 'voice':
            voice.pressed('menu');
            break;
          case 'externalSync':
            actions.externalSettings();
            break;
          case 'appearance':
            setAppearance(command.value);
            break;
          case 'quit':
            requestQuit(command.stopAgents);
            break;
        }
      }),
    [actions, setAppearance, requestQuit, voice, recentIds],
  );

  // Ctrl+Tab 切到上一个查看的会话：在终端之前截住，xterm 会把它当成 Tab 发给 CLI
  useEffect(() => {
    // 途经的会话只切换显示，松开 Ctrl 停下的那个才接着启动 CLI，免得连按几下拉起一串已经停掉的 CLI
    const commit = () => {
      const current = cycle.current;
      if (!current) return;
      cycle.current = null;
      const id = current.ids[current.at];
      if (id) actions.openConversation(id);
    };
    const down = (event: KeyboardEvent) => {
      if (event.key !== 'Tab' || !event.ctrlKey || event.metaKey || event.altKey) return;
      event.preventDefault();
      event.stopPropagation();
      if (!cycle.current) {
        const ids = recentIds();
        cycle.current = { ids, at: ids.indexOf(latest.current.selected ?? '') };
      }
      const { ids, at } = cycle.current;
      if (ids.length === 0) return;
      const step = event.shiftKey ? ids.length - 1 : 1;
      const next = at === -1 ? (event.shiftKey ? ids.length - 1 : 0) : (at + step) % ids.length;
      cycle.current.at = next;
      actions.select(ids[next]);
    };
    const up = (event: KeyboardEvent) => {
      if (event.key === 'Control') commit();
    };
    window.addEventListener('keydown', down, true);
    window.addEventListener('keyup', up, true);
    window.addEventListener('blur', commit);
    return () => {
      window.removeEventListener('keydown', down, true);
      window.removeEventListener('keyup', up, true);
      window.removeEventListener('blur', commit);
    };
  }, [actions, recentIds]);

  // 启动后第一份状态到了就切回上次选中的会话；只切换显示，不启动已经退出的 CLI
  const restored = useRef(false);
  useEffect(() => {
    if (!snapshot || restored.current) return;
    restored.current = true;
    const id = snapshot.selected;
    if (id && latest.current.selected === null && latest.current.page === 'conversation' && (id === snapshot.overseer?.id || snapshot.tasks.some((task) => task.id === id))) {
      actions.select(id);
    }
  }, [snapshot, actions]);

  // 后端不会停掉正在看的会话的 CLI；总管页不经过选中会话那条路，要单独告诉它
  const viewing = page === 'overseer' ? snapshot?.overseer?.id : page === 'conversation' ? selected : null;
  useEffect(() => {
    if (viewing) fay.selectConversation(viewing);
  }, [viewing]);

  if (!snapshot) return <div className="h-full bg-sidebar" />;

  const task = find(selected);
  const project = snapshot.projects.find((item) => item.path === projectPath);
  const agentLabel = snapshot.agents.find((item) => item.kind === draft.agent)?.label ?? draft.agent;
  const shownError = error ?? (daemonErrorHidden ? null : snapshot.daemonError);
  let content;
  if (page === 'conversation')
    content = task ? (
      <ConversationPage
        key={task.id}
        task={task}
        snapshot={snapshot}
        panels={panels[task.id] ?? CLOSED}
        dirty={dirty.has(task.id)}
        saving={saving.has(task.id)}
        focusFileSearch={fileFocus}
        shellFocus={shellFocus[task.id] ?? null}
      />
    ) : (
      <Welcome />
    );
  else if (page === 'new')
    content = (
      <NewConversation
        snapshot={snapshot}
        draft={draft}
        setDraft={setDraft}
        optionsOpen={optionsOpen}
        setOptionsOpen={setOptionsOpen}
        canCancel={selected !== null}
        onCancel={form.cancel}
        onSubmit={form.submit}
        onPickRepository={form.pickRepository}
        onChooseAgent={form.chooseAgent}
        focusKey={formFocus}
        todos={todos}
        createRequirement={createRequirement}
        setCreateRequirement={setCreateRequirement}
        copies={copies}
        setCopies={setCopies}
      />
    );
  else if (page === 'todos' && todos)
    content = (
      <TodosPage
        todos={todos}
        creating={snapshot.creating}
        now={now}
        onStart={todoActions.start}
        onSite={todoActions.site}
        onSlackWatch={todoActions.slackWatch}
        onFinishSlack={todoActions.finishSlack}
        onFinishSlackAll={todoActions.finishSlackAll}
      />
    );
  else if (page === 'project') content = project ? <ProjectPage project={project} snapshot={snapshot} now={now} agentLabel={agentLabel} /> : <Welcome />;
  else if (page === 'overseer') content = <OverseerPage snapshot={snapshot} channels={channels} now={now} executable={draft.agent === 'Claude' ? draft.executable : null} hire={hire} setHire={setHire} />;
  else if (page === 'reviews') content = <ReviewsPage snapshot={snapshot} reviews={reviews} now={now} />;
  else if (page === 'inbox') content = <Inbox snapshot={snapshot} now={now} />;
  else if (page === 'search')
    content = (
      <Search
        key={searchKey}
        snapshot={snapshot}
        now={now}
        onClose={() => {
          if (underSearch === 'conversation' && selected) actions.select(selected);
          else setPage(underSearch);
        }}
      />
    );
  // 待办页的状态还没读到时先空着，读到后马上换成列表
  else content = null;

  return (
    <ActionsContext.Provider value={actions}>
      <TodosContext.Provider value={todos}>
      <div className="relative flex h-full flex-col bg-sidebar text-foreground">
        <VoiceBar listening={voice.listening} />
        <div className="flex h-10 shrink-0 items-stretch">
          <div style={{ width: SIDEBAR_WIDTH }} className="drag shrink-0" />
          <div className="flex min-w-0 flex-1 items-center gap-2 pr-2 pl-1">
            <div className="drag min-w-0 flex-1 self-stretch" />
            <VoiceButton listening={voice.listening !== null} pressed={voice.pressed} released={voice.released} />
          </div>
        </div>
        <div className="flex min-h-0 flex-1">
          <div style={{ width: SIDEBAR_WIDTH }} className="shrink-0">
            <Sidebar
              snapshot={snapshot}
              page={page}
              selected={selected}
              project={page === 'project' ? projectPath : null}
              archivedView={archivedView}
              setArchivedView={setArchivedView}
              openProjects={openProjects}
              toggleProject={(path) =>
                setOpenProjects((current) => {
                  const next = new Set(current);
                  if (!next.delete(path)) next.add(path);
                  return next;
                })
              }
              now={now}
              agentLabel={agentLabel}
              appearance={appearance}
              setAppearance={setAppearance}
              onOpenTodos={() => {
                setPage('todos');
                fay.openTodos();
              }}
              todoCount={todoCount(todos, now)}
              onOpenReviews={() => setPage('reviews')}
              reviewCount={reviews.items.filter((item) => ['ready', 'todo'].includes(bucket(item, now))).length}
              onOpenOverseer={() => setPage('overseer')}
            />
          </div>
          <main className="flex min-w-0 flex-1 flex-col overflow-hidden rounded-tl-xl border-t border-l border-border bg-background">
            {snapshot.banner && (
              <Banner
                tone="info"
                actions={
                  !snapshot.banner.startsWith('正在切换') && (
                    <>
                      <Button size="sm" onClick={() => fay.hideBanner()}>
                        收起
                      </Button>
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={async () => {
                          if (snapshot.creating || archiving(snapshot)) {
                            setError('正在新建或归档会话，完成后再切换后台服务。');
                            return;
                          }
                          const effects = snapshot.switchEffects;
                          if (effects.length > 0) {
                            const ok = await dialogs.confirm(
                              { title: '切换到当前版本的后台服务？', message: effects.join('\n'), confirm: '切换', cancel: '取消' },
                            );
                            if (!ok) return;
                          }
                          fay.switchDaemon().catch((failure: Error) => setError(failure.message));
                        }}
                      >
                        {snapshot.switchEffects.length > 0 ? '切换到当前版本…' : '切换到当前版本'}
                      </Button>
                    </>
                  )
                }
              >
                {snapshot.banner}
              </Banner>
            )}
            {shownError && (
              <Banner
                tone="error"
                actions={
                  <Button size="sm" onClick={() => (error ? setError(null) : setDaemonErrorHidden(true))}>
                    关闭
                  </Button>
                }
              >
                {shownError}
              </Banner>
            )}
            {/* 换页时淡入；会话页的终端不做，免得终端在动画期间看不清 */}
            <div key={page === 'conversation' ? `conversation:${selected ?? ''}` : page === 'project' ? `project:${projectPath}` : page} className={`min-h-0 flex-1 ${page === 'conversation' && task ? '' : 'page-enter'}`}>
              {content}
            </div>
          </main>
        </div>
      </div>
      </TodosContext.Provider>
    </ActionsContext.Provider>
  );
}
