// 侧栏、待处理和搜索页的时间文案
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ago, localTime, shortAgo, waitingTime } from '../src/renderer/src/time.ts';

test('sidebar times stay short and fall back to a date after a week', () => {
  const now = 400 * 86_400_000;
  assert.equal(shortAgo(now - 30_000, now), '刚刚');
  assert.equal(shortAgo(now - 5 * 60_000, now), '5分钟');
  assert.equal(shortAgo(now - 3 * 3_600_000, now), '3小时');
  assert.equal(shortAgo(now - 2 * 86_400_000, now), '2天');
  assert.ok(shortAgo(now - 30 * 86_400_000, now).includes('/'));
  assert.equal(shortAgo(0, now), '');
});

test('recent times read as minutes or hours ago', () => {
  const now = 10 * 86_400_000;
  assert.equal(ago(now - 30_000, now), '刚刚');
  assert.equal(ago(now - 5 * 60_000, now), '5 分钟前');
  assert.equal(ago(now - 3 * 3_600_000, now), '3 小时前');
  assert.equal(ago(now + 60_000, now), '刚刚');
  assert.equal(ago(now - 2 * 86_400_000, now), localTime(now - 2 * 86_400_000));
});

test('waiting time shows minutes, hours, days and unknown history', () => {
  const since = 1000;
  assert.equal(waitingTime(null, since), '待处理时长未知');
  assert.equal(waitingTime(0, since), '待处理时长未知');
  assert.equal(waitingTime(since, since), '待处理不到 1 分钟');
  assert.equal(waitingTime(since, since + 59_999), '待处理不到 1 分钟');
  assert.equal(waitingTime(since, since + 60_000), '已待处理 1 分钟');
  assert.equal(waitingTime(since, since + 125 * 60_000), '已待处理 2 小时 5 分钟');
  assert.equal(waitingTime(since, since + 3000 * 60_000), '已待处理 2 天 2 小时');
});

test('clock changes never show a negative wait and bad times read as unknown', () => {
  assert.equal(waitingTime(2000, 1000), '待处理不到 1 分钟');
  assert.equal(localTime(0), '时间未知');
  assert.equal(localTime(-1000), '时间未知');
  assert.equal(localTime(8.64e15 + 1), '时间未知');
});
