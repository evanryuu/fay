// 侧栏、待处理和搜索页的时间文案，行为由 desktop/test/time.test.ts 锁住

export function localTime(atMs: number): string {
  if (atMs <= 0) return '时间未知';
  const date = new Date(atMs);
  if (Number.isNaN(date.getTime())) return '时间未知';
  const pad = (value: number) => String(value).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/** 「刚刚」「5 分钟前」「3 小时前」，超过一天显示日期和时间 */
export function ago(atMs: number, nowMs: number): string {
  const minutes = Math.floor(Math.max(0, nowMs - atMs) / 60_000);
  if (minutes === 0) return '刚刚';
  if (minutes < 60) return `${minutes} 分钟前`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)} 小时前`;
  return localTime(atMs);
}

/** 列表行尾的短时间：一周以内说「5分钟」「3小时」「2天」，更早的显示月/日，跨年再带上年份 */
export function shortAgo(atMs: number, nowMs: number): string {
  if (atMs <= 0) return '';
  const minutes = Math.floor(Math.max(0, nowMs - atMs) / 60_000);
  if (minutes === 0) return '刚刚';
  if (minutes < 60) return `${minutes}分钟`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)}小时`;
  if (minutes < 10080) return `${Math.floor(minutes / 1440)}天`;
  const at = new Date(atMs);
  const now = new Date(nowMs);
  const day = `${at.getMonth() + 1}/${at.getDate()}`;
  return at.getFullYear() === now.getFullYear() ? day : `${at.getFullYear()}/${day}`;
}

export function waitingTime(sinceMs: number | null, nowMs: number): string {
  if (!sinceMs || sinceMs <= 0) return '待处理时长未知';
  const minutes = Math.floor(Math.max(0, nowMs - sinceMs) / 60_000);
  if (minutes === 0) return '待处理不到 1 分钟';
  if (minutes < 60) return `已待处理 ${minutes} 分钟`;
  if (minutes < 1440) return `已待处理 ${Math.floor(minutes / 60)} 小时 ${minutes % 60} 分钟`;
  return `已待处理 ${Math.floor(minutes / 1440)} 天 ${Math.floor((minutes % 1440) / 60)} 小时`;
}
