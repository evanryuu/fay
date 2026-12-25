import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { ContextMenu, DropdownMenu } from 'radix-ui';
import { BellOff, ChevronDown, Copy, Ellipsis, Eye, ExternalLink, FolderClosed, GitBranch, GitCompareArrows, GitPullRequest, MessageSquareReply, OctagonX, PanelRight, SquareTerminal, X } from 'lucide-react';
import { toast } from 'sonner';
import type { Conversation, MergeRequest, SlackFollow, SlackWait, Snapshot } from '@shared/types';
import { useActions, useTodosState } from '../actions';
import { fay } from '../api';
import * as editors from '../editors';
import * as terminals from '../terminals';
import { ago } from '../time';
import { ConversationDropdownItems } from './ConversationMenu';
import { FilesPanel } from './FilesPanel';
import { ReviewPanel } from './ReviewPanel';
import { Split } from './Split';
import { RowIndicator } from './status';
import { Button, Hint, IconButton, Tip, cx, menuContent, menuItem, menuLabel, menuSeparator } from './ui';

/** 每个会话自己的面板开关，切换会话后保持原样 */
export interface Panels {
  code: boolean;
  /** 改动面板和文件面板占同一个位置，打开一个会收起另一个 */
  review: boolean;
  terminal: boolean;
}

/** 会话类页面共用的单行头部：左边标题和来源，右边操作；高度固定，切换会话时不跳 */
function PageHeader({ heading, children }: { heading: ReactNode; children?: ReactNode }) {
  return (
    <header className="flex h-12 shrink-0 items-center gap-3 border-b border-border pr-3 pl-5">
      <div className="min-w-0 flex-1">{heading}</div>
      {children}
    </header>
  );
}

const baseName = (path: string) => path.split('/').filter(Boolean).pop() ?? path;

/** 标题后面跟着目录和分支；note 替换分支位置，用在归档、外部这类没有分支可看的页面 */
function Heading({ task, note, snapshot }: { task: Conversation; note?: string; snapshot: Snapshot }) {
  const actions = useActions();
  const parent = task.parent ? snapshot.tasks.find((item) => item.id === task.parent) : undefined;
  return (
    <div className="flex min-w-0 items-center gap-3">
      <h1 className="min-w-0 truncate text-[13px] font-semibold">{task.title}</h1>
      {parent && (
        <Button size="xs" title="打开派发这个会话的父会话" onClick={() => actions.openConversation(parent.id)}>
          派发自 {parent.title}
        </Button>
      )}
      <Tip text={`终端工作目录：${task.worktree}`}>
        <span className="flex max-w-56 shrink-0 items-center gap-1 text-xs text-muted-foreground">
          <FolderClosed className="size-3.5 shrink-0" />
          <span className="min-w-0 truncate">{baseName(task.worktree)}</span>
        </span>
      </Tip>
      {/* 普通文件夹里的会话没有分支 */}
      {(note || task.branch) && (
        <span className="flex min-w-0 flex-1 items-center gap-1 text-xs text-muted-foreground">
          {!note && <GitBranch className="size-3.5 shrink-0" />}
          <span className="min-w-0 truncate">{note ?? task.branch}</span>
        </span>
      )}
    </div>
  );
}

/** 标题栏右侧：关联的工作项和它的 Slack 来源；没有关联时不占位置 */
function LinkedItems({ task }: { task: Conversation }) {
  const actions = useActions();
  const todos = useTodosState();
  const creating = todos?.creatingItem === task.id;
  const links = todos?.links[task.id] ?? [];
  if (links.length === 0 && !creating) return null;
  const external = 'text-info underline-offset-2 hover:underline';
  return (
    <div className="flex max-w-[576px] min-w-0 items-center justify-end gap-4 overflow-hidden text-xs">
      {creating && <span className="text-muted-foreground">正在 Meegle 建单…</span>}
      {links.map((link) => (
        <span key={link.key} className="flex min-w-0 items-center gap-1.5">
          <span className="shrink-0 text-muted-foreground">{todos?.trackerLabels[link.item.tracker] ?? link.item.tracker}</span>
          {link.url && !link.deleted ? (
            <a href={link.url} target="_blank" rel="noreferrer" className={`min-w-0 truncate ${external}`}>
              {link.title}
            </a>
          ) : (
            <span className={`min-w-0 truncate ${link.deleted ? 'text-muted-foreground line-through' : ''}`}>{link.title}</span>
          )}
          {link.deleted && <span className="shrink-0 text-muted-foreground">已删除</span>}
          {link.slack_url && (
            <>
              <span className="shrink-0 text-muted-foreground">· 来自</span>
              <a href={link.slack_url} target="_blank" rel="noreferrer" className={`shrink-0 ${external}`}>
                Slack 讨论
              </a>
            </>
          )}
          <IconButton size="xs" label={`取消关联「${link.title}」`} tip="取消关联" onClick={() => actions.unlinkWorkItem(task.id, link.key)}>
            <X className="size-3.5" />
          </IconButton>
        </span>
      ))}
    </div>
  );
}

const menuIconItem =
  'flex size-7 shrink-0 cursor-default items-center justify-center rounded-md text-muted-foreground outline-none data-[highlighted]:bg-secondary-hover data-[highlighted]:text-foreground';

/** 标题栏右侧：这个会话在等哪些 Slack 回复，可以逐条停止 */
function SlackFollows({ task }: { task: Conversation }) {
  const [follow, setFollow] = useState<SlackFollow | null>(null);
  const [open, setOpen] = useState(false);
  const menu = useRef<HTMLDivElement>(null);
  const stopping = useRef(new Set<string>());
  const load = useCallback(() => fay.slackFollow(task.id).then(setFollow).catch(() => {}), [task.id]);
  useEffect(() => {
    load();
    // 回复和等待由后台服务改，这里隔一会儿读一次本地数据库
    const timer = setInterval(load, 15_000);
    return () => clearInterval(timer);
  }, [load]);
  if (!follow || (!open && follow.waits.length === 0)) return null;
  const hasWaits = follow.waits.length > 0;
  const name = (wait: SlackWait) => (wait.requirement ? `需求「${wait.requirement}」的讨论串` : `在${wait.place || ' Slack '}发出的消息`);
  const until = (ms: number) => new Date(ms).toLocaleDateString('zh-CN', { month: 'numeric', day: 'numeric' });
  const stop = async (event: Event, wait: SlackWait) => {
    event.preventDefault();
    const key = `${wait.channel}:${wait.postedTs}`;
    if (stopping.current.has(key)) return;
    stopping.current.add(key);
    try {
      await fay.stopSlackFollow(task.id, wait.channel, wait.postedTs);
      if (document.activeElement === event.target) menu.current?.focus();
      toast.success('已停止关注');
      await load();
    } catch (failure) {
      toast.error('停止关注失败', { description: (failure as Error).message });
    } finally {
      stopping.current.delete(key);
    }
  };
  return (
    <DropdownMenu.Root
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (next) void load();
      }}
    >
      <Tip text="这个会话在等的 Slack 回复">
        <DropdownMenu.Trigger asChild>
          <Button size="sm" aria-label={`在等 ${follow.waits.length} 处 Slack 回复${follow.queued ? `，已收到 ${follow.queued} 条待送` : ''}`}>
            <MessageSquareReply className="size-4 text-muted-foreground" />
            {follow.waits.length}
            {follow.queued > 0 && <Hint>{follow.queued}</Hint>}
          </Button>
        </DropdownMenu.Trigger>
      </Tip>
      <DropdownMenu.Portal>
        <DropdownMenu.Content ref={menu} align="end" sideOffset={4} className={cx(menuContent, 'w-80')}>
          <DropdownMenu.Label className={menuLabel}>
            {hasWaits ? '收到的回复会在会话停在输入框时送进来' : '当前没有在等的 Slack 回复'}
          </DropdownMenu.Label>
          {hasWaits && !follow.enabled && <div className="px-2 py-1 text-xs text-warning">待办页的 Slack 收取没有打开，现在收不到回复</div>}
          {follow.queued > 0 && <div className="px-2 py-1 text-xs">已收到 {follow.queued} 条，等会话空下来再送</div>}
          {hasWaits && <DropdownMenu.Separator className={menuSeparator} />}
          {follow.waits.map((wait) => (
            <DropdownMenu.Group key={`${wait.channel}:${wait.postedTs}`} className="flex items-center gap-1 py-1 pr-1 pl-2">
              <div className="min-w-0 flex-1">
                <div className="line-clamp-2 text-[13px] break-words">{name(wait)}</div>
                <div className="text-xs text-muted-foreground">
                  {wait.expiresMs === null ? '跟着需求自动转发，会话离开需求时停止' : `${until(wait.expiresMs)} 之后不再等`}
                </div>
              </div>
              <Tip text="在 Slack 中打开">
                <DropdownMenu.Item className={menuIconItem} aria-label={`在 Slack 中打开${name(wait)}`} onSelect={() => fay.openExternal(wait.link)}>
                  <ExternalLink className="size-4" />
                </DropdownMenu.Item>
              </Tip>
              <Tip text="停止关注">
                <DropdownMenu.Item
                  className={menuIconItem}
                  aria-label={`停止关注${name(wait)}`}
                  onSelect={(event) => void stop(event, wait)}
                >
                  <BellOff className="size-4" />
                </DropdownMenu.Item>
              </Tip>
            </DropdownMenu.Group>
          ))}
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

/** 标题栏右侧：这个会话提过的 MR / PR，点一条在浏览器里打开；Codex 的记录里命令是加密的，认不出来，所以只给 Claude 会话显示 */
function MergeRequests({ task }: { task: Conversation }) {
  const [items, setItems] = useState<MergeRequest[]>([]);
  const load = useCallback(() => fay.mergeRequests(task.id).then(setItems).catch(() => {}), [task.id]);
  const supported = task.agent === 'Claude';
  useEffect(() => {
    if (supported) void load();
    // 会话每停下来或继续一次就重新读一遍，新提的不用等重新打开
  }, [supported, load, task.status, task.lastActivityMs]);
  if (!supported) return null;
  return (
    <DropdownMenu.Root onOpenChange={(open) => open && void load()}>
      <Tip text="这个会话提过的 MR / PR">
        <DropdownMenu.Trigger asChild>
          <Button size="sm" aria-label={`这个会话提过 ${items.length} 个 MR / PR`} className="shrink-0">
            <GitPullRequest className="size-4" />
            {items.length > 0 && items.length}
          </Button>
        </DropdownMenu.Trigger>
      </Tip>
      <DropdownMenu.Portal>
        <DropdownMenu.Content align="end" sideOffset={4} className={cx(menuContent, 'max-h-96 w-80 overflow-y-auto')}>
          <DropdownMenu.Label className={menuLabel}>{items.length > 0 ? '这个会话提过的 MR / PR' : '这个会话还没有提过 MR / PR'}</DropdownMenu.Label>
          {items.map((item) => (
            <DropdownMenu.Item key={item.url} className={menuItem} title={item.url} onSelect={() => fay.openExternal(item.url)}>
              <span className="min-w-0 flex-1 truncate">{item.repository}</span>
              <span className="shrink-0">{item.url.includes('/-/merge_requests/') ? '!' : '#'}{item.number}</span>
              <span className="shrink-0 text-xs text-muted-foreground">{ago(Date.parse(item.createdAt), Date.now())}</span>
            </DropdownMenu.Item>
          ))}
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

const OVERSEER_STATE = { active: '推进中', paused: '已暂停', blocked: '需要你处理', done: '目标已完成' } as const;

/** 标题栏右侧：总管的目标、最近一次报告和暂停按钮 */
function OverseerMenu({ task }: { task: Conversation }) {
  const actions = useActions();
  const { overseer } = task;
  if (!overseer) return null;
  const state = OVERSEER_STATE[overseer.state];
  const active = overseer.state === 'active';
  const run = (change: Promise<void>) => change.catch((failure: Error) => actions.showError(failure.message));
  const resume = async () => {
    await fay.pauseOverseer(task.id, false);
    if (!task.running) fay.resume(task.id);
  };
  return (
    <DropdownMenu.Root>
      <Tip text="总管的目标和进度">
        <DropdownMenu.Trigger asChild>
          <Button size="sm" className="shrink-0">
            <Eye className="size-4 text-muted-foreground" />
            总管 · {state}
          </Button>
        </DropdownMenu.Trigger>
      </Tip>
      <DropdownMenu.Portal>
        <DropdownMenu.Content align="end" sideOffset={4} className={cx(menuContent, 'w-96')}>
          <div className="flex max-h-80 flex-col gap-2 overflow-y-auto px-2 py-1.5 text-[13px] break-words whitespace-pre-line select-text">
            <div>
              <div className="text-xs text-muted-foreground">目标</div>
              {overseer.goal}
            </div>
            <div>
              <div className="text-xs text-muted-foreground">怎么算完成</div>
              {overseer.acceptance}
            </div>
            {overseer.note && (
              <div>
                <div className="text-xs text-muted-foreground">最近一次报告</div>
                {overseer.note}
              </div>
            )}
            <div className="text-xs text-muted-foreground">
              {active && !task.running ? '会话没有在运行，打开后才能继续推进' : `已检查 ${overseer.wakes} 次`}
            </div>
          </div>
          <DropdownMenu.Separator className={menuSeparator} />
          <DropdownMenu.Item className={menuItem} onSelect={() => run(active ? fay.pauseOverseer(task.id, true) : resume())}>
            {active ? '暂停' : '继续推进'}
          </DropdownMenu.Item>
          <DropdownMenu.Item className={menuItem} onSelect={() => actions.oversee(task)}>
            修改目标…
          </DropdownMenu.Item>
          <DropdownMenu.Item className={menuItem} onSelect={() => run(fay.endOverseer(task.id))}>
            不再当总管
          </DropdownMenu.Item>
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

function MoreMenu({ task, busy, snapshot }: { task: Conversation; busy: boolean; snapshot: Snapshot }) {
  return (
    <DropdownMenu.Root>
      <Tip text="会话操作">
        <DropdownMenu.Trigger asChild>
          <Button size="sm" aria-label="会话操作" className="aspect-square px-0">
            <Ellipsis className="size-4" />
          </Button>
        </DropdownMenu.Trigger>
      </Tip>
      <DropdownMenu.Portal>
        <DropdownMenu.Content align="end" sideOffset={4} className={menuContent}>
          <ConversationDropdownItems task={task} busy={busy} snapshot={snapshot} />
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

/** 已归档和外部会话显示保存下来的正文 */
function Transcript({ task, label }: { task: Conversation; label: string }) {
  const [text, setText] = useState('正在读取已保存的对话…');
  const actions = useActions();
  useEffect(() => {
    let live = true;
    fay
      .transcript(task.id)
      .then((value) => live && setText(value))
      .catch((error: Error) => {
        if (!live) return;
        setText('无法读取已保存的对话。');
        actions.showError(error.message);
      });
    return () => {
      live = false;
    };
    // 外部会话每次有新事件都会刷新预览，重新读一遍正文
  }, [task.id, task.preview, task.archived, actions]);
  return (
    <pre
      aria-label={label}
      tabIndex={0}
      className="h-full overflow-auto font-sans text-[13px] leading-relaxed whitespace-pre-wrap select-text outline-none"
    >
      {text}
    </pre>
  );
}

/** 终端的右键菜单：复制粘贴、全选、复制屏幕内容、中断 */
function TerminalPane(props: { terminalKey: string; run: number | null; label: string; alive: boolean; focusToken: string | null }) {
  const { terminalKey, run, label, alive, focusToken } = props;
  const host = useRef<HTMLDivElement>(null);
  const [menu, setMenu] = useState({ copy: false, paste: false });
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(
    () =>
      fay.onEvent((event) => {
        if (event.kind === 'terminalError' && event.key === terminalKey) setFailure(event.message);
      }),
    [terminalKey],
  );
  useEffect(() => {
    if (!host.current) return;
    return terminals.show(terminalKey, run, host.current, focusToken);
  }, [terminalKey, run, focusToken]);
  const refocus = () => terminals.focus(terminalKey);
  return (
    <ContextMenu.Root
      onOpenChange={async (open) => {
        if (!open) return;
        setMenu({ copy: terminals.hasSelection(terminalKey), paste: false });
        const paste = await terminals.canPaste();
        setMenu((current) => ({ ...current, paste }));
      }}
    >
      <ContextMenu.Trigger asChild>
        <div className="flex min-h-0 flex-1 flex-col">
          <div ref={host} className="min-h-0 flex-1 overflow-hidden py-2 pl-4" aria-label={label} />
          {failure && (
            <div role="alert" className="shrink-0 px-4 py-1 text-xs text-danger">
              {failure}
            </div>
          )}
        </div>
      </ContextMenu.Trigger>
      <ContextMenu.Portal>
        <ContextMenu.Content className={menuContent} onCloseAutoFocus={(event) => event.preventDefault()}>
          <ContextMenu.Item className={menuItem} disabled={!menu.copy} onSelect={() => (terminals.copySelection(terminalKey), refocus())}>
            复制
          </ContextMenu.Item>
          <ContextMenu.Item className={menuItem} disabled={!menu.paste} onSelect={() => (terminals.paste(terminalKey), refocus())}>
            粘贴
          </ContextMenu.Item>
          <ContextMenu.Separator className={menuSeparator} />
          <ContextMenu.Item className={menuItem} onSelect={() => (terminals.selectAll(terminalKey), refocus())}>
            全选
          </ContextMenu.Item>
          <ContextMenu.Item className={menuItem} onSelect={() => navigator.clipboard.writeText(terminals.screenText(terminalKey))}>
            复制屏幕内容
          </ContextMenu.Item>
          <ContextMenu.Separator className={menuSeparator} />
          <ContextMenu.Item className={menuItem} disabled={!alive} onSelect={() => (fay.write(terminalKey, '\x03'), refocus())}>
            中断（Ctrl-C）
          </ContextMenu.Item>
          <ContextMenu.Separator className={menuSeparator} />
          <ContextMenu.Label className={menuLabel}>双击选词，三击选行，按住 Option 点击打开链接</ContextMenu.Label>
        </ContextMenu.Content>
      </ContextMenu.Portal>
    </ContextMenu.Root>
  );
}

/** 工作目录终端：标题栏说明进程有没有退出，带中断、复制全部和收起；进程退出后保留最后的画面 */
function ShellPane({ task, focusToken }: { task: Conversation; focusToken: string | null }) {
  const actions = useActions();
  const key = `${task.id}#shell`;
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-8 shrink-0 items-center gap-1 border-b border-border pr-1 pl-4 text-xs text-muted-foreground">
        <span className="flex-1">{task.shell ? '终端' : '终端 · 已退出'}</span>
        <IconButton size="xs" label="中断，发送 Ctrl-C" tip="中断（Ctrl-C）" disabled={!task.shell} onClick={() => fay.write(key, '\x03')}>
          <OctagonX className="size-3.5" />
        </IconButton>
        <IconButton size="xs" label="复制终端全部输出" onClick={() => navigator.clipboard.writeText(terminals.screenText(key))}>
          <Copy className="size-3.5" />
        </IconButton>
        <IconButton size="xs" label="收起终端" tip="收起终端，里面的进程继续运行" onClick={() => actions.hideTerminal(task.id)}>
          <ChevronDown className="size-3.5" />
        </IconButton>
      </div>
      <TerminalPane terminalKey={key} run={task.shellRun} label="工作目录终端" alive={task.shell} focusToken={focusToken} />
    </div>
  );
}

function EditorPane({ task, dirty, saving }: { task: Conversation; dirty: boolean; saving: boolean }) {
  const actions = useActions();
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!host.current) return;
    return editors.show(task.id, host.current);
  }, [task.id]);
  const relative = editors.file(task.id).relative;
  const name = relative ? relative.split('/').pop() : '编辑器';
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-10 shrink-0 items-center gap-2 border-b border-border px-3">
        <span className="min-w-0 flex-1 truncate text-[13px]" title={relative ?? undefined}>
          {name}
          {dirty && ' · 未保存'}
        </span>
        <Button size="xs" disabled={!dirty || saving} onClick={() => actions.discardFile(task.id)}>
          放弃编辑
        </Button>
        <Button size="xs" variant="outline" disabled={!dirty || saving} onClick={() => actions.saveFile(task.id)}>
          {saving ? '保存中…' : '保存 ⌘S'}
        </Button>
      </div>
      <div ref={host} className="min-h-0 flex-1" />
    </div>
  );
}

function Stopped({ task }: { task: Conversation }) {
  const actions = useActions();
  return (
    <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-4 p-8">
      <SquareTerminal className="size-8 text-muted-foreground" />
      <div className="max-w-md text-center text-muted-foreground">
        {task.imported
          ? '这是导入的历史会话。打开后会在原目录恢复 CLI，不会创建新的 worktree。'
          : '会话已停止，worktree 和 CLI 历史记录都还在。'}
      </div>
      <Button variant="primary" onClick={() => actions.resume(task.id)}>
        打开 CLI 会话
      </Button>
    </div>
  );
}

interface PageProps {
  task: Conversation;
  snapshot: Snapshot;
  panels: Panels;
  dirty: boolean;
  saving: boolean;
  /** 每次 ⌘⇧F 变化，让文件面板把焦点放进搜索框 */
  focusFileSearch: number;
  /** 刚从按钮打开工作目录终端时的标记，这时焦点给工作目录终端 */
  shellFocus: string | null;
}

export function ConversationPage({ task, snapshot, panels, dirty, saving, focusFileSearch, shellFocus }: PageProps) {
  // 每次进入这个会话页都是一次新的显示：Agent 终端拿到焦点，之后布局变化重新挂载时不再抢
  const [visit] = useState(() => Math.random().toString(36));
  const actions = useActions();
  const busy = task.archiving || snapshot.tasks.some((item) => item.archiving);

  if (task.archived) {
    return (
      <div className="flex h-full min-h-0 flex-col">
        <PageHeader heading={<Heading task={task} snapshot={snapshot} note={task.finished ? '已完成并归档 · 只读' : '已归档 · 只读'} />}>
          <MergeRequests task={task} />
          <MoreMenu task={task} busy={busy} snapshot={snapshot} />
          <Button variant="outline" size="sm" onClick={() => actions.unarchive(task.id)}>
            取消归档
          </Button>
        </PageHeader>
        <div className="min-h-0 flex-1 px-5 py-4">
          <Transcript task={task} label="已归档对话正文" />
        </div>
      </div>
    );
  }

  if (task.external) {
    return (
      <div className="flex h-full min-h-0 flex-col">
        <PageHeader heading={<Heading task={task} snapshot={snapshot} note="外部 Claude Code" />}>
          <MergeRequests task={task} />
          <MoreMenu task={task} busy={busy} snapshot={snapshot} />
          <Button variant="outline" size="sm" onClick={() => actions.resumeExternal(task.id)}>
            在 Fay 中继续…
          </Button>
        </PageHeader>
        <div className="px-5 py-3 text-[13px] text-muted-foreground">
          {task.status === 'Waiting'
            ? '请回到原应用处理授权。Fay 会自动同步后续状态。'
            : '此会话来自其他应用。查看记录不会启动新的 Agent。'}
        </div>
        <div className="min-h-0 flex-1 px-5 pb-4">
          <Transcript task={task} label="外部会话正文" />
        </div>
      </div>
    );
  }

  if (task.archiving) {
    return <div className="flex h-full items-center justify-center">正在保存会话并停止终端…</div>;
  }

  const active = task.status === 'Running' || task.status === 'Waiting';
  const shellShown = panels.terminal && task.shellAttached;
  const conversation = (
    <div className="flex h-full min-h-0 flex-col">
      {task.attached && (
        <TerminalPane terminalKey={task.id} run={task.run} label="Agent 终端" alive={task.running} focusToken={`${visit}:${task.run}`} />
      )}
      {!task.attached && task.launchBlocked && (
        <div className="min-h-0 flex-1 px-5 py-4">
          <Transcript task={task} label="历史会话缓存正文" />
        </div>
      )}
      {!task.running && <Stopped task={task} />}
    </div>
  );
  const code = (
    <Split key="code-panes" name="code-panes" direction="row" fixed="first" size={176} min={120} label="调整文件列表宽度">
      <FilesPanel id={task.id} focusSearch={focusFileSearch} status={task.status} running={task.running} />
      <EditorPane task={task} dirty={dirty} saving={saving} />
    </Split>
  );
  const main = panels.code ? (
    <Split key="conversation-code" name="conversation-code" direction="row" size={560} min={240} label="调整文件与编辑器宽度">
      {conversation}
      {code}
    </Split>
  ) : panels.review ? (
    <Split key="conversation-review" name="conversation-review" direction="row" size={720} min={320} label="调整改动面板宽度">
      {conversation}
      <ReviewPanel task={task} />
    </Split>
  ) : (
    conversation
  );
  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader heading={<Heading task={task} snapshot={snapshot} />}>
        {active && (
          <span className="flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
            <RowIndicator status={task.status} unread={false} pending={false} />
            {task.statusLabel}
            {task.request && <span className="max-w-96 truncate text-foreground">{task.request}</span>}
          </span>
        )}
        <LinkedItems task={task} />
        <OverseerMenu task={task} />
        <SlackFollows task={task} />
        <div className="flex shrink-0 items-center gap-0.5">
          <MergeRequests task={task} />
          <IconButton
            label={panels.review ? '收起改动' : '查看改动'}
            tip="改动 · ⌘⇧D"
            selected={panels.review}
            aria-pressed={panels.review}
            onClick={() => actions.toggleReview(task.id)}
          >
            <GitCompareArrows className="size-4" />
          </IconButton>
          <IconButton
            label={panels.code ? '收起文件与编辑器' : '打开文件与编辑器'}
            tip="文件与编辑器"
            selected={panels.code}
            aria-pressed={panels.code}
            onClick={() => actions.toggleCode(task.id)}
          >
            <PanelRight className="size-4" />
          </IconButton>
          <IconButton
            label={shellShown ? '收起终端' : '打开终端'}
            tip={shellShown ? '收起终端，里面的进程继续运行' : '在工作目录打开终端'}
            selected={shellShown}
            aria-pressed={shellShown}
            disabled={!shellShown && (task.archiving || task.archived)}
            onClick={() => actions.toggleTerminal(task.id)}
          >
            <SquareTerminal className="size-4" />
          </IconButton>
          <MoreMenu task={task} busy={busy} snapshot={snapshot} />
        </div>
      </PageHeader>
      <div className="min-h-0 flex-1">
        {shellShown ? (
          <Split key="workspace-terminal" name="workspace-terminal" direction="column" size={272} min={96} label="调整终端高度">
            {main}
            <ShellPane task={task} focusToken={shellFocus} />
          </Split>
        ) : (
          main
        )}
      </div>
    </div>
  );
}
