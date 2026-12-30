import type { Conversation, Snapshot } from '@shared/types';
import { useActions, useTodosState } from '../actions';
import { fay } from '../api';
import { movePin, pinnedTasks } from '../pins';
import type { MenuEntry } from './MenuItems';

/** 切换到终端或图形界面的菜单项；没打开的会话跟着「会话界面」设置走，不提供 */
export function viewSwitch(task: Conversation, busy: boolean, showError: (message: string) => void): MenuEntry[] {
  if (task.agent !== 'Claude' || !task.running || task.archived) return [];
  return [
    {
      label: task.chat ? '切换到终端' : '切换到图形界面',
      // 切换要重启 CLI，正在干活时切会丢掉这一轮
      disabled: busy || task.status === 'Running' || task.status === 'Waiting',
      run: () => fay.switchView(task.id, !task.chat).catch((failure: Error) => showError(failure.message)),
    },
    'separator',
  ];
}

/** 「⋯」菜单和侧栏右键菜单是同一份，改一处两边都变 */
export function useConversationItems(task: Conversation, busy: boolean, snapshot: Snapshot): MenuEntry[] {
  const actions = useActions();
  const todos = useTodosState();
  const canComplete = !task.external;
  // 归档页和外部会话页不显示关联栏，关联了也看不到，所以不提供
  const linkable = !task.archived && canComplete;
  const pinned = snapshot.pins.includes(task.id);
  const shown = pinnedTasks(snapshot);
  const at = shown.findIndex((item) => item.id === task.id);
  const move = (path: string | null) => fay.moveToProject(task.id, path).catch((failure: Error) => actions.showError(failure.message));
  const targets: MenuEntry[] = snapshot.projects
    .filter((project) => !project.archived && project.path !== task.project)
    .sort((a, b) => a.name.localeCompare(b.name, 'zh-CN'))
    .map((project) => ({ label: project.name, run: () => move(project.path) }));
  if (task.project) targets.push('separator', { label: '移出项目', run: () => move(null) });
  const items: MenuEntry[] = [
    // 归档的会话不在「置顶」分区里显示，所以不提供置顶；已经置顶的仍可取消
    { label: pinned ? '取消置顶' : '置顶', disabled: !pinned && task.archived, run: () => fay.setPinned(task.id, !pinned) },
  ];
  if (at !== -1)
    items.push(
      { label: '上移', disabled: at === 0, run: () => movePin(snapshot, task.id, at - 1) },
      { label: '下移', disabled: at === shown.length - 1, run: () => movePin(snapshot, task.id, at + 1) },
    );
  items.push(
    'separator',
    { label: '重命名…', run: () => actions.rename(task) },
    {
      label: task.pending ? '标记已处理' : '加入待处理',
      disabled: task.archived || busy,
      run: () => actions.setPending(task.id, !task.pending),
    },
    'separator',
    ...viewSwitch(task, busy, actions.showError),
    { label: '移到项目', disabled: targets.length === 0, items: targets },
    {
      label: task.overseerExcluded ? '允许总管推进' : '总管别管',
      disabled: !linkable,
      run: () => fay.setOverseerExcluded(task.id, !task.overseerExcluded).catch((failure: Error) => actions.showError(failure.message)),
    },
    'separator',
    {
      label: '在 Meegle 建需求单…',
      disabled: !linkable || Boolean(todos?.creatingItem),
      run: () => actions.requestCreateWorkItem(task.id),
    },
    { label: '关联 Meegle 工作项…', disabled: !linkable, run: () => actions.requestLinkWorkItem(task.id) },
    'separator',
    { label: '复制工作目录路径', run: () => navigator.clipboard.writeText(task.worktree) },
    { label: '在访达中显示', disabled: !task.worktreeExists, run: () => fay.revealPath(task.worktree) },
    'separator',
  );
  if (task.archived) {
    items.push({ label: '取消归档', disabled: busy, run: () => actions.unarchive(task.id) });
  } else {
    if (canComplete)
      items.push({ label: '完成并归档…', disabled: busy, run: () => actions.requestArchive(task, 'completed') });
    items.push({ label: '归档', disabled: busy, run: () => actions.requestArchive(task, 'archived') });
  }
  return items;
}
