import { Fragment, useEffect, useMemo, useRef, useState } from 'react';
import { MessageSquarePlus, MessageSquareText, RefreshCw, X } from 'lucide-react';
import { toast } from 'sonner';
import type { ChangedFile, Changes, Conversation, DiffLine, FileDiff } from '@shared/types';
import { fay } from '../api';
import * as chats from '../chats';
import * as terminals from '../terminals';
import { Split } from './Split';
import { useTurnEnded } from './turns';
import { Button, IconButton, Tip, cx } from './ui';

/** 一条审查意见；side 和 end 用来在差异里找到它挂在哪一行后面，文件级意见两者都是 null */
interface Note {
  id: number;
  path: string;
  where: string;
  snippet: string[];
  text: string;
  side: 'old' | 'new' | null;
  end: number | null;
}

/** 每个会话的审查状态：收起面板、切换会话再回来时，选中的文件和没发出去的意见都还在 */
interface Remembered {
  selected: string | null;
  notes: Note[];
}
const remembered = new Map<string, Remembered>();
let nextNote = 1;

const STATUS: Record<ChangedFile['status'], { letter: string; word: string; color: string }> = {
  A: { letter: 'A', word: '新增', color: 'text-success' },
  M: { letter: 'M', word: '修改', color: 'text-warning' },
  D: { letter: 'D', word: '删除', color: 'text-danger' },
  R: { letter: 'R', word: '改名', color: 'text-info' },
  T: { letter: 'T', word: '类型变化', color: 'text-warning' },
};

const added = 'bg-[color-mix(in_srgb,var(--success)_13%,transparent)]';
const removed = 'bg-[color-mix(in_srgb,var(--danger)_13%,transparent)]';
const mono = "font-['SF_Mono',Menlo,Monaco,monospace] text-xs leading-5";

const splitPath = (path: string) => {
  const at = path.lastIndexOf('/');
  return at < 0 ? { name: path, dir: '' } : { name: path.slice(at + 1), dir: path.slice(0, at) };
};

/** 选中的几行在哪：有新文件的行号就用新文件的，全是删除的行就用原文件的 */
function describe(lines: DiffLine[]): { where: string; side: 'old' | 'new'; end: number } {
  const span = (numbers: number[]) => {
    const first = numbers[0];
    const last = numbers[numbers.length - 1];
    return first === last ? `第 ${first} 行` : `第 ${first}–${last} 行`;
  };
  const fresh = lines.map((line) => line.new).filter((n): n is number => n !== null);
  if (fresh.length) return { where: span(fresh), side: 'new', end: fresh[fresh.length - 1] };
  const old = lines.map((line) => line.old).filter((n): n is number => n !== null);
  return { where: `原文件${span(old)}（已删除）`, side: 'old', end: old[old.length - 1] };
}

/** 意见拼成一段发给 Agent 的话；代码片段最多带 12 行，Agent 自己会去读完整文件 */
function compose(notes: Note[]): string {
  const parts = notes.map((note, index) => {
    const head = `${index + 1}. ${note.path} ${note.where}`;
    const snippet = note.snippet.length
      ? `\n\`\`\`diff\n${note.snippet.slice(0, 12).join('\n')}${note.snippet.length > 12 ? '\n…' : ''}\n\`\`\``
      : '';
    return `${head}${snippet}\n意见：${note.text}`;
  });
  return `请按下面的审查意见修改代码：\n\n${parts.join('\n\n')}`;
}

function NoteCard({ note, onRemove }: { note: Note; onRemove: () => void }) {
  return (
    <div className="mx-3 my-1.5 flex items-start gap-2 rounded-md border border-border bg-background px-2.5 py-2 font-sans text-[13px]">
      <MessageSquareText className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" />
      <div className="min-w-0 flex-1">
        <div className="text-xs text-muted-foreground">{note.where}</div>
        <div className="break-words whitespace-pre-wrap select-text">{note.text}</div>
      </div>
      <IconButton size="xs" label={`删除意见：${note.where}`} tip="删除这条意见" onClick={onRemove}>
        <X className="size-3.5" />
      </IconButton>
    </div>
  );
}

function NoteEditor({ where, onSubmit, onCancel }: { where: string; onSubmit: (text: string) => void; onCancel: () => void }) {
  const [text, setText] = useState('');
  const submit = () => text.trim() && onSubmit(text.trim());
  return (
    <div className="mx-3 my-1.5 flex flex-col gap-2 rounded-md border border-border bg-background p-2 font-sans text-[13px]">
      <textarea
        autoFocus
        rows={3}
        value={text}
        aria-label={`对${where}的意见`}
        placeholder={`对${where}的意见`}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            onCancel();
          }
          if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
            event.preventDefault();
            submit();
          }
        }}
        className="w-full resize-none rounded-md border border-input bg-background px-2 py-1.5 outline-none select-text placeholder:text-muted-foreground focus-visible:ring-2 focus-visible:ring-ring"
      />
      <div className="flex items-center justify-end gap-2">
        <Button size="sm" variant="outline" onClick={onCancel}>
          取消
        </Button>
        <Button size="sm" variant="primary" disabled={!text.trim()} title="⌘↩" onClick={submit}>
          添加意见
        </Button>
      </div>
    </div>
  );
}

/** 用两侧行号认出同一行：刷新后差异重新读回来，按位置序号记的选中范围会挪到别的行上 */
const lineKey = (line: DiffLine) => `${line.old ?? ''}:${line.new ?? ''}`;

/** 差异读取的结果；path 用来分清是不是当前选中文件的 */
type Loaded = { path: string; diff: FileDiff } | { path: string; error: string };

function DiffView({
  file,
  loaded,
  notes,
  addNote,
  removeNote,
}: {
  file: ChangedFile;
  loaded: Loaded | null;
  notes: Note[];
  addNote: (note: Omit<Note, 'id'>) => void;
  removeNote: (id: number) => void;
}) {
  const [range, setRange] = useState<{ from: string; to: string } | null>(null);
  const [fileNote, setFileNote] = useState(false);
  useEffect(() => {
    setRange(null);
    setFileNote(false);
  }, [file.path]);

  const diff = loaded && 'diff' in loaded ? loaded.diff : null;
  const flat = useMemo(() => diff?.hunks.flatMap((hunk) => hunk.lines) ?? [], [diff]);
  const ends = range ? [flat.findIndex((line) => lineKey(line) === range.from), flat.findIndex((line) => lineKey(line) === range.to)] : [];
  const found = ends.length === 2 && ends[0] >= 0 && ends[1] >= 0;
  const low = found ? Math.min(ends[0], ends[1]) : -1;
  const high = found ? Math.max(ends[0], ends[1]) : -1;
  const picked = range ? describe(flat.slice(low, high + 1)) : null;
  const fileNotes = notes.filter((note) => note.side === null);
  const at = (line: DiffLine) =>
    notes.filter((note) => (note.side === 'new' ? line.new === note.end && line.kind !== '-' : note.side === 'old' && line.old === note.end && line.kind === '-'));

  let body: React.ReactNode;
  if (loaded && 'error' in loaded) body = <div className="p-3 text-[13px] text-danger">读取差异失败：{loaded.error}</div>;
  else if (!diff) body = <div className="p-3 text-[13px] text-muted-foreground">正在读取差异…</div>;
  else if (diff.binary) body = <div className="p-3 text-[13px] text-muted-foreground">二进制文件，不显示内容差异。</div>;
  else if (flat.length === 0)
    body = (
      <div className="p-3 text-[13px] text-muted-foreground">
        {diff.truncated ? '文件超过 2 MB，不显示内容。' : file.status === 'R' ? '只改了文件名，内容没有变化。' : '内容没有变化。'}
      </div>
    );
  else {
    let index = 0;
    body = (
      <div className={cx('w-max min-w-full pb-3', mono)}>
        {diff.hunks.map((hunk, hunkIndex) => (
          <Fragment key={hunkIndex}>
            <div className="sticky left-0 bg-muted px-3 text-muted-foreground">{hunk.header}</div>
            {hunk.lines.map((line) => {
              const i = index++;
              const selected = i >= low && i <= high;
              const marks = at(line);
              const gutter = (event: React.MouseEvent) => {
                event.preventDefault();
                setFileNote(false);
                const key = lineKey(line);
                setRange((current) => (event.shiftKey && current ? { from: current.from, to: key } : { from: key, to: key }));
              };
              return (
                <Fragment key={i}>
                  <div
                    className={cx(
                      'flex',
                      line.kind === '+' && added,
                      line.kind === '-' && removed,
                      selected && 'bg-[var(--selection)]',
                    )}
                  >
                    <span
                      onMouseDown={gutter}
                      title="点击选中这一行写意见，按住 Shift 点击选中一段"
                      className="w-10 shrink-0 cursor-default pr-1.5 text-right text-muted-foreground tabular-nums select-none hover:text-foreground"
                    >
                      {line.old ?? ''}
                    </span>
                    <span
                      onMouseDown={gutter}
                      title="点击选中这一行写意见，按住 Shift 点击选中一段"
                      className="w-10 shrink-0 cursor-default pr-1.5 text-right text-muted-foreground tabular-nums select-none hover:text-foreground"
                    >
                      {line.new ?? ''}
                    </span>
                    <span className={cx('w-4 shrink-0 text-center select-none', line.kind === '+' ? 'text-success' : line.kind === '-' ? 'text-danger' : 'text-muted-foreground')}>
                      {line.kind === ' ' ? '' : line.kind === '+' ? '+' : '−'}
                    </span>
                    <span className="pr-4 whitespace-pre select-text">{line.text || ' '}</span>
                  </div>
                  {marks.map((note) => (
                    <div key={note.id} className="sticky left-0 w-[min(100%,640px)]">
                      <NoteCard note={note} onRemove={() => removeNote(note.id)} />
                    </div>
                  ))}
                  {picked && i === high && (
                    <div className="sticky left-0 w-[min(100%,640px)]">
                      <NoteEditor
                        key={`${range?.from}-${range?.to}`}
                        where={picked.where}
                        onCancel={() => setRange(null)}
                        onSubmit={(text) => {
                          const lines = flat.slice(low, high + 1);
                          addNote({ path: file.path, where: picked.where, side: picked.side, end: picked.end, text, snippet: lines.map((l) => `${l.kind}${l.text}`) });
                          setRange(null);
                        }}
                      />
                    </div>
                  )}
                </Fragment>
              );
            })}
          </Fragment>
        ))}
        {diff.truncated && <div className="px-3 pt-2 font-sans text-[13px] text-muted-foreground">差异太长，只显示了前 4000 行。</div>}
      </div>
    );
  }

  const { name, dir } = splitPath(file.path);
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-10 shrink-0 items-center gap-2 border-b border-border pr-2 pl-3">
        <div className="flex min-w-0 flex-1 items-baseline gap-1.5 text-[13px]">
          <span className="shrink-0 font-medium">{name}</span>
          <span className="min-w-0 truncate text-xs text-muted-foreground">{file.oldPath ? `${file.oldPath} → ${file.path}` : dir}</span>
        </div>
        <Button
          size="sm"
          selected={fileNote}
          aria-pressed={fileNote}
          onClick={() => {
            setRange(null);
            setFileNote((open) => !open);
          }}
        >
          <MessageSquarePlus className="size-3.5" />
          对整个文件写意见
        </Button>
      </div>
      {(fileNote || fileNotes.length > 0) && (
        <div className="shrink-0 border-b border-border py-1">
          {fileNotes.map((note) => (
            <NoteCard key={note.id} note={note} onRemove={() => removeNote(note.id)} />
          ))}
          {fileNote && (
            <NoteEditor
              where="整个文件"
              onCancel={() => setFileNote(false)}
              onSubmit={(text) => {
                addNote({ path: file.path, where: '整个文件', side: null, end: null, text, snippet: [] });
                setFileNote(false);
              }}
            />
          )}
        </div>
      )}
      <div className="min-h-0 flex-1 overflow-auto" aria-label={`${file.path} 的差异`}>
        {body}
      </div>
    </div>
  );
}

/** 会话目录的改动：左边改动文件，右边逐行差异，选中几行写意见，最后一起填进 Agent 的输入框 */
export function ReviewPanel({ task }: { task: Conversation }) {
  const id = task.id;
  const saved = remembered.get(id);
  const [changes, setChanges] = useState<Changes | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [selected, setSelected] = useState<string | null>(saved?.selected ?? null);
  const [notes, setNotes] = useState<Note[]>(saved?.notes ?? []);
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  /** 每次刷新加一，让当前文件的差异也重新读 */
  const [version, setVersion] = useState(0);
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => {
    remembered.set(id, { selected, notes });
  }, [id, selected, notes]);

  // 只认最后一次刷新的结果：先发出的请求晚回来时不能盖掉新的
  const latest = useRef(0);
  const refresh = () => {
    const ticket = ++latest.current;
    setLoading(true);
    fay
      .changes(id)
      .then((found) => {
        if (ticket !== latest.current) return;
        setChanges(found);
        setVersion((value) => value + 1);
        setFailure(null);
        setSelected((current) => (current && found.files.some((file) => file.path === current) ? current : (found.files[0]?.path ?? null)));
      })
      .catch((error: Error) => ticket === latest.current && setFailure(error.message))
      .finally(() => ticket === latest.current && setLoading(false));
  };
  useEffect(refresh, [id]);
  useTurnEnded(task.status, task.running, refresh);

  const file = changes?.files.find((item) => item.path === selected) ?? null;
  const commit = changes?.base.commit;
  // 刷新时同一个文件先留着旧差异，新的读回来再换：清空会把正在写的意见也一起卸掉
  useEffect(() => {
    if (!commit || !file) {
      setLoaded(null);
      return;
    }
    let live = true;
    const path = file.path;
    setLoaded((current) => (current?.path === path ? current : null));
    fay
      .fileDiff(id, commit, path, file.oldPath, file.untracked)
      .then((diff) => live && setLoaded({ path, diff }))
      .catch((error: Error) => live && setLoaded({ path, error: error.message }));
    return () => {
      live = false;
    };
    // 不依赖 file 对象本身：每次刷新 changes 都是新对象，依赖它会在刷新时多读一遍
  }, [id, commit, file?.path, file?.oldPath, file?.untracked, version]);

  const counts = useMemo(() => {
    const byPath = new Map<string, number>();
    for (const note of notes) byPath.set(note.path, (byPath.get(note.path) ?? 0) + 1);
    return byPath;
  }, [notes]);
  const total = useMemo(
    () => (changes?.files ?? []).reduce((sum, item) => ({ added: sum.added + (item.added ?? 0), removed: sum.removed + (item.removed ?? 0) }), { added: 0, removed: 0 }),
    [changes],
  );

  const canSend = task.attached && task.running;
  const send = () => {
    if (!(task.chat ? chats.insert(id, compose(notes)) : terminals.pasteInto(id, compose(notes)))) return;
    setNotes([]);
    toast.success(`已把 ${notes.length} 条意见填进 Agent 输入框`, { description: '检查后按回车发送' });
  };

  const base = changes?.base;
  const summary = !base ? '' : base.label ? `对比 ${base.label}${base.commits ? ` · ${base.commits} 个提交` : ''}` : '未提交的改动';
  const summaryTip = !base
    ? ''
    : base.label
      ? `起点是当前分支和 ${base.label} 分叉的那个提交，包括之后的提交和还没提交的改动`
      : '起点是当前提交，只看还没提交的改动';

  const move = (event: React.KeyboardEvent) => {
    if (!changes || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp')) return;
    event.preventDefault();
    const at = changes.files.findIndex((item) => item.path === selected);
    const next = changes.files[Math.min(Math.max(at + (event.key === 'ArrowDown' ? 1 : -1), 0), changes.files.length - 1)];
    if (!next) return;
    setSelected(next.path);
    list.current?.querySelector<HTMLElement>(`[data-path="${CSS.escape(next.path)}"]`)?.focus();
  };

  let content: React.ReactNode;
  if (failure && !changes) content = <div className="p-3 text-[13px] text-muted-foreground">{failure}</div>;
  else if (!changes) content = <div className="p-3 text-[13px] text-muted-foreground">正在读取改动…</div>;
  else if (changes.files.length === 0) content = <div className="p-3 text-[13px] text-muted-foreground">{base?.label ? `和 ${base.label} 相比没有改动。` : '没有还没提交的改动。'}</div>;
  else
    content = (
      <Split key="review-panes" name="review-panes" direction="row" fixed="first" size={208} min={140} label="调整改动文件列表宽度">
        <div ref={list} role="listbox" aria-label="改动的文件" onKeyDown={move} className="min-h-0 flex-1 overflow-y-auto py-1">
          {changes.files.map((item) => {
            const { name, dir } = splitPath(item.path);
            const status = STATUS[item.status] ?? STATUS.M;
            const active = item.path === selected;
            const noteCount = counts.get(item.path) ?? 0;
            return (
              <button
                key={item.path}
                type="button"
                role="option"
                aria-selected={active}
                data-path={item.path}
                tabIndex={active ? 0 : -1}
                aria-label={`${item.path}，${status.word}${item.added !== null ? `，增加 ${item.added} 行，删除 ${item.removed} 行` : ''}${noteCount ? `，${noteCount} 条意见` : ''}`}
                onClick={() => setSelected(item.path)}
                className={cx(
                  'mx-1 flex h-7 w-[calc(100%-8px)] min-w-0 items-center gap-1.5 rounded px-2 text-left text-[13px] outline-none focus-visible:ring-2 focus-visible:ring-ring',
                  active ? 'bg-list-active' : 'hover:bg-list-hover',
                )}
              >
                <span className={cx('w-3 shrink-0 text-center text-xs font-semibold', status.color)}>{status.letter}</span>
                <span className="max-w-full shrink-0 truncate">{name}</span>
                <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">{dir}</span>
                {noteCount > 0 && (
                  <span className="flex shrink-0 items-center gap-0.5 text-xs text-muted-foreground">
                    <MessageSquareText className="size-3" />
                    {noteCount}
                  </span>
                )}
              </button>
            );
          })}
        </div>
        {file ? (
          <DiffView
            file={file}
            loaded={loaded?.path === file.path ? loaded : null}
            notes={notes.filter((note) => note.path === file.path)}
            addNote={(note) => setNotes((current) => [...current, { ...note, id: nextNote++ }])}
            removeNote={(noteId) => setNotes((current) => current.filter((note) => note.id !== noteId))}
          />
        ) : (
          <div />
        )}
      </Split>
    );

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-10 shrink-0 items-center gap-2 border-b border-border pr-2 pl-3">
        <span className="shrink-0 text-[13px] font-medium">改动</span>
        {base && (
          <Tip text={summaryTip}>
            <span className="min-w-0 truncate text-xs text-muted-foreground">{summary}</span>
          </Tip>
        )}
        {changes && changes.files.length > 0 && (
          <span className="shrink-0 text-xs text-muted-foreground tabular-nums">
            {changes.files.length} 个文件 <span className="text-success">+{total.added}</span> <span className="text-danger">−{total.removed}</span>
          </span>
        )}
        <span className="flex-1" />
        <IconButton size="xs" label="重新读取改动" disabled={loading} onClick={refresh}>
          <RefreshCw className="size-3.5" />
        </IconButton>
      </div>
      {failure && changes && <div className="shrink-0 border-b border-border px-3 py-1.5 text-xs text-danger">{failure}</div>}
      <div className="min-h-0 flex-1">{content}</div>
      {notes.length > 0 && (
        <div className="flex h-11 shrink-0 items-center gap-2 border-t border-border pr-2 pl-3">
          <span className="min-w-0 flex-1 truncate text-[13px]">
            {notes.length} 条意见
            {!canSend && <span className="text-muted-foreground"> · Agent 没有在运行，继续会话后才能填入</span>}
          </span>
          <Button size="sm" onClick={() => setNotes([])}>
            全部删除
          </Button>
          <Button size="sm" variant="primary" disabled={!canSend} onClick={send}>
            填进 Agent 输入框
          </Button>
        </div>
      )}
    </div>
  );
}
