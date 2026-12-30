import { useEffect, useMemo, useRef, useState } from 'react';
import { ContextMenu, DropdownMenu } from 'radix-ui';
import {
  Archive,
  ArrowLeft,
  ChevronDown,
  ChevronRight,
  FolderPlus,
  Inbox,
  GitPullRequest,
  ListFilter,
  ListTodo,
  Pin,
  PinOff,
  Plus,
  Search,
  Settings2,
  SquarePen,
} from 'lucide-react';
import type { Conversation, Project, Snapshot } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import { movePin, pinnedTasks } from '../pins';
import { hasContent, projectName } from '../projects';
import { archiving } from '../store';
import { ago, shortAgo } from '../time';
import { useConversationItems } from './ConversationMenu';
import { MenuItems } from './MenuItems';
import { useProjectItems } from './ProjectPage';
import { OverseerCard } from './OverseerPage';
import { RowIndicator, StatusIcon } from './status';
import { Button, Hint, IconButton, Tip, cx, menuContent, menuItem, menuLabel, menuSeparator } from './ui';

/** 每个项目默认只列最近的几个会话，其余的点「显示其余」再展开 */
const RECENT_PER_PROJECT = 5;

export type Page = 'conversation' | 'new' | 'search' | 'inbox' | 'todos' | 'reviews' | 'project' | 'overseer';
export type Appearance = 'system' | 'light' | 'dark';

type Row =
  | { kind: 'project'; path: string; count: number; collapsed: boolean; project: Project | undefined }
  | { kind: 'conversation'; task: Conversation }
  | { kind: 'empty'; path: string }
  | { kind: 'more'; path: string; hidden: number }
  | { kind: 'archived'; count: number };

interface Props {
  snapshot: Snapshot;
  page: Page;
  selected: string | null;
  /** 正在看的项目页 */
  project: string | null;
  archivedView: boolean;
  setArchivedView(value: boolean): void;
  openProjects: Set<string>;
  toggleProject(path: string): void;
  now: number;
  agentLabel: string;
  appearance: Appearance;
  setAppearance(value: Appearance): void;
  onOpenTodos(): void;
  todoCount: number;
  onOpenReviews(): void;
  /** 轮到自己动手的 MR / PR 数 */
  reviewCount: number;
  onOpenOverseer(): void;
}

/** 「项目」分区：每个项目一行，默认收起；展开后列出项目里最近的几个会话，置顶的也在内 */
function projectRows(tasks: Conversation[], projects: Project[], open: Set<string>, expanded: Set<string>, showArchived: boolean): Row[] {
  const groups = new Map<string, Conversation[]>();
  for (const task of tasks) {
    if (task.archived) continue;
    const key = task.project ?? '';
    const members = groups.get(key);
    if (members) members.push(task);
    else groups.set(key, [task]);
  }
  // 没有会话的项目排在最前，最新添加的在最上面，加完就能看到
  const fresh = projects
    .filter((project) => !groups.has(project.path) && (project.added || project.archived || hasContent(project)))
    .reverse()
    .map((project): [string, Conversation[]] => [project.path, []]);
  const info = new Map(projects.map((project) => [project.path, project]));
  const rows: Row[] = [];
  const all = [...fresh, ...groups];
  const archived = all.filter(([path]) => info.get(path)?.archived);
  for (const [path, members] of [...all.filter(([path]) => !info.get(path)?.archived), ...(showArchived ? archived : [])]) {
    const collapsed = !open.has(path);
    rows.push({ kind: 'project', path, count: members.length, collapsed, project: info.get(path) });
    if (collapsed) continue;
    if (members.length === 0) {
      rows.push({ kind: 'empty', path });
      continue;
    }
    const shown = expanded.has(path) ? members.length : RECENT_PER_PROJECT;
    for (const task of members.slice(0, shown)) rows.push({ kind: 'conversation', task });
    if (members.length > shown) rows.push({ kind: 'more', path, hidden: members.length - shown });
    else if (expanded.has(path) && members.length > RECENT_PER_PROJECT) rows.push({ kind: 'more', path, hidden: 0 });
  }
  if (archived.length > 0) rows.push({ kind: 'archived', count: archived.length });
  return rows;
}

/** 「会话」分区：按最近活动排，新会话在最上面；置顶的只在置顶分区，筛选时置顶分区不显示，所以也列出来 */
function conversationList(snapshot: Snapshot, pinned: Set<string>, archived: boolean, query: string): Conversation[] {
  // 筛选时每个词都要出现在标题、项目名或分支里
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  const matches = (task: Conversation) => {
    const text = `${task.title} ${projectName(snapshot, task) ?? '其他'} ${task.branch}`.toLowerCase();
    return terms.every((term) => text.includes(term));
  };
  return snapshot.tasks.filter(
    (task) => task.archived === archived && (terms.length > 0 ? matches(task) : archived || !pinned.has(task.id)),
  );
}

type Section = 'pinned' | 'projects' | 'recent';
const SECTIONS_KEY = 'fay.sidebar.collapsed';

/** 收起了哪些分区，存在本机 localStorage 里，重开 Fay 还记得；读不到就全部展开 */
function useCollapsedSections() {
  const [collapsed, setCollapsed] = useState<Set<Section>>(() => {
    try {
      return new Set(JSON.parse(localStorage.getItem(SECTIONS_KEY) ?? '[]') as Section[]);
    } catch {
      return new Set();
    }
  });
  const setSection = (section: Section, value: boolean) =>
    setCollapsed((current) => {
      const next = new Set(current);
      if (value) next.add(section);
      else next.delete(section);
      try {
        localStorage.setItem(SECTIONS_KEY, JSON.stringify([...next]));
      } catch {}
      return next;
    });
  return { collapsed, setSection };
}

export function Sidebar(props: Props) {
  const { snapshot, page, selected, archivedView, now } = props;
  const actions = useActions();
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [showArchived, setShowArchived] = useState(false);
  const [filterOpen, setFilterOpen] = useState(false);
  const [query, setQuery] = useState('');
  const sections = useCollapsedSections();
  const filterButton = useRef<HTMLButtonElement>(null);
  const filtering = query.trim() !== '';
  const pinned = useMemo(() => pinnedTasks(snapshot), [snapshot]);
  const projects = useMemo(
    () => projectRows(snapshot.tasks, snapshot.projects, props.openProjects, expanded, showArchived),
    [snapshot.tasks, snapshot.projects, props.openProjects, expanded, showArchived],
  );
  const conversations = useMemo(
    () => conversationList(snapshot, new Set(pinned.map((task) => task.id)), archivedView, query),
    [snapshot, pinned, archivedView, query],
  );
  const closeFilter = () => {
    setQuery('');
    setFilterOpen(false);
    filterButton.current?.focus();
  };
  const pending = snapshot.tasks.filter((task) => task.pending).length;
  const unread = snapshot.tasks.filter((task) => task.unread).length;
  const archivedCount = snapshot.tasks.filter((task) => task.archived).length;
  const busy = snapshot.creating || archiving(snapshot);
  const recentCollapsed = sections.collapsed.has('recent') && !archivedView && !filterOpen;
  const syncing = snapshot.importing ? '正在同步本机会话' : snapshot.indexing ? '正在更新会话正文，用于搜索' : null;
  const toggleExpanded = (path: string) =>
    setExpanded((current) => {
      const next = new Set(current);
      if (!next.delete(path)) next.add(path);
      return next;
    });

  return (
    <nav aria-label="会话导航" className="flex h-full flex-col bg-sidebar">
      <div className="px-2 pt-1 pb-2">
        <OverseerCard task={snapshot.overseer} selected={page === 'overseer'} onClick={props.onOpenOverseer} />
      </div>
      <div className="flex flex-col gap-px px-2">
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
        <NavRow
          icon={<GitPullRequest />}
          label="MR / PR"
          ariaLabel={props.reviewCount > 0 ? `MR / PR，${props.reviewCount} 个等你处理` : 'MR / PR'}
          selected={page === 'reviews'}
          onClick={props.onOpenReviews}
          trailing={props.reviewCount > 0 && <Hint>{props.reviewCount}</Hint>}
        />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-2">
        {!archivedView && !filtering && pinned.length > 0 && (
          <PinnedSection
            snapshot={snapshot}
            tasks={pinned}
            selected={page === 'conversation' ? selected : null}
            busy={busy}
            now={now}
            collapsed={sections.collapsed.has('pinned')}
            onToggle={() => sections.setSection('pinned', !sections.collapsed.has('pinned'))}
          />
        )}
        {!archivedView && !filtering && (
          <section aria-label="项目">
            <SectionHeader
              label="项目"
              collapsed={sections.collapsed.has('projects')}
              onToggle={() => sections.setSection('projects', !sections.collapsed.has('projects'))}
            >
              <IconButton size="xs" label="添加项目" tip="添加项目文件夹，不要求是 Git 仓库" className="-mr-1.5" onClick={actions.addProject}>
                <FolderPlus className="size-3.5" />
              </IconButton>
            </SectionHeader>
            {!sections.collapsed.has('projects') && projects.map((row) => {
              if (row.kind === 'project')
                return <ProjectRow key={`p:${row.path}`} row={row} selected={props.project === row.path} busy={busy} agentLabel={props.agentLabel} onToggle={() => props.toggleProject(row.path)} />;
              if (row.kind === 'empty')
                return (
                  <div key={`e:${row.path}`} className="flex h-8 items-center gap-2 px-2 text-xs text-muted-foreground">
                    <span className="size-4 shrink-0" />
                    还没有会话
                  </div>
                );
              if (row.kind === 'archived')
                return (
                  <button
                    key="archived"
                    type="button"
                    aria-expanded={showArchived}
                    onClick={() => setShowArchived(!showArchived)}
                    className="flex h-8 w-full items-center gap-2 rounded-md px-2 text-left text-xs text-muted-foreground hover:bg-secondary-hover outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    <span className="size-4 shrink-0" />
                    {showArchived ? '收起已归档的项目' : `已归档的项目 ${row.count} 个`}
                  </button>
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
                  snapshot={snapshot}
                  showProject={false}
                />
              );
            })}
          </section>
        )}
        <section aria-label={archivedView ? '已归档会话' : '会话'}>
          <SectionHeader
            label={archivedView ? '已归档会话' : '会话'}
            // 已归档视图和筛选时只有这一块有内容，不让收起
            collapsed={recentCollapsed}
            onToggle={archivedView || filterOpen ? undefined : () => sections.setSection('recent', !recentCollapsed)}
            below={
              filterOpen && (
                <div className="pb-1">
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
              )
            }
          >
            {syncing && (
              <Tip text={syncing}>
                <span className="flex text-muted-foreground" aria-label={syncing}>
                  <StatusIcon status="Running" />
                </span>
              </Tip>
            )}
            <IconButton
              ref={filterButton}
              size="xs"
              label="筛选会话"
              tip="按标题、项目或分支筛选会话"
              aria-expanded={filterOpen}
              selected={filterOpen}
              className="-mr-1.5"
              onClick={() => (filterOpen ? closeFilter() : setFilterOpen(true))}
            >
              <ListFilter className="size-3.5" />
            </IconButton>
          </SectionHeader>
          {recentCollapsed ? null : conversations.length === 0 ? (
            <div className="px-2 py-2 text-[13px] text-muted-foreground">
              {filtering ? `没有匹配「${query.trim()}」的会话` : archivedView ? '还没有归档的会话' : '新会话会出现在这里'}
            </div>
          ) : (
            conversations.map((task) => (
              <ConversationRow
                key={task.id}
                task={task}
                selected={selected === task.id && page === 'conversation'}
                inbox={page === 'inbox'}
                busy={busy}
                now={now}
                snapshot={snapshot}
                showProject
              />
            ))
          )}
        </section>
      </div>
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

/** 分区标题，滚动时贴在顶部，点标题收起或展开，右边放这个分区的操作按钮；below 跟着标题一起贴顶，比如筛选框 */
function SectionHeader(props: {
  label: string;
  collapsed?: boolean;
  onToggle?(): void;
  children?: React.ReactNode;
  below?: React.ReactNode;
}) {
  const Chevron = props.collapsed ? ChevronRight : ChevronDown;
  return (
    <div className="sticky top-0 z-10 mt-2 bg-sidebar">
      <div className="flex h-7 items-center gap-2 pr-2 text-xs font-medium text-muted-foreground">
        {props.onToggle ? (
          <div className="flex-1">
            <button
              type="button"
              aria-expanded={!props.collapsed}
              onClick={props.onToggle}
              className="flex h-6 items-center gap-1 rounded-md px-2 hover:bg-secondary-hover hover:text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              {props.label}
              <Chevron className="size-3" />
            </button>
          </div>
        ) : (
          <span className="flex-1 px-2">{props.label}</span>
        )}
        {props.children}
      </div>
      {props.below}
    </div>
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
  selected: boolean;
  busy: boolean;
  agentLabel: string;
  onToggle(): void;
}) {
  const { count, collapsed, project } = props.row;
  const label = project?.name ?? '其他';
  const Chevron = collapsed ? ChevronRight : ChevronDown;
  const toggle = `${collapsed ? '展开' : '收起'}项目 ${label}，${count} 个会话`;
  const ring = 'outline-none focus-visible:ring-2 focus-visible:ring-ring';
  // 没有项目的会话只是归在一起，没有页面可开
  if (!project)
    return (
      <button type="button" onClick={props.onToggle} aria-label={toggle} aria-expanded={!collapsed} className={cx('flex h-8 w-full items-center gap-2 rounded-md px-2 text-left hover:bg-secondary-hover', ring)}>
        <Chevron className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate font-medium">{label}</span>
        {collapsed && <Hint>{count}</Hint>}
      </button>
    );
  return <ProjectEntry {...props} project={project} toggle={toggle} />;
}

function ProjectEntry(props: { row: Extract<Row, { kind: 'project' }>; project: Project; toggle: string; selected: boolean; busy: boolean; agentLabel: string; onToggle(): void }) {
  const actions = useActions();
  const { project, selected } = props;
  const { count, collapsed } = props.row;
  const items = useProjectItems(project, count, props.busy, props.agentLabel);
  const Chevron = collapsed ? ChevronRight : ChevronDown;
  return (
    <ContextMenu.Root>
      <ContextMenu.Trigger asChild>
        <div className={cx('group relative flex h-8 items-center rounded-md hover:bg-secondary-hover', selected && 'bg-list-active hover:bg-list-active', project.archived && 'opacity-60')}>
          <button
            type="button"
            onClick={props.onToggle}
            aria-label={props.toggle}
            aria-expanded={!collapsed}
            className="flex h-8 w-7 shrink-0 items-center justify-center rounded-md text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
          >
            <Chevron className="size-3.5" />
          </button>
          <button
            type="button"
            onClick={() => actions.openProject(project.path)}
            aria-label={`打开项目 ${project.name}`}
            aria-current={selected ? 'page' : undefined}
            title={project.path}
            className="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-md pr-2 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="min-w-0 flex-1 truncate font-medium">{project.name}</span>
            {collapsed && (
              <span className="group-hover:invisible group-focus-within:invisible">
                <Hint>{count}</Hint>
              </span>
            )}
          </button>
          <div className="invisible absolute top-1 right-1 group-hover:visible group-focus-within:visible">
            <IconButton
              size="xs"
              label={`在项目 ${project.name} 目录新建会话`}
              tip={`在 ${project.name} 中直接开始 ${props.agentLabel} 会话`}
              disabled={props.busy || !project.exists}
              onClick={() => actions.startInDirectory(project.path)}
            >
              <Plus className="size-3.5" />
            </IconButton>
          </div>
        </div>
      </ContextMenu.Trigger>
      <ContextMenu.Portal>
        {/* 悬停才出现的「+」在这里也有，键盘和读屏用户不依赖悬停 */}
        <ContextMenu.Content className={menuContent}>
          <MenuItems menu={ContextMenu} items={items} />
        </ContextMenu.Content>
      </ContextMenu.Portal>
    </ContextMenu.Root>
  );
}

/** 侧栏最上面的「置顶」分区；拖动或菜单里的上移、下移调整顺序 */
function PinnedSection(props: {
  snapshot: Snapshot;
  tasks: Conversation[];
  selected: string | null;
  busy: boolean;
  now: number;
  collapsed: boolean;
  onToggle(): void;
}) {
  const { tasks } = props;
  const [dragging, setDragging] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ id: string; after: boolean } | null>(null);
  // 目标位置按挪走被拖的会话之后算，和后端 move_pin 一致；落回原位时返回 null
  const dropIndex = (): number | null => {
    if (!dragging || !drop) return null;
    const ids = tasks.map((task) => task.id);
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
    <section aria-label="置顶的会话">
      <SectionHeader label="置顶" collapsed={props.collapsed} onToggle={props.onToggle} />
      {!props.collapsed && (
        <div
          // 放在整个分组上：松手落在两行之间的空隙里也按横线指的位置挪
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
            if (to !== null) movePin(props.snapshot, dragging, to);
            endDrag();
          }}
        >
          {tasks.map((task, index) => (
            <div
              key={task.id}
              draggable
              onDragStart={(event) => {
                event.dataTransfer.effectAllowed = 'move';
                event.dataTransfer.setData('application/x-fay-pin', task.id);
                setDragging(task.id);
              }}
              onDragOver={(event) => {
                if (!dragging) return;
                event.preventDefault();
                event.dataTransfer.dropEffect = 'move';
                const rect = event.currentTarget.getBoundingClientRect();
                const after = event.clientY > rect.top + rect.height / 2;
                if (drop?.id !== task.id || drop.after !== after) setDrop({ id: task.id, after });
              }}
              onDragEnd={endDrag}
              className={cx(
                'rounded-md',
                dragging === task.id && 'opacity-50',
                target?.id === task.id && (target.after ? 'shadow-[inset_0_-2px_0_var(--color-ring)]' : 'shadow-[inset_0_2px_0_var(--color-ring)]'),
              )}
            >
              <ConversationRow
                task={task}
                selected={props.selected === task.id}
                inbox={false}
                busy={props.busy}
                now={props.now}
                snapshot={props.snapshot}
                showProject
                shortcut={index < 9 ? `⌘${index + 1}` : undefined}
              />
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

function ConversationRow(props: {
  task: Conversation;
  selected: boolean;
  inbox: boolean;
  busy: boolean;
  now: number;
  snapshot: Snapshot;
  /** 置顶和会话分区里的行不缩进，行尾显示项目名、时间放进悬停提示；项目分区里的行缩进，不重复项目名 */
  showProject: boolean;
  shortcut?: string;
}) {
  const actions = useActions();
  const { task, selected, showProject } = props;
  const items = useConversationItems(task, props.busy || task.archiving, props.snapshot);
  const project = projectName(props.snapshot, task) ?? '其他';
  const open = () => {
    if (props.inbox) {
      actions.openConversation(task.id);
      return;
    }
    actions.select(task.id);
    if (task.imported && !task.external) actions.resume(task.id);
  };
  const isPinned = props.snapshot.pins.includes(task.id);
  return (
    <ContextMenu.Root>
      <ContextMenu.Trigger asChild>
        <div className="group relative">
          <button
            type="button"
            onClick={open}
            aria-label={[task.title, showProject && project, task.agentLabel, task.statusLabel, task.unread && '未读', props.shortcut].filter(Boolean).join('，')}
            aria-current={selected ? 'true' : undefined}
            title={[task.title, `${project} · 最近活动 ${ago(task.lastActivityMs, props.now)}`, `${task.agentLabel} · ${task.statusLabel}`, task.request, task.branch, props.shortcut].filter(Boolean).join('\n')}
            className={cx(
              'flex h-8 w-full items-center gap-2 rounded-md px-2 text-left hover:bg-secondary-hover outline-none focus-visible:ring-2 focus-visible:ring-ring',
              selected && 'bg-list-active hover:bg-list-active',
            )}
          >
            {!showProject && <span className="size-3.5 shrink-0" />}
            <span
              className={cx(
                'min-w-0 flex-1 truncate',
                task.unread && 'font-semibold',
                !task.unread && !selected && 'opacity-90',
              )}
            >
              {task.title}
            </span>
            <span className={cx('flex shrink-0 items-center gap-1.5', !task.archived && 'group-hover:invisible')}>
              <RowIndicator status={task.status} unread={task.unread} pending={task.pending} />
              {/* 已归档的会话要按时间找，行尾仍然显示时间 */}
              {showProject && !task.archived ? (
                <span className="max-w-20 truncate text-xs text-muted-foreground">{project}</span>
              ) : (
                <Hint>{shortAgo(task.lastActivityMs, props.now)}</Hint>
              )}
            </span>
          </button>
          {/* 不进 Tab 顺序，免得每行多一个停顿；键盘和读屏用户用右键菜单或「⋯」菜单里的「置顶」 */}
          {!task.archived && (
            <div className="invisible absolute top-1/2 right-1 -translate-y-1/2 group-hover:visible">
              <IconButton
                size="xs"
                tabIndex={-1}
                label={isPinned ? '取消置顶' : '置顶'}
                onClick={() => fay.setPinned(task.id, !isPinned)}
              >
                {isPinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />}
              </IconButton>
            </div>
          )}
        </div>
      </ContextMenu.Trigger>
      <ContextMenu.Portal>
        <ContextMenu.Content className={menuContent}>
          <MenuItems menu={ContextMenu} items={items} />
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

const VIEWS = [
  { key: 'chat', label: '图形界面' },
  { key: 'terminal', label: '终端' },
];

function SettingsMenu(props: { snapshot: Snapshot; appearance: Appearance; setAppearance(value: Appearance): void }) {
  const actions = useActions();
  const importing = props.snapshot.importing;
  const [chat, setChat] = useState(false);
  useEffect(() => {
    fay.chatView().then(setChat, () => {});
  }, []);
  return (
    <DropdownMenu.Root>
      <Tip text="同步、外部 Claude Code、会话界面和外观">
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
          <DropdownMenu.Label className={menuLabel}>Claude 会话界面</DropdownMenu.Label>
          <DropdownMenu.RadioGroup
            value={chat ? 'chat' : 'terminal'}
            onValueChange={(value) => {
              const next = value === 'chat';
              fay
                .setChatView(next)
                .then(() => setChat(next))
                .catch((error: Error) => actions.showError(error.message));
            }}
          >
            {VIEWS.map((item) => (
              <DropdownMenu.RadioItem key={item.key} value={item.key} className={menuItem}>
                <span className="w-3 text-center">{(chat ? 'chat' : 'terminal') === item.key ? '✓' : ''}</span>
                {item.label}
              </DropdownMenu.RadioItem>
            ))}
          </DropdownMenu.RadioGroup>
          <div className="max-w-52 px-2 pb-1 text-xs text-muted-foreground">对之后打开的会话生效；已经开着的，在会话的「⋯」菜单里切换</div>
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
