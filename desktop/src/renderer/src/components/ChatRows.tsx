import { createContext, memo, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { ChevronRight } from 'lucide-react';
import type { ChatAgent, ChatImage } from '@shared/types';
import { fay } from '../api';
import { fromHistory, rows, type Item, type Row, type Tool } from '../chat';
import * as chats from '../chats';
import { describe, str } from '../tools';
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

/** 一行灰字，点开看原文 */
function Collapsed({ label, text }: { label: string; text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div>
      <button type="button" className="chat-tool" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="chat-tool-label">{label}</span>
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
      return <Collapsed label="思考过程" text={item.text} />;
    case 'wake':
      return <Collapsed label="Fay 提醒总管检查进展" text={item.text} />;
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

/** 每秒更新一次的当前时间 */
export function useNow() {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  return now;
}

/** 子 Agent 所在的会话、已知的进展，和 Claude 是不是还在运行 */
export const Agents = createContext<{ id: string; known: Record<string, ChatAgent>; running: boolean }>({ id: '', known: {}, running: false });

function AgentSteps({ tool, running }: { tool: Tool; running: boolean }) {
  const { id } = useContext(Agents);
  const { value: items, failure } = chats.useRefreshed(`${id}:${tool.id}`, running, async () => fromHistory(await fay.chatAgent(id, tool.id)));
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

export const OUTCOME = { completed: '已完成', stopped: '已停止', failed: '失败' };

/** 对话里的一个子 Agent：一行灰字，点开看它的完整过程；实时进展在输入框上方那一条里 */
function AgentRow({ tool, busy }: { tool: Tool; busy: boolean }) {
  const [open, setOpen] = useState(false);
  const { known, running: alive } = useContext(Agents);
  const agent = known[tool.id];
  const running = alive && (agent ? agent.state === 'running' : busy && tool.result === null);
  const failed = tool.denied || tool.error || agent?.state === 'failed';
  // Claude 退出时还在跑的，不会再收到结束事件
  const outcome = tool.denied ? '已拒绝' : tool.error ? '失败' : agent && OUTCOME[agent.state === 'running' ? 'stopped' : agent.state];
  const facts = running ? '进行中' : [outcome, agent?.tools ? `${agent.tools} 次工具调用` : '', agent?.ms ? duration(Math.round(agent.ms / 1000)) : ''].filter(Boolean).join(' · ');
  return (
    <div>
      <button type="button" className="chat-tool" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="chat-tool-label">{describe(tool.name, tool.input)}</span>
        {facts && <span className={cx('chat-agent-facts', failed && 'chat-failed')}>{facts}</span>}
        <ChevronRight className="chat-chevron" strokeWidth={2} />
      </button>
      <Folding open={open}>
        <AgentSteps tool={tool} running={running} />
      </Folding>
    </div>
  );
}

function AgentGroup({ tools, busy }: { tools: Tool[]; busy: boolean }) {
  const [open, setOpen] = useState(false);
  if (tools.length === 1) return <AgentRow tool={tools[0]!} busy={busy} />;
  return (
    <div>
      <button type="button" className="chat-tool" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="chat-tool-label">派出 {tools.length} 个子 Agent</span>
        <ChevronRight className="chat-chevron" strokeWidth={2} />
      </button>
      <Folding open={open}>
        <div className="chat-group">
          <div className="chat-steps">
            {tools.map((tool) => (
              <AgentRow key={tool.id} tool={tool} busy={busy} />
            ))}
          </div>
        </div>
      </Folding>
    </div>
  );
}

export function RowView({ row, busy, last, fresh }: { row: Row; busy: boolean; last: boolean; fresh: boolean }) {
  if ('agents' in row) return <AgentGroup tools={row.agents} busy={busy} />;
  if ('tools' in row) return <ToolGroup tools={row.tools} busy={busy} last={last} />;
  return <Entry item={row.item} fresh={fresh} />;
}
