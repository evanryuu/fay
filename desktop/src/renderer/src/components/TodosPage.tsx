import { useState, type ReactNode } from 'react';
import { Bell, Check, ChevronDown, ChevronRight, CircleCheck, RefreshCw } from 'lucide-react';
import type { SlackItem, Todos, WorkItem } from '@shared/types';
import { ago, localTime } from '../time';
import { ListHeading } from './ListPage';
import { Button, Tip } from './ui';

interface Props {
  todos: Todos;
  creating: boolean;
  now: number;
  onStart(key: string): void;
  onSite(): void;
  onSlackWatch(enable: boolean): void;
  onFinishSlack(key: string): void;
  onFinishSlackAll(keys: string[], group: string): void;
}

/** 超过这么久没有新消息的 Slack 待办收进「较早」 */
const STALE_MS = 3 * 24 * 60 * 60 * 1000;

/** 真人最近发来的才计数和直接显示；应用通知和较早的折叠起来 */
function recent(todo: SlackItem, now: number): boolean {
  return todo.source !== 'app' && now - todo.latestMs < STALE_MS;
}

/** Meegle 还没读取过时不计它的条数，免得把 0 当成真的没有 */
export function todoCount(todos: Todos | null, now: number): number {
  if (!todos) return 0;
  return (todos.fetchedMs === null ? 0 : todos.items.length) + todos.slack.filter((todo) => recent(todo, now)).length;
}

/** 还有来源在读取或读取失败时，不能说「没有需要处理的事项」 */
function summary(todos: Todos, now: number): string {
  const count = todoCount(todos, now);
  const watch = todos.slackWatch;
  if (count > 0) return `${count} 条需要处理`;
  if (todos.refreshing || (watch.enabled && watch.syncedMs === null && watch.error === null)) return '正在读取…';
  if (todos.error || (watch.enabled && watch.error)) return '有来源暂时读不到，见下方说明';
  return todos.slack.length > 0 ? '最近没有需要处理的事项' : '没有需要处理的事项';
}

function SectionHeader({ title, status, children }: { title: string; status: string; children?: ReactNode }) {
  return (
    <div className="flex items-center gap-3 px-3">
      <h2 className="text-[15px] font-semibold">{title}</h2>
      <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">{status}</span>
      {children}
    </div>
  );
}

const GroupTitle = ({ label, count }: { label: string; count: number }) => (
  <div className="px-3 pt-1 text-xs font-medium text-muted-foreground">
    {label} · {count}
  </div>
);

const ErrorNote = ({ children }: { children: ReactNode }) => (
  <div role="alert" className="rounded-md bg-muted px-3 py-2 text-[13px] whitespace-pre-line text-danger select-text">
    {children}
  </div>
);

const external = 'shrink-0 text-xs text-info underline-offset-2 hover:underline';

function TodoRow({ item, props }: { item: WorkItem; props: Props }) {
  const { todos, creating } = props;
  const linked = todos.linkCounts[item.key] ?? 0;
  const meta = [item.kind, item.stage, item.due && `截止 ${item.due}`, linked > 0 && `已关联 ${linked} 个会话`]
    .filter(Boolean)
    .join(' · ');
  const tracker = todos.trackerLabels[item.key.split(':')[0] ?? ''] ?? 'Meegle';
  return (
    <div className="flex w-full min-w-0 items-center gap-3 rounded-lg px-3 py-3 hover:bg-accent/60">
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="line-clamp-2 font-semibold">{item.title}</div>
        {meta && <div className="truncate text-xs text-muted-foreground">{meta}</div>}
      </div>
      {item.url && (
        <a href={item.url} target="_blank" rel="noreferrer" className={external}>
          在 {tracker} 中打开
        </a>
      )}
      <Tip text="读取需求详情，在新会话中开始处理">
        <Button size="sm" variant="outline" disabled={todos.starting !== null || creating} onClick={() => props.onStart(item.key)}>
          {todos.starting === item.key ? '正在读取…' : '开始会话'}
        </Button>
      </Tip>
    </div>
  );
}

function MeegleSection({ props }: { props: Props }) {
  const { todos } = props;
  const groups = new Map<string, WorkItem[]>();
  for (const item of todos.items) {
    const space = item.space_name ?? '未命名空间';
    groups.set(space, [...(groups.get(space) ?? []), item]);
  }
  const status = todos.refreshing ? '正在刷新…' : todos.fetchedMs !== null ? `上次刷新 ${localTime(todos.fetchedMs)}` : '还没有读取过';
  let empty: [string, string];
  if (!todos.ready) empty = ['Meegle 还不能用', todos.setup];
  else if (todos.refreshing) empty = ['正在读取待办…', '第一次读取需要几秒。'];
  else if (todos.error) empty = ['暂时读不到待办', '看上面的错误信息，处理后点「刷新」。'];
  else empty = ['没有 Meegle 待办', '分配给你、还没完成的工作项会显示在这里。'];
  return (
    <section className="flex flex-col gap-3" aria-label="Meegle 待办">
      <SectionHeader title="Meegle" status={status}>
        <Button size="sm" onClick={props.onSite}>
          Meegle 地址…
        </Button>
        {todos.ready && (
          <Button size="sm" disabled={todos.refreshing} onClick={() => window.fay.refreshTodos()}>
            <RefreshCw className={`size-3.5 ${todos.refreshing ? 'animate-spin motion-reduce:animate-none' : ''}`} />
            刷新
          </Button>
        )}
      </SectionHeader>
      {todos.error && <ErrorNote>{todos.error}</ErrorNote>}
      {[...groups].map(([space, items]) => (
        <div key={space} className="flex flex-col gap-2">
          <GroupTitle label={space} count={items.length} />
          {items.map((item) => (
            <TodoRow key={item.key} item={item} props={props} />
          ))}
        </div>
      ))}
      {todos.items.length === 0 && (
        <div className="flex flex-col gap-1 rounded-lg bg-muted p-4">
          <div className="text-[13px] font-semibold">{empty[0]}</div>
          <div className="text-[13px] text-muted-foreground">{empty[1]}</div>
        </div>
      )}
    </section>
  );
}

function SlackRow({ todo, props }: { todo: SlackItem; props: Props }) {
  const { todos, creating, now } = props;
  const key = `slack:${todo.key}`;
  const meta = [todo.place, ago(todo.latestMs, now), todo.unhandled > 1 && `${todo.unhandled} 条新消息`].filter(Boolean).join(' · ');
  const preview = (todo.text ?? '')
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)
    .join(' ');
  const busy = todos.starting !== null || creating;
  return (
    <div className="flex w-full min-w-0 items-center gap-3 rounded-lg px-3 py-3 hover:bg-accent/60">
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex min-w-0 items-center gap-2">
          <span className="max-w-56 shrink-0 truncate text-[13px] font-semibold">{todo.author}</span>
          <span className="min-w-0 truncate text-xs text-muted-foreground">{meta}</span>
        </div>
        <div className="line-clamp-2 text-[13px]">{preview}</div>
      </div>
      <div className="flex shrink-0 items-center gap-2">
        {todo.permalink && (
          <a href={todo.permalink} target="_blank" rel="noreferrer" className={external}>
            在 Slack 中打开
          </a>
        )}
        <Tip text="移出待办；这里有新消息时会自动回来">
          <Button size="sm" disabled={busy} onClick={() => props.onFinishSlack(todo.key)}>
            <Check className="size-4" />
            完成
          </Button>
        </Tip>
        <Tip text={todo.thread ? '读取整个讨论串，填进新会话的任务描述' : '把这几条私信填进新会话的任务描述'}>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => props.onStart(key)}>
            {todos.starting === key ? '正在读取…' : '开始会话'}
          </Button>
        </Tip>
      </div>
    </div>
  );
}

function SlackGroup({ label, items, folded, props }: { label: string; items: SlackItem[]; folded: boolean; props: Props }) {
  const [open, setOpen] = useState(!folded);
  const busy = props.todos.starting !== null || props.creating;
  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center gap-3">
        {folded ? (
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setOpen((value) => !value)}
            className="flex h-6 items-center gap-1 rounded-md px-3 text-xs font-medium text-muted-foreground outline-none hover:bg-secondary-hover focus-visible:ring-2 focus-visible:ring-ring"
          >
            {label} · {items.length}
            {open ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
          </button>
        ) : (
          <GroupTitle label={label} count={items.length} />
        )}
        <span className="flex-1" />
        <Tip text="这些讨论里之后有新消息时会自动回来">
          <Button size="xs" disabled={busy} onClick={() => props.onFinishSlackAll(items.map((todo) => todo.key), label)}>
            全部完成
          </Button>
        </Tip>
      </div>
      {open && items.map((todo) => <SlackRow key={todo.key} todo={todo} props={props} />)}
    </div>
  );
}

function SlackSection({ props }: { props: Props }) {
  const { todos, now } = props;
  const watch = todos.slackWatch;
  let status: string;
  if (!watch.enabled) status = '已暂停，打开开关后继续收取';
  else if (watch.live) status = '实时接收中';
  else if (watch.syncedMs === null && watch.error === null) status = watch.liveError ? '每 2 分钟检查一次 · 正在第一次检查…' : '正在连接…';
  else if (watch.syncedMs === null) status = '每 2 分钟检查一次 · 还没有成功读取过';
  else status = `每 2 分钟检查一次 · 上次成功 ${ago(watch.syncedMs, now)}`;
  // 只有从没开过时才介绍；暂停后清空了也保留开关，不把人带回介绍页
  const introducing = !watch.enabled && todos.slack.length === 0 && !watch.floor && watch.syncedMs === null;
  const fresh = todos.slack.filter((todo) => recent(todo, now));
  const groups: [string, SlackItem[], boolean][] = [
    ['@我', fresh.filter((todo) => todo.source === 'mention'), false],
    ['私信', fresh.filter((todo) => todo.source === 'direct'), false],
    ['较早', todos.slack.filter((todo) => todo.source !== 'app' && !recent(todo, now)), true],
    ['应用通知', todos.slack.filter((todo) => todo.source === 'app'), true],
  ];
  return (
    <section className="flex flex-col gap-3" aria-label="Slack 待办">
      <SectionHeader title="Slack" status={introducing ? '' : status}>
        {!introducing && (
          <label className="flex items-center gap-2 text-[13px]">
            <input
              type="checkbox"
              role="switch"
              aria-checked={watch.enabled}
              checked={watch.enabled}
              onChange={(event) => props.onSlackWatch(event.target.checked)}
              className="size-4 accent-primary"
            />
            收取新消息
          </label>
        )}
      </SectionHeader>
      {introducing && (
        <div className="flex flex-col gap-3 rounded-lg bg-muted p-4">
          <div className="text-[13px] font-semibold">把 Slack 里等你处理的消息收进待办</div>
          <div className="flex flex-col gap-1 text-[13px] text-muted-foreground">
            <span>@你 的消息、私信和应用通知会出现在这里，按来源分组。</span>
            <span>新消息会实时出现，关掉窗口也会继续接收。</span>
            <span>你在 Slack 里回复过、点过表情，或者在这里点「完成」，它就会移走。</span>
            <span>应用通知和 3 天没有新消息的会折叠起来，不计入待办数。</span>
          </div>
          {!todos.slackCli && <div className="text-[13px]">需要先安装 slackctl，并运行 slackctl auth import-desktop 登录 Slack。</div>}
          <div>
            <Button variant="outline" disabled={!todos.slackCli} onClick={() => props.onSlackWatch(true)}>
              <Bell className="size-4" />
              开始收取
            </Button>
          </div>
        </div>
      )}
      {watch.enabled && !watch.live && watch.liveError && (
        <div className="text-[13px] text-muted-foreground">没有用上实时接收：{watch.liveError}。现在每 2 分钟检查一次。</div>
      )}
      {watch.enabled && watch.error && <ErrorNote>这次没能读取 Slack：{watch.error}。稍后会自动重试。</ErrorNote>}
      {watch.enabled && fresh.length === 0 && watch.syncedMs !== null && (
        <div className="flex items-center gap-2 text-[13px] text-muted-foreground">
          <CircleCheck className="size-4" />
          {todos.slack.length === 0 ? '没有等你处理的 Slack 消息' : '最近没有等你处理的 Slack 消息'}
        </div>
      )}
      {groups.map(
        ([label, items, folded]) =>
          items.length > 0 && <SlackGroup key={label} label={label} items={items} folded={folded} props={props} />,
      )}
    </section>
  );
}

export function TodosPage(props: Props) {
  return (
    <div className="flex h-full min-h-0 flex-col">
      <ListHeading title="待办" description={summary(props.todos, props.now)} />
      {props.todos.startError && (
        <div className="px-7 pb-4">
          <ErrorNote>{props.todos.startError}</ErrorNote>
        </div>
      )}
      <div className="flex min-h-0 flex-1 flex-col gap-8 overflow-y-auto px-4 pb-8">
        <SlackSection props={props} />
        <MeegleSection props={props} />
      </div>
    </div>
  );
}
