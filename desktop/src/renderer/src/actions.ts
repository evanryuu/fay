import { createContext, useContext } from 'react';
import type { Closure, Conversation } from '@shared/types';

/** 界面各处共用的操作，由 App 实现 */
export interface Actions {
  select(id: string): void;
  openConversation(id: string): void;
  closeTab(id: string): void;
  newConversation(project?: string | null): void;
  startInDirectory(directory: string): void;
  openSearch(): void;
  openInbox(): void;
  requestArchive(task: Conversation, closure: Closure): void;
  unarchive(id: string): void;
  rename(task: Conversation): void;
  setPending(id: string, pending: boolean): void;
  resume(id: string): void;
  resumeExternal(id: string): void;
  showError(message: string): void;
}

export const ActionsContext = createContext<Actions | null>(null);

export function useActions(): Actions {
  const actions = useContext(ActionsContext);
  if (!actions) throw new Error('useActions 要在 ActionsContext 里面用');
  return actions;
}
