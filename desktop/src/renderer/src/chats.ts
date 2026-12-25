import { useEffect, useState, useSyncExternalStore } from 'react';
import type { ChatCommand, ChatEvent, ChatImage } from '@shared/types';
import { fay } from './api';
import { apply, fromHistory, newChat, type Chat, type Item } from './chat';

/** 一个会话这一轮的图形界面内容；切走时留着，再打开不用重新读 */
interface Entry {
  run: number | null;
  chat: Chat;
  /** 重放和历史读完之前到达的事件 */
  pending: ChatEvent[] | null;
  /** 处理过的最后一条事件的编号 */
  seq: number;
  failure: string | null;
  scheduled: boolean;
}

interface Draft {
  text: string;
  images: ChatImage[];
}

const entries = new Map<string, Entry>();
const drafts = new Map<string, Draft>();
const inputs = new Map<string, HTMLTextAreaElement>();
const listeners = new Set<() => void>();
const decoder = new TextDecoder();

const changed = () => listeners.forEach((listener) => listener());

/** 刚切换到终端时，这里也会收到终端的输出，不是事件的都跳过；抛错会让终端收不到这段输出 */
const parse = (data: Uint8Array): ChatEvent[] =>
  decoder
    .decode(data)
    .split('\n')
    .flatMap((line) => {
      try {
        const event = JSON.parse(line) as ChatEvent | null;
        return typeof event?.seq === 'number' ? [event] : [];
      } catch {
        return [];
      }
    });

/** 打字时一秒会来几十条事件，攒到下一帧一起画 */
function schedule(entry: Entry) {
  if (entry.scheduled) return;
  entry.scheduled = true;
  // 窗口被挡住时 requestAnimationFrame 会停，定时器不会
  setTimeout(() => {
    entry.scheduled = false;
    changed();
  }, 16);
}

/** 编号必须正好接着上一条：重放里有过的、上一轮迟到的都不要 */
function take(entry: Entry, events: ChatEvent[]) {
  for (const event of events) {
    if (event.seq !== entry.seq + 1) continue;
    entry.seq = event.seq;
    entry.chat = apply(entry.chat, event);
  }
  schedule(entry);
}

fay.onOutput((id, data) => {
  const entry = entries.get(id);
  if (!entry) return;
  if (entry.pending) entry.pending.push(...parse(data));
  else take(entry, parse(data));
});

async function load(id: string, entry: Entry) {
  try {
    const replay = parse((await fay.attach(id)) ?? new Uint8Array());
    // 之前的记录读不出来时，这一轮的内容照样能看能用
    const items = await fay.chatHistory(id).then(fromHistory, (failure: Error): Item[] => [
      { kind: 'notice', tone: 'error', text: `之前的对话读不出来：${failure.message}` },
    ]);
    let chat: Chat = { ...newChat(), items };
    // 重放里去掉了已经有完整文字的片段，编号不连续
    for (const event of replay) chat = apply(chat, event);
    entry.chat = chat;
    entry.seq = replay.at(-1)?.seq ?? -1;
    const pending = entry.pending ?? [];
    entry.pending = null;
    take(entry, pending);
  } catch (failure) {
    entry.failure = (failure as Error).message;
    changed();
  }
}

function open(id: string, run: number | null) {
  const current = entries.get(id);
  if (current?.run === run && !current.failure) return;
  const entry: Entry = { run, chat: newChat(), pending: [], seq: -1, failure: null, scheduled: false };
  entries.set(id, entry);
  load(id, entry);
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

/** 还没读完时返回 null */
export function useChat(id: string, run: number | null): { chat: Chat | null; failure: string | null } {
  useEffect(() => open(id, run), [id, run]);
  const chat = useSyncExternalStore(subscribe, () => {
    const entry = entries.get(id);
    return entry && entry.run === run && !entry.pending ? entry.chat : null;
  });
  const failure = useSyncExternalStore(subscribe, () => entries.get(id)?.failure ?? null);
  return { chat, failure };
}

/** 展开着的子 Agent 和 shell 每隔这么久读一次新内容 */
const REFRESH = 1000;

/** 反复读一份还在变的内容；key 变了就重新读 */
export function useRefreshed<T>(key: string, running: boolean, read: () => Promise<T>): { value: T | null; failure: string | null } {
  const [value, setValue] = useState<T | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let closed = false;
    // 结束通知比最后几行内容先到，停下后还要再读一次
    const load = async (again: boolean) => {
      try {
        const loaded = await read();
        if (closed) return;
        setValue(loaded);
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
  }, [key, running]);
  return { value, failure };
}

export const send = (id: string, command: ChatCommand) => fay.chat(id, command);

export function draft(id: string): Draft {
  return drafts.get(id) ?? { text: '', images: [] };
}

export function saveDraft(id: string, value: Draft) {
  if (value.text || value.images.length) drafts.set(id, value);
  else drafts.delete(id);
}

/** 输入框挂上时登记，别处要把文字填进来就找它 */
export function register(id: string, input: HTMLTextAreaElement): () => void {
  inputs.set(id, input);
  return () => {
    if (inputs.get(id) === input) inputs.delete(id);
  };
}

export function focus(id: string) {
  inputs.get(id)?.focus();
}

/** 把一段文字接在输入框已有内容后面，不发送；没有输入框时返回 false */
export function insert(id: string, text: string): boolean {
  const input = inputs.get(id);
  if (!input) return false;
  input.focus();
  input.setSelectionRange(input.value.length, input.value.length);
  return document.execCommand('insertText', false, input.value ? `\n${text}` : text);
}

export function forget(keep: Set<string>) {
  for (const id of entries.keys()) if (!keep.has(id)) entries.delete(id);
}
