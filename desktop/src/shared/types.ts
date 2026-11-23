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
  running: boolean;
  /** 接着一个终端，进程退出后也保留最后的画面 */
  attached: boolean;
  /** 第几轮终端；重新启动 CLI 后变化，界面要换一个新的 xterm */
  run: number | null;
  /** 工作目录终端开着 */
  shell: boolean;
  /** 第几次打开工作目录终端 */
  shellRun: number;
  archiving: boolean;
}

export interface Snapshot {
  tasks: Conversation[];
  /** 打开的会话标签，按打开顺序 */
  tabs: string[];
  banner: string | null;
  switchEffects: string[];
  history: string | null;
  importing: boolean;
  /** 正在重新读取对话正文，用于搜索 */
  indexing: boolean;
  creating: boolean;
  daemonError: string | null;
  agents: { kind: AgentKind; label: string }[];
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

export interface FileSearch {
  names: string[];
  lines: { path: string; line: number; text: string }[];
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
  | { kind: 'links' }
  | { kind: 'slackTodos' };

/** 主进程转给界面的命令：菜单、快捷键和系统通知点击 */
export type Command =
  | { kind: 'open'; id: string }
  | { kind: 'new' }
  | { kind: 'search' }
  | { kind: 'closeTab' }
  | { kind: 'reopenTab' }
  | { kind: 'nextTab' }
  | { kind: 'previousTab' }
  | { kind: 'save' }
  | { kind: 'searchFiles' }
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
  setPalette(foreground: number, background: number, ansi: number[]): void;
  openConversation(id: string, resume: boolean): void;
  resume(id: string): void;
  setPending(id: string, pending: boolean): void;
  rename(id: string, title: string): void;
  archiveConfirmation(id: string, closure: Closure): Promise<Confirmation | null>;
  archive(id: string, closure: Closure): Promise<string>;
  unarchive(id: string): Promise<void>;
  create(draft: Draft): Promise<string>;
  /** 表单不完整时返回哪一栏、怎么说；field 为 executable 时要展开高级设置 */
  checkDraft(draft: Draft): Promise<{ field: 'repository' | 'prompt' | 'executable'; message: string } | null>;
  startInDirectory(directory: string, agent: AgentKind, executable: string): Promise<string>;
  discover(agent: AgentKind): Promise<string | null>;
  transcript(id: string): Promise<string>;
  preview(id: string): Promise<string>;
  search(query: string): Promise<SearchHit[]>;
  importHistory(): Promise<string | null>;
  /** 返回读不了的会话个数；已经在更新时返回 null */
  refreshSearchIndex(): Promise<number | null>;
  switchDaemon(): Promise<void>;
  hideBanner(): void;
  openTab(id: string): void;
  closeTab(id: string): Promise<string | null>;
  adjacentTab(backwards: boolean): Promise<string | null>;
  reopenClosedTab(): Promise<string | null>;
  repositoryFor(directory: string): Promise<string>;
  quitConfirmation(stopAgents: boolean): Promise<Confirmation>;
  finishQuit(stopAgents: boolean): void;
  appearance(): Promise<Appearance>;
  setAppearance(value: Appearance): Promise<void>;
  pickDirectory(title: string): Promise<string | null>;
  revealPath(path: string): void;
  openShell(id: string): Promise<void>;
  files(id: string): Promise<string[]>;
  searchFiles(id: string, query: string): Promise<FileSearch>;
  /** 返回文件内容；保存时控制器用打开时的内容确认磁盘上的文件没被改过 */
  openFile(id: string, relative: string): Promise<string>;
  saveFile(id: string, text: string): Promise<string>;
}
