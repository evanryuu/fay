import { createContext, useContext } from 'react';
import type { Closure, Conversation, Todos } from '@shared/types';

/** 界面各处共用的操作，由 App 实现 */
export interface Actions {
  select(id: string): void;
  openConversation(id: string): void;
  newConversation(project?: string | null): void;
  startInDirectory(directory: string | null, requirementKey?: string): void;
  /** 选一个文件夹加进侧栏，不要求是 Git 仓库 */
  addProject(): void;
  openSearch(): void;
  openInbox(): void;
  requestArchive(task: Conversation, closure: Closure): void;
  unarchive(id: string): void;
  rename(task: Conversation): void;
  /** 填目标和验收标准，把会话设成总管；已经是总管时修改目标 */
  oversee(task: Conversation): void;
  setPending(id: string, pending: boolean): void;
  resume(id: string): void;
  resumeExternal(id: string): void;
  showError(message: string): void;
  /** `line` 从 1 开始；目标就是当前打开的文件时只移动光标，不重新读盘 */
  openFile(id: string, relative: string, line?: number): void;
  saveFile(id: string): void;
  discardFile(id: string): void;
  toggleCode(id: string): void;
  toggleReview(id: string): void;
  toggleTerminal(id: string): void;
  /** 收起工作目录终端；进程退出后也只是收起，不会重新打开一个 */
  hideTerminal(id: string): void;
  requestCreateWorkItem(id: string): void;
  externalSettings(): void;
  requestLinkWorkItem(id: string): void;
  unlinkWorkItem(id: string, key: string): void;
}

export const TodosContext = createContext<Todos | null>(null);

export function useTodosState(): Todos | null {
  return useContext(TodosContext);
}

export const ActionsContext = createContext<Actions | null>(null);

export function useActions(): Actions {
  const actions = useContext(ActionsContext);
  if (!actions) throw new Error('useActions 要在 ActionsContext 里面用');
  return actions;
}
