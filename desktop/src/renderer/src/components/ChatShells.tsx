import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { ChevronRight, Square, SquareTerminal } from 'lucide-react';
import type { ChatCommand, ChatShell } from '@shared/types';
import { fay } from '../api';
import type { Chat } from '../chat';
import * as chats from '../chats';
import { str } from '../tools';
import { duration } from './ChatRows';
import { Folding } from './ChatTools';
import { cx } from './ui';

/** 终端里的颜色和光标控制符 */
const ESCAPES = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])/g;

function useNow() {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  return now;
}

function Output({ id, shell, command }: { id: string; shell: string; command: string }) {
  const { value: output, failure } = chats.useRefreshed(`${id}:${shell}`, true, async () => (await fay.chatShell(id, shell)).replace(ESCAPES, ''));
  const box = useRef<HTMLPreElement>(null);
  const stick = useRef(true);
  useLayoutEffect(() => {
    if (stick.current && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [output]);
  return (
    <div className="chat-shell-detail">
      {command && <pre className="chat-output">{command}</pre>}
      <pre
        ref={box}
        className={cx('chat-output', failure && 'failed')}
        tabIndex={0}
        aria-label="输出"
        onScroll={({ currentTarget: element }) => {
          stick.current = element.scrollHeight - element.scrollTop - element.clientHeight < 20;
        }}
      >
        {failure ? `读不了输出：${failure}` : output === null ? '' : output || '还没有输出'}
      </pre>
    </div>
  );
}

function ShellRow({ id, shell, command, now, onStop }: { id: string; shell: ChatShell; command: string; now: number; onStop: () => Promise<boolean> }) {
  const [open, setOpen] = useState(false);
  const [stopping, setStopping] = useState(false);
  const name = shell.description || command;
  return (
    <div>
      <div className="chat-shell">
        <button type="button" className="chat-shell-name" aria-expanded={open} onClick={() => setOpen(!open)}>
          <ChevronRight className="chat-chevron" strokeWidth={2} />
          <span className="truncate">{name}</span>
          <span className="chat-muted shrink-0 tabular-nums">{duration(Math.max(0, Math.floor((now - shell.startedMs) / 1000)))}</span>
        </button>
        <button
          type="button"
          className="chat-shell-stop"
          disabled={stopping}
          aria-label={`停止 ${name}`}
          onClick={async () => {
            setStopping(true);
            if (!(await onStop())) setStopping(false);
          }}
        >
          <Square className="size-2.5" fill="currentColor" />
          {stopping ? '正在停止' : '停止'}
        </button>
      </div>
      <Folding open={open}>
        {/* 没写描述的命令，名字就是命令本身 */}
        <Output id={id} shell={shell.id} command={command === name ? '' : command} />
      </Folding>
    </div>
  );
}

/** 输入框上方那一条：正在后台运行的 shell，点开看输出、单独停掉 */
export function ShellList({ id, chat, run }: { id: string; chat: Chat; run: (command: ChatCommand) => Promise<boolean> }) {
  const [open, setOpen] = useState(false);
  const now = useNow();
  const commandOf = (shell: ChatShell) => {
    const tool = chat.items.find((item) => item.kind === 'tool' && item.id === shell.toolUse);
    return tool?.kind === 'tool' ? str(tool.input, 'command') : '';
  };
  return (
    <section className="chat-shells" aria-label="后台运行的 shell">
      <button type="button" className="chat-shells-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <SquareTerminal className="size-4 shrink-0" strokeWidth={1.75} />
        <span className="shrink-0">{chat.shells.length} 个 shell 正在运行</span>
        <span className="chat-muted min-w-0 flex-1 truncate">{!open && chat.shells.map((shell) => shell.description).join('、')}</span>
        <ChevronRight className="chat-chevron" strokeWidth={2} />
      </button>
      <Folding open={open}>
        <div className="chat-shells-list">
          {chat.shells.map((shell) => (
            <ShellRow key={shell.id} id={id} shell={shell} command={commandOf(shell)} now={now} onStop={() => run({ kind: 'stopShell', id: shell.id })} />
          ))}
        </div>
      </Folding>
    </section>
  );
}
