import { Circle, CircleCheck, CircleDashed, CirclePause, CircleX, Clock, LoaderCircle } from 'lucide-react';
import type { Status } from '@shared/types';

/** 不带颜色的状态图标，颜色由外层文字颜色决定 */
export function StatusIcon({ status, className = 'size-3' }: { status: Status; className?: string }) {
  switch (status) {
    case 'Completed':
      return <CircleCheck className={className} />;
    case 'Interrupted':
      return <CirclePause className={className} />;
    case 'Waiting':
      return <Clock className={className} />;
    case 'Failed':
      return <CircleX className={className} />;
    case 'Running':
      return <LoaderCircle className={`${className} animate-spin [animation-duration:1.2s] motion-reduce:animate-none`} />;
    case 'Ready':
      return <Circle className={className} />;
    default:
      return <CircleDashed className={className} />;
  }
}

/** 列表行尾的状态点：运行中转圈，等回答琥珀色，失败红色，有未读蓝色，只是待处理灰色 */
export function RowIndicator({ status, unread, pending }: { status: Status; unread: boolean; pending: boolean }) {
  const dot = (color: string) => <span className={`size-2 shrink-0 rounded-full ${color}`} />;
  if (status === 'Running')
    return (
      <span className="flex text-info">
        <StatusIcon status={status} />
      </span>
    );
  if (status === 'Waiting') return dot('bg-warning');
  if (status === 'Failed') return dot('bg-danger');
  if (unread) return dot('bg-info');
  if (pending) return dot('bg-muted-foreground');
  return null;
}
