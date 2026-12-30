// 图形界面会话：事件和历史记录怎么变成界面上的一条条消息
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { apply, digest, fromHistory, newChat, rows, suggest, typing, type Chat } from '../src/renderer/src/chat.ts';
import type { ChatEvent } from '../src/shared/types.ts';

type Loose = ChatEvent extends infer E ? (E extends { seq: number } ? Omit<E, 'seq'> : never) : never;
const play = (events: Loose[], chat: Chat = newChat()) => events.reduce((state, event) => apply(state, { seq: 0, ...event } as ChatEvent), chat);

const said: Loose = { kind: 'user', text: '帮我写个文件', images: [] };
const write: Loose = { kind: 'toolUse', id: 't1', name: 'Write', input: { file_path: '/work/a.txt' } };
const ask: Loose = { kind: 'permission', request: 'r1', toolUse: 't1', tool: 'Write', description: '', input: {}, canRemember: true };

test('streamed pieces grow one message and the finished text replaces it', () => {
  const typed = play([said, { kind: 'textDelta', text: '好' }, { kind: 'textDelta', text: '的' }]);
  assert.equal(typed.busy, true);
  assert.deepEqual(typed.items.at(-1), { kind: 'assistant', text: '好的', streaming: true });
  const done = play([{ kind: 'text', text: '好的。' }], typed);
  assert.deepEqual(done.items.slice(1), [{ kind: 'assistant', text: '好的。', streaming: false }]);
});

test('an automatic check on the overseer starts a turn but is not something the user said', () => {
  const woken = play([{ kind: 'wake', text: '检查一遍' }]);
  assert.equal(woken.busy, true);
  assert.deepEqual(woken.items, [{ kind: 'wake', text: '检查一遍' }]);
  assert.deepEqual(fromHistory([{ kind: 'wake', text: '检查一遍' }]), woken.items);
});

test('the short view keeps questions, the last answer of each turn and errors, and no answer until the turn is over', () => {
  const read: Loose = { kind: 'toolUse', id: 't0', name: 'Read', input: {} };
  const texts = (chat: Chat) => digest(chat).map((item) => 'text' in item && item.text);
  const working = play([{ kind: 'wake', text: '检查一遍' }, { kind: 'text', text: '先看看' }, read, { kind: 'text', text: '还差两个' }, said, { kind: 'text', text: '好，我先读' }]);
  assert.deepEqual(texts(working), ['还差两个', '帮我写个文件']);
  const done = play([read, { kind: 'text', text: '写好了' }, { kind: 'turnEnd', ok: true, interrupted: false, message: null }], working);
  assert.deepEqual(texts(done), ['还差两个', '帮我写个文件', '写好了']);
  const failed = play([said, { kind: 'turnEnd', ok: false, interrupted: false, message: '额度用完了' }], done);
  assert.equal(texts(failed).at(-1), '额度用完了');
});

test('a tool result fills in the matching call', () => {
  const chat = play([said, write, { kind: 'toolResult', id: 't1', error: false, text: 'File created', patch: null }]);
  const tool = chat.items.at(-1)!;
  assert.ok(tool.kind === 'tool' && tool.result === 'File created' && !tool.error);
});

test('requests wait in order, and saying why not counts as a message', () => {
  const waiting = play([said, write, ask, { ...ask, request: 'r2', toolUse: 't2' }]);
  assert.deepEqual(waiting.asks.map((item) => item.request), ['r1', 'r2']);
  const refused = play([{ kind: 'answered', request: 'r1', decision: 'deny', message: '换个名字' }], waiting);
  assert.deepEqual(refused.asks.map((item) => item.request), ['r2']);
  assert.ok(refused.items.some((item) => item.kind === 'tool' && item.denied));
  assert.deepEqual(refused.items.at(-1), { kind: 'user', text: '换个名字', images: [] });
});

test('a request disappears when claude withdraws it or the turn ends', () => {
  assert.equal(play([said, ask, { kind: 'permissionCancelled', request: 'r1' }]).asks.length, 0);
  const stopped = play([said, ask, { kind: 'turnEnd', ok: false, interrupted: true, message: null }]);
  assert.equal(stopped.asks.length, 0);
  assert.equal(stopped.busy, false);
  assert.deepEqual(stopped.items.at(-1), { kind: 'notice', tone: 'muted', text: '已停止' });
});

test('a crash explains itself, closing a conversation does not', () => {
  const crashed = play([said, { kind: 'exited', code: 1, stderr: 'boom\n' }]);
  assert.equal(crashed.running, false);
  assert.deepEqual(crashed.items.at(-1), { kind: 'notice', tone: 'error', text: 'Claude 意外退出了（退出码 1）：boom' });
  assert.equal(play([said, { kind: 'exited', code: null, stderr: '' }]).items.length, 1);
});

test('clearing the conversation starts from an empty page', () => {
  const chat = play([said, { kind: 'text', text: '好' }, { kind: 'reset' }]);
  assert.equal(chat.items.length, 1);
});

test('consecutive tool calls share a row and text between them splits it', () => {
  const chat = play([said, write, { ...write, id: 't2' }, { kind: 'text', text: '接着' }, { ...write, id: 't3' }]);
  assert.deepEqual(rows(chat.items).map((row) => ('tools' in row ? row.tools.length : row.item.kind)), ['user', 2, 'assistant', 1]);
});

test('saved conversations keep stops and compactions', () => {
  const items = fromHistory([{ kind: 'user', text: '你好', images: [] }, { kind: 'interrupted' }, { kind: 'compacted' }]);
  assert.deepEqual(items.map((item) => item.kind), ['user', 'notice', 'notice']);
});

test('a finished background task shows as one line, not as something the user said', () => {
  const text = 'Background agent "Review" completed';
  const expected = [{ kind: 'notice', tone: 'muted', text }];
  assert.deepEqual(fromHistory([{ kind: 'task', text }]), expected);
  assert.deepEqual(play([{ kind: 'task', text }]).items, expected);
  const typing = play([{ kind: 'textDelta', text: '好' }, { kind: 'task', text }, { kind: 'textDelta', text: '的' }, { kind: 'text', text: '好的' }]);
  assert.deepEqual(typing.items, [...expected, { kind: 'assistant', text: '好的', streaming: false }]);
});

test('a slash completes anywhere a word can start, but not inside paths', () => {
  assert.deepEqual(typing('/com', 4), { sign: '/', query: 'com', from: 0, leading: true });
  assert.deepEqual(typing('看 /com', 6), { sign: '/', query: 'com', from: 2, leading: false });
  assert.deepEqual(typing('请用/com', 6), { sign: '/', query: 'com', from: 2, leading: false });
  assert.deepEqual(typing('第一行\n/com', 8), { sign: '/', query: 'com', from: 4, leading: false });
  for (const text of ['/compact now', 'src/com', '看 /tmp/com', '~/com', 'https://com', '1/2', '</com']) assert.equal(typing(text, text.length), null, text);
});

test('an at-sign completes after a space', () => {
  assert.deepEqual(typing('看 @src/a', 8), { sign: '@', query: 'src/a', from: 2, leading: false });
  assert.equal(typing('a@b.com', 7), null);
});

const command = (name: string, more = {}) => ({ name, description: '', argumentHint: '', ...more });
const inserts = (text: string, commands = [command('')], files: string[] = []) => suggest(typing(text, text.length)!, commands, files).map((item) => item.insert);

test('names starting with the query come first', () => {
  assert.deepEqual(inserts('/co', [command('recompile'), command('compact')]), ['/compact ', '/recompile ']);
  assert.deepEqual(inserts('/review', [command('review-expert'), command('review')]), ['/review ', '/review-expert ']);
  assert.deepEqual(inserts('@app', [], ['app/readme.md', 'src/App.tsx']), ['@src/App.tsx ']);
});

test('only skills are offered in the middle of a sentence, claude ignores its own commands there', () => {
  const commands = [command('compact', { builtin: true }), command('code-review', { builtin: true, menuDescription: 'Review' }), command('commit')];
  assert.deepEqual(inserts('/co', commands), ['/compact ', '/code-review ', '/commit ']);
  assert.deepEqual(inserts('改完 /co', commands), ['/code-review ', '/commit ']);
});

test('running shells go away when claude exits', () => {
  const shell = { id: 'b1', toolUse: 't1', description: '跑服务', startedMs: 1 };
  const chat = play([{ kind: 'shells', running: [shell] }]);
  assert.deepEqual(chat.shells, [shell]);
  assert.deepEqual(play([{ kind: 'exited', code: 0, stderr: '' }], chat).shells, []);
});

const call = (id: string, name: string): Loose => ({ kind: 'toolUse', id, name, input: {} });
const agent = (id: string, state: 'running' | 'completed' | 'stopped', more = {}): Loose => ({ kind: 'agent', id, task: `task-${id}`, state, startedMs: 1, ms: 0, tools: 0, tokens: 0, result: '', ...more });

test('sub-agents started together share a row of their own between other tool calls', () => {
  const list = rows(play([call('a', 'Read'), call('b', 'Agent'), call('c', 'Agent'), call('d', 'Read')]).items);
  const ids = (tools: { id: string }[]) => tools.map((tool) => tool.id);
  assert.deepEqual(list.map((row) => ('agents' in row ? { agents: ids(row.agents) } : 'tools' in row ? ids(row.tools) : row.item.kind)), [['a'], { agents: ['b', 'c'] }, ['d']]);
});

test('a stopped sub-agent keeps the counts it had and the steps it took', () => {
  const chat = play([
    call('b', 'Agent'),
    agent('b', 'running'),
    { kind: 'agentStep', agent: 'b', id: 's1', name: 'Bash', input: { command: 'ls' } },
    { kind: 'agentStep', agent: 'b', id: 's2', name: 'Read', input: {} },
    { kind: 'agentStepEnd', agent: 'b', id: 's1', error: true },
    agent('b', 'running', { tools: 3, tokens: 900 }),
    agent('b', 'stopped', { ms: 4000 }),
  ]);
  const { tools, tokens, ms, steps } = chat.agents.b!;
  assert.deepEqual({ tools, tokens, ms, steps: steps.map((step) => step.state) }, { tools: 3, tokens: 900, ms: 4000, steps: ['failed', 'running'] });
});

test('sub-agents that overlap are one batch, and the next ones start a new batch', () => {
  const both = play([call('a', 'Agent'), call('b', 'Agent'), agent('a', 'running'), agent('b', 'running'), agent('a', 'completed')]);
  assert.deepEqual(both.crew, ['a', 'b']);
  const later = [call('c', 'Agent'), agent('c', 'running')];
  assert.deepEqual(play(later, both).crew, ['a', 'b', 'c']);
  assert.deepEqual(play([agent('b', 'completed'), ...later], both).crew, ['c']);
  // 子 Agent 自己派出的，主对话里没有对应的工具调用
  assert.deepEqual(play([agent('nested', 'running')], both).crew, ['a', 'b']);
});
