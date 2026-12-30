// MR / PR 归到哪一类、找到哪个会话、交给会话时写什么
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import type { Conversation, Review, ReviewDetail } from '../src/shared/types.ts';

// reviews.ts 连带引入 window.fay 和不带后缀的路径，测试里只要它的纯函数
registerHooks({
  resolve: (specifier, context, next) => (specifier === './api' ? { url: 'data:text/javascript,export const fay = {}', shortCircuit: true } : next(specifier, context)),
});
const { bucket, handoff, owner, reference } = await import('../src/renderer/src/reviews.ts');

const NOW = Date.parse('2026-12-30T12:00:00Z');
const item = (fields: Partial<Review> = {}): Review => ({
  url: 'https://git.example.com/web/h5/-/merge_requests/12',
  repository: 'web/h5',
  number: 12,
  title: '加邀请入口',
  description: '',
  author: '我',
  mine: true,
  state: 'ready',
  checks: null,
  approvers: [],
  unresolved: 0,
  source: 'feat/invite',
  target: 'master',
  additions: 1,
  deletions: 1,
  files: 1,
  updatedAt: '2026-12-30T01:00:00Z',
  sha: 'abc',
  canMerge: true,
  methods: ['squash'],
  ...fields,
});
const detail = (fields: Partial<ReviewDetail> = {}): ReviewDetail => ({ review: null, checks: [], discussions: [], ...fields });

test('every request lands in exactly one group, and old ones stop asking for attention', () => {
  assert.equal(bucket(item(), NOW), 'ready');
  assert.equal(bucket(item({ canMerge: false }), NOW), 'waiting');
  assert.equal(bucket(item({ state: 'conflict' }), NOW), 'todo');
  assert.equal(bucket(item({ state: 'approval' }), NOW), 'waiting');
  assert.equal(bucket(item({ state: 'approval', unresolved: 1 }), NOW), 'todo');
  assert.equal(bucket(item({ state: 'draft', checks: 'failed' }), NOW), 'waiting');
  assert.equal(bucket(item({ state: 'approval', mine: false }), NOW), 'todo');
  assert.equal(bucket(item({ updatedAt: '2026-11-21T00:00:00Z' }), NOW), 'stale');
});

test('the conversation that opened the request wins over one that shares the branch name', () => {
  const task = (id: string, branch: string, repository: string) => ({ id, branch, repository, external: false }) as Conversation;
  const tasks = [task('same-name', 'feat/invite', '/code/other'), task('branch', 'feat/invite', '/code/h5'), task('opened', 'main', '/code/h5')];
  assert.equal(owner(item(), { [item().url]: 'opened' }, tasks)?.id, 'opened');
  assert.equal(owner(item(), {}, tasks)?.id, 'branch');
  assert.equal(owner(item({ source: 'x' }), {}, tasks), undefined);
});

test('handing over lists what blocks the merge and nothing when it is only waiting for others', () => {
  assert.equal(handoff(item({ state: 'approval' }), detail()), null);
  const text = handoff(
    item({ state: 'conflict' }),
    detail({
      checks: [{ name: 'lint', state: 'failed', url: 'https://ci/1' }, { name: 'test', state: 'passed', url: null }],
      discussions: [{ author: '王', text: '这里\n会报错', url: 'https://note', place: 'a.ts:9' }],
    }),
  )!;
  assert.match(text, /master 有冲突/);
  assert.match(text, /lint（https:\/\/ci\/1）/);
  assert.doesNotMatch(text, /test/);
  assert.match(text, /a\.ts:9 王：这里 会报错/);
});

test('references follow each site: ! for GitLab, # for GitHub', () => {
  assert.equal(reference(item()), 'h5!12');
  assert.equal(reference(item({ url: 'https://github.com/me/app/pull/7', repository: 'me/app', number: 7 })), 'app#7');
});
