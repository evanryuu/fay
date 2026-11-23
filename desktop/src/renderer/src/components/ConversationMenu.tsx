import { ContextMenu, DropdownMenu } from 'radix-ui';
import type { Conversation } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import { menuItem, menuSeparator } from './ui';

/** 「⋯」菜单和侧栏右键菜单是同一份，改一处两边都变 */
export function useConversationItems(task: Conversation, busy: boolean) {
  const actions = useActions();
  const canComplete = !task.external;
  const items: ({ label: string; disabled?: boolean; run: () => void } | 'separator')[] = [
    { label: '重命名…', run: () => actions.rename(task) },
    {
      label: task.pending ? '标记已处理' : '加入待处理',
      disabled: task.archived || busy,
      run: () => actions.setPending(task.id, !task.pending),
    },
    'separator',
    { label: '复制工作目录路径', run: () => navigator.clipboard.writeText(task.worktree) },
    { label: '在访达中显示', run: () => fay.revealPath(task.worktree) },
    'separator',
  ];
  if (task.archived) {
    items.push({ label: '取消归档', disabled: busy, run: () => actions.unarchive(task.id) });
  } else {
    if (canComplete)
      items.push({ label: '完成并归档…', disabled: busy, run: () => actions.requestArchive(task, 'completed') });
    items.push({ label: '归档', disabled: busy, run: () => actions.requestArchive(task, 'archived') });
  }
  return items;
}

export function ConversationContextItems({ task, busy }: { task: Conversation; busy: boolean }) {
  const items = useConversationItems(task, busy);
  return (
    <>
      {items.map((item, index) =>
        item === 'separator' ? (
          <ContextMenu.Separator key={index} className={menuSeparator} />
        ) : (
          <ContextMenu.Item key={item.label} className={menuItem} disabled={item.disabled} onSelect={item.run}>
            {item.label}
          </ContextMenu.Item>
        ),
      )}
    </>
  );
}

export function ConversationDropdownItems({ task, busy }: { task: Conversation; busy: boolean }) {
  const items = useConversationItems(task, busy);
  return (
    <>
      {items.map((item, index) =>
        item === 'separator' ? (
          <DropdownMenu.Separator key={index} className={menuSeparator} />
        ) : (
          <DropdownMenu.Item key={item.label} className={menuItem} disabled={item.disabled} onSelect={item.run}>
            {item.label}
          </DropdownMenu.Item>
        ),
      )}
    </>
  );
}
