import { basicSetup } from 'codemirror';
import { Compartment, EditorState, type Extension } from '@codemirror/state';
import { EditorView, placeholder } from '@codemirror/view';
import { StreamLanguage } from '@codemirror/language';
import { rust } from '@codemirror/lang-rust';
import { javascript } from '@codemirror/lang-javascript';
import { markdown } from '@codemirror/lang-markdown';
import { toml } from '@codemirror/legacy-modes/mode/toml';

/** 一个会话的编辑器；切走时只把元素摘下来，撤销历史留着 */
interface Entry {
  view: EditorView;
  host: HTMLDivElement;
  relative: string | null;
  /** 最后一次读盘或保存时的内容，和它不同就是有未保存的编辑 */
  original: string;
  dirty: boolean;
}

const entries = new Map<string, Entry>();
const listeners = new Set<(id: string, dirty: boolean) => void>();
const language = new Compartment();
const editable = new Compartment();

/** 和 GPUI 版一样只给这几种文件上色，其余按纯文本显示 */
function languageFor(relative: string): Extension {
  const extension = relative.split('.').pop() ?? '';
  if (extension === 'rs') return rust();
  if (extension === 'ts' || extension === 'tsx') return javascript({ typescript: true, jsx: extension === 'tsx' });
  if (extension === 'toml') return StreamLanguage.define(toml);
  if (extension === 'md') return markdown();
  return [];
}

const theme = EditorView.theme({
  '&': { height: '100%', fontSize: '13px', backgroundColor: 'var(--background)', color: 'var(--foreground)' },
  '.cm-scroller': { fontFamily: "'SF Mono', Menlo, Monaco, monospace", lineHeight: '1.5' },
  '.cm-gutters': { backgroundColor: 'var(--background)', color: 'var(--muted-foreground)', border: 'none' },
  '.cm-activeLine, .cm-activeLineGutter': { backgroundColor: 'var(--muted)' },
  '&.cm-focused': { outline: 'none' },
  '.cm-selectionBackground, &.cm-focused .cm-selectionBackground, ::selection': { backgroundColor: 'var(--selection) !important' },
  '.cm-cursor': { borderLeftColor: 'var(--foreground)' },
});

function create(id: string): Entry {
  const host = document.createElement('div');
  host.className = 'h-full w-full';
  const entry: Entry = { view: null as unknown as EditorView, host, relative: null, original: '', dirty: false };
  entry.view = new EditorView({
    parent: host,
    state: EditorState.create({
      doc: '',
      extensions: [
        basicSetup,
        theme,
        placeholder('从文件树打开文件'),
        language.of([]),
        editable.of(EditorState.readOnly.of(true)),
        EditorView.contentAttributes.of({ 'aria-label': '文件编辑器' }),
        EditorView.updateListener.of((update) => {
          if (!update.docChanged) return;
          const dirty = entry.relative !== null && update.state.doc.toString() !== entry.original;
          if (dirty === entry.dirty) return;
          entry.dirty = dirty;
          for (const listener of listeners) listener(id, dirty);
        }),
      ],
    }),
  });
  return entry;
}

function entry(id: string): Entry {
  let found = entries.get(id);
  if (!found) {
    found = create(id);
    entries.set(id, found);
  }
  return found;
}

export function onDirtyChange(listener: (id: string, dirty: boolean) => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function show(id: string, container: HTMLElement): () => void {
  const current = entry(id);
  container.appendChild(current.host);
  current.view.requestMeasure();
  return () => current.host.remove();
}

/** `line` 从 1 开始 */
export function jump(id: string, line: number) {
  const view = entry(id).view;
  const target = view.state.doc.line(Math.min(Math.max(line, 1), view.state.doc.lines));
  view.dispatch({ selection: { anchor: target.from }, scrollIntoView: true });
  view.focus();
}

export function load(id: string, relative: string, text: string, line?: number) {
  const current = entry(id);
  current.relative = relative;
  current.original = text;
  current.view.dispatch({
    changes: { from: 0, to: current.view.state.doc.length, insert: text },
    effects: [language.reconfigure(languageFor(relative)), editable.reconfigure(EditorState.readOnly.of(false))],
  });
  if (current.dirty) {
    current.dirty = false;
    for (const listener of listeners) listener(id, false);
  }
  if (line) jump(id, line);
}

export function file(id: string): { relative: string | null; dirty: boolean } {
  const current = entries.get(id);
  return { relative: current?.relative ?? null, dirty: current?.dirty ?? false };
}

export function value(id: string): string {
  return entries.get(id)?.view.state.doc.toString() ?? '';
}

/** 保存成功后用写进磁盘的内容当新的基准，保存期间继续打的字仍算未保存 */
export function saved(id: string, text: string) {
  const current = entries.get(id);
  if (!current) return;
  current.original = text;
  const dirty = current.view.state.doc.toString() !== text;
  if (dirty !== current.dirty) {
    current.dirty = dirty;
    for (const listener of listeners) listener(id, dirty);
  }
}

export function anyDirty(): boolean {
  return [...entries.values()].some((current) => current.dirty);
}

export function forget(keep: Set<string>) {
  for (const [id, current] of entries) {
    if (keep.has(id)) continue;
    current.view.destroy();
    current.host.remove();
    entries.delete(id);
  }
}
