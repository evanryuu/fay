import { join } from 'node:path';
import { app } from 'electron';
import type { Draft } from '../shared/types';

/** fay_node.node 导出的控制器；方法名是 napi-rs 把 snake_case 转成的 camelCase */
export interface NativeFay {
  settleDaemon(): Promise<void>;
  switchDaemon(): Promise<void>;
  snapshot(): string;
  setPalette(foreground: number, background: number, ansi: number[]): void;
  hideBanner(): void;
  selectConversation(id: string): void;
  setPinned(id: string, pinned: boolean): void;
  movePin(id: string, to: number): void;
  addProject(directory: string): string;
  removeProject(path: string): void;
  renameProject(path: string, name: string): void;
  archiveProject(path: string, archived: boolean): void;
  setProjectInstructions(path: string, text: string): void;
  addProjectFiles(path: string, files: string[]): void;
  addProjectText(path: string, title: string, text: string): void;
  removeProjectFile(path: string, file: string): void;
  rememberProject(path: string, text: string, replaces?: number): void;
  forgetProject(path: string, id: number): void;
  moveToProject(id: string, path: string | null): void;
  discover(agent: string): string | null;
  create(draft: Draft, variant: number | null): Promise<string>;
  checkDraft(draft: Draft): string | null;
  startInDirectory(directory: string, agent: string, executable: string): Promise<string>;
  openConversation(id: string, resume: boolean): void;
  resume(id: string): void;
  setPending(id: string, pending: boolean): void;
  rename(id: string, title: string): void;
  archiveConfirmation(id: string, closure: string): string | null;
  archive(id: string, closure: string): Promise<string>;
  unarchive(id: string): void;
  attach(id: string): Buffer | null;
  write(id: string, data: Buffer): void;
  resize(id: string, cols: number, rows: number): void;
  /** modifiers：1 Shift、2 Option、4 Control */
  wheel(key: string, lines: number, row: number, col: number, modifiers: number): void;
  click(key: string, row: number, col: number): void;
  transcript(id: string): Promise<string>;
  mergeRequests(id: string): Promise<string>;
  reviews(): Promise<string>;
  setReviewSites(gitlab: string, github: boolean): void;
  reviewDetail(url: string, mine: boolean): Promise<string>;
  mergeReview(url: string, sha: string, method: string): Promise<string>;
  reviewOwners(): Promise<string>;
  preview(id: string): Promise<string>;
  search(query: string): Promise<string>;
  importHistory(): Promise<string | null>;
  refreshSearchIndex(): Promise<number | null>;
  quit(stopAgents: boolean): void;
  openShell(id: string): void;
  files(id: string): Promise<string>;
  searchFiles(id: string, query: string): Promise<string>;
  changes(id: string): Promise<string>;
  fileDiff(id: string, base: string, path: string, oldPath: string | null, untracked: boolean): Promise<string>;
  openFile(id: string, relative: string): Promise<string>;
  saveFile(id: string, text: string): Promise<string>;
  voiceAuthorize(): Promise<string>;
  voiceStart(id: number): void;
  voiceFinish(): void;
  voiceCancel(): void;
  externalConfirmation(): string | null;
  toggleExternal(): Promise<string>;
  channels(): string;
  slackFollow(id: string): string;
  stopSlackFollow(id: string, channel: string, postedTs: string): void;
  setOverseer(id: string, goal: string, acceptance: string): void;
  pauseOverseer(id: string, paused: boolean): void;
  checkOverseer(): void;
  setOverseerExcluded(id: string, excluded: boolean): void;
  todos(): string;
  openTodos(): void;
  refreshTodos(): void;
  setTrackerSite(typed: string): string | null;
  setSlackWatch(enable: boolean): void;
  finishSlackTodo(key: string): void;
  startFromTodo(key: string): Promise<string>;
  holdTodo(key: string): void;
  releaseTodo(slack: boolean, all: boolean): void;
  createWorkItem(id: string, title: string, description: string, template: string): Promise<string>;
  linkWorkItem(id: string, url: string): Promise<string>;
  unlinkWorkItem(id: string, key: string): void;
  quitConfirmation(stopAgents: boolean): string;
  /** command 是 ChatCommand 的 JSON */
  chat(id: string, command: string): void;
  chatHistory(id: string): Promise<string>;
  chatShell(id: string, shell: string): Promise<string>;
  chatAgent(id: string, toolUse: string): Promise<string>;
  switchView(id: string, chat: boolean): void;
  chatView(): boolean;
  setChatView(chat: boolean): void;
  appearance(): string;
  setAppearance(key: string): void;
}

interface NativeModule {
  Fay: {
    open(
      dataRoot: string | null,
      fayExe: string,
      onEvent: (json: string) => void,
      onOutput: (id: string, data: Buffer) => void,
    ): NativeFay;
  };
}

/** 打包后在 Resources/native，开发时在 desktop/native（npm run native 生成） */
function nativeDir(): string {
  return app.isPackaged ? join(process.resourcesPath, 'native') : join(app.getAppPath(), 'native');
}

export function loadNative(): NativeModule {
  return require(join(nativeDir(), 'fay_node.node')) as NativeModule;
}

/** 后台服务和 hook 用的 fay 可执行文件；FAY_EXE 可以指向别的构建 */
export function fayExecutable(): string {
  return process.env.FAY_EXE || join(nativeDir(), 'fay');
}
