import { useEffect, useMemo, useState } from 'react';
import { Check, Inbox as InboxIcon } from 'lucide-react';
import type { Conversation, Snapshot } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import { localTime, shortAgo, waitingTime } from '../time';
import { EmptyState, ListHeading } from './ListPage';
import { RowIndicator } from './status';
import { Button, Tip } from './ui';

const baseName = (path: string) => path.split('/').filter(Boolean).pop() ?? path;

/** 每个会话的最新回复；同一轮有新动静时重新读 */
function usePreviews(tasks: Conversation[]) {
  const [previews, setPreviews] = useState<Record<string, string>>({});
  const keys = tasks.map((task) => `${task.id}:${task.run}:${task.lastActivityMs}:${task.status}`).join('|');
  useEffect(() => {
    let live = true;
    for (const task of tasks) {
      fay
        .preview(task.id)
        .then((text) => live && text && setPreviews((current) => ({ ...current, [task.id]: text })))
        .catch(() => {});
    }
    return () => {
      live = false;
    };
    // tasks 每次状态更新都是新数组，只在 keys 变化时重新读
  }, [keys]);
  return previews;
}

export function Inbox({ snapshot, now }: { snapshot: Snapshot; now: number }) {
  const actions = useActions();
  const pending = useMemo(
    () =>
      snapshot.tasks
        .filter((task) => task.pending)
        .sort((a, b) => Number(b.unread) - Number(a.unread) || b.lastActivityMs - a.lastActivityMs),
    [snapshot.tasks],
  );
  const previews = usePreviews(pending.filter((task) => !task.archiving));
  const unread = pending.filter((task) => task.unread).length;
  return (
    <div className="flex h-full min-h-0 flex-col">
      <ListHeading title="待处理" description={`${pending.length} 个会话等你查看，其中 ${unread} 个未读`} />
      <div className="flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto px-4 pb-6">
        {pending.length === 0 && (
          <EmptyState icon={<InboxIcon />} title="没有待处理的会话" description="Agent 跑完一轮或需要你授权时，会话会出现在这里。" />
        )}
        {pending.map((task) => {
          const waiting = waitingTime(task.attentionSinceMs, now);
          const reply = previews[task.id] || task.preview || '暂无回复';
          // 等授权时最要紧的是它想做什么，放在最新回复前面；批准后命令还在跑时状态仍是等待，所以不写「等你确认」
          const asking = task.request;
          const project = task.repository ? baseName(task.repository) : '无项目';
          const details = `${task.title}\n会话目录：${task.worktree}\nWorktree：${task.checkout}\n最后更新：${localTime(task.lastActivityMs)}\n${waiting}`;
          return (
            <div key={task.id} className="flex w-full max-w-[960px] items-center gap-2">
              <Tip text={details}>
                <button
                  type="button"
                  aria-label={`打开待处理会话：${task.title}，${task.statusLabel}${asking ? `，${asking}` : ''}，${waiting}${task.unread ? '，未读' : ''}`}
                  onClick={() => actions.openConversation(task.id)}
                  className="flex min-w-0 flex-1 flex-col gap-1 rounded-md px-3 py-2.5 text-left outline-none hover:bg-secondary-hover focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <span className="flex w-full min-w-0 items-center gap-2">
                    <span className="flex w-3 shrink-0 justify-center">
                      <RowIndicator status={task.status} unread={task.unread} pending={false} />
                    </span>
                    <span className={`min-w-0 truncate ${task.unread ? 'font-semibold' : ''}`}>{task.title}</span>
                    <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">{project}</span>
                    <span className="shrink-0 text-xs text-muted-foreground">
                      {task.statusLabel} · {shortAgo(task.lastActivityMs, now)}
                    </span>
                  </span>
                  {asking && <span className="w-full truncate pl-5 text-[13px]">{asking}</span>}
                  <span className="line-clamp-2 w-full pl-5 text-[13px] text-muted-foreground">{reply}</span>
                </button>
              </Tip>
              <Button size="sm" aria-label={`把「${task.title}」标记为已处理`} onClick={() => actions.setPending(task.id, false)}>
                <Check className="size-4" />
                已处理
              </Button>
            </div>
          );
        })}
      </div>
    </div>
  );
}
