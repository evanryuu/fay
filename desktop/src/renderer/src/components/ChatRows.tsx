import { createContext, memo, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Bot, ChevronRight } from 'lucide-react';
import type { ChatAgent, ChatImage } from '@shared/types';
import { fay } from '../api';
import { fromHistory, rows, type Item, type Row, type Tool } from '../chat';
import { str } from '../tools';
import { ChatMarkdown, CopyButton } from './ChatMarkdown';
import { Folding, ToolGroup } from './ChatTools';
import { cx } from './ui';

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

export function duration(seconds: number): string {
  return seconds < 60 ? `${seconds} 秒` : `${Math.floor(seconds / 60)} 分 ${seconds % 60} 秒`;
}

/** 子 Agent 所在的会话、已知的进展，和 Claude 是不是还在运行 */
export const Agents = createContext<{ id: string; known: Record<string, ChatAgent>; running: boolean }>({ id: '', known: {}, running: false });

/** 展开着的子 Agent 每隔这么久读一次新内容 */
const REFRESH = 1000;

function useAgentItems(id: string, toolUse: string, running: boolean) {
  const [items, setItems] = useState<Item[] | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let closed = false;
    // 结束通知比最后几行记录先到，停下后还要再读一次
    const load = async (again: boolean) => {
      try {
        const loaded = fromHistory(await fay.chatAgent(id, toolUse));
        if (closed) return;
        setItems(loaded);
        setFailure(null);
      } catch (error) {
        if (closed) return;
        setFailure((error as Error).message);
      }
      if (again) timer = setTimeout(() => load(running), REFRESH);
    };
    load(true);
    return () => {
      closed = true;
      clearTimeout(timer);
    };
  }, [id, toolUse, running]);
  return { items, failure };
}

function AgentSteps({ tool, running }: { tool: Tool; running: boolean }) {
  const { id } = useContext(Agents);
  const { items, failure } = useAgentItems(id, tool.id, running);
  const scroller = useRef<HTMLDivElement>(null);
  const stick = useRef(running);
  useLayoutEffect(() => {
    if (stick.current) scroller.current!.scrollTop = scroller.current!.scrollHeight;
  }, [items]);
  // 记录已经被清理时，至少还能看任务和结果
  const list = rows(
    items?.length
      ? items
      : [
          { kind: 'user', text: str(tool.input, 'prompt'), images: [] },
          ...(tool.result === null ? [] : [{ kind: 'assistant', text: tool.result, streaming: false } as const]),
        ],
  );
  return (
    <div
      ref={scroller}
      className="chat-agent-steps"
      tabIndex={0}
      role="log"
      aria-label={`子 Agent 的过程：${str(tool.input, 'description')}`}
      onScroll={(event) => {
        const element = event.currentTarget;
        stick.current = running && element.scrollHeight - element.scrollTop - element.clientHeight < 40;
      }}
    >
      {failure && <div className="chat-error">读不了这个子 Agent 的过程：{failure}</div>}
      {items &&
        list.map((row) => (
          <div key={row.key} className="chat-row">
            <RowView row={row} busy={running} last={row === list[list.length - 1]} fresh={false} />
          </div>
        ))}
    </div>
  );
}

const OUTCOME = { completed: '已完成', stopped: '已停止', failed: '失败' };

function AgentCard({ tool, busy }: { tool: Tool; busy: boolean }) {
  const [open, setOpen] = useState(false);
  const { known, running: alive } = useContext(Agents);
  const agent = known[tool.id];
  const running = alive && (agent ? agent.state === 'running' : busy && tool.result === null);
  const failed = tool.denied || tool.error || agent?.state === 'failed';
  // Claude 退出时还在跑的，不会再收到结束事件
  const outcome = tool.denied ? '已拒绝' : tool.error ? '失败' : agent && OUTCOME[agent.state === 'running' ? 'stopped' : agent.state];
  const facts = [
    running ? agent?.activity || '正在启动' : outcome,
    agent?.tools ? `${agent.tools} 次工具调用` : '',
    agent?.ms ? duration(Math.round(agent.ms / 1000)) : '',
  ].filter(Boolean);
  return (
    <div className="chat-agent">
      <button type="button" className="chat-agent-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Bot className="chat-agent-icon" strokeWidth={1.75} />
        <span className="chat-agent-title">
          <span className={cx('chat-tool-label', running && 'chat-shimmer')}>{str(tool.input, 'description') || '子 Agent'}</span>
          <span className={cx('chat-agent-facts', failed && 'chat-failed')}>{facts.join(' · ') || str(tool.input, 'subagent_type') || '子 Agent'}</span>
        </span>
        <ChevronRight className="chat-chevron" strokeWidth={2} />
      </button>
      <Folding open={open}>
        <AgentSteps tool={tool} running={running} />
      </Folding>
    </div>
  );
}

export function RowView({ row, busy, last, fresh }: { row: Row; busy: boolean; last: boolean; fresh: boolean }) {
  if ('agent' in row) return <AgentCard tool={row.agent} busy={busy} />;
  if ('tools' in row) return <ToolGroup tools={row.tools} busy={busy} last={last} />;
  return <Entry item={row.item} fresh={fresh} />;
}
