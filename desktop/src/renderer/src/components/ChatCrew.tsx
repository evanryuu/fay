import { useEffect, useState } from 'react';
import { Bot, Check, ChevronRight, FileText, Globe, Pencil, Search, Sparkles, Split, Square, Terminal, Wrench, X, type LucideIcon } from 'lucide-react';
import type { ChatCommand } from '@shared/types';
import { isAgent, type Agent, type Chat, type Step } from '../chat';
import { EDITS, describe, str } from '../tools';
import { OUTCOME, duration, useNow } from './ChatRows';
import { Folding } from './ChatTools';
import { cx } from './ui';

/** 每个子 Agent 先只列最近这么多步 */
const RECENT = 4;
/** 做完后停一下再把步骤收起来，看得清最后一步 */
const FOLD_AFTER = 900;
/** 全部做完后，收着的那一条再留这么久 */
const LINGER = 5000;

const ICONS: Record<string, LucideIcon> = {
  Read: FileText,
  Grep: Search,
  Glob: Search,
  Bash: Terminal,
  Write: Pencil,
  WebFetch: Globe,
  WebSearch: Globe,
  Skill: Sparkles,
  Agent: Bot,
  Task: Bot,
};
const iconOf = (name: string) => (EDITS.includes(name) ? Pencil : (ICONS[name] ?? Wrench));

/** 转圈、对勾或叉 */
function Mark({ state }: { state: Agent['state'] }) {
  if (state === 'running') return <span className="chat-spinner" />;
  const Icon = state === 'completed' ? Check : state === 'failed' ? X : Square;
  return (
    <span className="chat-mark">
      <Icon strokeWidth={3.5} fill={state === 'stopped' ? 'currentColor' : 'none'} />
    </span>
  );
}

function StepRow({ step }: { step: Step }) {
  const Icon = step.state === 'failed' ? X : iconOf(step.name);
  return (
    <li className="chat-crew-step" data-state={step.state}>
      <Icon className="chat-crew-icon" strokeWidth={2} />
      <span className="chat-crew-text">
        <span className={cx(step.state === 'running' && 'chat-shimmer')}>{describe(step.name, step.input)}</span>
      </span>
    </li>
  );
}

function Member({ name, agent, now, onStop }: { name: string; agent: Agent; now: number; onStop: () => void }) {
  const running = agent.state === 'running';
  const [chosen, setChosen] = useState<boolean | null>(null);
  const [settled, setSettled] = useState(!running);
  const [all, setAll] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(!running), running ? 0 : FOLD_AFTER);
    return () => clearTimeout(timer);
  }, [running]);
  const open = chosen ?? !settled;
  const steps = all ? agent.steps : agent.steps.slice(-RECENT);
  const hidden = agent.steps.length - steps.length;
  const thinking = running && !agent.steps.some((step) => step.state === 'running');
  const seconds = Math.floor((running ? Math.max(0, now - agent.startedMs) : agent.ms) / 1000);
  return (
    <li className="chat-crew-member" data-state={agent.state}>
      <div className="chat-crew-row">
        <button type="button" className="chat-crew-name" aria-expanded={open} onClick={() => setChosen(!open)}>
          <Mark state={agent.state} />
          <span className="chat-crew-text">{name}</span>
          <span className="chat-crew-time">{duration(seconds)}</span>
          <ChevronRight className="chat-chevron" strokeWidth={2} />
        </button>
        {running && (
          <button type="button" className="chat-crew-stop" aria-label={`停止 ${name}`} title="停止" onClick={onStop}>
            <Square className="size-2.5" fill="currentColor" />
          </button>
        )}
      </div>
      <Folding open={open}>
        <ul className="chat-crew-steps">
          {hidden > 0 && (
            <li className="chat-crew-step">
              <button type="button" className="chat-crew-more" onClick={() => setAll(true)}>
                前面还有 {hidden} 步
              </button>
            </li>
          )}
          {steps.map((step) => (
            <StepRow key={step.id} step={step} />
          ))}
          {thinking && (
            <li className="chat-crew-step" data-state="running">
              <span className="chat-spinner" />
              <span className="chat-crew-bone" role="img" aria-label="正在想下一步" />
            </li>
          )}
        </ul>
      </Folding>
      {agent.state !== 'running' && (
        <div className="chat-crew-result">
          <Mark state={agent.state} />
          <span className="chat-crew-text" title={agent.result}>
            {(agent.state === 'completed' && agent.result) || OUTCOME[agent.state]}
          </span>
        </div>
      )}
    </li>
  );
}

/** 输入框上方那一条：这一批并行的子 Agent，点开是一棵任务树 */
export function CrewPanel({ chat, run }: { chat: Chat; run: (command: ChatCommand) => Promise<boolean> }) {
  const [open, setOpen] = useState(false);
  const now = useNow();
  const members = chat.crew.flatMap((id) => {
    const agent = chat.agents[id];
    const tool = chat.items.find((item) => item.kind === 'tool' && item.id === id);
    return agent && tool?.kind === 'tool' && isAgent(tool) ? [{ id, agent, name: str(tool.input, 'description') || '子 Agent' }] : [];
  });
  const working = members.filter(({ agent }) => agent.state === 'running');
  const active = working.length > 0;
  const [gone, setGone] = useState(!active);
  useEffect(() => {
    if (active) setGone(false);
    if (active || open) return;
    const timer = setTimeout(() => setGone(true), LINGER);
    return () => clearTimeout(timer);
  }, [active, open]);
  if (gone && !active) return null;

  const failed = members.filter(({ agent }) => agent.state === 'failed').length;
  const latest = working.flatMap(({ agent }) => agent.steps.filter((step) => step.state === 'running')).at(-1);
  const total = (key: 'tools' | 'tokens') => members.reduce((sum, { agent }) => sum + agent[key], 0);
  const started = Math.min(...members.map(({ agent }) => agent.startedMs));
  const ended = active ? now : Math.max(...members.map(({ agent }) => agent.startedMs + agent.ms));
  const tokens = total('tokens');
  const pill = active ? `${working.length} 个进行中` : failed > 0 ? `${failed} 个失败` : '已结束';
  const stop = (task: string) => run({ kind: 'stopShell', id: task });
  return (
    <section className="chat-strip chat-crew" aria-label="子 Agent" data-open={open}>
      <button type="button" className="chat-strip-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Bot className="size-4 shrink-0" strokeWidth={1.75} />
        <span className="shrink-0">{members.length} 个子 Agent</span>
        <span className="chat-muted min-w-0 flex-1 truncate">{!open && latest && describe(latest.name, latest.input)}</span>
        <span className="chat-crew-pill" data-state={active ? 'running' : failed > 0 ? 'failed' : 'completed'}>
          <span key={pill} className="chat-crew-text">
            {pill}
          </span>
        </span>
        <ChevronRight className="chat-chevron" strokeWidth={2} />
      </button>
      <Folding open={open}>
        <div className="chat-crew-body">
          <div className="chat-crew-root">
            <Split className="chat-crew-icon" strokeWidth={2} />
            {members.length > 1 ? `分成 ${members.length} 个任务同时做` : '派出 1 个任务'}
          </div>
          <ul className="chat-crew-tree">
            {members.map(({ id, agent, name }) => (
              <Member key={id} name={name} agent={agent} now={now} onStop={() => stop(agent.task)} />
            ))}
          </ul>
        </div>
        <div className="chat-crew-foot">
          <dl>
            <div>
              <dt>用时</dt>
              <dd>{duration(Math.max(0, Math.floor((ended - started) / 1000)))}</dd>
            </div>
            <div>
              <dt>工具调用</dt>
              <dd>{total('tools')}</dd>
            </div>
            <div>
              <dt>Token</dt>
              <dd>{tokens < 1000 ? tokens : `${(tokens / 1000).toFixed(1)}k`}</dd>
            </div>
          </dl>
          {active && (
            <button type="button" className="chat-crew-stop-all" onClick={() => working.forEach(({ agent }) => stop(agent.task))}>
              全部停止
            </button>
          )}
        </div>
      </Folding>
    </section>
  );
}
