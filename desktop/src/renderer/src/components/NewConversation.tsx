import { useEffect, useRef } from 'react';
import { DropdownMenu } from 'radix-ui';
import { Bot, ChevronDown, FolderClosed, ListTodo, LoaderCircle, Settings2 } from 'lucide-react';
import type { AgentKind, Draft, Snapshot, Todos } from '@shared/types';
import { Button, Tip, menuContent, menuItem } from './ui';

interface Props {
  snapshot: Snapshot;
  draft: Draft;
  setDraft(update: Partial<Draft>): void;
  optionsOpen: boolean;
  setOptionsOpen(open: boolean): void;
  canCancel: boolean;
  onCancel(): void;
  onSubmit(): void;
  onPickRepository(): void;
  onChooseAgent(agent: AgentKind): void;
  /** 每次打开表单时变化，用来把焦点放回任务输入框 */
  focusKey: number;
  todos: Todos | null;
  createRequirement: boolean;
  setCreateRequirement(value: boolean): void;
  /** 同一个任务同时跑几份，每份一个 worktree */
  copies: number;
  setCopies(value: number): void;
}

/** 普通文件夹建不了 worktree，Agent 直接在文件夹里工作，也就不能同时跑几份 */
export function runsInPlace(snapshot: Snapshot, repository: string): boolean {
  const path = repository.trim();
  return path !== '' && snapshot.projects.find((item) => item.path === path)?.git === false;
}

/** 表单顶部：说明会话建好后会关联到哪条待办，或者哪条 Slack 待办算处理完 */
function PendingTodo({ todos, creating }: { todos: Todos; creating: boolean }) {
  const slack = !todos.pending && todos.pendingSlack;
  if (!todos.pending && !slack) return null;
  return (
    <div className="flex items-center gap-3 rounded-md bg-muted px-3 py-2">
      <ListTodo className="size-4 shrink-0 text-muted-foreground" />
      <span className="min-w-0 flex-1 truncate text-[13px]">
        {todos.pending ? `将关联到 ${todos.pending.tracker}：${todos.pending.title}` : `会话建好后，这条 Slack 待办算处理完：${todos.pendingSlack}`}
      </span>
      <Button size="sm" disabled={creating} onClick={() => window.fay.releaseTodo(Boolean(slack), false)}>
        {todos.pending ? '取消关联' : '保留待办'}
      </Button>
    </div>
  );
}

const baseName = (path: string) => path.split('/').filter(Boolean).pop() ?? path;

function Field(props: { label: string; value: string; placeholder?: string; onChange(value: string): void; disabled: boolean }) {
  const { label, value, placeholder, onChange, disabled } = props;
  return (
    <label className="flex items-center gap-3">
      <span className="w-28 shrink-0 text-[13px]">{label}</span>
      <input
        aria-label={label}
        value={value}
        placeholder={placeholder}
        disabled={disabled}
        onChange={(event) => onChange(event.target.value)}
        className="h-7 min-w-0 flex-1 rounded-md border border-input bg-background px-2 text-[13px] outline-none focus:ring-2 focus:ring-ring disabled:opacity-50"
      />
    </label>
  );
}

export function NewConversation(props: Props) {
  const { draft, snapshot } = props;
  const creating = snapshot.creating;
  const prompt = useRef<HTMLTextAreaElement>(null);
  const repository = draft.repository.trim();
  const project = baseName(repository);
  const agentLabel = snapshot.agents.find((agent) => agent.kind === draft.agent)?.label ?? draft.agent;
  const inPlace = runsInPlace(snapshot, repository);

  useEffect(() => {
    prompt.current?.focus();
  }, [props.focusKey]);

  return (
    <div
      className="flex h-full min-h-0 flex-col items-center overflow-y-auto px-8 py-12"
      onKeyDown={(event) => {
        if (event.key === 'Escape' && props.canCancel && !creating) {
          event.stopPropagation();
          props.onCancel();
        }
      }}
    >
      <div className="my-auto flex w-full max-w-[704px] shrink-0 flex-col gap-4">
        <h1 className="pb-2 text-center text-2xl font-semibold">
          {repository ? `在 ${project} 里做什么？` : '要让 Agent 做什么？'}
        </h1>
        {props.todos && <PendingTodo todos={props.todos} creating={creating} />}
        <div className="w-full rounded-[18px] border border-input bg-background shadow-sm">
          <div className="px-4 pt-3">
            <textarea
              ref={prompt}
              aria-label="任务"
              value={draft.prompt}
              disabled={creating}
              placeholder="描述你希望 Agent 完成的任务和验收要求…"
              onChange={(event) => props.setDraft({ prompt: event.target.value })}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && event.metaKey) props.onSubmit();
              }}
              className="h-32 w-full resize-none bg-transparent text-[13px] leading-relaxed outline-none placeholder:text-muted-foreground select-text"
            />
          </div>
          <div className="flex items-center gap-1 p-2">
            <Tip text={repository ? `${repository}\n点击更换项目` : '选择项目文件夹'}>
              <Button size="sm" disabled={creating} onClick={props.onPickRepository}>
                <FolderClosed className="size-4" />
                {repository ? project : '选择项目…'}
              </Button>
            </Tip>
            <DropdownMenu.Root>
              <DropdownMenu.Trigger asChild>
                <Button size="sm" disabled={creating} aria-label={`Agent：${agentLabel}`}>
                  <Bot className="size-4" />
                  {agentLabel}
                  <ChevronDown className="size-3.5 text-muted-foreground" />
                </Button>
              </DropdownMenu.Trigger>
              <DropdownMenu.Portal>
                <DropdownMenu.Content align="start" sideOffset={4} className={menuContent}>
                  <DropdownMenu.RadioGroup value={draft.agent} onValueChange={(value) => props.onChooseAgent(value as AgentKind)}>
                    {snapshot.agents.map((agent) => (
                      <DropdownMenu.RadioItem key={agent.kind} value={agent.kind} className={menuItem}>
                        <span className="w-3 text-center">{agent.kind === draft.agent ? '✓' : ''}</span>
                        {agent.label}
                      </DropdownMenu.RadioItem>
                    ))}
                  </DropdownMenu.RadioGroup>
                </DropdownMenu.Content>
              </DropdownMenu.Portal>
            </DropdownMenu.Root>
            <Tip text={inPlace ? '名称和 CLI 路径' : '名称、起始分支、同时跑几份和 CLI 路径'}>
              <Button
                size="sm"
                disabled={creating}
                selected={props.optionsOpen}
                aria-pressed={props.optionsOpen}
                aria-label={props.optionsOpen ? '收起高级设置' : '展开高级设置'}
                className="aspect-square px-0"
                onClick={() => props.setOptionsOpen(!props.optionsOpen)}
              >
                <Settings2 className="size-4" />
              </Button>
            </Tip>
            <div className="flex-1" />
            {props.canCancel && (
              <Tip text="回到刚才的会话 · Esc">
                <Button size="sm" disabled={creating} onClick={props.onCancel}>
                  取消
                </Button>
              </Tip>
            )}
            <Button size="sm" variant="primary" disabled={creating} onClick={props.onSubmit}>
              {creating && <LoaderCircle className="size-3.5 animate-spin motion-reduce:animate-none" />}
              {creating ? (inPlace ? '正在启动…' : '正在创建 worktree…') : !inPlace && props.copies > 1 ? `开始 ${props.copies} 份任务` : '开始任务'}
            </Button>
          </div>
        </div>
        {inPlace && (
          <div className="px-1 text-xs text-muted-foreground">{project} 不是 Git 仓库，Agent 会直接在这个文件夹里工作，不新建 worktree。</div>
        )}
        {props.optionsOpen && (
          <div className="flex w-full flex-col gap-3 rounded-xl bg-muted p-4">
            <Field label="自定义名称" value={draft.title} placeholder="例如：为登录页添加测试" disabled={creating} onChange={(title) => props.setDraft({ title })} />
            {!inPlace && <Field label="起始分支" value={draft.base} disabled={creating} onChange={(base) => props.setDraft({ base })} />}
            {!inPlace && (
              <div className="flex items-center gap-3">
                <span id="copies-label" className="w-28 shrink-0 text-[13px]">
                  同时跑几份
                </span>
                <div role="group" aria-labelledby="copies-label" className="flex gap-1">
                  {[1, 2, 3].map((count) => (
                    <Button
                      key={count}
                      size="sm"
                      variant="outline"
                      aria-pressed={props.copies === count}
                      selected={props.copies === count}
                      className={props.copies === count ? 'border-foreground!' : undefined}
                      disabled={creating}
                      onClick={() => props.setCopies(count)}
                    >
                      {count} 份
                    </Button>
                  ))}
                </div>
              </div>
            )}
            <Field
              label="CLI 路径"
              value={draft.executable}
              placeholder="选择或输入 CLI 可执行文件的绝对路径"
              disabled={creating}
              onChange={(executable) => props.setDraft({ executable })}
            />
            <div className="text-xs text-muted-foreground">
              名称默认取任务第一行。{!inPlace && '新 worktree 不包含原目录未提交的修改。'}
              {!inPlace && props.copies > 1 && `每份各用一个 worktree，名称前标「方案 1」到「方案 ${props.copies}」；跑完在各自的改动面板里比较，留下满意的那份。需求单和待办只关联到方案 1。`}
            </div>
          </div>
        )}
        {props.todos?.meegle && !props.todos.pending && (
          <div className="flex flex-col gap-1 px-1">
            <label className="flex items-center gap-2 text-[13px]">
              <input
                type="checkbox"
                checked={props.createRequirement}
                disabled={creating}
                onChange={(event) => props.setCreateRequirement(event.target.checked)}
                className="size-4 accent-primary"
              />
              同时在 Meegle 建需求单
            </label>
            <div className="pl-6 text-xs text-muted-foreground">
              用任务第一行做标题、任务内容做描述，照需求模板建单并关联到这个会话，团队成员都能看到。
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
