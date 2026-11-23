import { X } from 'lucide-react';
import type { Snapshot } from '@shared/types';
import { useActions } from '../actions';
import { RowIndicator } from './status';
import { cx } from './ui';

/** 标题栏右段的会话标签；左段和侧栏同宽，给红绿灯留位置 */
export function TabBar({ snapshot, selected, covering }: { snapshot: Snapshot; selected: string | null; covering: boolean }) {
  const actions = useActions();
  const tabs = snapshot.tabs
    .map((id) => snapshot.tasks.find((task) => task.id === id))
    .filter((task) => task !== undefined);
  return (
    <div role="tablist" aria-label="会话标签" className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto py-1.5 [scrollbar-width:none]">
      {tabs.map((task) => {
        const active = !covering && task.id === selected;
        return (
          <div
            key={task.id}
            className={cx(
              'no-drag group flex h-7 max-w-52 min-w-24 shrink-0 items-center gap-1.5 rounded-md pr-1 pl-2 text-[13px]',
              active ? 'bg-secondary text-foreground' : 'text-muted-foreground hover:bg-secondary-hover',
            )}
          >
            <button
              type="button"
              role="tab"
              aria-selected={active}
              aria-label={`会话标签：${task.title}，${task.checkout}，${task.statusLabel}${task.unread ? '，未读' : ''}`}
              onClick={() => actions.openConversation(task.id)}
              className="flex min-w-0 flex-1 items-center gap-1.5 rounded text-left outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <RowIndicator status={task.status} unread={task.unread} pending={task.pending} />
              <span className="truncate">{task.title}</span>
            </button>
            <button
              type="button"
              aria-label={`关闭会话标签：${task.title}，后台任务继续运行`}
              title="关闭标签 · ⌘W，后台任务继续运行"
              onClick={() => actions.closeTab(task.id)}
              className={cx(
                'flex size-5 shrink-0 items-center justify-center rounded hover:bg-secondary-active outline-none focus-visible:ring-2 focus-visible:ring-ring',
                !active && 'opacity-0 group-hover:opacity-100 focus-visible:opacity-100',
              )}
            >
              <X className="size-3.5" />
            </button>
          </div>
        );
      })}
    </div>
  );
}
