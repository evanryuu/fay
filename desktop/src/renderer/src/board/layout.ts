// 需求面板的布局：哪些需求和会话上面板、每个水滴放在哪里；只做计算，不碰页面
import type { Board, BoardRequirement, Conversation } from '@shared/types';
import { MAX_REQUIREMENTS, MAX_SESSIONS } from './liquid';

/** 每个需求里最多画这么多个会话，其余的写成「另外 N 个」 */
export const PER_REQUIREMENT = 6;
/** 自由区最多画这么多个会话 */
export const FREE_SHOWN = 8;
/** 底部自由区的高度 */
export const FREE_BAND = 128;
/** 自由区只放最近有动静的会话 */
const FREE_RECENT_MS = 3 * 86_400_000;
const TOP = 56;
const ROW = 70;
const COL = 172;

export interface Group {
  requirement: BoardRequirement;
  members: Conversation[];
  hidden: number;
  cx: number;
  cy: number;
  rows: number;
  radius: number;
}

export interface Layout {
  groups: Group[];
  free: Conversation[];
  freeHidden: number;
  /** 需求区的总高度，超过可视区域时可以上下滚动 */
  height: number;
}

const byActivity = (a: Conversation, b: Conversation) => b.lastActivityMs - a.lastActivityMs;

/** 还在等人或者刚有动静的会话才进自由区 */
function lively(task: Conversation, now: number): boolean {
  return (
    task.status === 'Running' ||
    task.status === 'Waiting' ||
    task.pending ||
    task.unread ||
    now - task.lastActivityMs < FREE_RECENT_MS
  );
}

/** 没归档的会话按所属需求分组 */
function membersOf(board: Board, open: Conversation[]): Map<string, Conversation[]> {
  const members = new Map<string, Conversation[]>();
  for (const task of open) {
    const key = board.assignments[task.id];
    if (key) members.set(key, [...(members.get(key) ?? []), task]);
  }
  return members;
}

/** 该上面板的需求（本地主题、有会话的、刚放上来的），不管完成没有 */
export function listed(board: Board, tasks: Conversation[], now: number): BoardRequirement[] {
  const members = membersOf(board, tasks.filter((task) => !task.archived));
  return board.requirements.filter((requirement) => requirement.local || members.has(requirement.key) || now < requirement.recentUntilMs);
}

/** showFinished 为 false 时不画流程已经走完的需求，里面的会话按自由会话处理 */
export function layout(board: Board, tasks: Conversation[], width: number, viewport: number, now: number, showFinished: boolean): Layout {
  const open = tasks.filter((task) => !task.archived);
  const members = membersOf(board, open);
  const shown = listed(board, tasks, now)
    .filter((requirement) => showFinished || !requirement.finished)
    .slice(0, MAX_REQUIREMENTS);
  const shownKeys = new Set(shown.map((requirement) => requirement.key));
  let budget = MAX_SESSIONS;
  const cols = Math.max(1, Math.min(4, Math.floor(width / 380) || 1));
  const cellWidth = width / cols;
  const groups: Group[] = [];
  let rowTop = TOP;
  for (let start = 0; start < shown.length; start += cols) {
    const row = shown.slice(start, start + cols);
    const sized = row.map((requirement) => {
      const all = (members.get(requirement.key) ?? []).sort(byActivity);
      const visible = all.slice(0, Math.max(0, Math.min(PER_REQUIREMENT, budget)));
      budget -= visible.length;
      return { requirement, visible, hidden: all.length - visible.length, rows: Math.max(1, Math.ceil(visible.length / 2)) };
    });
    const rowHeight = Math.max(250, 130 + Math.max(...sized.map((item) => item.rows)) * ROW);
    const offset = ((cols - row.length) * cellWidth) / 2;
    sized.forEach((item, index) => {
      groups.push({
        requirement: item.requirement,
        members: item.visible,
        hidden: item.hidden,
        cx: offset + cellWidth * (index + 0.5),
        cy: rowTop + rowHeight / 2 + 10,
        rows: item.rows,
        radius: Math.max(150, 90 + item.rows * 44),
      });
    });
    rowTop += rowHeight;
  }
  const freeAll = open
    .filter((task) => !shownKeys.has(board.assignments[task.id] ?? ''))
    .filter((task) => lively(task, now))
    .sort(byActivity);
  const free = freeAll.slice(0, Math.max(0, Math.min(FREE_SHOWN, budget, Math.floor((width - 40) / COL))));
  const freeTotal = open.filter((task) => !shownKeys.has(board.assignments[task.id] ?? '')).length;
  return { groups, free, freeHidden: freeTotal - free.length, height: Math.max(rowTop + 20, viewport - FREE_BAND) };
}

/** 会话在面板上的目标位置；需求区的坐标是内容坐标，自由区贴着可视区域底部 */
export function slot(layout: Layout, id: string, viewport: number, scroll: number): { x: number; y: number } | null {
  for (const group of layout.groups) {
    const index = group.members.findIndex((task) => task.id === id);
    if (index < 0) continue;
    const count = group.members.length;
    const cols = count > 1 ? 2 : 1;
    const col = index % cols;
    const row = Math.floor(index / cols);
    const rows = Math.ceil(count / cols);
    const lastSingle = count % 2 === 1 && row === rows - 1 && cols === 2;
    return {
      x: group.cx + (cols === 1 || lastSingle ? 0 : (col - 0.5) * COL),
      y: group.cy + 18 + (row - (rows - 1) / 2) * ROW - scroll,
    };
  }
  const free = layout.free.findIndex((task) => task.id === id);
  if (free >= 0) return { x: 96 + free * COL, y: viewport - 60 };
  return null;
}

/** 拖到这里松手会落进哪个需求；null 是自由区，undefined 是哪里都不算 */
export function dropTarget(layout: Layout, x: number, y: number, viewport: number, scroll: number): string | null | undefined {
  if (y > viewport - FREE_BAND) return null;
  let best: string | undefined;
  let distance = Infinity;
  for (const group of layout.groups) {
    const d = Math.hypot(x - group.cx, y - (group.cy - scroll));
    if (d < group.radius + 40 && d < distance) {
      distance = d;
      best = group.requirement.key;
    }
  }
  return best;
}
