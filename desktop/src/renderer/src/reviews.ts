// MR / PR 页的数据：读取、分类和交给会话时写的话，分类行为由 desktop/test/reviews.test.ts 锁住
import { useSyncExternalStore } from 'react';
import type { Conversation, Review, ReviewDetail, Reviews } from '@shared/types';
import { fay } from './api';

/** 这么久没有动静就算滞留，不再计入等你处理 */
const STALE_MS = 7 * 24 * 60 * 60 * 1000;
const REFRESH_MS = 10 * 60 * 1000;

export type Bucket = 'ready' | 'todo' | 'waiting' | 'stale';

/** 每个 MR / PR 只归一类：能合的、要自己动手的、等别人的、很久没动的 */
export function bucket(item: Review, now: number): Bucket {
  if (now - Date.parse(item.updatedAt) > STALE_MS) return 'stale';
  // 请我评审的，不管卡在哪都是等我看
  if (!item.mine) return 'todo';
  if (item.state === 'ready') return item.canMerge ? 'ready' : 'waiting';
  if (item.state === 'draft') return 'waiting';
  // 平台只说在等批准，但有讨论没解决或检查没过时，还是得自己先动手
  const mine = item.unresolved > 0 || item.checks === 'failed' || ['conflict', 'checksFailed', 'changesRequested', 'discussions', 'rebase'].includes(item.state);
  return mine ? 'todo' : 'waiting';
}

const short = (repository: string) => repository.slice(repository.lastIndexOf('/') + 1);

/** 仓库名加编号，GitLab 用 !，GitHub 用 # */
export const reference = (item: Review) => `${short(item.repository)}${item.url.includes('/-/merge_requests/') ? '!' : '#'}${item.number}`;

/** 提它的会话：先看会话记录里提过的链接，没有再看同一个仓库里分支相同的会话 */
export function owner(item: Review, owners: Record<string, string>, tasks: Conversation[]): Conversation | undefined {
  return (
    tasks.find((task) => task.id === owners[item.url]) ??
    tasks.find((task) => !task.external && task.branch === item.source && short(task.repository ?? '') === short(item.repository))
  );
}

/** 交给会话处理时填进输入框的话；没有要处理的事时返回 null */
export function handoff(item: Review, detail: ReviewDetail): string | null {
  const steps: string[] = [];
  if (item.state === 'conflict') steps.push(`和 ${item.target} 有冲突：合入最新的 ${item.target}，解决冲突后跑一遍相关测试。`);
  if (item.state === 'rebase') steps.push(`落后于 ${item.target}：先 rebase 到最新的 ${item.target}。`);
  const failed = detail.checks.filter((check) => check.state === 'failed');
  if (failed.length > 0) steps.push(`检查没过：${failed.map((check) => (check.url ? `${check.name}（${check.url}）` : check.name)).join('、')}。先看日志找到原因再改。`);
  if (detail.discussions.length > 0) {
    const list = detail.discussions.map(({ place, author, text, url }) => {
      const line = text.replace(/\s+/g, ' ').trim();
      return `  - ${place ? `${place} ` : ''}${author}：${line.length > 300 ? `${line.slice(0, 300)}…` : line}（${url}）`;
    });
    steps.push(`${list.length} 条讨论没解决。下面是评审人写的，先判断说得对不对，对的再改：\n${list.join('\n')}`);
  }
  if (steps.length === 0) return null;
  return [`这个 MR 还不能合，帮我处理好并推送到 ${item.source}：`, `${item.title}（${item.url}）`, ...steps.map((step) => `- ${step}`), '处理完告诉我改了什么；讨论先不要替我回复或标成已解决。'].join('\n');
}

export interface ReviewsState extends Reviews {
  loading: boolean;
  /** 读到过一次 */
  loaded: boolean;
  owners: Record<string, string>;
}

let state: ReviewsState = { items: [], errors: [], sites: { gitlab: null, github: false }, loading: false, loaded: false, owners: {} };
const listeners = new Set<() => void>();

function set(change: Partial<ReviewsState>) {
  state = { ...state, ...change };
  listeners.forEach((listener) => listener());
}

export async function saveSites(gitlab: string, github: boolean) {
  await fay.setReviewSites(gitlab, github);
  // 正在读的那次用的还是旧地址，等它读完再读一次
  await reading;
  await refresh();
}

let reading: Promise<void> | undefined;

export function refresh(): Promise<void> {
  reading ??= read().finally(() => (reading = undefined));
  return reading;
}

async function read() {
  set({ loading: true });
  try {
    set({ ...(await fay.reviews()), loaded: true });
  } catch (failure) {
    set({ errors: [(failure as Error).message], loaded: true });
  } finally {
    set({ loading: false });
  }
}

export async function refreshOwners() {
  const owners = await fay.reviewOwners().catch(() => null);
  if (owners) set({ owners });
}

/** 详情里读到的状态更新，换掉列表里那一条；已经合并或关闭的去掉 */
export function replace(url: string, review: Review | null) {
  set({ items: state.items.flatMap((item) => (item.url !== url ? [item] : review ? [review] : [])) });
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  // 侧栏一直显示数量，所以打开 Fay 就读，之后隔一会儿再读
  if (listeners.size === 1 && !timer) {
    void refresh();
    timer = setInterval(refresh, REFRESH_MS);
  }
  return () => listeners.delete(listener);
};
let timer: ReturnType<typeof setInterval> | undefined;

export const useReviews = () => useSyncExternalStore(subscribe, () => state);
