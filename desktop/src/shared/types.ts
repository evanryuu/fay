/** fay-node 控制器推给界面的数据，字段和 crates/fay-node/src/lib.rs 里的 dto() 一一对应 */
export type Status = 'Ready' | 'Running' | 'Waiting' | 'Completed' | 'Failed' | 'Interrupted';
export type AgentKind = 'Claude' | 'Codex' | 'Pi';
export type Closure = 'archived' | 'completed';

export interface Conversation {
  id: string;
  title: string;
  prompt: string;
  status: Status;
  statusLabel: string;
  unread: boolean;
  pending: boolean;
  attentionSinceMs: number | null;
  lastActivityMs: number;
  repository: string | null;
  worktree: string;
  checkout: string;
  branch: string;
  agent: AgentKind;
  agentLabel: string;
  archived: boolean;
  finished: boolean;
  imported: boolean;
  external: boolean;
  existingDirectory: boolean;
  parent: string | null;
  preview: string | null;
  /** 等授权时 Claude 想做的事，例如「运行命令：git push」；其他时候为 null */
  request: string | null;
  running: boolean;
  /** 接着一个终端，进程退出后也保留最后的画面 */
  attached: boolean;
  /** 第几轮终端；重新启动 CLI 后变化，界面要换一个新的 xterm */
  run: number | null;
  /** 工作目录终端开着 */
  shell: boolean;
  /** 第几次打开工作目录终端 */
  shellRun: number;
  /** 工作目录终端接着，进程退出后也保留最后的画面 */
  shellAttached: boolean;
  /** 恢复不了 CLI（导入的会话原文件没了），会话页显示保存的正文 */
  launchBlocked: boolean;
  worktreeExists: boolean;
  repositoryExists: boolean;
  archiving: boolean;
  /** 用户设成「总管别管」 */
  overseerExcluded?: boolean;
}

/** 字段和 src/core/workflow/overseer.rs 的 Overseer 对应 */
export interface Overseer {
  goal: string;
  acceptance: string;
  state: 'active' | 'paused' | 'blocked' | 'done';
  /** 最近一次报告的结论，或者停下来的原因 */
  note: string;
  wakes: number;
  last_wake_ms: number;
  started_ms: number;
  /** 动态，旧的在前 */
  history: OverseerMoment[];
}

export interface OverseerMoment {
  at_ms: number;
  kind: 'goal' | 'user' | 'reply' | 'progressed' | 'waiting' | 'stuck' | 'blocked' | 'done';
  text: string;
}

/** 总管背后的专用会话，带着目标和进度 */
export type OverseerConversation = Conversation & { overseer: Overseer };

export interface Snapshot {
  /** 不含总管 */
  tasks: Conversation[];
  /** 还没有总管时为 null */
  overseer: OverseerConversation | null;
  /** 侧栏「置顶」分区里的会话，按用户排的顺序 */
  pins: string[];
  /** 选中的会话；重开窗口时界面切回它 */
  selected: string | null;
  banner: string | null;
  switchEffects: string[];
  history: string | null;
  importing: boolean;
  /** 正在重新读取对话正文，用于搜索 */
  indexing: boolean;
  creating: boolean;
  daemonError: string | null;
  agents: { kind: AgentKind; label: string }[];
  external: { enabled: boolean; changing: boolean; status: string; label: string };
  /** 手动添加的项目加上会话所在的项目；git 为 false 的文件夹里 Agent 直接在原地工作 */
  projects: Project[];
}

export interface Project {
  path: string;
  added: boolean;
  git: boolean;
}

export interface MergeRequest {
  url: string;
  /** 例如 longbridge/allsum-cloud */
  repository: string;
  number: number;
  createdAt: string;
}

export interface Confirmation {
  title: string;
  message: string;
  confirm: string;
  cancel: string;
}

export interface SearchHit {
  id: string;
  excerpt: string;
  task: Conversation;
}

export interface WorkItem {
  key: string;
  title: string;
  space_name: string | null;
  kind: string | null;
  stage: string | null;
  due: string | null;
  url: string | null;
}

export interface WorkItemLink {
  key: string;
  task_id: string;
  item: { tracker: string };
  title: string;
  url: string | null;
  slack_url: string | null;
  /** 这张单在项目管理工具里已经被删除 */
  deleted: boolean;
}

export interface SlackItem {
  key: string;
  place: string;
  source: 'mention' | 'direct' | 'app';
  thread: boolean;
  title: string;
  author: string | null;
  text: string | null;
  permalink: string | null;
  latestMs: number;
  unhandled: number;
}

/** 待办页的完整状态，字段和 crates/fay-node/src/todos.rs 的 json() 对应 */
export interface Todos {
  items: WorkItem[];
  fetchedMs: number | null;
  refreshing: boolean;
  error: string | null;
  starting: string | null;
  startError: string | null;
  creatingItem: string | null;
  pending: { title: string; tracker: string } | null;
  pendingSlack: string | null;
  slack: SlackItem[];
  slackWatch: {
    enabled: boolean;
    floor: boolean;
    syncedMs: number | null;
    error: string | null;
    live: boolean;
    liveError: string | null;
  };
  slackCli: boolean;
  /** 至少有一个能用的待办来源 */
  ready: boolean;
  meegle: boolean;
  site: string | null;
  template: string | null;
  linkCounts: Record<string, number>;
  links: Record<string, WorkItemLink[]>;
  trackerLabels: Record<string, string>;
  setup: string;
}

/** 需求面板上的一个需求，字段和 crates/fay-node/src/board.rs 的 board_json() 对应 */
export interface BoardRequirement {
  key: string;
  /** 本地主题；否则是 Meegle 单 */
  local: boolean;
  source: string;
  title: string;
  url: string | null;
  /** 用户写的底稿 */
  brief: string;
  notes: { at_ms: number; task_id: string; text: string }[];
  revision: number;
  /** 这个时间之前算刚放上面板，还没有会话也显示 */
  recentUntilMs: number;
  /** 项目管理工具里的当前节点或状态 */
  stage: string | null;
  /** 流程已经走完，面板默认不显示 */
  finished: boolean;
  /** 交给 Agent 的记忆全文 */
  text: string;
}

/** 会话在等回复的一条 Slack 消息或一个需求讨论串，字段和 crates/fay-node/src/todos.rs 的 slack_follow() 对应 */
export interface SlackWait {
  channel: string;
  postedTs: string;
  /** 「#频道名」「私信」；需求讨论串是空的 */
  place: string;
  link: string;
  /** 跟着所属需求自动转发的讨论串，值是需求名称 */
  requirement: string | null;
  /** 会话自己登记的等待在这个时间之后停止；需求讨论串没有期限 */
  expiresMs: number | null;
}

export interface SlackFollow {
  /** 待办页的 Slack 收取开着；关着时收不到回复 */
  enabled: boolean;
  waits: SlackWait[];
  /** 已经收到、等会话空下来再送的回复条数 */
  queued: number;
}

/** 两个会话之间的来往，a、b 不分方向 */
export interface BoardChannel {
  a: string;
  b: string;
  count: number;
  last: string;
  last_from: string;
  last_ms: number;
}

export interface Board {
  requirements: BoardRequirement[];
  /** 会话 ID → 所属需求的编号；不属于任何需求的会话不在里面 */
  assignments: Record<string, string>;
  /** 会话之前待过的需求 */
  history: Record<string, string[]>;
  channels: BoardChannel[];
}

/** 弹窗里给人看的一条结果 */
export interface NoticeText {
  title: string;
  body: string;
}

export interface FileSearch {
  names: string[];
  lines: { path: string; line: number; text: string }[];
  truncated: boolean;
}

/** 会话目录相对起点的改动；起点是上游默认分支的分叉点，没有上游时是当前提交 */
export interface Changes {
  base: { commit: string; label: string | null; commits: number };
  files: ChangedFile[];
}

export interface ChangedFile {
  path: string;
  oldPath: string | null;
  status: 'A' | 'M' | 'D' | 'R' | 'T';
  /** 二进制文件或太大的新文件没有行数 */
  added: number | null;
  removed: number | null;
  untracked: boolean;
}

export interface DiffLine {
  kind: ' ' | '+' | '-';
  old: number | null;
  new: number | null;
  text: string;
}

export interface FileDiff {
  binary: boolean;
  hunks: { header: string; lines: DiffLine[] }[];
  truncated: boolean;
}

export interface Draft {
  repository: string;
  prompt: string;
  title: string;
  base: string;
  agent: AgentKind;
  executable: string;
}

export type FayEvent =
  | ({ kind: 'snapshot' } & Snapshot)
  | { kind: 'notice'; id: string; tag: string; title: string; body: string }
  | { kind: 'dismiss'; tag: string }
  | { kind: 'error'; message: string }
  | ({ kind: 'todos' } & Todos)
  | ({ kind: 'board' } & Board)
  | { kind: 'voice'; id: number; partial?: string; final?: string; failed?: string }
  /** 终端写入失败的原因显示在那个终端下面；message 为 null 时已经恢复 */
  | { kind: 'terminalError'; key: string; message: string | null }
  /** 一条系统通知发出去了，之前「无法发送系统通知」的提示可以收起 */
  | { kind: 'notificationShown' };

/** 主进程转给界面的命令：菜单、快捷键和系统通知点击 */
export type Command =
  | { kind: 'open'; id: string }
  | { kind: 'new' }
  | { kind: 'search' }
  /** 切到上一个查看的会话，和 Ctrl+Tab 一样 */
  | { kind: 'recent' }
  /** ⌘1 到 ⌘9：打开「置顶」分区里的第 index + 1 个 */
  | { kind: 'pinned'; index: number }
  | { kind: 'save' }
  | { kind: 'searchFiles' }
  | { kind: 'review' }
  | { kind: 'externalSync' }
  | { kind: 'voice' }
  | { kind: 'appearance'; value: Appearance }
  /** ⌘Q、关窗口和「退出并停止所有任务」：界面先确认，再调 finishQuit */
  | { kind: 'quit'; stopAgents: boolean };

export type Appearance = 'system' | 'light' | 'dark';

/** preload 通过 contextBridge 交给界面的全部能力 */
export interface FayApi {
  snapshot(): Promise<Snapshot>;
  onEvent(listener: (event: FayEvent) => void): () => void;
  onOutput(listener: (id: string, data: Uint8Array) => void): () => void;
  onCommand(listener: (command: Command) => void): () => void;
  /** key 是会话 ID，或会话 ID 加 #shell 表示工作目录终端 */
  attach(key: string): Promise<Uint8Array | null>;
  /** binary 为 true 时每个字符就是一个字节（xterm 的 onBinary） */
  write(id: string, data: string, binary?: boolean): void;
  resize(id: string, cols: number, rows: number): void;
  /** lines 为正往上滚；row、col 从 0 开始 */
  wheel(key: string, lines: number, row: number, col: number, shift: boolean, alt: boolean, control: boolean): void;
  /** 一次单击，行列从 0 开始；终端里的程序没打开鼠标模式时后台服务什么都不做 */
  click(key: string, row: number, col: number): void;
  setPalette(foreground: number, background: number, ansi: number[]): void;
  openConversation(id: string, resume: boolean): void;
  resume(id: string): void;
  setPending(id: string, pending: boolean): void;
  rename(id: string, title: string): void;
  archiveConfirmation(id: string, closure: Closure): Promise<Confirmation | null>;
  archive(id: string, closure: Closure): Promise<string>;
  unarchive(id: string): Promise<void>;
  /** variant：同一个任务同时跑几份时是第几份，从 1 开始 */
  create(draft: Draft, variant?: number): Promise<string>;
  /** 表单不完整时返回哪一栏、怎么说；field 为 executable 时要展开高级设置 */
  checkDraft(draft: Draft): Promise<{ field: 'repository' | 'prompt' | 'executable'; message: string } | null>;
  startInDirectory(directory: string, agent: AgentKind, executable: string, requirementKey?: string): Promise<string>;
  discover(agent: AgentKind): Promise<string | null>;
  transcript(id: string): Promise<string>;
  /** 会话里提过的 MR / PR，最近的在前 */
  mergeRequests(id: string): Promise<MergeRequest[]>;
  preview(id: string): Promise<string>;
  search(query: string): Promise<SearchHit[]>;
  importHistory(): Promise<string | null>;
  /** 返回读不了的会话个数；已经在更新时返回 null */
  refreshSearchIndex(): Promise<number | null>;
  switchDaemon(): Promise<void>;
  hideBanner(): void;
  /** 记下选中的会话：重开窗口时切回它，空闲时也不停它的 CLI */
  selectConversation(id: string): void;
  setPinned(id: string, pinned: boolean): void;
  /** `to` 按挪走之后的位置算 */
  movePin(id: string, to: number): void;
  /** 加进侧栏；Git 仓库里的子目录会换成仓库根目录，返回实际加进去的路径 */
  addProject(directory: string): Promise<string>;
  removeProject(path: string): Promise<void>;
  quitConfirmation(stopAgents: boolean): Promise<Confirmation>;
  finishQuit(stopAgents: boolean): void;
  appearance(): Promise<Appearance>;
  setAppearance(value: Appearance): Promise<void>;
  pickDirectory(title: string): Promise<string | null>;
  revealPath(path: string): void;
  /** 用默认浏览器打开 http(s) 链接 */
  openExternal(url: string): void;
  /** 拖进窗口的文件在磁盘上的完整路径；不是本地文件时返回空字符串 */
  pathForFile(file: File): string;
  openShell(id: string): Promise<void>;
  files(id: string): Promise<string[]>;
  searchFiles(id: string, query: string): Promise<FileSearch>;
  changes(id: string): Promise<Changes>;
  fileDiff(id: string, base: string, path: string, oldPath: string | null, untracked: boolean): Promise<FileDiff>;
  /** 返回文件内容；保存时控制器用打开时的内容确认磁盘上的文件没被改过 */
  openFile(id: string, relative: string): Promise<string>;
  saveFile(id: string, text: string): Promise<string>;
  /** 没有权限或不是从打包后的应用启动时抛出原因 */
  voiceAuthorize(): Promise<void>;
  voiceStart(id: number): Promise<void>;
  voiceFinish(): void;
  voiceCancel(): void;
  /** 正在切换时返回 null */
  externalConfirmation(): Promise<Confirmation | null>;
  /** 返回新的状态说明 */
  toggleExternal(): Promise<string>;
  board(): Promise<Board>;
  /** 会话在等的 Slack 回复 */
  slackFollow(id: string): Promise<SlackFollow>;
  /** 不再等这一条；需求的讨论串之后也不会自动加回来 */
  stopSlackFollow(id: string, channel: string, postedTs: string): Promise<void>;
  /** 定目标，后台服务几秒内叫醒它；第一次调用时这个会话成为总管 */
  setOverseer(id: string, goal: string, acceptance: string): Promise<void>;
  pauseOverseer(id: string, paused: boolean): Promise<void>;
  /** 现在用不了总管时报错 */
  checkOverseer(): Promise<void>;
  tellOverseer(id: string, text: string): Promise<void>;
  setOverseerExcluded(id: string, excluded: boolean): Promise<void>;
  /** 返回新主题的编号 */
  createTopic(title: string, brief: string): Promise<string>;
  editRequirement(key: string, title: string, brief: string): Promise<void>;
  archiveTopic(key: string): Promise<void>;
  /** 后台刷新需求在项目管理工具里的状态，5 分钟内刷新过就跳过 */
  refreshBoard(): void;
  /** key 为 null 是放回自由区 */
  moveConversation(id: string, key: string | null): Promise<void>;
  /** 粘贴 Meegle 工作项链接放上面板，返回它的编号 */
  addTrackerRequirement(url: string): Promise<string>;
  todos(): Promise<Todos>;
  openTodos(): void;
  refreshTodos(): void;
  /** 格式不对或保存失败时抛出的错误信息是 NoticeText 的 JSON；地址存了但不能用时返回说明 */
  setTrackerSite(typed: string): Promise<NoticeText | null>;
  setSlackWatch(enable: boolean): Promise<void>;
  finishSlackTodo(key: string): Promise<void>;
  startFromTodo(key: string): Promise<{ prompt: string; title: string } | null>;
  holdTodo(key: string): void;
  releaseTodo(slack: boolean, all: boolean): void;
  createWorkItem(id: string, title: string, description: string, template: string): Promise<NoticeText>;
  linkWorkItem(id: string, url: string): Promise<void>;
  unlinkWorkItem(id: string, key: string): Promise<void>;
}
