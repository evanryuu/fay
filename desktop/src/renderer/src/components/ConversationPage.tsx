import { useEffect, useRef, useState, type ReactNode } from 'react';
import { DropdownMenu } from 'radix-ui';
import { Ellipsis, FolderClosed, GitBranch, SquareTerminal } from 'lucide-react';
import type { Conversation, Snapshot } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import * as terminals from '../terminals';
import { ConversationDropdownItems } from './ConversationMenu';
import { RowIndicator } from './status';
import { Button, Tip, menuContent } from './ui';

/** 会话类页面共用的单行头部：左边标题和来源，右边操作；高度固定，切换会话时不跳 */
function PageHeader({ heading, children }: { heading: ReactNode; children?: ReactNode }) {
  return (
    <header className="flex h-12 shrink-0 items-center gap-3 border-b border-border pr-3 pl-5">
      <div className="min-w-0 flex-1">{heading}</div>
      {children}
    </header>
  );
}

const baseName = (path: string) => path.split('/').filter(Boolean).pop() ?? path;

/** 标题后面跟着目录和分支；note 替换分支位置，用在归档、外部这类没有分支可看的页面 */
function Heading({ task, note, snapshot }: { task: Conversation; note?: string; snapshot: Snapshot }) {
  const actions = useActions();
  const parent = task.parent ? snapshot.tasks.find((item) => item.id === task.parent) : undefined;
  return (
    <div className="flex min-w-0 items-center gap-3">
      <h1 className="min-w-0 truncate text-[13px] font-semibold">{task.title}</h1>
      {parent && (
        <Button size="xs" title="打开派发这个会话的父会话" onClick={() => actions.openConversation(parent.id)}>
          派发自 {parent.title}
        </Button>
      )}
      <Tip text={`终端工作目录：${task.worktree}`}>
        <span className="flex max-w-56 shrink-0 items-center gap-1 text-xs text-muted-foreground">
          <FolderClosed className="size-3.5 shrink-0" />
          <span className="min-w-0 truncate">{baseName(task.worktree)}</span>
        </span>
      </Tip>
      <span className="flex min-w-0 flex-1 items-center gap-1 text-xs text-muted-foreground">
        {!note && <GitBranch className="size-3.5 shrink-0" />}
        <span className="min-w-0 truncate">{note ?? task.branch}</span>
      </span>
    </div>
  );
}

function MoreMenu({ task, busy }: { task: Conversation; busy: boolean }) {
  return (
    <DropdownMenu.Root>
      <Tip text="会话操作">
        <DropdownMenu.Trigger asChild>
          <Button size="sm" aria-label="会话操作" className="aspect-square px-0">
            <Ellipsis className="size-4" />
          </Button>
        </DropdownMenu.Trigger>
      </Tip>
      <DropdownMenu.Portal>
        <DropdownMenu.Content align="end" sideOffset={4} className={menuContent}>
          <ConversationDropdownItems task={task} busy={busy} />
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

/** 已归档和外部会话显示保存下来的正文 */
function Transcript({ task, label }: { task: Conversation; label: string }) {
  const [text, setText] = useState('正在读取已保存的对话…');
  const actions = useActions();
  useEffect(() => {
    let live = true;
    fay
      .transcript(task.id)
      .then((value) => live && setText(value))
      .catch((error: Error) => {
        if (!live) return;
        setText('无法读取已保存的对话。');
        actions.showError(error.message);
      });
    return () => {
      live = false;
    };
    // 外部会话每次有新事件都会刷新预览，重新读一遍正文
  }, [task.id, task.preview, task.archived, actions]);
  return (
    <pre
      aria-label={label}
      tabIndex={0}
      className="h-full overflow-auto font-sans text-[13px] leading-relaxed whitespace-pre-wrap select-text outline-none"
    >
      {text}
    </pre>
  );
}

function TerminalPane({ task }: { task: Conversation }) {
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!host.current) return;
    return terminals.show(task.id, task.run, host.current);
  }, [task.id, task.run]);
  return <div ref={host} className="min-h-0 flex-1 overflow-hidden py-2 pl-4" aria-label="Agent 终端" />;
}

function Stopped({ task }: { task: Conversation }) {
  const actions = useActions();
  return (
    <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-4 p-8">
      <SquareTerminal className="size-8 text-muted-foreground" />
      <div className="max-w-md text-center text-muted-foreground">
        {task.imported
          ? '这是导入的历史会话。打开后会在原目录恢复 CLI，不会创建新的 worktree。'
          : '会话已停止，worktree 和 CLI 历史记录都还在。'}
      </div>
      <Button variant="primary" onClick={() => actions.resume(task.id)}>
        打开 CLI 会话
      </Button>
    </div>
  );
}

export function ConversationPage({ task, snapshot }: { task: Conversation; snapshot: Snapshot }) {
  const actions = useActions();
  const busy = task.archiving || snapshot.tasks.some((item) => item.archiving);

  if (task.archived) {
    return (
      <div className="flex h-full min-h-0 flex-col">
        <PageHeader heading={<Heading task={task} snapshot={snapshot} note={task.finished ? '已完成并归档 · 只读' : '已归档 · 只读'} />}>
          <MoreMenu task={task} busy={busy} />
          <Button variant="outline" size="sm" onClick={() => actions.unarchive(task.id)}>
            取消归档
          </Button>
        </PageHeader>
        <div className="min-h-0 flex-1 px-5 py-4">
          <Transcript task={task} label="已归档对话正文" />
        </div>
      </div>
    );
  }

  if (task.external) {
    return (
      <div className="flex h-full min-h-0 flex-col">
        <PageHeader heading={<Heading task={task} snapshot={snapshot} note="外部 Claude Code" />}>
          <MoreMenu task={task} busy={busy} />
          <Button variant="outline" size="sm" onClick={() => actions.resumeExternal(task.id)}>
            在 Fay 中继续…
          </Button>
        </PageHeader>
        <div className="px-5 py-3 text-[13px] text-muted-foreground">
          {task.status === 'Waiting'
            ? '请回到原应用处理授权。Fay 会自动同步后续状态。'
            : '此会话来自其他应用。查看记录不会启动新的 Agent。'}
        </div>
        <div className="min-h-0 flex-1 px-5 pb-4">
          <Transcript task={task} label="外部会话正文" />
        </div>
      </div>
    );
  }

  if (task.archiving) {
    return <div className="flex h-full items-center justify-center">正在保存会话并停止终端…</div>;
  }

  const active = task.status === 'Running' || task.status === 'Waiting';
  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader heading={<Heading task={task} snapshot={snapshot} />}>
        {active && (
          <span className="flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
            <RowIndicator status={task.status} unread={false} pending={false} />
            {task.statusLabel}
          </span>
        )}
        <MoreMenu task={task} busy={busy} />
      </PageHeader>
      <div className="flex min-h-0 flex-1 flex-col">
        {task.attached && <TerminalPane task={task} />}
        {!task.running && <Stopped task={task} />}
      </div>
    </div>
  );
}
