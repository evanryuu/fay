import { useEffect, useRef, useState } from 'react';
import { Search as SearchIcon } from 'lucide-react';
import type { Conversation, SearchHit, Snapshot } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import { shortAgo } from '../time';
import { EmptyState } from './ListPage';
import { Button, Tip } from './ui';

/** 搜索结果的上限，和 Store::search 最多返回的条数一致 */
const RESULT_LIMIT = 100;

const baseName = (path: string) => path.split('/').filter(Boolean).pop() ?? path;

/** 没输关键词时的排序：等授权或标了待处理的在前，未读其次，其余保持最近活动的顺序 */
const urgency = (task: Conversation) => (task.status === 'Waiting' || task.pending ? 0 : task.unread ? 1 : 2);

export function Search({ snapshot, now, onClose }: { snapshot: Snapshot; now: number; onClose(): void }) {
  const actions = useActions();
  const input = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<SearchHit[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const revision = useRef(0);

  useEffect(() => {
    input.current?.focus();
    fay
      .refreshSearchIndex()
      .then((failures) => {
        if (failures) setError(`${failures} 个会话的正文暂时无法更新，仍可搜索已保存的内容。`);
      })
      .catch((failure: Error) => setError(failure.message));
  }, []);

  const overseer = snapshot.overseer?.id;
  // 搜索页开着时，有会话跑完一轮就重新读一遍对话正文
  const finished = snapshot.tasks
    .filter((task) => task.status === 'Completed' || task.status === 'Failed' || !task.running)
    .map((task) => `${task.id}:${task.status}:${task.running}`)
    .join('|');
  const firstFinished = useRef(finished);
  useEffect(() => {
    if (finished === firstFinished.current) return;
    firstFinished.current = finished;
    fay.refreshSearchIndex().catch(() => {});
  }, [finished]);

  // 换了关键词时先清空，免得旧结果挂在「正在搜索…」下面；会话状态更新时不清，列表不跟着闪
  useEffect(() => setResults([]), [query]);

  // 会话列表变了（归档、更新正文完成、新会话）也要重新查一遍
  useEffect(() => {
    const current = ++revision.current;
    setLoading(true);
    const timer = setTimeout(
      () => {
        fay
          .search(query)
          .then((hits) => {
            if (revision.current !== current) return;
            // 总管有自己的入口，不和普通会话一起列
            const found = hits.filter((hit) => hit.task.id !== overseer);
            setResults(query.trim() ? found : [...found].sort((a, b) => urgency(a.task) - urgency(b.task)));
            setLoading(false);
          })
          .catch((failure: Error) => {
            if (revision.current !== current) return;
            setLoading(false);
            setError(`搜索失败：${failure.message}`);
          });
      },
      query.trim() ? 150 : 0,
    );
    return () => clearTimeout(timer);
  }, [query, snapshot.tasks, snapshot.indexing]);

  const empty = query.trim() === '';
  let summary: string;
  if (loading) summary = empty ? '正在加载最近会话…' : '正在搜索…';
  else if (empty) summary = `最近 ${results.length} 个会话`;
  else if (snapshot.indexing) summary = '正在更新本机会话正文…';
  else
    summary = `找到 ${results.length} 个会话${results.length === RESULT_LIMIT ? '，最多显示 100 条，请缩小搜索范围' : ''}`;

  return (
    <div
      className="flex h-full flex-col items-center px-6 pt-12"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.stopPropagation();
          onClose();
        }
      }}
    >
      <div className="flex min-h-0 w-full max-w-[736px] flex-1 flex-col gap-3">
        <label className="flex h-10 items-center gap-2 rounded-lg border border-input bg-background px-3 focus-within:ring-2 focus-within:ring-ring">
          <SearchIcon className="size-4 shrink-0 text-muted-foreground" />
          <input
            ref={input}
            aria-label="搜索所有会话"
            placeholder="搜索名称、描述和对话正文…"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              // 输入法还在选字时的回车是确认拼音，不是打开结果
              if (event.key === 'Enter' && !event.nativeEvent.isComposing && results[0]) actions.openConversation(results[0].id);
            }}
            className="min-w-0 flex-1 bg-transparent text-[14px] outline-none placeholder:text-muted-foreground select-text"
          />
        </label>
        <div className="flex items-center gap-2 px-1 text-xs text-muted-foreground" aria-live="polite">
          <span className="flex-1">{summary}</span>
          <span>Esc 关闭</span>
          <Tip text="重新读取本机 Claude Code 和 Codex 的对话正文">
            <Button
              size="xs"
              disabled={snapshot.indexing}
              onClick={() => {
                setError(null);
                fay
                  .refreshSearchIndex()
                  .then((failures) => {
                    if (failures) setError(`${failures} 个会话的正文暂时无法更新，仍可搜索已保存的内容。`);
                  })
                  .catch((failure: Error) => setError(failure.message));
              }}
            >
              更新正文
            </Button>
          </Tip>
        </div>
        {error && <div className="px-1 text-[13px] text-warning">{error}</div>}
        <div className="flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto pb-6">
          {results.map(({ task, excerpt }) => {
            const project = task.repository ? baseName(task.repository) : '无项目';
            const state = task.finished ? ' · 已完成并归档' : task.archived ? ' · 已归档' : '';
            return (
              <button
                key={task.id}
                type="button"
                aria-label={`打开会话：${task.title}`}
                onClick={() => actions.openConversation(task.id)}
                className="flex w-full flex-col gap-1 rounded-md px-3 py-2.5 text-left outline-none hover:bg-secondary-hover focus-visible:ring-2 focus-visible:ring-ring"
              >
                <span className="flex w-full min-w-0 items-center gap-2">
                  <span className="min-w-0 truncate font-medium">{task.title}</span>
                  <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                    {project} · {task.agentLabel}
                    {state}
                  </span>
                  <span className="shrink-0 text-xs text-muted-foreground">{shortAgo(task.lastActivityMs, now)}</span>
                </span>
                {excerpt && <span className="line-clamp-2 w-full text-[13px] text-muted-foreground">{excerpt}</span>}
              </button>
            );
          })}
          {!loading && !snapshot.indexing && results.length === 0 && (
            <EmptyState
              icon={<SearchIcon />}
              title={empty ? '还没有历史会话' : '没有找到匹配的会话'}
              description={empty ? '新建的和导入的会话都会出现在这里。' : '换个关键词试试，标题、任务描述和对话正文都会被搜索。'}
            />
          )}
        </div>
      </div>
    </div>
  );
}
