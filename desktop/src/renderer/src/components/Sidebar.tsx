import { useMemo, useRef, useState } from 'react';
import { ContextMenu, DropdownMenu } from 'radix-ui';
import {
  Archive,
  ArrowLeft,
  ChevronDown,
  ChevronRight,
  Droplets,
  FolderPlus,
  Inbox,
  ListFilter,
  ListTodo,
  Plus,
  Search,
  Settings2,
  SquarePen,
} from 'lucide-react';
import type { Conversation, Project, Snapshot } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import { shortAgo } from '../time';
import { ConversationContextItems } from './ConversationMenu';
import { RowIndicator, StatusIcon } from './status';
import { Button, Hint, IconButton, Tip, cx, menuContent, menuItem, menuLabel, menuSeparator } from './ui';

/** 每个项目默认只列最近的几个会话，其余的点「显示其余」再展开 */
const RECENT_PER_PROJECT = 5;

export type Page = 'conversation' | 'new' | 'search' | 'inbox' | 'todos' | 'board';
export type Appearance = 'system' | 'light' | 'dark';

type Row =
  | { kind: 'project'; path: string; count: number; collapsed: boolean; exists: boolean; project: Project | undefined }
  | { kind: 'conversation'; task: Conversation }
  | { kind: 'empty'; path: string }
  | { kind: 'more'; path: string; hidden: number };

interface Props {
  snapshot: Snapshot;
  page: Page;
  selected: string | null;
  archivedView: boolean;
  setArchivedView(value: boolean): void;
  collapsed: Set<string>;
  toggleCollapsed(path: string): void;
  now: number;
  agentLabel: string;
  appearance: Appearance;
  setAppearance(value: Appearance): void;
  onOpenTodos(): void;
  todoCount: number;
  onOpenBoard(): void;
}

/** 按项目分组、组内按最近活动排序；选中的会话即使排在第五个之后也会露出来 */
function sidebarRows(
  tasks: Conversation[],
  projects: Project[],
  archived: boolean,
  selected: string | null,
  collapsed: Set<string>,
  expanded: Set<string>,
  query: string,
): Row[] {
  // 筛选时每个词都要出现在标题、项目名或分支里；有关键词时列出全部匹配，不折叠也不截断
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  const filtering = terms.length > 0;
  const matches = (task: Conversation) => {
    const text = `${task.title} ${baseName(task.repository ?? '其他')} ${task.branch}`.toLowerCase();
    return terms.every((term) => text.includes(term));
  };
  const groups = new Map<string, Conversation[]>();
  for (const task of tasks) {
    if (task.archived !== archived || (filtering && !matches(task))) continue;
    const key = task.repository ?? '';
    const members = groups.get(key);
    if (members) members.push(task);
    else groups.set(key, [task]);
  }
  // 手动添加、还没有会话的项目排在最前，最新添加的在最上面，加完就能看到；筛选时只在项目名匹配时列出
  const fresh = archived
    ? []
    : projects
        .filter((project) => project.added && !groups.has(project.path))
        .filter((project) => !filtering || terms.every((term) => baseName(project.path).toLowerCase().includes(term)))
        .reverse()
        .map((project): [string, Conversation[]] => [project.path, []]);
  const info = new Map(projects.map((project) => [project.path, project]));
  const rows: Row[] = [];
  for (const [path, members] of [...fresh, ...groups]) {
    const isCollapsed = !filtering && collapsed.has(path);
    const project = info.get(path);
    const exists = members.length === 0 || members.some((task) => task.repositoryExists);
    rows.push({ kind: 'project', path, count: members.length, collapsed: isCollapsed, exists, project });
    if (isCollapsed) continue;
    if (members.length === 0) {
      rows.push({ kind: 'empty', path });
      continue;
    }
    const at = members.findIndex((task) => task.id === selected);
    const shown = filtering || expanded.has(path) ? members.length : Math.max(RECENT_PER_PROJECT, at + 1);
    for (const task of members.slice(0, shown)) rows.push({ kind: 'conversation', task });
    if (members.length > shown) rows.push({ kind: 'more', path, hidden: members.length - shown });
    else if (!filtering && expanded.has(path) && members.length > RECENT_PER_PROJECT) rows.push({ kind: 'more', path, hidden: 0 });
  }
  return rows;
}

const baseName = (path: string) => path.split('/').filter(Boolean).pop() ?? path;

export function Sidebar(props: Props) {
  const { snapshot, page, selected, archivedView, collapsed, now } = props;
  const actions = useActions();
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [filterOpen, setFilterOpen] = useState(false);
  const [query, setQuery] = useState('');
  const filterButton = useRef<HTMLButtonElement>(null);
  const rows = useMemo(
    () => sidebarRows(snapshot.tasks, snapshot.projects, archivedView, selected, collapsed, expanded, query),
    [snapshot.tasks, snapshot.projects, archivedView, selected, collapsed, expanded, query],
  );
  const closeFilter = () => {
    setQuery('');
    setFilterOpen(false);
    filterButton.current?.focus();
  };
  const pending = snapshot.tasks.filter((task) => task.pending).length;
  const unread = snapshot.tasks.filter((task) => task.unread).length;
  const archivedCount = snapshot.tasks.filter((task) => task.archived).length;
  const busy = snapshot.creating || snapshot.tasks.some((task) => task.archiving);
  const syncing = snapshot.importing ? '正在同步本机会话' : snapshot.indexing ? '正在更新会话正文，用于搜索' : null;
  const toggleExpanded = (path: string) =>
    setExpanded((current) => {
      const next = new Set(current);
      if (!next.delete(path)) next.add(path);
      return next;
    });

  return (
    <nav aria-label="会话导航" className="flex h-full flex-col bg-sidebar">
      <div className="flex flex-col gap-px px-2 pt-1">
        <NavRow icon={<SquarePen />} label="新会话" hint="⌘N" selected={page === 'new'} disabled={snapshot.creating}
          onClick={() => actions.newConversation()} />
        <NavRow icon={<Search />} label="搜索" hint="⌘K" selected={page === 'search'} onClick={actions.openSearch} />
        <NavRow
          icon={<Inbox />}
          label="待处理"
          ariaLabel={`待处理 ${pending} 个，未读 ${unread} 个`}
          selected={page === 'inbox'}
          onClick={actions.openInbox}
          trailing={
            <span className="flex shrink-0 items-center gap-1.5">
              {unread > 0 && <span className="size-1.5 rounded-full bg-info" />}
              {pending > 0 && <Hint>{pending}</Hint>}
            </span>
          }
        />
        <NavRow
          icon={<ListTodo />}
          label="待办"
          ariaLabel={props.todoCount > 0 ? `待办 ${props.todoCount}` : '待办'}
          selected={page === 'todos'}
          onClick={props.onOpenTodos}
          trailing={props.todoCount > 0 && <Hint>{props.todoCount}</Hint>}
        />
        <NavRow icon={<Droplets />} label="需求" selected={page === 'board'} onClick={props.onOpenBoard} />
      </div>
      <div className="mt-4 mb-1 flex h-5 items-center gap-2 px-4 text-xs font-medium text-muted-foreground">
        <span className="flex-1">{archivedView ? '已归档会话' : '会话'}</span>
        {syncing && (
          <Tip text={syncing}>
            <span className="flex text-muted-foreground" aria-label={syncing}>
              <StatusIcon status="Running" />
            </span>
          </Tip>
        )}
        {!archivedView && (
          <IconButton size="xs" label="添加项目" tip="添加项目文件夹，不要求是 Git 仓库" className="-my-0.5" onClick={actions.addProject}>
            <FolderPlus className="size-3.5" />
          </IconButton>
        )}
        <IconButton
          ref={filterButton}
          size="xs"
          label="筛选会话"
          tip="按标题、项目或分支筛选会话"
          aria-expanded={filterOpen}
          selected={filterOpen}
          className="-my-0.5 -mr-1.5"
          onClick={() => (filterOpen ? closeFilter() : setFilterOpen(true))}
        >
          <ListFilter className="size-3.5" />
        </IconButton>
      </div>
      {filterOpen && (
        <div className="px-2 pb-1">
          <input
            autoFocus
            type="search"
            value={query}
            aria-label="筛选会话"
            placeholder="按标题、项目或分支筛选"
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Escape') {
                event.preventDefault();
                event.stopPropagation();
                closeFilter();
              }
            }}
            className="h-7 w-full rounded-md border border-input bg-background px-2 text-[13px] outline-none select-text placeholder:text-muted-foreground focus:ring-2 focus:ring-ring"
          />
        </div>
      )}
      {rows.length === 0 ? (
        <div className="min-h-0 flex-1 px-4 py-2 text-[13px] text-muted-foreground">
          {query.trim() ? `没有匹配「${query.trim()}」的会话` : archivedView ? '还没有归档的会话' : '新会话会出现在这里'}
        </div>
      ) : (
        <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-2">
          {rows.map((row) => {
            if (row.kind === 'project')
              return (
                <ProjectRow key={`p:${row.path}`} row={row} busy={busy} agentLabel={props.agentLabel}
                  // 筛选时所有项目都展开，点了也不改保存的折叠状态，免得清掉关键词后项目莫名收起
                  onToggle={() => !query.trim() && props.toggleCollapsed(row.path)} />
              );
            if (row.kind === 'empty')
              return (
                <div key={`e:${row.path}`} className="flex h-8 items-center gap-2 px-2 text-xs text-muted-foreground">
                  <span className="size-4 shrink-0" />
                  还没有会话
                </div>
              );
            if (row.kind === 'more')
              return (
                <button
                  key={`m:${row.path}`}
                  type="button"
                  onClick={() => toggleExpanded(row.path)}
                  className="flex h-8 w-full items-center gap-2 rounded-md px-2 text-left text-xs text-muted-foreground hover:bg-secondary-hover outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <span className="size-4 shrink-0" />
                  {row.hidden === 0 ? '收起' : `显示其余 ${row.hidden} 个`}
                </button>
              );
            return (
              <ConversationRow
                key={row.task.id}
                task={row.task}
                selected={selected === row.task.id && page === 'conversation'}
                inbox={page === 'inbox'}
                busy={busy}
                now={now}
              />
            );
          })}
        </div>
      )}
      {snapshot.history && (
        <div className="border-t border-sidebar-border px-4 py-2 text-xs text-muted-foreground">{snapshot.history}</div>
      )}
      <div className="flex items-center gap-1 border-t border-sidebar-border p-2">
        <Button
          size="sm"
          className="flex-1 justify-start"
          selected={archivedView}
          aria-label={archivedView ? '返回未归档会话' : `查看已归档会话，${archivedCount} 个`}
          onClick={() => props.setArchivedView(!archivedView)}
        >
          {archivedView ? (
            <ArrowLeft className="size-4 text-muted-foreground" />
          ) : (
            <Archive className="size-4 text-muted-foreground" />
          )}
          <span className="flex-1 text-left">{archivedView ? '返回会话' : '已归档'}</span>
          {!archivedView && archivedCount > 0 && <Hint>{archivedCount}</Hint>}
        </Button>
        <SettingsMenu snapshot={snapshot} appearance={props.appearance} setAppearance={props.setAppearance} />
      </div>
    </nav>
  );
}

function NavRow(props: {
  icon: React.ReactElement<{ className?: string }>;
  label: string;
  ariaLabel?: string;
  hint?: string;
  trailing?: React.ReactNode;
  selected: boolean;
  disabled?: boolean;
  onClick(): void;
}) {
  return (
    <Button
      className="w-full justify-start"
      selected={props.selected}
      disabled={props.disabled}
      aria-label={props.ariaLabel ?? props.label}
      aria-current={props.selected ? 'page' : undefined}
      onClick={props.onClick}
    >
      <span className="flex shrink-0 text-muted-foreground [&>svg]:size-4">{props.icon}</span>
      <span className="min-w-0 flex-1 text-left">{props.label}</span>
      {props.hint && <Hint>{props.hint}</Hint>}
      {props.trailing}
    </Button>
  );
}

function ProjectRow(props: {
  row: Extract<Row, { kind: 'project' }>;
  busy: boolean;
  agentLabel: string;
  onToggle(): void;
}) {
  const actions = useActions();
  const { path, count, collapsed, project } = props.row;
  const git = project?.git ?? true;
  const other = path === '';
  const label = other ? '其他' : baseName(path);
  const header = (
    <button
      type="button"
      onClick={props.onToggle}
      aria-label={`${collapsed ? '展开' : '收起'}项目 ${label}，${count} 个会话`}
      aria-expanded={!collapsed}
      title={other ? undefined : path}
      className="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-md px-2 text-left hover:bg-secondary-hover outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      {collapsed ? (
        <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />
      ) : (
        <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
      )}
      <span className="min-w-0 flex-1 truncate font-medium">{label}</span>
      {collapsed && <Hint>{count}</Hint>}
    </button>
  );
  if (other) return <div className="flex">{header}</div>;
  return (
    <ContextMenu.Root>
      <ContextMenu.Trigger asChild>
        <div className="group relative flex">
          {header}
          <div className="invisible absolute top-1 right-1 group-hover:visible group-focus-within:visible">
            <IconButton
              size="xs"
              label={`在项目 ${label} 目录新建会话`}
              tip={`在 ${label} 中直接开始 ${props.agentLabel} 会话`}
              disabled={props.busy}
              onClick={() => actions.startInDirectory(path)}
            >
              <Plus className="size-3.5" />
            </IconButton>
          </div>
        </div>
      </ContextMenu.Trigger>
      <ContextMenu.Portal>
        {/* 悬停才出现的「+」在这里也有，键盘和读屏用户不依赖悬停 */}
        <ContextMenu.Content className={menuContent}>
          <ContextMenu.Item className={menuItem} disabled={props.busy} onSelect={() => actions.startInDirectory(path)}>
            在此目录开始 {props.agentLabel} 会话
          </ContextMenu.Item>
          <ContextMenu.Item className={menuItem} disabled={props.busy} onSelect={() => actions.newConversation(path)}>
            {git ? '新会话（独立 worktree）…' : '新会话…'}
          </ContextMenu.Item>
          <ContextMenu.Separator className={menuSeparator} />
          <ContextMenu.Item className={menuItem} onSelect={() => navigator.clipboard.writeText(path)}>
            复制项目路径
          </ContextMenu.Item>
          <ContextMenu.Item className={menuItem} disabled={!props.row.exists} onSelect={() => fay.revealPath(path)}>
            在访达中显示
          </ContextMenu.Item>
          {project?.added && count === 0 && (
            <>
              <ContextMenu.Separator className={menuSeparator} />
              <ContextMenu.Item className={menuItem} onSelect={() => fay.removeProject(path).catch((failure: Error) => actions.showError(failure.message))}>
                从侧栏移除
              </ContextMenu.Item>
            </>
          )}
        </ContextMenu.Content>
      </ContextMenu.Portal>
    </ContextMenu.Root>
  );
}

function ConversationRow(props: { task: Conversation; selected: boolean; inbox: boolean; busy: boolean; now: number }) {
  const actions = useActions();
  const { task, selected } = props;
  const open = () => {
    if (props.inbox) {
      actions.openConversation(task.id);
      return;
    }
    actions.select(task.id);
    if (task.imported && !task.external) actions.resume(task.id);
  };
  return (
    <ContextMenu.Root>
      <ContextMenu.Trigger asChild>
        <button
          type="button"
          onClick={open}
          aria-label={`${task.title}，${task.agentLabel}，${task.statusLabel}${task.unread ? '，未读' : ''}`}
          aria-current={selected ? 'true' : undefined}
          title={[task.title, `${task.agentLabel} · ${task.statusLabel}`, task.request, task.branch].filter(Boolean).join('\n')}
          className={cx(
            'flex h-8 w-full items-center gap-2 rounded-md px-2 text-left hover:bg-secondary-hover outline-none focus-visible:ring-2 focus-visible:ring-ring',
            selected && 'bg-list-active hover:bg-list-active',
          )}
        >
          <span className="size-3.5 shrink-0" />
          <span
            className={cx(
              'min-w-0 flex-1 truncate',
              task.unread && 'font-semibold',
              !task.unread && !selected && 'opacity-90',
            )}
          >
            {task.title}
          </span>
          <span className="flex shrink-0 items-center gap-1.5">
            <RowIndicator status={task.status} unread={task.unread} pending={task.pending} />
            <Hint>{shortAgo(task.lastActivityMs, props.now)}</Hint>
          </span>
        </button>
      </ContextMenu.Trigger>
      <ContextMenu.Portal>
        <ContextMenu.Content className={menuContent}>
          <ConversationContextItems task={task} busy={props.busy || task.archiving} />
        </ContextMenu.Content>
      </ContextMenu.Portal>
    </ContextMenu.Root>
  );
}

const APPEARANCES: { key: Appearance; label: string }[] = [
  { key: 'system', label: '跟随系统' },
  { key: 'light', label: '浅色' },
  { key: 'dark', label: '深色' },
];

function SettingsMenu(props: { snapshot: Snapshot; appearance: Appearance; setAppearance(value: Appearance): void }) {
  const actions = useActions();
  const importing = props.snapshot.importing;
  return (
    <DropdownMenu.Root>
      <Tip text="同步、外部 Claude Code 和外观">
        <DropdownMenu.Trigger asChild>
          <Button size="sm" aria-label="设置" className="aspect-square px-0">
            <Settings2 className="size-4" />
          </Button>
        </DropdownMenu.Trigger>
      </Tip>
      <DropdownMenu.Portal>
        <DropdownMenu.Content side="top" align="start" className={menuContent}>
          {props.snapshot.history && <DropdownMenu.Label className={menuLabel}>{props.snapshot.history}</DropdownMenu.Label>}
          <DropdownMenu.Item
            className={menuItem}
            disabled={importing}
            onSelect={() =>
              fay
                .importHistory()
                .then(() => fay.refreshSearchIndex())
                .catch((error: Error) => actions.showError(error.message))
            }
          >
            {importing ? '正在同步本机会话…' : '同步本机会话'}
          </DropdownMenu.Item>
          <DropdownMenu.Item className={menuItem} disabled={props.snapshot.external.changing} onSelect={actions.externalSettings}>
            {props.snapshot.external.label}
          </DropdownMenu.Item>
          <DropdownMenu.Separator className={menuSeparator} />
          <DropdownMenu.Label className={menuLabel}>外观</DropdownMenu.Label>
          <DropdownMenu.RadioGroup
            value={props.appearance}
            onValueChange={(value) => props.setAppearance(value as Appearance)}
          >
            {APPEARANCES.map((item) => (
              <DropdownMenu.RadioItem key={item.key} value={item.key} className={menuItem}>
                <span className="w-3 text-center">{props.appearance === item.key ? '✓' : ''}</span>
                {item.label}
              </DropdownMenu.RadioItem>
            ))}
          </DropdownMenu.RadioGroup>
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}
