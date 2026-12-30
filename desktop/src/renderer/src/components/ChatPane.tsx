import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ArrowDown } from 'lucide-react';
import type { ChatCommand, Conversation } from '@shared/types';
import { useActions } from '../actions';
import { digest, rows, type Chat, type Item, type Row } from '../chat';
import * as chats from '../chats';
import { describe } from '../tools';
import { AskCard, type Answer } from './ChatAsk';
import { ChatComposer } from './ChatComposer';
import { Agents, RowView, duration } from './ChatRows';
import { CrewPanel } from './ChatCrew';
import { ShellList } from './ChatShells';
import { Button, cx } from './ui';

/** 先只画最近这么多行，往上翻到头再加，几百条消息的会话打开也不卡 */
const PAGE = 60;

/** 正在干活的提示：带光晕的圆点、流光文字和用时 */
function Working({ label }: { label: string }) {
  const [started] = useState(Date.now);
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => setSeconds(Math.floor((Date.now() - started) / 1000)), 1000);
    return () => clearInterval(timer);
  }, [started]);
  return (
    <div className="chat-working">
      <span className="chat-dot" aria-hidden />
      <span className="chat-shimmer" role="status">
        {label}
      </span>
      {seconds >= 3 && <span className="chat-muted tabular-nums">{duration(seconds)}</span>}
    </div>
  );
}

const isUser = (row: Row | undefined) => row !== undefined && 'item' in row && row.item.kind === 'user';

/** 只看要点时，用一行字说它现在做到哪一步 */
function step(last: Item | undefined): string {
  if (last?.kind === 'tool') return describe(last.name, last.input);
  return last?.kind === 'assistant' ? '正在回复…' : '正在思考…';
}

function Messages({ chat, greeting, working }: { chat: Chat; greeting: string; working: string }) {
  const scroller = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  /** 往上加载更早的消息之前离底部多远，加载后保持不动 */
  const fromBottom = useRef<number | null>(null);
  const [away, setAway] = useState(false);
  const [initial] = useState(chat.items.length);
  const list = rows(chat.items);
  const [from, setFrom] = useState(() => Math.max(0, list.length - PAGE));
  const start = Math.min(from, list.length);

  // 停在底部时跟着新内容走；用户往上翻看时不抢滚动条
  useEffect(() => {
    const element = scroller.current!;
    const observer = new ResizeObserver(() => {
      if (stick.current) element.scrollTop = element.scrollHeight;
    });
    observer.observe(content.current!);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    if (fromBottom.current === null) return;
    const element = scroller.current!;
    element.scrollTop = element.scrollHeight - fromBottom.current;
    fromBottom.current = null;
  }, [start]);
  // 自己发了消息就回到底部
  const sent = chat.items.filter((item) => item.kind === 'user').length;
  useEffect(() => {
    stick.current = true;
    scroller.current!.scrollTop = scroller.current!.scrollHeight;
  }, [sent]);

  const last = list[list.length - 1];
  const streaming = last && 'item' in last && last.item.kind === 'assistant' && last.item.streaming;
  const pending = last && ('tools' in last ? last.tools : 'agents' in last ? last.agents : []);
  const toolRunning = pending?.some((tool) => tool.result === null);
  return (
    <div className="chat-viewport">
      <div
        ref={scroller}
        className="chat-scroll"
        tabIndex={0}
        role="log"
        aria-label="对话"
        onScroll={(event) => {
          const element = event.currentTarget;
          const distance = element.scrollHeight - element.scrollTop - element.clientHeight;
          stick.current = distance < 40;
          setAway(distance > 200);
          if (element.scrollTop < 400 && start > 0 && fromBottom.current === null) {
            fromBottom.current = element.scrollHeight - element.scrollTop;
            setFrom(Math.max(0, start - PAGE));
          }
        }}
      >
        <div ref={content} className="chat-column">
          {list.length === 0 && !chat.busy && <div className="chat-greeting">{greeting}</div>}
          {list.slice(start).map((row, offset) => {
            const index = start + offset;
            const fresh = Number(row.key) >= initial;
            const turn = index > 0 && isUser(row) !== isUser(list[index - 1]);
            return (
              <div key={row.key} className={cx('chat-row', turn && (isUser(row) ? 'question' : 'reply'), fresh && !isUser(row) && 'fresh')}>
                <RowView row={row} busy={chat.busy} last={row === last} fresh={fresh} />
              </div>
            );
          })}
          {chat.busy && !streaming && !toolRunning && chat.asks.length === 0 && (
            <div className={cx('chat-row', isUser(last) && 'reply')}>
              <Working label={chat.compacting ? '正在压缩对话…' : working} />
            </div>
          )}
        </div>
      </div>
      <button
        type="button"
        className="chat-bottom"
        data-shown={away}
        tabIndex={away ? 0 : -1}
        aria-hidden={!away}
        aria-label="回到底部"
        onClick={() => {
          stick.current = true;
          scroller.current!.scrollTo({ top: scroller.current!.scrollHeight, behavior: 'smooth' });
        }}
      >
        <ArrowDown className="size-4" />
      </button>
    </div>
  );
}

export interface ChatPaneProps {
  task: Conversation;
  focusToken: string | null;
  /** 还没有消息时显示的话 */
  greeting?: string;
  /** 只看要点，不列出中间过程 */
  brief?: boolean;
}

/** Claude 会话的图形界面：消息、授权卡片和输入框 */
export function ChatPane({ task, focusToken, greeting = '想让 Claude 做什么？', brief = false }: ChatPaneProps) {
  const { showError, resume } = useActions();
  const { chat, failure } = chats.useChat(task.id, task.run);
  const id = task.id;
  const run = useCallback(
    async (command: ChatCommand) => {
      try {
        await chats.send(id, command);
        return true;
      } catch (error) {
        showError((error as Error).message);
        return false;
      }
    },
    [id, showError],
  );
  const ask = chat?.asks[0];
  const request = ask?.request;
  const answer = useCallback<Answer>((decision, input) => request && run({ kind: 'answer', request, decision, input }), [run, request]);
  const running = (chat?.running ?? false) && task.running;
  const known = chat?.agents;
  const agents = useMemo(() => ({ id, known: known ?? {}, running }), [id, known, running]);
  const shown = useMemo(() => (chat && brief ? { ...chat, items: digest(chat) } : chat), [chat, brief]);
  if (failure) return <div className="flex min-h-0 flex-1 items-center justify-center p-8 text-danger">读不了这个会话：{failure}</div>;
  if (!chat || !shown) return <div className="min-h-0 flex-1" aria-busy />;
  return (
    <div className="chat">
      <Agents.Provider value={agents}>
        <Messages key={`${id}:${task.run}:${brief}`} chat={shown} greeting={greeting} working={brief ? step(chat.items.at(-1)) : '正在思考…'} />
      </Agents.Provider>
      <div className="chat-dock">
        {ask && (
          <AskCard
            key={ask.request}
            ask={ask}
            more={chat.asks.length - 1}
            onAnswer={answer}
            onAcceptPlan={async () => {
              if (await run({ kind: 'answer', request: ask.request, decision: 'allow' })) run({ kind: 'mode', mode: 'acceptEdits' });
            }}
          />
        )}
        {running && chat.crew.length > 0 && <CrewPanel key={`${id}:${chat.crew[0]}`} chat={chat} run={run} />}
        {chat.shells.length > 0 && <ShellList id={id} chat={chat} run={run} />}
        {running ? (
          <ChatComposer key={id} task={task} chat={chat} focusToken={focusToken} run={run} />
        ) : (
          <div className="chat-stopped">
            <span className="chat-muted">会话已停止，历史记录都还在。</span>
            <Button variant="primary" size="sm" onClick={() => resume(id)}>
              继续会话
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}
