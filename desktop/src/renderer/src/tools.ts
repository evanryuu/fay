// 把工具调用说成人话，行为由 desktop/test/tools.test.ts 锁住
import type { Tool } from './chat';

export function str(input: Record<string, unknown>, key: string): string {
  const value = input[key];
  return typeof value === 'string' ? value : '';
}

function baseName(path: string): string {
  return path.split('/').filter(Boolean).pop() ?? path;
}

export const EDITS = ['Edit', 'MultiEdit', 'NotebookEdit'];

export function filePath(input: Record<string, unknown>): string {
  return str(input, 'file_path') || str(input, 'notebook_path');
}

/** 工具那一行的说明，比如「修改 index.html」 */
export function describe(name: string, input: Record<string, unknown>): string {
  if (EDITS.includes(name)) return `修改 ${baseName(filePath(input))}`;
  switch (name) {
    case 'Read':
      return `读取 ${baseName(filePath(input))}`;
    case 'Write':
      return `写入 ${baseName(filePath(input))}`;
    case 'Bash':
      return str(input, 'description') || `运行 ${str(input, 'command')}`;
    case 'Glob':
      return `查找文件 ${str(input, 'pattern')}`;
    case 'Grep':
      return `搜索 ${str(input, 'pattern')}`;
    case 'WebFetch':
      return `打开网页 ${str(input, 'url')}`;
    case 'WebSearch':
      return `上网搜索 ${str(input, 'query')}`;
    case 'TodoWrite':
      return '更新待办清单';
    case 'Task':
    case 'Agent':
      return `派子 Agent：${str(input, 'description')}`;
    case 'Skill':
      return `使用技能 ${str(input, 'skill')}`;
    case 'AskUserQuestion':
      return '向你提问';
    case 'ExitPlanMode':
      return '提交计划';
  }
  if (name === 'mcp__fay__fay_oversee_report') return `报告结论：${str(input, 'summary')}`;
  const mcp = /^mcp__(.+?)__(.+)$/.exec(name);
  return mcp ? `调用 ${mcp[1]} 的 ${mcp[2]}` : `使用工具 ${name}`;
}

const KINDS: [test: (name: string) => boolean, say: (count: number) => string][] = [
  [(name) => name === 'Read', (count) => `读取 ${count} 个文件`],
  [(name) => name === 'Glob' || name === 'Grep', (count) => `搜索 ${count} 次`],
  [(name) => name === 'Write' || EDITS.includes(name), (count) => `修改 ${count} 个文件`],
  [(name) => name === 'Bash', (count) => `运行 ${count} 条命令`],
  [() => true, (count) => `使用 ${count} 次其他工具`],
];

/** 一组工具收起来时的说明，比如「读取 2 个文件，运行 1 条命令」 */
export function summarize(tools: Tool[]): string {
  if (tools.length === 1) return describe(tools[0]!.name, tools[0]!.input);
  const parts: string[] = [];
  let rest = tools;
  for (const [test, say] of KINDS) {
    const matched = rest.filter((tool) => test(tool.name));
    rest = rest.filter((tool) => !test(tool.name));
    // 同一个文件改几次只算一个
    const count = say(1).includes('文件') ? new Set(matched.map((tool) => filePath(tool.input))).size : matched.length;
    if (count) parts.push(say(count));
  }
  return parts.join('，');
}

/** 授权卡片的标题 */
export function request(name: string, input: Record<string, unknown>): string {
  if (name === 'Bash') return '允许 Claude 运行这条命令吗？';
  return `允许 Claude ${describe(name, input)} 吗？`;
}

export interface Line {
  sign: ' ' | '+' | '-';
  text: string;
}

const lines = (sign: Line['sign'], text: string): Line[] =>
  text === '' ? [] : text.replace(/\n$/, '').split('\n').map((line) => ({ sign, text: line }));

/** 改文件的逐行改动；CLI 还没给出结果时用参数里的前后文字拼。不是改文件的工具返回 null */
export function changedLines(tool: Pick<Tool, 'name' | 'input' | 'patch'>): Line[] | null {
  const { name, input, patch } = tool;
  if (name !== 'Write' && !EDITS.includes(name)) return null;
  if (patch?.length) {
    return patch.flatMap((hunk) => hunk.lines.map((line) => ({ sign: line[0] as Line['sign'], text: line.slice(1) })));
  }
  if (name === 'Write') return lines('+', str(input, 'content'));
  const edits = Array.isArray(input.edits) ? (input.edits as Record<string, unknown>[]) : [input];
  return edits.flatMap((edit) => [...lines('-', str(edit, 'old_string')), ...lines('+', str(edit, 'new_string') || str(edit, 'new_source'))]);
}

/** 展开后显示的参数原文 */
export function parameters(name: string, input: Record<string, unknown>): string {
  if (name === 'Bash') return str(input, 'command');
  if (name === 'Read') return filePath(input);
  const keys = Object.keys(input);
  const only = keys.length === 1 ? input[keys[0]!] : null;
  return typeof only === 'string' ? only : JSON.stringify(input, null, 2);
}
