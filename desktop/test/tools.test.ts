// 工具调用的中文说明和改动预览
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { Tool } from '../src/renderer/src/chat.ts';
import { changedLines, describe, summarize } from '../src/renderer/src/tools.ts';

const tool = (name: string, input: Record<string, unknown>): Tool => ({ kind: 'tool', id: name, name, input, result: '', error: false, denied: false, patch: null });

test('tools are described in plain words', () => {
  assert.equal(describe('Edit', { file_path: '/site/index.html' }), '修改 index.html');
  assert.equal(describe('Bash', { command: 'ls -la', description: '列出文件' }), '列出文件');
  assert.equal(describe('Bash', { command: 'ls -la' }), '运行 ls -la');
  assert.equal(describe('mcp__fay__fay_read', {}), '调用 fay 的 fay_read');
});

test('a group counts files once and says what was done', () => {
  const edit = tool('Edit', { file_path: '/a' });
  assert.equal(summarize([tool('Read', { file_path: '/a' }), edit, edit, tool('Bash', { command: 'x' })]), '读取 1 个文件，修改 1 个文件，运行 1 条命令');
});

test('changes come from the CLI when it reports them and from the arguments before that', () => {
  const edit = tool('Edit', { file_path: '/a', old_string: '旧', new_string: '新\n行' });
  assert.deepEqual(changedLines(edit), [
    { sign: '-', text: '旧' },
    { sign: '+', text: '新' },
    { sign: '+', text: '行' },
  ]);
  assert.deepEqual(changedLines({ ...edit, patch: [{ oldStart: 1, newStart: 1, lines: [' 同', '+新'] }] }), [
    { sign: ' ', text: '同' },
    { sign: '+', text: '新' },
  ]);
  assert.equal(changedLines(tool('Read', { file_path: '/a' })), null);
});
