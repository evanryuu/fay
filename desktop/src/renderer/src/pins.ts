import type { Conversation, Snapshot } from '@shared/types';
import { fay } from './api';

/** 「置顶」分区里显示的会话，按用户排的顺序；归档的不显示。⌘1 到 ⌘9 也按这个顺序 */
export function pinnedTasks(snapshot: Snapshot): Conversation[] {
  return snapshot.pins
    .map((id) => snapshot.tasks.find((task) => task.id === id))
    .filter((task): task is Conversation => task !== undefined && !task.archived);
}

/** 把置顶的会话挪到显示列表里的第 `to` 个（按挪走之后算）；后端的顺序里还有归档后隐藏的会话，要换算成它们之间的位置 */
export function movePin(snapshot: Snapshot, id: string, to: number) {
  const visible = pinnedTasks(snapshot)
    .map((task) => task.id)
    .filter((item) => item !== id);
  const rest = snapshot.pins.filter((item) => item !== id);
  const before = visible[to];
  const last = visible[visible.length - 1];
  const index = before !== undefined ? rest.indexOf(before) : last !== undefined ? rest.indexOf(last) + 1 : rest.length;
  fay.movePin(id, index);
}
