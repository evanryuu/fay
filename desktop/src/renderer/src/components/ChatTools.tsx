import { memo, useState } from 'react';
import { ChevronRight } from 'lucide-react';
import type { Tool } from '../chat';
import { changedLines, describe, filePath, parameters, str, summarize, type Line } from '../tools';
import { ChatMarkdown, Code } from './ChatMarkdown';
import { cx } from './ui';

export function Diff({ lines }: { lines: Line[] }) {
  return (
    <div className="chat-diff">
      <div>
        {lines.map((line, index) => (
          <div key={index} className={cx(line.sign === '+' && 'added', line.sign === '-' && 'removed')}>
            <span aria-hidden>{line.sign}</span>
            {line.text || ' '}
          </div>
        ))}
      </div>
    </div>
  );
}

/** 展开时高度平滑变化；收起时内容不留在页面里 */
export function Folding({ open, children }: { open: boolean; children: React.ReactNode }) {
  const [kept, setKept] = useState(open);
  if (open && !kept) setKept(true);
  return (
    <div className="chat-folding" data-open={open} onTransitionEnd={() => !open && setKept(false)}>
      <div>{kept && children}</div>
    </div>
  );
}

/** 工具的参数，授权卡片和展开的工具行共用 */
export function Parameters({ tool }: { tool: Pick<Tool, 'name' | 'input' | 'patch'> }) {
  if (tool.name === 'ExitPlanMode') return <ChatMarkdown text={str(tool.input, 'plan')} />;
  const lines = changedLines(tool);
  if (lines) {
    return (
      <>
        <div className="chat-path">{filePath(tool.input)}</div>
        <Diff lines={lines} />
      </>
    );
  }
  return (
    <pre className="chat-output">
      <Code code={parameters(tool.name, tool.input)} language={tool.name === 'Bash' ? 'sh' : ''} />
    </pre>
  );
}

function Detail({ tool }: { tool: Tool }) {
  // 改成功的文件看改动就够了，结果只是一句「已更新」
  const quiet = !tool.error && changedLines(tool) !== null;
  return (
    <div className="chat-detail">
      <Parameters tool={tool} />
      {!quiet && tool.result !== null && <pre className={cx('chat-output', tool.error && 'failed')}>{tool.result || '没有输出'}</pre>}
    </div>
  );
}

function Counts({ tool }: { tool: Tool }) {
  const lines = tool.error || tool.denied ? null : changedLines(tool);
  if (!lines) return null;
  const count = (sign: Line['sign']) => lines.filter((line) => line.sign === sign).length;
  return (
    <span className="chat-counts">
      {count('+') > 0 && <span className="added">+{count('+')}</span>}
      {count('-') > 0 && <span className="removed">-{count('-')}</span>}
    </span>
  );
}

function ToolRow({ tool, busy }: { tool: Tool; busy: boolean }) {
  const [open, setOpen] = useState(false);
  const working = busy && tool.result === null;
  return (
    <div>
      <button type="button" className="chat-tool" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className={cx('chat-tool-label', working && 'chat-shimmer')}>{describe(tool.name, tool.input)}</span>
        <Counts tool={tool} />
        {tool.denied ? <span className="chat-failed">已拒绝</span> : tool.error && <span className="chat-failed">失败</span>}
        <ChevronRight className="chat-chevron" strokeWidth={2} />
      </button>
      <Folding open={open}>
        <Detail tool={tool} />
      </Folding>
    </div>
  );
}

/** 连着的几次工具调用：都做完后收成一行，点开再看每一步；正在做时直接列出来 */
export const ToolGroup = memo(function ToolGroup({ tools, busy, last }: { tools: Tool[]; busy: boolean; last: boolean }) {
  const [open, setOpen] = useState(false);
  const active = busy && last;
  if (tools.length === 1) return <ToolRow tool={tools[0]!} busy={busy} />;
  const steps = (
    <div className="chat-steps">
      {tools.map((tool) => (
        <ToolRow key={tool.id} tool={tool} busy={busy} />
      ))}
    </div>
  );
  if (active) return steps;
  const failed = tools.filter((tool) => tool.error).length;
  return (
    <div>
      <button type="button" className="chat-tool" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="chat-tool-label">{summarize(tools)}</span>
        {failed > 0 && <span className="chat-failed">{failed} 次失败</span>}
        <ChevronRight className="chat-chevron" strokeWidth={2} />
      </button>
      <Folding open={open}>
        <div className="chat-group">{steps}</div>
      </Folding>
    </div>
  );
});
