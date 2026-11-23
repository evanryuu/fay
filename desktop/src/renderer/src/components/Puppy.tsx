import { useEffect, useRef, useState } from 'react';
import { ContextMenu } from 'radix-ui';
import atlas from '../../../../../assets/brand/fay-welcome-atlas.png';
import { menuContent, menuItem } from './ui';

// 和 src/app/components/brand.rs 一致：图集横向是动作的 21 帧，纵向是 3 种手绘线条抖动
const SIZE = 180;
const FRAMES = 21;
const SEEDS = 3;
const MOTION_MS = 620;
const BOIL_MS = 140;

/** 线条动效开关在这次打开窗口期间一直有效，离开欢迎页再回来不复位 */
let lineBoilSetting = true;

const reduceMotion = () => window.matchMedia('(prefers-reduced-motion: reduce)').matches;

/** 欢迎页的小狗：悬停时播放动作，移开时倒放；动画帧只在动的时候请求 */
export function Puppy() {
  const [frame, setFrame] = useState(0);
  const [seed, setSeed] = useState(0);
  const [lineBoil, setLineBoil] = useState(lineBoilSetting);
  const motion = useRef({ start: 0, target: 0, startedAt: 0, hoveredAt: null as number | null });
  const raf = useRef(0);
  const lineBoilRef = useRef(lineBoil);
  lineBoilRef.current = lineBoil;

  const tick = () => {
    const { start, target, startedAt, hoveredAt } = motion.current;
    const now = performance.now();
    const still = reduceMotion();
    const elapsed = (now - startedAt) / MOTION_MS;
    const progress = still ? 0 : target > start ? Math.min(start + elapsed, target) : Math.max(start - elapsed, target);
    const boil = !still && lineBoilRef.current && hoveredAt !== null;
    setFrame(Math.round(progress * (FRAMES - 1)));
    setSeed(boil ? Math.floor((now - hoveredAt!) / BOIL_MS) % SEEDS : 0);
    raf.current = !still && (progress !== target || boil) ? requestAnimationFrame(tick) : 0;
  };
  const progressNow = () => {
    const { start, target, startedAt } = motion.current;
    const elapsed = (performance.now() - startedAt) / MOTION_MS;
    return target > start ? Math.min(start + elapsed, target) : Math.max(start - elapsed, target);
  };
  const hover = (hovered: boolean) => {
    const still = reduceMotion();
    motion.current = {
      start: still ? 0 : progressNow(),
      target: hovered && !still ? 1 : 0,
      startedAt: performance.now(),
      hoveredAt: hovered ? performance.now() : null,
    };
    cancelAnimationFrame(raf.current);
    raf.current = requestAnimationFrame(tick);
  };
  useEffect(() => () => cancelAnimationFrame(raf.current), []);

  return (
    <ContextMenu.Root>
      <ContextMenu.Trigger asChild>
        <div
          role="img"
          aria-label="Fay 小狗插画"
          onMouseEnter={() => hover(true)}
          onMouseLeave={() => hover(false)}
          className="relative shrink-0 overflow-hidden"
          style={{ width: SIZE, height: SIZE }}
        >
          <img
            src={atlas}
            alt=""
            draggable={false}
            className="absolute max-w-none"
            style={{ width: FRAMES * SIZE, height: SEEDS * SIZE, left: -frame * SIZE, top: -seed * SIZE }}
          />
        </div>
      </ContextMenu.Trigger>
      <ContextMenu.Portal>
        <ContextMenu.Content className={menuContent}>
          <ContextMenu.CheckboxItem
            className={menuItem}
            checked={lineBoil}
            onCheckedChange={(checked) => {
              lineBoilSetting = checked;
              setLineBoil(checked);
              lineBoilRef.current = checked;
              if (motion.current.hoveredAt !== null) motion.current.hoveredAt = performance.now();
              cancelAnimationFrame(raf.current);
              raf.current = requestAnimationFrame(tick);
            }}
          >
            <span className="w-3 text-center">{lineBoil ? '✓' : ''}</span>
            {lineBoil ? '关闭手绘线条动效' : '启用手绘线条动效'}
          </ContextMenu.CheckboxItem>
        </ContextMenu.Content>
      </ContextMenu.Portal>
    </ContextMenu.Root>
  );
}
