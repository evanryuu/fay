import { useEffect, useRef, useState } from 'react';
import { DropdownMenu } from 'radix-ui';
import { Ellipsis, Eye, FolderClosed, Pause, Play } from 'lucide-react';
import type { Channel, Conversation, OverseerConversation, OverseerMoment, Snapshot } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import { archiving } from '../store';
import { shortAgo } from '../time';
import { viewSwitch } from './ConversationMenu';
import { AgentPane, PageHeader } from './ConversationPage';
import { useDialogs } from './dialogs';
import { MenuItems } from './MenuItems';
import { RowIndicator } from './status';
import { Button, Tip, cx, menuContent } from './ui';

const STATE = { active: '推进中', paused: '已暂停', blocked: '需要你处理', done: '目标已完成' } as const;
/** 第一次交代目标的表单，由 App 保存：离开页面再回来还在，启动失败也能看到 */
export interface HireForm {
  goal: string;
  acceptance: string;
  directory: string | null;
  starting: boolean;
}
export const EMPTY_HIRE: HireForm = { goal: '', acceptance: '', directory: null, starting: false };
type SetHire = (change: (form: HireForm) => HireForm) => void;

const BRIEF_KEY = 'fay-overseer-brief';

/** 显示全部过程还是只看要点，存在本机 localStorage 里，重开 Fay 还记得 */
function useBrief(): [boolean, (brief: boolean) => void] {
  const [brief, setBrief] = useState(() => localStorage.getItem(BRIEF_KEY) === 'true');
  return [
    brief,
    (next) => {
      localStorage.setItem(BRIEF_KEY, String(next));
      setBrief(next);
    },
  ];
}

/** 状态和颜色：等授权和需要用户处理都要显眼 */
function summary(task: OverseerConversation): { label: string; tone: string } {
  const { state } = task.overseer;
  if (task.status === 'Waiting') return { label: '等你授权', tone: 'bg-warning' };
  if (state === 'blocked') return { label: STATE.blocked, tone: 'bg-warning' };
  if (state === 'active' && !task.running) return { label: '没有在运行', tone: 'bg-danger' };
  if (state === 'active') return { label: task.status === 'Running' ? '正在检查' : STATE.active, tone: 'bg-info' };
  return { label: STATE[state], tone: state === 'done' ? 'bg-success' : 'bg-muted-foreground' };
}

function Avatar({ large, tone }: { large?: boolean; tone?: string }) {
  return (
    <span className={cx('relative flex shrink-0 items-center justify-center rounded-full bg-primary text-primary-foreground', large ? 'size-14' : 'size-7')}>
      <Eye className={large ? 'size-7' : 'size-4'} />
      {tone && <span className={cx('absolute -right-0.5 -bottom-0.5 size-2.5 rounded-full border-2 border-background', tone)} />}
    </span>
  );
}

/** 侧栏最上面的入口，不打开也能看到它在干什么 */
export function OverseerCard({ task, selected, onClick }: { task: OverseerConversation | null; selected: boolean; onClick(): void }) {
  const status = task && summary(task);
  const detail = task ? task.overseer.note || task.overseer.goal : '交代一个目标，它盯到完成';
  return (
    <button
      type="button"
      onClick={onClick}
      aria-current={selected ? 'page' : undefined}
      aria-label={['总管', status?.label, detail].filter(Boolean).join('，')}
      className={cx(
        'flex w-full items-center gap-2.5 rounded-lg border border-border bg-background px-2.5 py-2 text-left outline-none hover:bg-secondary focus-visible:ring-2 focus-visible:ring-ring',
        selected && 'border-ring',
      )}
    >
      <Avatar tone={status?.tone} />
      <span className="min-w-0 flex-1">
        <span className="flex items-baseline gap-2">
          <span className="font-semibold">总管</span>
          {status && <span className="truncate text-xs text-muted-foreground">{status.label}</span>}
        </span>
        <span className="block truncate text-xs text-muted-foreground">{detail}</span>
      </span>
    </button>
  );
}

const field =
  'w-full resize-none rounded-md border border-input bg-background px-2.5 py-2 text-[13px] outline-none select-text placeholder:text-muted-foreground focus:ring-2 focus:ring-ring';

/** 默认放在大多数项目共同的上一级目录：总管要跨项目看代码 */
function commonParent(snapshot: Snapshot): string {
  const counts = new Map<string, number>();
  for (const { path } of snapshot.projects) {
    const parent = path.slice(0, path.lastIndexOf('/'));
    if (parent) counts.set(parent, (counts.get(parent) ?? 0) + 1);
  }
  return [...counts].sort((a, b) => b[1] - a[1])[0]?.[0] ?? '';
}

function Hire({ snapshot, executable, form, setForm }: { snapshot: Snapshot; executable: string | null; form: HireForm; setForm: SetHire }) {
  const actions = useActions();
  const set = (values: Partial<HireForm>) => setForm((current) => ({ ...current, ...values }));
  const { goal, acceptance, starting } = form;
  const directory = form.directory ?? commonParent(snapshot);
  const ready = goal.trim() && acceptance.trim() && directory && !starting;
  const pick = async () => {
    const picked = await fay.pickDirectory('选择总管的工作目录');
    if (picked) set({ directory: picked });
  };
  const start = async () => {
    set({ starting: true });
    try {
      await fay.checkOverseer();
      const cli = executable || (await fay.discover('Claude'));
      if (!cli) throw new Error('没有找到 Claude Code，总管要用它来运行');
      const id = await fay.startInDirectory(directory, 'Claude', cli);
      fay.rename(id, '总管');
      await fay.setOverseer(id, goal, acceptance);
      setForm(() => EMPTY_HIRE);
    } catch (failure) {
      actions.showError((failure as Error).message);
      set({ starting: false });
    }
  };
  return (
    <div className="flex h-full overflow-y-auto p-8">
      <form
        className="m-auto flex w-full max-w-[520px] flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault();
          if (ready) void start();
        }}
      >
        <div className="flex flex-col items-center gap-3 pb-2 text-center">
          <Avatar large />
          <h1 className="text-xl font-semibold">交给总管</h1>
          <p className="text-[13px] text-muted-foreground">说清楚要什么。它会盯着所有会话，查进展、补指令、派新任务，直到做完或需要你决定。</p>
        </div>
        <label className="flex flex-col gap-1 text-[13px]">
          目标
          <textarea autoFocus rows={4} value={goal} onChange={(event) => set({ goal: event.target.value })} className={field} placeholder="例如：把登录改版的三个会话都推进到能提 MR。允许它 commit、push 的话要在这里写明" />
        </label>
        <label className="flex flex-col gap-1 text-[13px]">
          怎么算完成
          <textarea rows={2} value={acceptance} onChange={(event) => set({ acceptance: event.target.value })} className={field} placeholder="例如：测试全过，三个 MR 都建好" />
        </label>
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <FolderClosed className="size-3.5 shrink-0" />
          <span className="min-w-0 flex-1 truncate" title={directory}>
            {directory ? `工作目录：${directory}` : '还没有选工作目录'}
          </span>
          <Button size="xs" onClick={pick}>
            {directory ? '更换…' : '选择…'}
          </Button>
        </div>
        <Button type="submit" variant="primary" disabled={!ready}>
          {starting ? '正在启动…' : '开始推进'}
        </Button>
      </form>
    </div>
  );
}

/** 旧版本把和用户的对话也记在动态里，那些在对话区已经有了 */
const MOMENT: Partial<Record<OverseerMoment['kind'], { label: string; tone: string }>> = {
  goal: { label: '你定了目标', tone: 'bg-foreground' },
  progressed: { label: '有进展', tone: 'bg-info' },
  waiting: { label: '等会话干活', tone: 'bg-muted-foreground' },
  stuck: { label: '没有进展', tone: 'bg-warning' },
  blocked: { label: '需要你处理', tone: 'bg-warning' },
  done: { label: '目标完成', tone: 'bg-success' },
};

/** 定过的目标和每次报告的结论，新的在前 */
function Timeline({ history, now }: { history: OverseerMoment[]; now: number }) {
  return (
    <ol aria-label="进展" className="flex flex-col gap-3 pt-1">
      {history.toReversed().map((moment, index) => {
        const kind = MOMENT[moment.kind];
        return (
          kind && (
            <li key={history.length - index} className="flex gap-2.5">
              <span className={cx('mt-1.5 size-1.5 shrink-0 rounded-full', kind.tone)} />
              <div className="min-w-0 flex-1">
                <div className="flex items-baseline justify-between gap-2 text-xs text-muted-foreground">
                  <span className="font-medium text-foreground">{kind.label}</span>
                  {shortAgo(moment.at_ms, now)}
                </div>
                <div className="mt-0.5 text-xs leading-relaxed break-words whitespace-pre-wrap text-muted-foreground select-text">{moment.text}</div>
              </div>
            </li>
          )
        );
      })}
    </ol>
  );
}

/** 它派出去的和发过消息的会话，最近有动静的在前 */
function touched(task: Conversation, snapshot: Snapshot, channels: Channel[]) {
  const messages = new Map<string, string>();
  for (const channel of channels) {
    if (channel.a === task.id) messages.set(channel.b, channel.last);
    else if (channel.b === task.id) messages.set(channel.a, channel.last);
  }
  return snapshot.tasks
    .filter((item) => !item.archived && (item.parent === task.id || messages.has(item.id)))
    .map((item) => ({ item, message: messages.get(item.id) }));
}

function Brief({ task, snapshot, channels, now, onEdit }: { task: OverseerConversation; snapshot: Snapshot; channels: Channel[]; now: number; onEdit(): void }) {
  const actions = useActions();
  const { overseer } = task;
  const sessions = touched(task, snapshot, channels);
  const heading = 'text-xs font-medium text-muted-foreground';
  return (
    <aside aria-label="目标和会话" className="flex w-[300px] shrink-0 flex-col gap-5 overflow-y-auto border-l border-border bg-sidebar p-5 text-[13px]">
      <section className="flex flex-col gap-1">
        <div className="flex items-center justify-between">
          <h2 className={heading}>目标</h2>
          <Button size="xs" className="-mr-1.5" onClick={onEdit}>
            {overseer.state === 'done' ? '交代新目标' : '修改'}
          </Button>
        </div>
        <div className="break-words whitespace-pre-wrap select-text">{overseer.goal}</div>
      </section>
      <section className="flex flex-col gap-1">
        <h2 className={heading}>怎么算完成</h2>
        <div className="break-words whitespace-pre-wrap select-text">{overseer.acceptance}</div>
      </section>
      <section className="flex flex-col gap-1">
        <h2 className={heading}>它在推进的会话</h2>
        {sessions.length === 0 && <div className="text-xs text-muted-foreground">它派出或发过消息的会话会列在这里。不想让它碰的会话，在会话菜单里点「总管别管」。</div>}
        {sessions.map(({ item, message }) => (
          <button
            key={item.id}
            type="button"
            onClick={() => actions.openConversation(item.id)}
            className="-mx-2 flex flex-col gap-0.5 rounded-md px-2 py-1.5 text-left outline-none hover:bg-secondary-hover focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="flex w-full items-center gap-2">
              <span className="min-w-0 flex-1 truncate">{item.title}</span>
              <RowIndicator status={item.status} unread={item.unread} pending={item.pending} />
              <span className="shrink-0 text-xs text-muted-foreground">{shortAgo(item.lastActivityMs, now)}</span>
            </span>
            {message && <span className="w-full truncate text-xs text-muted-foreground">{message}</span>}
          </button>
        ))}
      </section>
      <section className="flex flex-col gap-1">
        <h2 className={heading}>进展</h2>
        <Timeline history={overseer.history} now={now} />
      </section>
    </aside>
  );
}

export function OverseerPage(props: { snapshot: Snapshot; channels: Channel[]; now: number; executable: string | null; hire: HireForm; setHire: SetHire }) {
  const { snapshot, channels, now } = props;
  const actions = useActions();
  const dialogs = useDialogs();
  const [visit] = useState(() => Math.random().toString(36));
  const [brief, setBrief] = useBrief();
  const task = snapshot.overseer;
  const id = task?.id;
  // 打开页面就标记已读；还在推进却停着的话恢复，暂停或做完的不替用户启动
  const resumes = useRef(false);
  resumes.current = task?.overseer.state === 'active';
  useEffect(() => {
    if (id) fay.openConversation(id, resumes.current);
  }, [id]);
  if (!task) return <Hire snapshot={snapshot} executable={props.executable} form={props.hire} setForm={props.setHire} />;
  const { overseer } = task;
  const status = summary(task);
  const active = overseer.state === 'active';
  const busy = archiving(snapshot);
  const run = (change: Promise<void>) => change.catch((failure: Error) => actions.showError(failure.message));
  const resume = () => {
    if (!task.running) fay.resume(task.id);
  };
  const edit = async () => {
    const fresh = overseer.state === 'done';
    const values = await dialogs.form({
      title: fresh ? '交代新目标' : '修改目标',
      fields: [
        { name: 'goal', label: '目标', value: fresh ? '' : overseer.goal, rows: 4, required: true },
        { name: 'acceptance', label: '怎么算完成', value: fresh ? '' : overseer.acceptance, rows: 3, required: true },
      ],
      help: '允许它 commit、push 或发消息的话，要在目标里写明。',
      confirm: '开始推进',
    });
    if (!values) return;
    await run(fay.setOverseer(task.id, values.goal, values.acceptance));
    resume();
  };
  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader
        heading={
          <div className="flex min-w-0 items-center gap-2.5">
            <Avatar tone={status.tone} />
            <h1 className="text-[13px] font-semibold">总管</h1>
            <span className="truncate text-xs text-muted-foreground">
              {status.label} · 检查过 {overseer.wakes} 次
            </span>
          </div>
        }
      >
        <div className="flex shrink-0 items-center gap-0.5">
          {task.attached && task.chat && (
            <div role="group" aria-label="显示方式" className="mr-2 flex items-center gap-0.5">
              <Tip text="它说的每句话、做的每一步">
                <Button size="sm" selected={!brief} aria-pressed={!brief} onClick={() => setBrief(false)}>
                  对话
                </Button>
              </Tip>
              <Tip text="只看你说的话、每轮的答复和它正在做的事">
                <Button size="sm" selected={brief} aria-pressed={brief} onClick={() => setBrief(true)}>
                  动态
                </Button>
              </Tip>
            </div>
          )}
          {active ? (
            <Button size="sm" onClick={() => run(fay.pauseOverseer(task.id, true))}>
              <Pause className="size-3.5" />
              暂停
            </Button>
          ) : (
            overseer.state !== 'done' && (
              <Button size="sm" onClick={() => run(fay.pauseOverseer(task.id, false)).then(resume)}>
                <Play className="size-3.5" />
                继续推进
              </Button>
            )
          )}
          <DropdownMenu.Root>
            <DropdownMenu.Trigger asChild>
              <Button size="sm" aria-label="总管操作" className="aspect-square px-0">
                <Ellipsis className="size-4" />
              </Button>
            </DropdownMenu.Trigger>
            <DropdownMenu.Portal>
              <DropdownMenu.Content align="end" sideOffset={4} className={menuContent}>
                <MenuItems
                  menu={DropdownMenu}
                  items={[
                    ...viewSwitch(task, busy, actions.showError),
                    { label: '归档并换一个新总管…', disabled: busy, run: () => actions.requestArchive(task, 'archived') },
                  ]}
                />
              </DropdownMenu.Content>
            </DropdownMenu.Portal>
          </DropdownMenu.Root>
        </div>
      </PageHeader>
      <div className="flex min-h-0 flex-1">
        <div className="flex min-w-0 flex-1 flex-col">
          {task.archiving ? (
            <div className="flex flex-1 items-center justify-center text-[13px] text-muted-foreground">正在归档…</div>
          ) : (
            <AgentPane task={task} focusToken={`${visit}:${task.run}`} brief={brief} greeting={active && overseer.wakes === 0 ? '总管马上开始…' : '跟总管说点什么'} />
          )}
        </div>
        <Brief task={task} snapshot={snapshot} channels={channels} now={now} onEdit={edit} />
      </div>
    </div>
  );
}
