import { useRef, useState, type ReactNode } from 'react';

/** 拖动过的尺寸按名字记住，切换会话后面板不会弹回默认大小 */
const sizes = new Map<string, number>();

/** 调用方要给每个 Split 一个和 name 相同的 key：不同的 Split 出现在同一位置时，React 会复用上一个的尺寸。两栏可拖动分隔；size 是固定那一栏（默认第二栏）的像素宽（或高），另一栏占满剩下的空间 */
export function Split(props: {
  name: string;
  direction: 'row' | 'column';
  size: number;
  min?: number;
  fixed?: 'first' | 'second';
  label: string;
  children: [ReactNode, ReactNode];
}) {
  const [size, setSize] = useState(() => sizes.get(props.name) ?? props.size);
  const container = useRef<HTMLDivElement>(null);
  const row = props.direction === 'row';
  const min = props.min ?? 120;
  const first = props.fixed === 'first';
  /** 往第二栏方向拖，固定在第二栏时变小，固定在第一栏时变大 */
  const sign = first ? -1 : 1;
  const resize = (next: number) => {
    const box = container.current?.getBoundingClientRect();
    const total = box ? (row ? box.width : box.height) : Infinity;
    const clamped = Math.round(Math.min(Math.max(next, min), total - min));
    sizes.set(props.name, clamped);
    setSize(clamped);
  };
  return (
    <div ref={container} className={`flex h-full min-h-0 w-full min-w-0 ${row ? 'flex-row' : 'flex-col'}`}>
      <div style={first ? (row ? { width: size } : { height: size }) : undefined} className={`flex min-h-0 min-w-0 flex-col ${first ? 'shrink-0' : 'flex-1'}`}>
        {props.children[0]}
      </div>
      <div
        role="separator"
        aria-orientation={row ? 'vertical' : 'horizontal'}
        aria-label={props.label}
        aria-valuenow={size}
        tabIndex={0}
        onKeyDown={(event) => {
          const step = event.shiftKey ? 48 : 16;
          if (event.key === (row ? 'ArrowLeft' : 'ArrowUp')) resize(size + sign * step);
          if (event.key === (row ? 'ArrowRight' : 'ArrowDown')) resize(size - sign * step);
        }}
        onPointerDown={(event) => {
          event.currentTarget.setPointerCapture(event.pointerId);
          const start = row ? event.clientX : event.clientY;
          const initial = size;
          const move = (moved: PointerEvent) => resize(initial - sign * ((row ? moved.clientX : moved.clientY) - start));
          const up = () => {
            window.removeEventListener('pointermove', move);
            window.removeEventListener('pointerup', up);
          };
          window.addEventListener('pointermove', move);
          window.addEventListener('pointerup', up);
        }}
        className={`group relative shrink-0 bg-border outline-none focus-visible:bg-ring ${row ? 'w-px cursor-col-resize' : 'h-px cursor-row-resize'}`}
      >
        <span className={`absolute ${row ? 'inset-y-0 -left-1 -right-1' : 'inset-x-0 -top-1 -bottom-1'}`} />
      </div>
      <div style={first ? undefined : row ? { width: size } : { height: size }} className={`flex min-h-0 min-w-0 flex-col ${first ? 'flex-1' : 'shrink-0'}`}>
        {props.children[1]}
      </div>
    </div>
  );
}
