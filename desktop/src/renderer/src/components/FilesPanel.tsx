import { useEffect, useMemo, useRef, useState } from 'react';
import { ChevronDown, ChevronRight, File, FolderClosed, FolderOpen, RefreshCw, Search, X } from 'lucide-react';
import type { FileSearch } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import { IconButton, cx } from './ui';

interface Node {
  name: string;
  path: string;
  children: Node[] | null;
}

/** 按路径拼出文件树：文件夹在前，同类按名字忽略大小写排序 */
function buildTree(paths: string[]): Node[] {
  const root: Node = { name: '', path: '', children: [] };
  for (const path of paths) {
    let node = root;
    const parts = path.split('/');
    parts.forEach((name, index) => {
      const leaf = index === parts.length - 1;
      let child = node.children!.find((item) => item.name === name && (item.children === null) === leaf);
      if (!child) {
        child = { name, path: parts.slice(0, index + 1).join('/'), children: leaf ? null : [] };
        node.children!.push(child);
      }
      node = child;
    });
  }
  const sort = (nodes: Node[]) => {
    nodes.sort((a, b) => Number(a.children === null) - Number(b.children === null) || a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
    for (const node of nodes) if (node.children) sort(node.children);
    return nodes;
  };
  return sort(root.children!);
}

const splitPath = (path: string) => {
  const at = path.lastIndexOf('/');
  return at < 0 ? { name: path, dir: '' } : { name: path.slice(at + 1), dir: path.slice(0, at) };
};

/** 忽略大小写标出关键词；转小写后长度变了就不标 */
function Highlighted({ text, query }: { text: string; query: string }) {
  const lower = text.toLowerCase();
  const needle = query.toLowerCase();
  if (!needle || lower.length !== text.length) return <>{text}</>;
  const parts: React.ReactNode[] = [];
  let from = 0;
  for (let at = lower.indexOf(needle); at >= 0; at = lower.indexOf(needle, at + needle.length)) {
    parts.push(text.slice(from, at), <strong key={at} className="font-semibold text-foreground">{text.slice(at, at + needle.length)}</strong>);
    from = at + needle.length;
  }
  parts.push(text.slice(from));
  return <>{parts}</>;
}

/** 每个会话的文件面板状态：收起面板、切换会话或换页再回来时，搜索词、结果和展开的文件夹都还在 */
interface Remembered {
  files: string[];
  expanded: Set<string>;
  query: string;
  results: FileSearch | null;
}
const remembered = new Map<string, Remembered>();
/** 已经处理过的那次 ⌘⇧F */
let handledFocus = 0;

const row = 'flex h-7 w-full min-w-0 items-center gap-1 rounded px-2 text-left text-[13px] outline-none hover:bg-secondary-hover focus-visible:ring-2 focus-visible:ring-ring';

export function FilesPanel({ id, focusSearch, status, running }: { id: string; focusSearch: number; status: string; running: boolean }) {
  const actions = useActions();
  const saved = remembered.get(id);
  const [files, setFiles] = useState<string[]>(saved?.files ?? []);
  const [loading, setLoading] = useState(false);
  const [expanded, setExpanded] = useState<Set<string>>(saved?.expanded ?? new Set());
  const [query, setQuery] = useState(saved?.query ?? '');
  const [results, setResults] = useState<FileSearch | null>(saved?.results ?? null);
  useEffect(() => {
    remembered.set(id, { files, expanded, query, results });
  }, [id, files, expanded, query, results]);
  const [searching, setSearching] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const tree = useMemo(() => buildTree(files), [files]);

  const refresh = () => {
    setLoading(true);
    fay
      .files(id)
      .then(setFiles)
      .catch((failure: Error) => actions.showError(failure.message))
      .finally(() => setLoading(false));
  };
  useEffect(refresh, [id]);
  // 一轮完成、失败或 CLI 退出时重新读文件树：Agent 可能改了文件
  const previous = useRef({ status, running });
  useEffect(() => {
    const before = previous.current;
    const ended = (status !== before.status && (status === 'Completed' || status === 'Failed')) || (before.running && !running);
    if (ended) refresh();
    previous.current = { status, running };
  }, [status, running]);

  // 每次 ⌘⇧F 只聚焦一次；面板因为布局变化重新挂载时不再抢焦点
  useEffect(() => {
    if (focusSearch <= handledFocus) return;
    handledFocus = focusSearch;
    input.current?.focus();
    input.current?.select();
  }, [focusSearch]);

  useEffect(() => {
    const trimmed = query.trim();
    if (!trimmed) {
      setResults(null);
      setSearching(false);
      return;
    }
    let live = true;
    setSearching(true);
    const timer = setTimeout(() => {
      fay
        .searchFiles(id, trimmed)
        .then((found) => live && setResults(found))
        .catch((failure: Error) => live && actions.showError(`搜索文件失败：${failure.message}`))
        .finally(() => live && setSearching(false));
    }, 150);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [id, query, actions]);

  const toggle = (path: string) =>
    setExpanded((current) => {
      const next = new Set(current);
      if (!next.delete(path)) next.add(path);
      return next;
    });

  const renderNodes = (nodes: Node[], depth: number): React.ReactNode =>
    nodes.map((node) => {
      const folder = node.children !== null;
      const open = expanded.has(node.path);
      return (
        <div key={node.path} role="treeitem" aria-expanded={folder ? open : undefined} aria-selected={false}>
          <button
            type="button"
            className={row}
            style={{ paddingLeft: 8 + depth * 12 }}
            onClick={() => (folder ? toggle(node.path) : actions.openFile(id, node.path))}
          >
            <span className="flex size-4 shrink-0 items-center justify-center text-muted-foreground">
              {folder && (open ? <ChevronDown className="size-3" /> : <ChevronRight className="size-3" />)}
            </span>
            <span className="flex shrink-0 text-muted-foreground">
              {folder ? open ? <FolderOpen className="size-3.5" /> : <FolderClosed className="size-3.5" /> : <File className="size-3.5" />}
            </span>
            <span className="min-w-0 truncate">{node.name}</span>
          </button>
          {folder && open && <div role="group">{renderNodes(node.children!, depth + 1)}</div>}
        </div>
      );
    });

  const pathRow = (key: string, path: string) => {
    const { name, dir } = splitPath(path);
    return (
      <button key={key} type="button" className={row} onClick={() => actions.openFile(id, path)}>
        <span className="flex size-4 shrink-0 items-center justify-center text-muted-foreground">
          <File className="size-3.5" />
        </span>
        <span className="max-w-full shrink-0 truncate">{name}</span>
        <span className="min-w-0 truncate text-xs text-muted-foreground">{dir}</span>
      </button>
    );
  };

  let body: React.ReactNode;
  const notice = (text: string) => <div className="p-3 text-[13px] text-muted-foreground">{text}</div>;
  if (!query.trim()) {
    body = <div role="tree" aria-label="文件">{renderNodes(tree, 0)}</div>;
  } else if (!results) {
    body = notice('正在搜索…');
  } else if (results.names.length === 0 && results.lines.length === 0) {
    body = notice(searching ? '正在搜索…' : `没有找到“${query.trim()}”`);
  } else {
    const groups: React.ReactNode[] = [];
    let previous: string | null = null;
    results.lines.forEach((hit, index) => {
      if (hit.path !== previous) {
        groups.push(pathRow(`group-${hit.path}`, hit.path));
        previous = hit.path;
      }
      groups.push(
        <button key={`line-${index}`} type="button" className={cx(row, 'text-muted-foreground')} onClick={() => actions.openFile(id, hit.path, hit.line)}>
          <span className="size-4 shrink-0" />
          <span className="w-8 shrink-0 text-right text-xs">{hit.line}</span>
          <span className="min-w-0 truncate">
            <Highlighted text={hit.text} query={query.trim()} />
          </span>
        </button>,
      );
    });
    body = (
      <>
        {results.names.length > 0 && (
          <>
            <div className="px-3 pt-3 pb-1 text-xs text-muted-foreground">文件名 · {results.names.length}</div>
            {results.names.map((path) => pathRow(`name-${path}`, path))}
          </>
        )}
        {results.lines.length > 0 && (
          <>
            <div className="px-3 pt-3 pb-1 text-xs text-muted-foreground">内容 · {results.lines.length} 行</div>
            {groups}
          </>
        )}
        {results.truncated && <div className="px-3 pt-2 text-xs text-muted-foreground">结果太多，只显示了一部分。换个更具体的关键词试试。</div>}
      </>
    );
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-10 shrink-0 items-center gap-1 border-b border-border px-2">
        <label className="flex h-7 min-w-0 flex-1 items-center gap-1.5 rounded-md border border-input bg-background px-2 focus-within:ring-2 focus-within:ring-ring">
          <Search className="size-3.5 shrink-0 text-muted-foreground" />
          <input
            ref={input}
            aria-label="在文件中搜索"
            placeholder="搜索文件名和内容"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Escape' && query) {
                event.stopPropagation();
                setQuery('');
              }
            }}
            className="min-w-0 flex-1 bg-transparent text-[13px] outline-none placeholder:text-muted-foreground select-text"
          />
          {query && (
            <button type="button" aria-label="清空搜索" onClick={() => setQuery('')} className="flex text-muted-foreground hover:text-foreground">
              <X className="size-3.5" />
            </button>
          )}
        </label>
        <IconButton size="xs" label="刷新文件" disabled={loading} onClick={refresh}>
          <RefreshCw className="size-3.5" />
        </IconButton>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto py-1">{body}</div>
    </div>
  );
}
