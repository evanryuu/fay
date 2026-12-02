import { useEffect, useRef } from 'react';

/** 一轮完成、失败或 CLI 退出时调用 onEnd：Agent 可能改了文件 */
export function useTurnEnded(status: string, running: boolean, onEnd: () => void) {
  const previous = useRef({ status, running });
  const callback = useRef(onEnd);
  callback.current = onEnd;
  useEffect(() => {
    const before = previous.current;
    const ended = (status !== before.status && (status === 'Completed' || status === 'Failed')) || (before.running && !running);
    if (ended) callback.current();
    previous.current = { status, running };
  }, [status, running]);
}
