import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { ArrowDown, ChevronRight } from 'lucide-react';
import type { ChatCommand, ChatImage, Conversation } from '@shared/types';
import { useActions } from '../actions';
import { rows, type Chat, type Item, type Row } from '../chat';
import * as chats from '../chats';
import { AskCard, type Answer } from './ChatAsk';
import { ChatComposer } from './ChatComposer';
import { ChatMarkdown, CopyButton } from './ChatMarkdown';
import { ToolGroup } from './ChatTools';
import { Button, cx } from './ui';

/** 先只画最近这么多行，往上翻到头再加，几百条消息的会话打开也不卡 */
const PAGE = 60;
/** 用户消息超过这么高先收起来 */
const LONG_LINES = 16;
const LOGIN_HINT = /not logged in|\/login|invalid api key/i;

const UserMessage = memo(function UserMessage({ text, images, fresh }: { text: string; images: ChatImage[]; fresh: boolean }) {
  const [open, setOpen] = useState(false);
  const long = text.split('\n').length > LONG_LINES || text.length > 1500;
  return (
    <div className={cx('chat-user', fresh && 'enter')}>
      {images.length > 0 && (
        <div className="chat-pictures">
          {images.map((image, index) => (
            <img key={index} src={`data:${image.mediaType};base64,${image.data}`} alt={`消息里的第 ${index + 1} 张图片`} />
          ))}
        </div>
      )}
      {text && (
        <div className="chat-bubble">
          <div className={cx(long && !open && 'chat-clamped')}>{text}</div>
          {long && (
            <button type="button" className="chat-more" aria-expanded={open} onClick={() => setOpen(!open)}>
              {open ? '收起' : '显示全部'}
            </button>
          )}
        </div>
      )}
    </div>
  );
});

function Thinking({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div>
      <button type="button" className="chat-tool" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="chat-tool-label">思考过程</span>
        <ChevronRight className="chat-chevron" strokeWidth={2} />
      </button>
      {open && <div className="chat-thinking">{text}</div>}
    </div>
  );
}

function Entry({ item, fresh }: { item: Exclude<Item, { kind: 'tool' }>; fresh: boolean }) {
  switch (item.kind) {
    case 'user':
      return <UserMessage text={item.text} images={item.images} fresh={fresh} />;
    case 'assistant':
      return (
        <div className="chat-assistant">
          <ChatMarkdown text={item.text} />
          {!item.streaming && (
            <div className="chat-message-actions">
              <CopyButton text={item.text} label="复制回复" />
            </div>
          )}
        </div>
      );
    case 'thinking':
      return <Thinking text={item.text} />;
    case 'notice':
      return item.tone === 'error' ? (
        <div role="alert" className="chat-error">
          {item.text}
          {LOGIN_HINT.test(item.text) && <div className="chat-muted">Claude Code 还没有登录。在终端里运行一次 claude，按提示登录后再发送。</div>}
        </div>
      ) : (
        <div className="chat-notice">{item.text}</div>
      );
  }
}

/** 正在干活的提示：带光晕的圆点、流光文字和用时 */
function Working({ label }: { label: string }) {
  const [started] = useState(Date.now);
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => setSeconds(Math.floor((Date.now() - started) / 1000)), 1000);
    return () => clearInterval(timer);
  }, [started]);
  const time = seconds < 60 ? `${seconds} 秒` : `${Math.floor(seconds / 60)} 分 ${seconds % 60} 秒`;
  return (
    <div className="chat-working">
      <span className="chat-dot" aria-hidden />
      <span className="chat-shimmer" role="status">
        {label}
      </span>
      {seconds >= 3 && <span className="chat-muted tabular-nums">{time}</span>}
    </div>
  );
}

const isUser = (row: Row | undefined) => row !== undefined && 'item' in row && row.item.kind === 'user';

function Messages({ chat }: { chat: Chat }) {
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
  const toolRunning = last && 'tools' in last && last.tools.some((tool) => tool.result === null);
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
          {list.length === 0 && !chat.busy && <div className="chat-greeting">想让 Claude 做什么？</div>}
          {list.slice(start).map((row, offset) => {
            const index = start + offset;
            const fresh = Number(row.key) >= initial;
            const turn = index > 0 && isUser(row) !== isUser(list[index - 1]);
            return (
              <div key={row.key} className={cx('chat-row', turn && (isUser(row) ? 'question' : 'reply'), fresh && !isUser(row) && 'fresh')}>
                {'tools' in row ? <ToolGroup tools={row.tools} busy={chat.busy} last={row === last} /> : <Entry item={row.item} fresh={fresh} />}
              </div>
            );
          })}
          {chat.busy && !streaming && !toolRunning && chat.asks.length === 0 && (
            <div className={cx('chat-row', isUser(last) && 'reply')}>
              <Working label={chat.compacting ? '正在压缩对话…' : '正在思考…'} />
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

/** Claude 会话的图形界面：消息、授权卡片和输入框 */
export function ChatPane({ task, focusToken }: { task: Conversation; focusToken: string | null }) {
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
  if (failure) return <div className="flex min-h-0 flex-1 items-center justify-center p-8 text-danger">读不了这个会话：{failure}</div>;
  if (!chat) return <div className="min-h-0 flex-1" aria-busy />;
  const running = chat.running && task.running;
  return (
    <div className="chat">
      <Messages key={`${id}:${task.run}`} chat={chat} />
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
