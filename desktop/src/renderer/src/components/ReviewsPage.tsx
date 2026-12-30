import { useEffect, useState, type ReactNode } from 'react';
import { ArrowUpRight, ChevronDown, ChevronRight, CircleCheck, CircleX, Clock, GitPullRequest, MessageSquare, MessagesSquare, RefreshCw, Settings2 } from 'lucide-react';
import { toast } from 'sonner';
import type { CheckState, Conversation, MergeMethod, Review, ReviewDetail, ReviewState, Snapshot } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import * as chats from '../chats';
import { bucket, handoff, owner, reference, refresh, refreshOwners, replace, saveSites, type Bucket, type ReviewsState } from '../reviews';
import * as terminals from '../terminals';
import { ago, shortAgo } from '../time';
import { ChatMarkdown } from './ChatMarkdown';
import { useDialogs } from './dialogs';
import { EmptyState } from './ListPage';
import { Button, IconButton, cx } from './ui';

const STATES: Record<ReviewState, { label: string; tone: string }> = {
  ready: { label: '可合并', tone: 'bg-success/15 text-success' },
  conflict: { label: '有冲突', tone: 'bg-danger/15 text-danger' },
  checksFailed: { label: '检查没过', tone: 'bg-danger/15 text-danger' },
  changesRequested: { label: '要求修改', tone: 'bg-danger/15 text-danger' },
  discussions: { label: '讨论没解决', tone: 'bg-warning/15 text-warning' },
  rebase: { label: '要先 rebase', tone: 'bg-warning/15 text-warning' },
  checksRunning: { label: '检查在跑', tone: 'bg-info/15 text-info' },
  approval: { label: '等批准', tone: 'bg-info/15 text-info' },
  checking: { label: '还没算出能不能合', tone: 'bg-secondary text-muted-foreground' },
  blocked: { label: '暂时不能合', tone: 'bg-secondary text-muted-foreground' },
  draft: { label: '草稿', tone: 'bg-secondary text-muted-foreground' },
};

const TABS: { key: Bucket | 'all'; label: string }[] = [
  { key: 'all', label: '全部' },
  { key: 'ready', label: '可合并' },
  { key: 'todo', label: '要处理' },
  { key: 'waiting', label: '等别人' },
  { key: 'stale', label: '滞留' },
];

const METHODS: Record<MergeMethod, string> = { squash: 'squash 合并', merge: '普通合并', rebase: 'rebase 合并' };

const ring = 'outline-none focus-visible:ring-2 focus-visible:ring-ring';

function Pill({ state }: { state: ReviewState }) {
  const { label, tone } = STATES[state];
  return <span className={cx('shrink-0 rounded-full px-2 py-0.5 text-xs font-medium', tone)}>{label}</span>;
}

function CheckIcon({ state }: { state: CheckState }) {
  if (state === 'passed') return <CircleCheck className="size-4 shrink-0 text-success" />;
  if (state === 'failed') return <CircleX className="size-4 shrink-0 text-danger" />;
  return <Clock className="size-4 shrink-0 text-info" />;
}

function ListRow({ item, selected, now, onClick }: { item: Review; selected: boolean; now: number; onClick(): void }) {
  // 主要原因已经在标签里，这里只补标签没说到的
  const extra = [
    !item.mine && '请你评审',
    item.state !== 'checksFailed' && item.checks === 'failed' && '检查没过',
    item.state !== 'discussions' && item.unresolved > 0 && `${item.unresolved} 条讨论`,
  ].filter(Boolean);
  return (
    <button
      type="button"
      aria-current={selected ? 'true' : undefined}
      onClick={onClick}
      className={cx('flex w-full flex-col gap-1.5 rounded-lg px-3 py-2.5 text-left', ring, selected ? 'bg-list-active' : 'hover:bg-secondary-hover')}
    >
      <span className="line-clamp-2 text-[13px] font-medium break-words">{item.title}</span>
      <span className="flex w-full items-center gap-2 text-xs text-muted-foreground">
        <Pill state={item.state} />
        {extra.length > 0 && <span className="shrink-0 text-warning">{extra.join(' · ')}</span>}
        <span className="min-w-0 flex-1 truncate text-right">
          {reference(item)} · {shortAgo(Date.parse(item.updatedAt), now)}
        </span>
      </span>
    </button>
  );
}

function Line({ icon, title, note, trailing, onClick }: { icon: ReactNode; title: string; note?: string; trailing?: ReactNode; onClick(): void }) {
  return (
    <button type="button" onClick={onClick} className={cx('flex w-full items-center gap-3 px-4 py-3 text-left hover:bg-secondary-hover', ring, 'ring-inset')}>
      <span className="flex shrink-0 text-muted-foreground [&>svg]:size-4">{icon}</span>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-[13px] font-medium">{title}</span>
        {note && <span className="block truncate text-xs text-muted-foreground">{note}</span>}
      </span>
      <span className="flex shrink-0 items-center text-muted-foreground [&>svg]:size-4">{trailing ?? <ArrowUpRight />}</span>
    </button>
  );
}

function Checks({ detail }: { detail: ReviewDetail }) {
  const { checks } = detail;
  const [open, setOpen] = useState(false);
  if (checks.length === 0) return null;
  const count = (state: CheckState) => checks.filter((check) => check.state === state).length;
  const state = count('failed') > 0 ? 'failed' : count('running') > 0 ? 'running' : 'passed';
  const title = state === 'failed' ? `检查没过 · ${count('failed')} 项失败` : state === 'running' ? `检查在跑 · ${count('passed')}/${checks.length} 已通过` : `检查全部通过 · ${checks.length} 项`;
  const order: CheckState[] = ['failed', 'running', 'passed'];
  return (
    <div>
      <Line icon={<CheckIcon state={state} />} title={title} trailing={open ? <ChevronDown /> : <ChevronRight />} onClick={() => setOpen(!open)} />
      {open && (
        <ul className="flex flex-col gap-0.5 pr-4 pb-3 pl-11">
          {checks
            .toSorted((a, b) => order.indexOf(a.state) - order.indexOf(b.state))
            .map((check, index) => (
              <li key={index}>
                <button
                  type="button"
                  disabled={!check.url}
                  onClick={() => check.url && fay.openExternal(check.url)}
                  className={cx('flex w-full items-center gap-2 rounded-md px-1.5 py-1 text-left text-xs enabled:hover:bg-secondary-hover', ring)}
                >
                  <CheckIcon state={check.state} />
                  <span className="min-w-0 flex-1 truncate">{check.name}</span>
                </button>
              </li>
            ))}
        </ul>
      )}
    </div>
  );
}

function Discussions({ detail }: { detail: ReviewDetail }) {
  const [open, setOpen] = useState(true);
  if (detail.discussions.length === 0) return null;
  return (
    <div>
      <Line icon={<MessageSquare />} title={`${detail.discussions.length} 条讨论没解决`} trailing={open ? <ChevronDown /> : <ChevronRight />} onClick={() => setOpen(!open)} />
      {open && (
        <ul className="flex flex-col gap-1 pr-4 pb-3 pl-9">
          {detail.discussions.map((item) => (
            <li key={item.url}>
              <button type="button" onClick={() => fay.openExternal(item.url)} className={cx('flex w-full flex-col gap-0.5 rounded-md px-2 py-1.5 text-left hover:bg-secondary-hover', ring)}>
                <span className="w-full truncate text-xs text-muted-foreground">{[item.author, item.place].filter(Boolean).join(' · ')}</span>
                <span className="line-clamp-3 text-[13px] break-words">{item.text}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function Description({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  if (!text.trim()) return null;
  const long = text.length > 600 || text.split('\n').length > 12;
  return (
    <div className="chat flex-none text-[14px]!">
      <div className={cx('select-text', long && !open && 'max-h-60 overflow-hidden mask-b-from-60%')}>
        <ChatMarkdown text={text} />
      </div>
      {long && (
        <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="mt-1 self-start rounded-md text-[13px] text-info">
          {open ? '收起' : '展开完整描述'}
        </button>
      )}
    </div>
  );
}

/** 把话填进会话的输入框，由用户检查后自己发送；会话还没启动好就先放在剪贴板 */
async function putInto(task: Conversation, text: string, open: () => void) {
  const chat = task.running ? task.chat : task.agent === 'Claude' && (await fay.chatView());
  if (chat) {
    const draft = chats.draft(task.id);
    chats.saveDraft(task.id, { ...draft, text: draft.text ? `${draft.text}\n${text}` : text });
    open();
    toast.success('已填进会话的输入框', { description: '检查后按回车发送' });
    return;
  }
  open();
  // 终端要等页面换过去才有，画面恢复完才知道能不能粘贴多行
  for (let tries = 0; task.running && tries < 20; tries++) {
    await new Promise((resolve) => setTimeout(resolve, 100));
    if (terminals.takesPaste(task.id)) {
      terminals.pasteInto(task.id, text);
      toast.success('已填进会话的输入框', { description: '检查后按回车发送' });
      return;
    }
  }
  await navigator.clipboard.writeText(text);
  toast.info('要说的话已经复制', { description: '等会话启动好，粘贴到输入框再发送' });
}

function Detail({ item, task, now }: { item: Review; task: Conversation | undefined; now: number }) {
  const actions = useActions();
  const dialogs = useDialogs();
  const [detail, setDetail] = useState<ReviewDetail | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [method, setMethod] = useState<MergeMethod | null>(null);
  const [merging, setMerging] = useState(false);
  const { url, mine } = item;
  useEffect(() => {
    let live = true;
    fay
      .reviewDetail(url, mine)
      .then((loaded) => {
        if (!live) return;
        setDetail(loaded);
        setFailure(null);
        replace(url, loaded.review);
        if (!loaded.review) toast.info('这个 MR 已经合并或关闭了');
      })
      .catch((error: Error) => live && setFailure(error.message));
    return () => {
      live = false;
    };
    // 列表刷新后有新动静时再读一次
  }, [url, mine, item.updatedAt]);
  const chosen = method ?? item.methods[0];
  const work = mine && detail ? handoff(item, detail) : null;
  const reachable = task && !task.external && !task.archived;
  const merge = async () => {
    if (!chosen) return;
    const ok = await dialogs.confirm({
      title: '合并这个 MR？',
      message: [item.title, `${item.repository}：${item.source} → ${item.target}`, `用「${METHODS[chosen]}」，合并后撤不回来。`, item.checks === 'failed' && '注意：有检查没过。', item.unresolved > 0 && `注意：还有 ${item.unresolved} 条讨论没解决。`].filter(Boolean).join('\n'),
      confirm: '合并',
      cancel: '取消',
    });
    if (!ok) return;
    setMerging(true);
    try {
      await fay.mergeReview(url, item.sha, chosen);
      toast.success(`已合并 ${reference(item)}`);
      replace(url, null);
    } catch (error) {
      actions.showError(`没有合并成功：${(error as Error).message}`);
      setMerging(false);
    }
    void refresh();
  };
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto flex max-w-[760px] flex-col gap-4 px-8 py-7">
          <div className="flex items-center gap-2 text-xs text-muted-foreground">
            <span className="min-w-0 flex-1 truncate">
              {item.author} · {item.repository} · {ago(Date.parse(item.updatedAt), now)}
            </span>
            <IconButton label="在浏览器里打开" onClick={() => fay.openExternal(url)}>
              <ArrowUpRight className="size-4" />
            </IconButton>
          </div>
          <h2 className="text-xl leading-snug font-semibold break-words select-text">{item.title}</h2>
          <div className="flex items-center gap-2 text-[13px] text-muted-foreground">
            <Pill state={item.state} />
            {item.approvers.length > 0 ? `${item.approvers.join('、')} 已批准` : '还没有人批准'}
          </div>
          <Description key={url} text={item.description} />
          <div className="divide-y divide-border overflow-hidden rounded-lg border border-border">
            <Line
              icon={<GitPullRequest />}
              title={reference(item)}
              note={`+${item.additions} −${item.deletions} · ${item.files} 个文件 · ${item.source} → ${item.target}`}
              onClick={() => fay.openExternal(url)}
            />
            {task && <Line icon={<MessagesSquare />} title={task.title} note={`提它的会话 · ${task.statusLabel}`} trailing={<ChevronRight />} onClick={() => actions.openConversation(task.id)} />}
            {detail && <Checks detail={detail} />}
            {detail && <Discussions detail={detail} />}
            {!detail && !failure && <div className="px-4 py-3 text-[13px] text-muted-foreground">正在读取检查和讨论…</div>}
            {failure && <div className="px-4 py-3 text-[13px] break-words text-danger select-text">检查和讨论读不到：{failure}</div>}
          </div>
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-2 border-t border-border px-6 py-3">
        {item.state === 'ready' && item.canMerge && chosen && (
          <>
            <Button variant="primary" disabled={merging} onClick={merge}>
              {merging ? '正在合并…' : '合并…'}
            </Button>
            {item.methods.length > 1 && (
              <select aria-label="合并方式" value={chosen} onChange={(event) => setMethod(event.target.value as MergeMethod)} className={cx('h-8 rounded-md border border-input bg-background px-2 text-[13px]', ring)}>
                {item.methods.map((option) => (
                  <option key={option} value={option}>
                    {METHODS[option]}
                  </option>
                ))}
              </select>
            )}
          </>
        )}
        {work && reachable && (
          <Button variant={item.state === 'ready' ? 'outline' : 'primary'} onClick={() => putInto(task, work, () => actions.openConversation(task.id)).catch((error: Error) => actions.showError(error.message))}>
            交给会话处理
          </Button>
        )}
        {work && !reachable && (
          <Button
            variant="outline"
            onClick={() => {
              navigator.clipboard.writeText(work);
              toast.success('已复制', { description: '没有找到能继续的会话，可以粘贴给任意一个 Agent' });
            }}
          >
            复制处理说明
          </Button>
        )}
        <span className="flex-1" />
        <Button onClick={() => fay.openExternal(url)}>在浏览器里打开</Button>
      </div>
    </div>
  );
}

function headline(count: Record<Bucket | 'all', number>, reviews: ReviewsState): string {
  if (count.ready > 0) return `${count.ready} 个可以合并`;
  if (count.todo > 0) return `${count.todo} 个等你处理`;
  if (!reviews.loaded) return '正在读取…';
  return reviews.errors.length > 0 && count.all === 0 ? '读不到 MR / PR' : '没有要处理的';
}

export function ReviewsPage({ snapshot, reviews, now }: { snapshot: Snapshot; reviews: ReviewsState; now: number }) {
  const dialogs = useDialogs();
  const actions = useActions();
  const [tab, setTab] = useState<Bucket | 'all'>('all');
  const [repository, setRepository] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  useEffect(() => {
    void refresh();
    void refreshOwners();
  }, []);
  const repositories = [...new Set(reviews.items.map((item) => item.repository))];
  const inside = reviews.items.filter((item) => !repository || !repositories.includes(repository) || item.repository === repository);
  const count = { all: inside.length, ready: 0, todo: 0, waiting: 0, stale: 0 };
  for (const item of inside) count[bucket(item, now)]++;
  const order: Bucket[] = ['ready', 'todo', 'waiting', 'stale'];
  const list = inside
    .filter((item) => tab === 'all' || bucket(item, now) === tab)
    .toSorted((a, b) => order.indexOf(bucket(a, now)) - order.indexOf(bucket(b, now)));
  const item = list.find((entry) => entry.url === selected) ?? list[0];
  const editSites = async () => {
    const values = await dialogs.form({
      title: 'GitLab / GitHub 地址',
      confirm: '保存',
      fields: [
        { name: 'gitlab', label: 'GitLab 地址', value: reviews.sites.gitlab ?? '', placeholder: 'https://git.example.com' },
        { name: 'github', label: 'GitHub 地址', value: reviews.sites.github ?? '', placeholder: 'https://github.com' },
      ],
      help: '只填用得到的，留空就不读。地址只存在这台 Mac 上。还需要安装并登录命令行工具：GitLab 用 glab auth login，GitHub 用 gh auth login。',
    });
    if (values) await saveSites(values.gitlab, values.github).catch((error: Error) => actions.showError(error.message));
  };
  if (reviews.loaded && !reviews.sites.gitlab && !reviews.sites.github && reviews.errors.length === 0)
    return (
      <div className="flex h-full">
        <EmptyState icon={<GitPullRequest />} title="还没有填 GitLab 或 GitHub 地址" description="填好后，这里会列出你没合的 MR / PR 和请你评审的">
          <Button variant="primary" onClick={editSites}>
            填写地址…
          </Button>
        </EmptyState>
      </div>
    );
  return (
    <div className="flex h-full min-h-0">
      <section aria-label="MR / PR 列表" className="flex w-[380px] shrink-0 flex-col border-r border-border">
        <div className="flex items-start gap-2 px-5 pt-6 pb-3">
          <div className="min-w-0 flex-1">
            <h1 className="text-xl font-semibold">{headline(count, reviews)}</h1>
            <div className="mt-1 text-xs text-muted-foreground">
              {count.todo} 个要处理 · {count.waiting} 个等别人 · 共 {count.all} 个
            </div>
          </div>
          <IconButton label="GitLab / GitHub 地址…" onClick={editSites}>
            <Settings2 className="size-4" />
          </IconButton>
          <IconButton label="刷新" disabled={reviews.loading} onClick={() => void refresh()}>
            <RefreshCw className={cx('size-4', reviews.loading && 'animate-spin')} />
          </IconButton>
        </div>
        <div role="group" aria-label="按状态筛选" className="flex gap-0.5 px-4">
          {TABS.map(({ key, label }) => (
            <Button key={key} size="xs" className="flex-1" selected={tab === key} aria-pressed={tab === key} onClick={() => setTab(key)}>
              {label}
              <span className="text-muted-foreground">{count[key]}</span>
            </Button>
          ))}
        </div>
        {repositories.length > 1 && (
          <div className="px-5 pt-2">
            <select aria-label="按仓库筛选" value={repository ?? ''} onChange={(event) => setRepository(event.target.value || null)} className={cx('h-7 w-full rounded-md border border-input bg-background px-1.5 text-xs', ring)}>
              <option value="">全部仓库</option>
              {repositories.map((name) => (
                <option key={name}>{name}</option>
              ))}
            </select>
          </div>
        )}
        <div className="mt-2 flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto px-2 pb-4">
          {reviews.errors.map((error) => (
            <div key={error} role="alert" className="mx-2 mb-1 max-h-32 overflow-y-auto rounded-md bg-muted px-3 py-2 text-xs break-words text-danger select-text">
              {error}
            </div>
          ))}
          {list.map((entry) => (
            <ListRow key={entry.url} item={entry} selected={entry === item} now={now} onClick={() => setSelected(entry.url)} />
          ))}
          {list.length === 0 && reviews.loaded && <div className="py-10 text-center text-[13px] text-muted-foreground">这里没有 MR / PR</div>}
        </div>
      </section>
      <section aria-label="详情" className="min-w-0 flex-1">
        {item && <Detail key={item.url} item={item} task={owner(item, reviews.owners, snapshot.tasks)} now={now} />}
      </section>
    </div>
  );
}
