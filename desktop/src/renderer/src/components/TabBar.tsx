import { useEffect, useRef, useState } from 'react';
import { DropdownMenu } from 'radix-ui';
import { ChevronDown, X } from 'lucide-react';
import type { Snapshot } from '@shared/types';
import { fay } from '../api';
import { useActions } from '../actions';
import { RowIndicator } from './status';
import { Button, cx, menuContent, menuItem } from './ui';

/** 标题栏右段的会话标签；左段和侧栏同宽，给红绿灯留位置 */
export function TabBar({ snapshot, selected, covering }: { snapshot: Snapshot; selected: string | null; covering: boolean }) {
  const actions = useActions();
  const strip = useRef<HTMLDivElement>(null);
  const [overflow, setOverflow] = useState(false);
  const [dragging, setDragging] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ id: string; after: boolean } | null>(null);
  const tabs = snapshot.tabs
    .map((id) => snapshot.tasks.find((task) => task.id === id))
    .filter((task) => task !== undefined);

  // 标签多到放不下时出现下拉菜单，选中的标签滚进可见范围
  useEffect(() => {
    const element = strip.current;
    if (!element) return;
    const measure = () => setOverflow(element.scrollWidth > element.clientWidth + 1);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [tabs.length]);
  useEffect(() => {
    strip.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [selected, covering, tabs.length]);

  // 目标位置按挪走被拖的标签之后算，和后端 move_tab 一致；落回原位时返回 null
  const dropIndex = (): number | null => {
    if (!dragging || !drop) return null;
    const ids = tabs.map((task) => task.id);
    const from = ids.indexOf(dragging);
    let to = ids.indexOf(drop.id) + (drop.after ? 1 : 0);
    if (from < to) to -= 1;
    return from === -1 || to === from ? null : to;
  };
  const endDrag = () => {
    setDragging(null);
    setDrop(null);
  };
  const target = dropIndex() === null ? null : drop;

  return (
    <>
      <div
        ref={strip}
        role="tablist"
        aria-label="会话标签"
        // 放在整条标签栏上：松手落在两个标签的空隙里也按竖线指的位置挪
        onDragOver={(event) => {
          if (dragging) event.preventDefault();
        }}
        onDragLeave={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDrop(null);
        }}
        onDrop={(event) => {
          if (!dragging) return;
          event.preventDefault();
          const to = dropIndex();
          if (to !== null) fay.moveTab(dragging, to);
          endDrag();
        }}
        // 标签放不下时把「不可拖动窗口」标在整条标签栏上：标在每个标签上的话，滚出左边的标签仍然按原位置占着侧栏上方的空白，那里就拖不动窗口
        className={cx('flex min-w-0 flex-1 items-center gap-1 overflow-x-auto py-1.5 [scrollbar-width:none]', overflow && 'no-drag')}
      >
        {tabs.map((task) => {
          const active = !covering && task.id === selected;
          return (
            <div
              key={task.id}
              draggable
              onDragStart={(event) => {
                event.dataTransfer.effectAllowed = 'move';
                event.dataTransfer.setData('application/x-fay-tab', task.id);
                setDragging(task.id);
              }}
              onDragOver={(event) => {
                if (!dragging) return;
                event.preventDefault();
                event.dataTransfer.dropEffect = 'move';
                const rect = event.currentTarget.getBoundingClientRect();
                const after = event.clientX > rect.left + rect.width / 2;
                if (drop?.id !== task.id || drop.after !== after) setDrop({ id: task.id, after });
              }}
              onDragEnd={endDrag}
              className={cx(
                'group flex h-7 max-w-52 min-w-24 shrink-0 items-center gap-1.5 rounded-md pr-1 pl-2 text-[13px]',
                !overflow && 'no-drag',
                active ? 'bg-secondary text-foreground' : 'text-muted-foreground hover:bg-secondary-hover',
                dragging === task.id && 'opacity-50',
                target?.id === task.id && (target.after ? 'shadow-[inset_-2px_0_0_var(--color-ring)]' : 'shadow-[inset_2px_0_0_var(--color-ring)]'),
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
                  'flex size-5 shrink-0 items-center justify-center rounded outline-none hover:bg-secondary-active focus-visible:ring-2 focus-visible:ring-ring',
                  !active && 'opacity-0 group-hover:opacity-100 focus-visible:opacity-100',
                )}
              >
                <X className="size-3.5" />
              </button>
            </div>
          );
        })}
      </div>
      {overflow && (
        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <Button size="sm" aria-label="全部会话标签" className="aspect-square px-0">
              <ChevronDown className="size-4" />
            </Button>
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content align="end" sideOffset={4} className={`${menuContent} max-h-[60vh] overflow-y-auto`}>
              {tabs.map((task) => (
                <DropdownMenu.Item key={task.id} className={menuItem} onSelect={() => actions.openConversation(task.id)}>
                  <span className="w-3 text-center">{!covering && task.id === selected ? '✓' : ''}</span>
                  <span className="max-w-72 truncate">{task.title}</span>
                </DropdownMenu.Item>
              ))}
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
      )}
    </>
  );
}
