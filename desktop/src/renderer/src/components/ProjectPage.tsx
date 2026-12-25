import { useState, type DragEvent, type ReactNode } from 'react';
import { ContextMenu, DropdownMenu } from 'radix-ui';
import { Ellipsis, FileText, FolderClosed, Pencil, Plus, SquarePen, Trash2, X } from 'lucide-react';
import type { Conversation, Project, ProjectFile, ProjectMemory, Snapshot } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import { hasContent } from '../projects';
import { archiving } from '../store';
import { shortAgo } from '../time';
import { useConversationItems } from './ConversationMenu';
import { PageHeader } from './ConversationPage';
import { useDialogs, type Form } from './dialogs';
import { MenuItems, type MenuEntry } from './MenuItems';
import { RowIndicator } from './status';
import { Button, IconButton, cx, menuContent } from './ui';

// 没保存的说明放在外面，离开页面再回来还在
const drafts = new Map<string, string>();

/** 保存失败时重新打开表单，写好的内容还在，原因显示在表单里 */
function useSubmit() {
  const dialogs = useDialogs();
  return async (form: Form, apply: (values: Record<string, string>) => Promise<void>) => {
    let current = form;
    for (;;) {
      const values = await dialogs.form(current);
      if (!values) return;
      try {
        await apply(values);
        return;
      } catch (failure) {
        current = {
          ...form,
          help: `没有保存：${(failure as Error).message}`,
          fields: form.fields.map((field) => ({ ...field, value: values[field.name] })),
        };
      }
    }
  };
}

/** 侧栏右键菜单和项目页「⋯」菜单是同一份 */
export function useProjectItems(project: Project, conversations: number, busy: boolean, agentLabel: string): MenuEntry[] {
  const actions = useActions();
  const submit = useSubmit();
  const { path } = project;
  const run = (change: Promise<void>) => change.catch((failure: Error) => actions.showError(failure.message));
  const items: MenuEntry[] = [
    { label: `在此目录开始 ${agentLabel} 会话`, disabled: busy || !project.exists, run: () => actions.startInDirectory(path) },
    { label: project.git ? '新会话（独立 worktree）…' : '新会话…', disabled: busy || !project.exists, run: () => actions.newConversation(path) },
    'separator',
    {
      label: '重命名项目…',
      run: () =>
        submit(
          { title: '重命名项目', fields: [{ name: 'name', label: '项目名称', value: project.name }], help: '只改 Fay 里显示的名称，文件夹不动。留空就用文件夹名。', confirm: '重命名' },
          (values) => fay.renameProject(path, values.name),
        ),
    },
    { label: '复制项目路径', run: () => navigator.clipboard.writeText(path) },
    { label: '在访达中显示', disabled: !project.exists, run: () => fay.revealPath(path) },
    'separator',
    { label: project.archived ? '取消归档项目' : '归档项目', run: () => run(fay.archiveProject(path, !project.archived)) },
  ];
  if (project.added && conversations === 0 && !hasContent(project) && !project.archived) items.push({ label: '从侧栏移除', run: () => run(fay.removeProject(path)) });
  return items;
}

function Section({ title, action, children }: { title: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={title} className="flex flex-col gap-2">
      <div className="flex h-6 items-center justify-between">
        <h2 className="text-xs font-medium text-muted-foreground">{title}</h2>
        {action}
      </div>
      {children}
    </section>
  );
}

const empty = 'text-xs leading-relaxed text-muted-foreground';

function Instructions({ project, limit }: { project: Project; limit: number }) {
  const { path } = project;
  const actions = useActions();
  const [text, setText] = useState<string | null>(() => drafts.get(path) ?? null);
  const [saving, setSaving] = useState(false);
  const type = (value: string | null) => {
    if (value === null) drafts.delete(path);
    else drafts.set(path, value);
    setText(value);
  };
  const save = async () => {
    if (text === null) return;
    setSaving(true);
    try {
      await fay.setProjectInstructions(path, text);
      type(null);
    } catch (failure) {
      actions.showError((failure as Error).message);
    } finally {
      setSaving(false);
    }
  };
  if (text !== null) {
    const length = [...text.trim()].length;
    return (
      <Section title="说明">
        <textarea
          autoFocus
          rows={12}
          value={text}
          disabled={saving}
          aria-label="项目说明"
          placeholder="例如：提交信息用中文；改接口前先看 docs/api.md；发布前要跑 e2e"
          onChange={(event) => type(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && event.metaKey) void save();
          }}
          className="w-full resize-y rounded-md border border-input bg-background px-2.5 py-2 text-[13px] leading-relaxed outline-none select-text placeholder:text-muted-foreground focus:ring-2 focus:ring-ring"
        />
        <div className="flex items-center gap-2">
          <span className={cx('flex-1 text-xs', length > limit ? 'text-danger' : 'text-muted-foreground')}>
            {length} / {limit}
          </span>
          <Button size="sm" disabled={saving} onClick={() => type(null)}>
            取消
          </Button>
          <Button size="sm" variant="primary" disabled={saving || length > limit} onClick={save}>
            保存
          </Button>
        </div>
      </Section>
    );
  }
  return (
    <Section
      title="说明"
      action={
        <Button size="xs" className="-mr-1.5" aria-label={project.instructions ? '编辑项目说明' : '写项目说明'} onClick={() => type(project.instructions)}>
          {project.instructions ? '编辑' : '写说明'}
        </Button>
      }
    >
      {project.instructions ? (
        <div className="max-h-72 overflow-y-auto text-[13px] leading-relaxed break-words whitespace-pre-wrap select-text">{project.instructions}</div>
      ) : (
        <div className={empty}>写下这个项目的约定和背景，项目里的每个会话都会按它做。</div>
      )}
    </Section>
  );
}

const baseName = (path: string) => path.split('/').filter(Boolean).pop() ?? path;

function Files({ project }: { project: Project }) {
  const { path, files } = project;
  const actions = useActions();
  const dialogs = useDialogs();
  const submit = useSubmit();
  const run = (change: Promise<void>) => change.catch((failure: Error) => actions.showError(failure.message));
  const pick = async () => {
    const picked = await fay.pickPaths('添加资料');
    if (picked.length > 0) await run(fay.addProjectFiles(path, picked));
  };
  const paste = () =>
    submit(
      {
        title: '添加文字资料',
        fields: [
          { name: 'title', label: '名称', placeholder: '例如：交易口径说明', required: true },
          { name: 'text', label: '内容', rows: 10, required: true },
        ],
        confirm: '添加',
      },
      (values) => fay.addProjectText(path, values.title, values.text),
    );
  const remove = async (file: ProjectFile) => {
    if (
      file.pasted &&
      !(await dialogs.confirm({ title: `删除「${baseName(file.path)}」？`, message: '这份文字只存在 Fay 里，删除后找不回来。', confirm: '删除', cancel: '取消' }))
    )
      return;
    await run(fay.removeProjectFile(path, file.path));
  };
  const drop = (event: DragEvent) => {
    event.preventDefault();
    const dropped = [...event.dataTransfer.files].map((file) => fay.pathForFile(file)).filter(Boolean);
    if (dropped.length > 0) void run(fay.addProjectFiles(path, dropped));
  };
  return (
    <div onDragOver={(event) => event.preventDefault()} onDrop={drop}>
      <Section
        title="资料"
        action={
          <DropdownMenu.Root>
            <DropdownMenu.Trigger asChild>
              <Button size="xs" aria-label="添加资料" className="-mr-1.5 aspect-square px-0">
                <Plus className="size-3.5" />
              </Button>
            </DropdownMenu.Trigger>
            <DropdownMenu.Portal>
              <DropdownMenu.Content align="end" sideOffset={4} className={menuContent}>
                <MenuItems
                  menu={DropdownMenu}
                  items={[
                    { label: '文件或文件夹…', run: pick },
                    { label: '粘贴文字…', run: paste },
                  ]}
                />
              </DropdownMenu.Content>
            </DropdownMenu.Portal>
          </DropdownMenu.Root>
        }
      >
        {files.length === 0 && <div className={empty}>设计文档、接口说明、数据口径都可以放这里，也可以把文件拖进来。Agent 需要时会去读，原文件不会被复制。</div>}
        <ul className="flex flex-col">
          {files.map((file) => (
            <li key={file.path} className="group -mx-2 flex items-center rounded-md hover:bg-secondary-hover">
              <button
                type="button"
                title={`${file.path}\n点击在访达中显示`}
                disabled={!file.exists}
                onClick={() => fay.revealPath(file.path)}
                className="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-md px-2 text-left text-[13px] outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                {file.directory ? <FolderClosed className="size-4 shrink-0 text-muted-foreground" /> : <FileText className="size-4 shrink-0 text-muted-foreground" />}
                <span className={cx('min-w-0 flex-1 truncate', !file.exists && 'text-muted-foreground line-through')}>{baseName(file.path)}</span>
                {!file.exists && <span className="shrink-0 text-xs text-warning">找不到了</span>}
              </button>
              <IconButton size="xs" label={`移除资料 ${baseName(file.path)}`} tip="移除" className="mr-1 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100" onClick={() => remove(file)}>
                <X className="size-3.5" />
              </IconButton>
            </li>
          ))}
        </ul>
      </Section>
    </div>
  );
}

function Memories({ project, snapshot, now }: { project: Project; snapshot: Snapshot; now: number }) {
  const { path, memories } = project;
  const actions = useActions();
  const submit = useSubmit();
  const edit = (memory?: ProjectMemory) =>
    submit(
      {
        title: memory ? '修改记忆' : '添加记忆',
        fields: [{ name: 'text', label: '记忆', value: memory?.text, rows: 4, placeholder: '例如：侧边对话走 /side-chats 接口', required: true }],
        help: '一条说一件事，200 字以内。',
        confirm: '保存',
      },
      (values) => fay.rememberProject(path, values.text, memory?.id),
    );
  return (
    <Section
      title={memories.length > 0 ? `记忆 ${memories.length}` : '记忆'}
      action={
        <IconButton size="xs" label="添加记忆" className="-mr-1.5" onClick={() => edit()}>
          <Plus className="size-3.5" />
        </IconButton>
      }
    >
      {memories.length === 0 && <div className={empty}>会话定下的方案、你的偏好、踩过的坑会自动记在这里，项目里的其他会话都能看到。</div>}
      <ul className="flex flex-col gap-1">
        {[...memories].reverse().map((memory) => {
          const source = snapshot.tasks.find((task) => task.id === memory.task_id);
          return (
            <li key={memory.id} className="group relative -mx-2 rounded-md px-2 py-1.5 hover:bg-secondary-hover">
              <div className="text-[13px] leading-relaxed break-words select-text">{memory.text}</div>
              <div className="flex h-6 items-center gap-1.5 text-xs text-muted-foreground">
                <span className="shrink-0">{shortAgo(memory.at_ms, now)}</span>
                <span>·</span>
                {source ? (
                  <button
                    type="button"
                    title="打开记下这条的会话"
                    onClick={() => actions.openConversation(source.id)}
                    className="min-w-0 truncate rounded-sm outline-none hover:text-foreground hover:underline focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    {source.title}
                  </button>
                ) : (
                  <span className="truncate">{memory.task_id ? '已经不在的会话' : '你写的'}</span>
                )}
                <span className="ml-auto flex shrink-0 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100">
                  <IconButton size="xs" label={`修改记忆：${memory.text}`} tip="修改" onClick={() => edit(memory)}>
                    <Pencil className="size-3" />
                  </IconButton>
                  <IconButton
                    size="xs"
                    label={`删除记忆：${memory.text}`}
                    tip="删除"
                    onClick={() => fay.forgetProject(path, memory.id).catch((failure: Error) => actions.showError(failure.message))}
                  >
                    <Trash2 className="size-3" />
                  </IconButton>
                </span>
              </div>
            </li>
          );
        })}
      </ul>
    </Section>
  );
}

function ConversationItem({ task, snapshot, busy, now }: { task: Conversation; snapshot: Snapshot; busy: boolean; now: number }) {
  const actions = useActions();
  const items = useConversationItems(task, busy || task.archiving, snapshot);
  return (
    <ContextMenu.Root>
      <ContextMenu.Trigger asChild>
        <button
          type="button"
          onClick={() => actions.openConversation(task.id)}
          className="flex w-full items-center gap-3 rounded-md px-3 py-2.5 text-left outline-none hover:bg-secondary-hover focus-visible:ring-2 focus-visible:ring-ring"
        >
          <span className={cx('min-w-0 flex-1 truncate', task.unread && 'font-semibold')}>{task.title}</span>
          <RowIndicator status={task.status} unread={task.unread} pending={task.pending} />
          <span className="shrink-0 text-xs text-muted-foreground">
            {task.archived ? '已归档' : task.statusLabel} · {shortAgo(task.lastActivityMs, now)}
          </span>
        </button>
      </ContextMenu.Trigger>
      <ContextMenu.Portal>
        <ContextMenu.Content className={menuContent}>
          <MenuItems menu={ContextMenu} items={items} />
        </ContextMenu.Content>
      </ContextMenu.Portal>
    </ContextMenu.Root>
  );
}

export function ProjectPage({ project, snapshot, now, agentLabel }: { project: Project; snapshot: Snapshot; now: number; agentLabel: string }) {
  const actions = useActions();
  const [showArchived, setShowArchived] = useState(false);
  const busy = snapshot.creating || archiving(snapshot);
  const members = snapshot.tasks.filter((task) => task.project === project.path);
  const open = members.filter((task) => !task.archived);
  const archived = members.length - open.length;
  const items = useProjectItems(project, open.length, busy, agentLabel);
  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader
        heading={
          <div className="flex min-w-0 items-center gap-2.5">
            <h1 className="min-w-0 truncate text-[13px] font-semibold">{project.name}</h1>
            <span className="min-w-0 truncate text-xs text-muted-foreground select-text">{project.path}</span>
          </div>
        }
      >
        <div className="flex shrink-0 items-center gap-0.5">
          <DropdownMenu.Root>
            <DropdownMenu.Trigger asChild>
              <Button size="sm" aria-label="项目操作" className="aspect-square px-0">
                <Ellipsis className="size-4" />
              </Button>
            </DropdownMenu.Trigger>
            <DropdownMenu.Portal>
              <DropdownMenu.Content align="end" sideOffset={4} className={menuContent}>
                <MenuItems menu={DropdownMenu} items={items} />
              </DropdownMenu.Content>
            </DropdownMenu.Portal>
          </DropdownMenu.Root>
        </div>
      </PageHeader>
      <div className="flex min-h-0 flex-1">
        <div className="min-w-0 flex-1 overflow-y-auto px-4 py-6">
          <div className="mx-auto flex max-w-[760px] flex-col gap-4">
            {!project.exists && <div className="mx-3 text-[13px] text-warning">这个文件夹已经不在了，不能在里面开新会话。</div>}
            {project.archived && (
              <div className="mx-3 flex items-center gap-3 rounded-md bg-muted px-3 py-2 text-[13px]">
                <span className="flex-1">项目已归档，侧栏里不再列出。</span>
                <Button size="sm" variant="outline" onClick={() => fay.archiveProject(project.path, false).catch((failure: Error) => actions.showError(failure.message))}>
                  取消归档
                </Button>
              </div>
            )}
            <div className="flex items-center gap-2 px-3">
              <h2 className="flex-1 text-xl font-semibold">会话</h2>
              <Button variant="primary" disabled={busy || !project.exists} onClick={() => actions.newConversation(project.path)}>
                <SquarePen className="size-4" />
                新会话
              </Button>
            </div>
            <div className="flex flex-col">
              {open.length === 0 && <div className="px-3 py-2 text-[13px] text-muted-foreground">还没有会话。新会话会自动带上右边的说明、资料和记忆。</div>}
              {(showArchived ? members : open).map((task) => (
                <ConversationItem key={task.id} task={task} snapshot={snapshot} busy={busy} now={now} />
              ))}
              {archived > 0 && (
                <Button size="sm" className="mt-1 ml-1 self-start text-muted-foreground" aria-expanded={showArchived} onClick={() => setShowArchived(!showArchived)}>
                  {showArchived ? '收起已归档的会话' : `已归档的会话 ${archived} 个`}
                </Button>
              )}
            </div>
          </div>
        </div>
        <aside aria-label="项目内容" className="flex w-[340px] shrink-0 flex-col gap-6 overflow-y-auto border-l border-border bg-sidebar p-5">
          <Instructions project={project} limit={snapshot.projectInstructionsLimit} />
          <Files project={project} />
          <Memories project={project} snapshot={snapshot} now={now} />
          <div className="mt-auto text-xs leading-relaxed text-muted-foreground">Claude 会话开始时会收到这些内容，有改动时下一轮再收到一次。Codex 和 pi 只在启动时收到，也不会自动记记忆。</div>
        </aside>
      </div>
    </div>
  );
}
