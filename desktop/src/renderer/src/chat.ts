// 图形界面会话的状态：事件和历史记录怎么变成一条条消息，行为由 desktop/test/chat.test.ts 锁住
import type { ChatAgent, ChatEntry, ChatEvent, ChatImage, ChatModel, ChatPatch, ChatShell, ChatSlashCommand } from '@shared/types';

export interface Tool {
  kind: 'tool';
  id: string;
  name: string;
  input: Record<string, unknown>;
  result: string | null;
  error: boolean;
  /** 用户在授权时拒绝了 */
  denied: boolean;
  patch: ChatPatch | null;
}

export interface Step {
  id: string;
  name: string;
  input: Record<string, unknown>;
  state: 'running' | 'done' | 'failed';
}

export type Agent = ChatAgent & { steps: Step[] };

export type Item =
  | { kind: 'user'; text: string; images: ChatImage[] }
  | { kind: 'wake'; text: string }
  | { kind: 'assistant'; text: string; streaming: boolean }
  | { kind: 'thinking'; text: string }
  | Tool
  | { kind: 'notice'; tone: 'muted' | 'error'; text: string };

export type Ask = Extract<ChatEvent, { kind: 'permission' }>;

export interface Chat {
  items: Item[];
  /** 等用户回答的授权请求，先来的排前面 */
  asks: Ask[];
  /** 这次启动后派出的子 Agent，按派它的那次工具调用编号 */
  agents: Record<string, Agent>;
  /** 最近一批并行的子 Agent，按派出顺序；全部结束后再派就是新的一批 */
  crew: string[];
  shells: ChatShell[];
  busy: boolean;
  compacting: boolean;
  running: boolean;
  commands: ChatSlashCommand[];
  models: ChatModel[];
  model: string;
  effort: string | null;
  mode: string;
  usage: { used: number; window: number; autoCompact: boolean } | null;
}

export function newChat(): Chat {
  return {
    items: [],
    asks: [],
    agents: {},
    crew: [],
    shells: [],
    busy: false,
    compacting: false,
    running: true,
    commands: [],
    models: [],
    model: '',
    effort: null,
    mode: 'default',
    usage: null,
  };
}

export function fromHistory(entries: ChatEntry[]): Item[] {
  return entries.map((entry): Item => {
    switch (entry.kind) {
      case 'user':
      case 'wake':
      case 'thinking':
        return entry;
      case 'assistant':
        return { ...entry, streaming: false };
      case 'tool':
        return { ...entry, denied: false };
      case 'task':
        return { kind: 'notice', tone: 'muted', text: entry.text };
      case 'interrupted':
        return { kind: 'notice', tone: 'muted', text: '已停止' };
      case 'compacted':
        return { kind: 'notice', tone: 'muted', text: '之前的对话已压缩' };
    }
  });
}

/** 正在打字的那段文字定稿 */
function settle(items: Item[]): Item[] {
  const last = items[items.length - 1];
  if (last?.kind !== 'assistant' || !last.streaming) return items;
  return [...items.slice(0, -1), { ...last, streaming: false }];
}

function notice(items: Item[], tone: 'muted' | 'error', text: string): Item[] {
  return [...settle(items), { kind: 'notice', tone, text }];
}

function withSteps(chat: Chat, id: string, change: (steps: Step[]) => Step[]): Chat {
  const agent = chat.agents[id];
  return agent ? { ...chat, agents: { ...chat.agents, [id]: { ...agent, steps: change(agent.steps) } } } : chat;
}

export function apply(chat: Chat, event: ChatEvent): Chat {
  const items = chat.items;
  const last = items[items.length - 1];
  switch (event.kind) {
    case 'begin':
      return chat;
    case 'ready':
      return { ...chat, commands: event.commands ?? [], models: event.models ?? [], mode: event.mode || chat.mode };
    case 'user':
      return { ...chat, busy: true, items: [...settle(items), { kind: 'user', text: event.text, images: event.images }] };
    case 'wake':
      return { ...chat, busy: true, items: [...settle(items), { kind: 'wake', text: event.text }] };
    case 'started':
      return { ...chat, busy: true, model: event.model || chat.model, mode: event.mode || chat.mode };
    case 'model':
      return { ...chat, model: event.model || chat.model, effort: event.effort };
    case 'mode':
      return { ...chat, mode: event.mode, compacting: false };
    case 'usage':
      return { ...chat, usage: { used: event.used, window: event.window, autoCompact: event.autoCompact } };
    case 'textDelta':
      if (last?.kind === 'assistant' && last.streaming) {
        return { ...chat, items: [...items.slice(0, -1), { ...last, text: last.text + event.text }] };
      }
      return { ...chat, items: [...items, { kind: 'assistant', text: event.text, streaming: true }] };
    case 'text':
      // 打字过程中收到的片段以这条完整文字为准
      return {
        ...chat,
        items: [
          ...(last?.kind === 'assistant' && last.streaming ? items.slice(0, -1) : items),
          { kind: 'assistant', text: event.text, streaming: false },
        ],
      };
    case 'thinking':
      return { ...chat, items: [...settle(items), { kind: 'thinking', text: event.text }] };
    case 'toolUse': {
      const { id, name, input } = event;
      return { ...chat, items: [...settle(items), { kind: 'tool', id, name, input, result: null, error: false, denied: false, patch: null }] };
    }
    case 'toolResult':
      return {
        ...chat,
        items: items.map((item) =>
          item.kind === 'tool' && item.id === event.id ? { ...item, result: event.text, error: event.error, patch: event.patch } : item,
        ),
      };
    case 'permission':
      return { ...chat, busy: true, asks: [...chat.asks, event] };
    case 'answered': {
      const ask = chat.asks.find((item) => item.request === event.request);
      const answered = items.map((item) =>
        event.decision === 'deny' && item.kind === 'tool' && item.id === ask?.toolUse ? { ...item, denied: true } : item,
      );
      return {
        ...chat,
        asks: chat.asks.filter((item) => item !== ask),
        items: event.message ? [...answered, { kind: 'user', text: event.message, images: [] }] : answered,
      };
    }
    case 'permissionCancelled':
      return { ...chat, asks: chat.asks.filter((ask) => ask.request !== event.request) };
    case 'task': {
      // 通知可能在打字中途到，插在正在打的那段前面，后面的片段才能接着拼
      const at = last?.kind === 'assistant' && last.streaming ? items.length - 1 : items.length;
      return { ...chat, items: [...items.slice(0, at), { kind: 'notice', tone: 'muted', text: event.text }, ...items.slice(at)] };
    }
    case 'shells':
      return { ...chat, shells: event.running };
    case 'agent': {
      const { id, task, state, startedMs, ms, tools, tokens, result } = event;
      const before = chat.agents[id];
      const agent: Agent = {
        task,
        state,
        // 还没切换到当前版本的后台服务不带启动时间
        startedMs: startedMs ?? before?.startedMs ?? Date.now(),
        ms,
        // 刚启动和被停止时 CLI 不带用量，留着上一次的
        tools: tools || (before?.tools ?? 0),
        tokens: tokens || (before?.tokens ?? 0),
        result,
        steps: before?.steps ?? [],
      };
      const next = { ...chat, agents: { ...chat.agents, [id]: agent } };
      // 子 Agent 自己又派出的不单独列
      const ours = items.some((item) => item.kind === 'tool' && item.id === id);
      if (state !== 'running' || !ours) return next;
      const crew = chat.crew.some((member) => chat.agents[member]?.state === 'running') ? chat.crew : [];
      return { ...next, crew: crew.includes(id) ? crew : [...crew, id] };
    }
    case 'agentStep': {
      const { id, name, input } = event;
      return withSteps(chat, event.agent, (steps) => [...steps, { id, name, input, state: 'running' }]);
    }
    case 'agentStepEnd':
      return withSteps(chat, event.agent, (steps) =>
        steps.map((step) => (step.id === event.id ? { ...step, state: event.error ? 'failed' : 'done' } : step)),
      );
    case 'compacting':
      return { ...chat, busy: true, compacting: true };
    case 'compacted':
      return { ...chat, compacting: false, items: notice(items, 'muted', '之前的对话已压缩') };
    case 'reset':
      return { ...chat, asks: [], usage: null, crew: [], items: [{ kind: 'notice', tone: 'muted', text: '已清空，从这里开始是新的对话' }] };
    case 'refused':
      return { ...chat, items: notice(items, 'error', event.message) };
    case 'turnEnd': {
      const ended = { ...chat, busy: false, compacting: false, asks: [] };
      if (event.interrupted) return { ...ended, items: notice(items, 'muted', '已停止') };
      if (event.message) return { ...ended, items: notice(items, 'error', event.message) };
      return { ...ended, items: settle(items) };
    }
    case 'exited': {
      const ended = { ...chat, busy: false, compacting: false, running: false, asks: [], shells: [], crew: [] };
      // 用户关掉会话也会走到这里，那时没有错误输出，不提示
      const detail = event.stderr.trim();
      if (!detail || event.code === 0 || event.code === null) return { ...ended, items: settle(items) };
      return { ...ended, items: notice(items, 'error', `Claude 意外退出了（退出码 ${event.code}）：${detail}`) };
    }
  }
}

/** 旧版 CLI 里这个工具叫 Task */
export const isAgent = (tool: Tool) => tool.name === 'Agent' || tool.name === 'Task';

/** 界面上的一行：连续的工具调用收成一组，连着派出的子 Agent 另收一组 */
export type Row = { key: string; item: Exclude<Item, Tool> } | { key: string; tools: Tool[] } | { key: string; agents: Tool[] };

export function rows(items: Item[]): Row[] {
  const list: Row[] = [];
  items.forEach((item, index) => {
    const last = list[list.length - 1];
    if (item.kind !== 'tool') list.push({ key: String(index), item });
    else if (isAgent(item)) {
      if (last && 'agents' in last) last.agents.push(item);
      else list.push({ key: String(index), agents: [item] });
    } else if (last && 'tools' in last) last.tools.push(item);
    else list.push({ key: String(index), tools: [item] });
  });
  return list;
}

/** 只看要点：用户说的话、每一轮最后的答复和报错；还没做完的那一轮不算有答复 */
export function digest({ items, busy }: Pick<Chat, 'items' | 'busy'>): Item[] {
  const kept: Item[] = [];
  let answer: Item | null = null;
  const close = () => {
    if (answer) kept.push(answer);
    answer = null;
  };
  for (const item of items) {
    if (item.kind === 'assistant') answer = item;
    else if (item.kind === 'user' || item.kind === 'wake' || (item.kind === 'notice' && item.tone === 'error')) {
      close();
      if (item.kind !== 'wake') kept.push(item);
    }
  }
  if (!busy) close();
  return kept;
}

export interface Suggestion {
  /** 选中后填进输入框的文字 */
  insert: string;
  label: string;
  hint: string;
}

export interface Token {
  sign: '/' | '@';
  query: string;
  /** 它在文字里的起点 */
  from: number;
  /** 前面没有别的字；CLI 自带的命令只有写在最前面才会执行 */
  leading: boolean;
}

/** 正在输入的 / 命令或 @ 文件名；/ 前面可以直接是汉字，但路径、网址和 1/2 里的不算 */
export function typing(text: string, caret: number): Token | null {
  const before = text.slice(0, caret);
  const slash = /(?:^|[^\w/:.~<)-])\/([^\s/]*)$/.exec(before);
  if (slash) {
    const from = caret - slash[1]!.length - 1;
    return { sign: '/', query: slash[1]!, from, leading: before.slice(0, from).trim() === '' };
  }
  const at = /(?:^|\s)@([^\s@]*)$/.exec(before);
  return at ? { sign: '@', query: at[1]!, from: caret - at[1]!.length - 1, leading: false } : null;
}

const LIMIT = 50;

/** 名字和输入一样的排最前，其次是以输入开头的，再是中间包含的 */
function ranked<T>(list: T[], query: string, name: (item: T) => string): T[] {
  const lower = query.toLowerCase();
  const at = (item: T) => name(item).toLowerCase().indexOf(lower);
  const same = (item: T) => name(item).toLowerCase() === lower;
  return [...list.filter(same), ...list.filter((item) => at(item) === 0 && !same(item)), ...list.filter((item) => at(item) > 0)].slice(0, LIMIT);
}

/** 写在句子中间时 Claude 也会照着用的：技能和自定义命令 */
const isSkill = (command: ChatSlashCommand) => !command.builtin || Boolean(command.menuDescription || command.source);

export function suggest({ sign, query, leading }: Token, commands: ChatSlashCommand[], files: string[]): Suggestion[] {
  if (sign === '/') {
    return ranked(leading ? commands : commands.filter(isSkill), query, (command) => command.name).map((command) => ({
      insert: `/${command.name} `,
      label: `/${command.name}${command.argumentHint ? ` ${command.argumentHint}` : ''}`,
      hint: command.description,
    }));
  }
  const base = (path: string) => path.slice(path.lastIndexOf('/') + 1);
  return ranked(files, query, query.includes('/') ? (path) => path : base).map((path) => ({
    insert: `@${path} `,
    label: base(path),
    hint: path,
  }));
}
