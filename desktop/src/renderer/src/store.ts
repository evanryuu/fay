import { useEffect, useState } from 'react';
import type { Channel, Snapshot, Todos } from '@shared/types';
import { fay } from './api';

/** 控制器推来的整份状态和最新一条错误 */
export function useSnapshot() {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    fay.snapshot().then((value) => live && setSnapshot((current) => current ?? value));
    const stop = fay.onEvent((event) => {
      if (event.kind === 'snapshot') setSnapshot(event);
      else if (event.kind === 'error') setError(event.message);
      else if (event.kind === 'notificationShown')
        setError((current) => (current?.startsWith('无法发送系统通知：') ? null : current));
    });
    return () => {
      live = false;
      stop();
    };
  }, []);
  return { snapshot, error, setError };
}

/** 归档期间不能退出、新建或再归档，总管也算 */
export function archiving(snapshot: Snapshot): boolean {
  return snapshot.tasks.some((task) => task.archiving) || Boolean(snapshot.overseer?.archiving);
}

/** 待办页的状态，侧栏的待办数和会话页的关联也用它 */
export function useTodos() {
  const [todos, setTodos] = useState<Todos | null>(null);
  useEffect(() => {
    let live = true;
    fay.todos().then((value) => live && setTodos((current) => current ?? value));
    const stop = fay.onEvent((event) => {
      if (event.kind === 'todos') setTodos(event);
    });
    return () => {
      live = false;
      stop();
    };
  }, []);
  return todos;
}

/** 会话之间的来往，总管页用 */
export function useChannels() {
  const [channels, setChannels] = useState<Channel[] | null>(null);
  useEffect(() => {
    let live = true;
    fay.channels().then((value) => live && setChannels((current) => current ?? value));
    const stop = fay.onEvent((event) => {
      if (event.kind === 'channels') setChannels(event.channels);
    });
    return () => {
      live = false;
      stop();
    };
  }, []);
  return channels ?? [];
}

/** 列表里的「5分钟」只在重画时更新，每分钟重画一次 */
export function useMinuteClock() {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(timer);
  }, []);
  return now;
}

/** 跟随系统时监听系统外观变化 */
export function useDarkMode() {
  const query = window.matchMedia('(prefers-color-scheme: dark)');
  const [dark, setDark] = useState(query.matches);
  useEffect(() => {
    const listener = (event: MediaQueryListEvent) => setDark(event.matches);
    query.addEventListener('change', listener);
    return () => query.removeEventListener('change', listener);
  }, [query]);
  return dark;
}
