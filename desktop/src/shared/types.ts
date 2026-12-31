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
  /** 所在项目的路径，手动移动过的以移动后的为准；不属于任何项目时为 null */
  project: string | null;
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
  /** 这一轮用图形界面打开，不是终端；此时 attach 拿到的是一行一条 JSON 的 ChatEvent */
  chat: boolean;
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
  archiving: boolean;
  /** 用户设成「总管别管」 */
  overseerExcluded?: boolean;
}

/** 下面几个和 src/core/chat 里的同名类型一一对应 */
export interface ChatImage {
  mediaType: string;
  /** base64 */
  data: string;
}

export type ChatDecision = 'allow' | 'allowForSession' | 'deny';

export interface ChatModel {
  value: string;
  resolvedModel?: string;
  displayName: string;
  description?: string;
  supportedEffortLevels?: string[];
}

export interface ChatSlashCommand {
  name: string;
  description: string;
  argumentHint: string;
  /** CLI 自带的；其中能当技能用的还会带 menuDescription 或 source */
  builtin?: boolean;
  menuDescription?: string;
  source?: string;
}

/** 改文件的工具带回来的逐行改动，每行以空格、+ 或 - 开头 */
export type ChatPatch = { oldStart: number; newStart: number; lines: string[] }[];

/** 正在后台运行的一个 shell */
export interface ChatShell {
  id: string;
  /** 启动它的那次工具调用 */
  toolUse: string;
  description: string;
  startedMs: number;
}

/** 子 Agent 的进展 */
export interface ChatAgent {
  /** 任务编号，单独停掉它时用 */
  task: string;
  state: 'running' | 'completed' | 'stopped' | 'failed';
  startedMs: number;
  ms: number;
  tools: number;
  tokens: number;
  /** 结束时它最后说的那句话的开头 */
  result: string;
}

export type ChatEvent = { seq: number } & (
  | { kind: 'begin' }
  | { kind: 'ready'; commands: ChatSlashCommand[] | null; models: ChatModel[] | null; mode: string }
  | { kind: 'user'; text: string; images: ChatImage[] }
  /** Fay 自动叫醒总管的消息 */
  | { kind: 'wake'; text: string }
  | { kind: 'started'; session: string; model: string; mode: string }
  | { kind: 'model'; model: string; effort: string | null }
  | { kind: 'mode'; mode: string }
  | { kind: 'textDelta' | 'text' | 'thinking'; text: string }
  | { kind: 'toolUse'; id: string; name: string; input: Record<string, unknown> }
  | { kind: 'toolResult'; id: string; error: boolean; text: string; patch: ChatPatch | null }
  | {
      kind: 'permission';
      request: string;
      toolUse: string;
      tool: string;
      description: string;
      input: Record<string, unknown>;
      canRemember: boolean;
    }
  | { kind: 'answered'; request: string; decision: ChatDecision; message: string | null }
  | { kind: 'permissionCancelled'; request: string }
  | { kind: 'compacting' | 'compacted' | 'reset' }
  | { kind: 'task'; text: string }
  | { kind: 'shells'; running: ChatShell[] }
  | ({ kind: 'agent'; id: string } & ChatAgent)
  | { kind: 'agentStep'; agent: string; id: string; name: string; input: Record<string, unknown> }
  | { kind: 'agentStepEnd'; agent: string; id: string; error: boolean }
  | { kind: 'turnEnd'; ok: boolean; interrupted: boolean; message: string | null }
  | { kind: 'usage'; used: number; window: number; autoCompact: boolean }
  | { kind: 'refused'; message: string }
  | { kind: 'exited'; code: number | null; stderr: string }
);

/** 启动之前的对话，从 Claude 的会话记录里读出来 */
export type ChatEntry =
  | { kind: 'user'; text: string; images: ChatImage[] }
  /** Fay 自动叫醒总管的消息 */
  | { kind: 'wake'; text: string }
  | { kind: 'assistant'; text: string }
  | { kind: 'thinking'; text: string }
  | { kind: 'tool'; id: string; name: string; input: Record<string, unknown>; result: string | null; error: boolean; patch: ChatPatch | null }
  | { kind: 'task'; text: string }
  | { kind: 'interrupted' | 'compacted' };

export type ChatCommand =
  | { kind: 'send'; text: string; images: ChatImage[] }
  | { kind: 'answer'; request: string; decision: ChatDecision; input?: Record<string, unknown>; message?: string }
  | { kind: 'interrupt' }
  /** shell 和子 Agent 都用它停 */
  | { kind: 'stopShell'; id: string }
  | { kind: 'model'; model: string }
  | { kind: 'effort'; effort: string }
  | { kind: 'mode'; mode: string };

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
  /** 手动添加的、会话所在的和写过内容的项目 */
  projects: Project[];
  projectInstructionsLimit: number;
}

/** 字段和 crates/fay-node/src/projects.rs 的 projects_json() 对应 */
export interface Project {
  path: string;
  /** 没改过名时是文件夹名 */
  name: string;
  added: boolean;
  /** 为 false 时 Agent 直接在文件夹里工作，不建 worktree */
  git: boolean;
  exists: boolean;
  archived: boolean;
  instructions: string;
  files: ProjectFile[];
  /** 旧的在前 */
  memories: ProjectMemory[];
}

export interface ProjectFile {
  path: string;
  directory: boolean;
  exists: boolean;
  /** 粘贴的文字存成的文件，移除时一起删掉 */
  pasted: boolean;
}

export interface ProjectMemory {
  id: number;
  at_ms: number;
  /** 记下这条的会话；用户自己写的为 null */
  task_id: string | null;
  text: string;
}

export interface MergeRequest {
  url: string;
  repository: string;
  number: number;
  createdAt: string;
}

export type ReviewState =
  | 'draft'
  | 'conflict'
  | 'checksFailed'
  | 'changesRequested'
  | 'discussions'
  | 'rebase'
  | 'checksRunning'
  | 'approval'
  | 'checking'
  | 'blocked'
  | 'ready';

export type CheckState = 'passed' | 'failed' | 'running';
export type MergeMethod = 'squash' | 'merge' | 'rebase';

/** GitLab 或 GitHub 上还没合的一个 MR / PR */
export interface Review {
  url: string;
  repository: string;
  number: number;
  title: string;
  description: string;
  author: string;
  /** 自己提的；否则是请我评审的 */
  mine: boolean;
  /** 现在卡在哪一步 */
  state: ReviewState;
  checks: CheckState | null;
  approvers: string[];
  /** 没解决的讨论条数 */
  unresolved: number;
  source: string;
  target: string;
  additions: number;
  deletions: number;
  files: number;
  updatedAt: string;
  sha: string;
  canMerge: boolean;
  /** 能用的合并方式，默认的排第一个 */
  methods: MergeMethod[];
}

export interface Reviews {
  items: Review[];
  errors: string[];
  /** 用户选的平台：GitLab 填地址，GitHub 只有开关 */
  sites: { gitlab: string | null; github: boolean };
}

export interface ReviewDetail {
  /** 这一条此刻的状态；已经合并或关闭时为 null */
  review: Review | null;
  checks: { name: string; state: CheckState; url: string | null }[];
  /** 只有没解决的 */
  discussions: { author: string; text: string; url: string; place: string | null }[];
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

/** 会话在等回复的一条 Slack 消息或一个需求单的讨论串，字段和 crates/fay-node/src/todos.rs 的 slack_follow() 对应 */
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
export interface Channel {
  a: string;
  b: string;
  count: number;
  last: string;
  last_from: string;
  last_ms: number;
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
  | { kind: 'channels'; channels: Channel[] }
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
  /** terminal 为 true 时不管设置，一定用终端 */
  startInDirectory(directory: string, agent: AgentKind, executable: string): Promise<string>;
  discover(agent: AgentKind): Promise<string | null>;
  transcript(id: string): Promise<string>;
  /** 会话里提过的 MR / PR，最近的在前 */
  mergeRequests(id: string): Promise<MergeRequest[]>;
  /** 用 glab 和 gh 联网读，要一两秒 */
  reviews(): Promise<Reviews>;
  /** GitLab 地址留空就是不读；格式不对时抛出原因 */
  setReviewSites(gitlab: string, github: boolean): Promise<void>;
  reviewDetail(url: string, mine: boolean): Promise<ReviewDetail>;
  /** sha 是用户看到的那个提交，之后又有新提交时会失败 */
  mergeReview(url: string, sha: string, method: MergeMethod): Promise<void>;
  /** MR / PR 链接对应提它的会话；第一次要扫一遍全部会话记录 */
  reviewOwners(): Promise<Record<string, string>>;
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
  /** 名称留空就用文件夹名 */
  renameProject(path: string, name: string): Promise<void>;
  archiveProject(path: string, archived: boolean): Promise<void>;
  setProjectInstructions(path: string, text: string): Promise<void>;
  addProjectFiles(path: string, files: string[]): Promise<void>;
  addProjectText(path: string, title: string, text: string): Promise<void>;
  removeProjectFile(path: string, file: string): Promise<void>;
  /** replaces 是要换掉的那条的编号，不传就是新加一条 */
  rememberProject(path: string, text: string, replaces?: number): Promise<void>;
  forgetProject(path: string, id: number): Promise<void>;
  /** path 为 null 是移出项目 */
  moveToProject(id: string, path: string | null): Promise<void>;
  quitConfirmation(stopAgents: boolean): Promise<Confirmation>;
  finishQuit(stopAgents: boolean): void;
  /** 会话还没运行、授权请求已经结束这类情况会抛出原因 */
  chat(id: string, command: ChatCommand): Promise<void>;
  /** 要先 attach */
  chatHistory(id: string): Promise<ChatEntry[]>;
  /** 一个后台 shell 目前输出的末尾一段，还没有输出时是空的 */
  chatShell(id: string, shell: string): Promise<string>;
  /** 一个子 Agent 到目前为止的对话，toolUse 是派它的那次工具调用；还没有记录时是空数组 */
  chatAgent(id: string, toolUse: string): Promise<ChatEntry[]>;
  /** 把打开的 Claude 会话换到图形界面或终端，正在进行的这一轮会被打断 */
  switchView(id: string, chat: boolean): Promise<void>;
  /** 新打开的 Claude 会话用图形界面还是终端 */
  chatView(): Promise<boolean>;
  setChatView(chat: boolean): Promise<void>;
  appearance(): Promise<Appearance>;
  setAppearance(value: Appearance): Promise<void>;
  pickDirectory(title: string): Promise<string | null>;
  /** 选文件和文件夹，可以多选；取消时是空数组 */
  pickPaths(title: string): Promise<string[]>;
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
  channels(): Promise<Channel[]>;
  /** 会话在等的 Slack 回复 */
  slackFollow(id: string): Promise<SlackFollow>;
  /** 不再等这一条；需求的讨论串之后也不会自动加回来 */
  stopSlackFollow(id: string, channel: string, postedTs: string): Promise<void>;
  /** 定目标，后台服务几秒内叫醒它；第一次调用时这个会话成为总管 */
  setOverseer(id: string, goal: string, acceptance: string): Promise<void>;
  pauseOverseer(id: string, paused: boolean): Promise<void>;
  /** 现在用不了总管时报错 */
  checkOverseer(): Promise<void>;
  setOverseerExcluded(id: string, excluded: boolean): Promise<void>;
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
