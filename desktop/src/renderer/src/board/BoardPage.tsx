import { archiving } from '../store';
import { useEffect, useMemo, useRef, useState } from 'react';
import { CircleCheck, Droplets, ExternalLink, Plus } from 'lucide-react';
import type { Board, BoardChannel, Conversation, Snapshot, Todos } from '@shared/types';
import { useActions } from '../actions';
import { fay } from '../api';
import { hex } from '../colors';
import { shortAgo } from '../time';
import { useDialogs } from '../components/dialogs';
import { Button, IconButton, cx } from '../components/ui';
import { FREE_BAND, dropTarget, layout, listed, slot } from './layout';
import { CODE_BASE, DRAG_GROUP, Liquid, MAX_BALLS, MAX_GROUPS, MAX_REQUIREMENTS, MAX_SESSIONS, STATUS_CODE, type Colors, type DropStatus } from './liquid';

/** 刚发过消息的连线亮这么久，带流动的光点 */
const LIVE_MS = 2400;
/** 自由区的会话用需求后面的组编号，最后一个留给正在拖动的会话 */
const FREE_GROUP = MAX_REQUIREMENTS;

type Selection = { kind: 'session'; id: string } | { kind: 'requirement'; key: string } | null;

const STATUS_LABEL: Record<DropStatus, string> = { running: '运行中', waiting: '等你授权', done: '本轮完成', failed: '失败', idle: '空闲' };

function dropStatus(task: Conversation): DropStatus {
  if (task.status === 'Running') return 'running';
  if (task.status === 'Waiting') return 'waiting';
  if (task.status === 'Completed') return 'done';
  if (task.status === 'Failed') return 'failed';
  return 'idle';
}

/** 同一对会话总是同一种颜色 */
function hueOf(channel: BoardChannel): number {
  let hash = 0;
  for (const char of channel.a + channel.b) hash = (hash * 31 + char.charCodeAt(0)) >>> 0;
  return hash % 5;
}

const rgb = (value: number) => [((value >> 16) & 255) / 255, ((value >> 8) & 255) / 255, (value & 255) / 255];

function readColors(): Colors & { tints: number[][]; free: number[]; hueCss: string[] } {
  const style = getComputedStyle(document.documentElement);
  const read = (name: string) => style.getPropertyValue(name).trim();
  const color = (name: string) => rgb(hex(read(name)));
  return {
    bg: color('--background'),
    chip: color('--popover'),
    dark: document.documentElement.classList.contains('dark') ? 1 : 0,
    hue: ['--h1', '--h2', '--h3', '--h4', '--h5'].map(color),
    hueCss: ['--h1', '--h2', '--h3', '--h4', '--h5'].map(read),
    status: ['--muted-foreground', '--info', '--warning', '--success', '--danger'].map(color),
    tints: read('--drop-tints')
      .split(',')
      .map((value) => rgb(hex(value))),
    free: color('--drop-free'),
  };
}

interface Point {
  x: number;
  y: number;
  vx: number;
  vy: number;
}

const sessionTitle = (snapshot: Snapshot, id: string) =>
  (id === snapshot.overseer?.id ? '总管' : snapshot.tasks.find((task) => task.id === id)?.title) ?? '已删除的会话';

export function BoardPage({ snapshot, board, todos, now }: { snapshot: Snapshot; board: Board; todos: Todos | null; now: number }) {
  const actions = useActions();
  const dialogs = useDialogs();
  const stage = useRef<HTMLDivElement>(null);
  const glHost = useRef<HTMLDivElement>(null);
  const links = useRef<HTMLCanvasElement>(null);
  const labels = useRef(new Map<string, HTMLElement>());
  const titles = useRef(new Map<string, HTMLElement>());
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [scroll, setScroll] = useState(0);
  const [selection, setSelection] = useState<Selection>(null);
  const [hover, setHover] = useState<string | null | undefined>(undefined);
  const [glFailed, setGlFailed] = useState(false);
  const reduced = useMemo(() => window.matchMedia('(prefers-reduced-motion: reduce)'), []);

  const [showFinished, setShowFinished] = useState(false);
  const view = useMemo(
    () => layout(board, snapshot.tasks, size.width, size.height, now, showFinished),
    [board, snapshot.tasks, size, now, showFinished],
  );
  const finishedCount = useMemo(() => listed(board, snapshot.tasks, now).filter((item) => item.finished).length, [board, snapshot.tasks, now]);
  // 每次打开面板都去刷新需求状态，后台 5 分钟内刷新过就跳过
  useEffect(() => fay.refreshBoard(), []);
  const visible = useMemo(() => [...view.groups.flatMap((group) => group.members), ...view.free], [view]);
  const shownIds = useMemo(() => new Set(visible.map((task) => task.id)), [visible]);

  // 动画和拖动的状态放在 ref 里：每帧都变，不能走 React 重画
  const live = useRef({ view, visible, scroll, size, hover, board, channels: board.channels });
  live.current = { view, visible, scroll, size, hover, board, channels: board.channels };
  const points = useRef(new Map<string, Point>());
  const drag = useRef<{ id: string; x0: number; y0: number; started: boolean; x: number; y: number } | null>(null);
  const liquid = useRef<Liquid | null>(null);
  const colors = useRef<ReturnType<typeof readColors>>(null!);
  colors.current ??= readColors();
  const raf = useRef(0);
  const linkTimer = useRef(0);
  const buffers = useRef<{ balls: Float32Array; groups: Float32Array; sessions: Float32Array }>(null!);
  buffers.current ??= { balls: new Float32Array(MAX_BALLS * 4), groups: new Float32Array(MAX_GROUPS * 4), sessions: new Float32Array(MAX_SESSIONS * 4) };
  const start = useRef(performance.now());

  // 每次挂载用新画布，卸载时释放 WebGL 上下文，免得来回切页面攒下一堆上下文挤掉终端的
  useEffect(() => {
    const host = glHost.current;
    if (!host) return;
    const element = document.createElement('canvas');
    element.className = 'absolute inset-0 h-full w-full';
    host.appendChild(element);
    try {
      liquid.current = new Liquid(element);
      setGlFailed(false);
    } catch {
      setGlFailed(true);
    }
    kick();
    return () => {
      liquid.current?.dispose();
      liquid.current = null;
      element.remove();
    };
  }, []);

  const maxScroll = Math.max(0, view.height - (size.height - FREE_BAND));
  useEffect(() => setScroll((current) => Math.min(current, maxScroll)), [maxScroll]);

  /** 键盘把焦点移到画面外的需求或会话上时，把它滚进来 */
  const reveal = (y: number) => {
    const area = size.height - FREE_BAND;
    if (y - scroll > 40 && y - scroll < area - 40) return;
    setScroll(Math.min(maxScroll, Math.max(0, y - area / 2)));
  };

  useEffect(() => {
    const element = stage.current;
    if (!element) return;
    const observer = new ResizeObserver(() => setSize({ width: element.clientWidth, height: element.clientHeight }));
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const observer = new MutationObserver(() => {
      colors.current = readColors();
      kick();
    });
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] });
    return () => observer.disconnect();
  }, []);

  /** 画一帧；还有东西在动就预约下一帧，都停下了就不再画，不占 CPU */
  const frame = (time: number) => {
    raf.current = 0;
    const { view, visible, scroll, size, hover, channels } = live.current;
    const { width, height } = size;
    if (!width || !height) return;
    const motion = !reduced.matches;
    const scale = Math.min(window.devicePixelRatio || 1, 1.5);
    let moving = false;
    for (const task of visible) {
      const target = slot(view, task.id, height, scroll);
      if (!target) continue;
      let point = points.current.get(task.id);
      if (!point) {
        point = { x: target.x, y: target.y + (view.free.includes(task) ? 40 : 0), vx: 0, vy: 0 };
        points.current.set(task.id, point);
      }
      const dragging = drag.current?.started && drag.current.id === task.id;
      if (dragging) {
        point.x += (drag.current!.x - point.x) * 0.4;
        point.y += (drag.current!.y - point.y) * 0.4;
        point.vx = point.vy = 0;
        moving = true;
      } else if (!motion) {
        point.x = target.x;
        point.y = target.y;
      } else {
        const dt = 1 / 60;
        point.vx += ((target.x - point.x) * 60 - point.vx * 11) * dt;
        point.vy += ((target.y - point.y) * 60 - point.vy * 11) * dt;
        point.x += point.vx * dt;
        point.y += point.vy * dt;
        if (Math.abs(point.vx) + Math.abs(point.vy) > 1 || Math.hypot(target.x - point.x, target.y - point.y) > 0.5) moving = true;
        else {
          point.x = target.x;
          point.y = target.y;
        }
      }
    }
    const { balls, groups, sessions } = buffers.current;
    balls.fill(0);
    groups.fill(0);
    sessions.fill(0);
    let count = 0;
    const push = (x: number, y: number, radius: number, code: number) => {
      if (count >= MAX_BALLS) return;
      balls.set([x * scale, (height - y) * scale, radius * scale, code], count * 4);
      count++;
    };
    const groupIndex = new Map<string, number>();
    view.groups.forEach((group, index) => {
      const gi = index;
      groupIndex.set(group.requirement.key, gi);
      const radius = group.members.length ? 54 + group.rows * 16 : 70;
      const cy = group.cy - scroll;
      push(group.cx, cy - 34 - (group.rows - 1) * 35, radius, gi);
      if (group.members.length) push(group.cx, cy + 18, radius * 0.85, gi);
      const tint = colors.current.tints[index % colors.current.tints.length]!;
      groups.set([tint[0]!, tint[1]!, tint[2]!, hover === group.requirement.key ? 1 : 0], gi * 4);
    });
    const latest = new Map<string, BoardChannel>();
    for (const channel of channels) {
      for (const id of [channel.a, channel.b]) if (!latest.has(id)) latest.set(id, channel);
    }
    visible.slice(0, MAX_SESSIONS).forEach((task, index) => {
      const point = points.current.get(task.id);
      if (!point) return;
      let gi: number;
      const key = live.current.board.assignments[task.id];
      if (drag.current?.started && drag.current.id === task.id) gi = hover ? (groupIndex.get(hover) ?? DRAG_GROUP) : DRAG_GROUP;
      else gi = key && groupIndex.has(key) ? groupIndex.get(key)! : FREE_GROUP + Math.min(6, view.free.indexOf(task));
      if (gi >= FREE_GROUP) groups.set([...colors.current.free, 0], gi * 4);
      const code = gi + CODE_BASE * (index + 1);
      push(point.x - 46, point.y, 26, code);
      push(point.x, point.y, 26, code);
      push(point.x + 46, point.y, 26, code);
      const status = dropStatus(task);
      const channel = latest.get(task.id);
      sessions.set([STATUS_CODE[status], channel && key ? hueOf(channel) : -1, 0, index * 1.37], index * 4);
      if (motion && (status === 'running' || status === 'waiting')) moving = true;
      const label = labels.current.get(task.id);
      if (label) {
        label.style.transform = `translate(${(point.x - label.offsetWidth / 2).toFixed(1)}px,${(point.y - label.offsetHeight / 2).toFixed(1)}px)`;
        // 需求里的胶囊滚到自由区里就藏起来；不用 visibility，键盘还能聚焦到它并把它滚回来
        const hidden = gi < FREE_GROUP && !(drag.current?.started && drag.current.id === task.id) && point.y + 25 > height - FREE_BAND;
        label.style.opacity = hidden ? '0' : '';
        label.style.pointerEvents = hidden ? 'none' : '';
      }
    });
    for (const group of view.groups) {
      const title = titles.current.get(group.requirement.key);
      if (!title) continue;
      const firstRow = group.cy - scroll + 18 - (group.rows - 1) * 35;
      title.style.transform = `translate(${(group.cx - title.offsetWidth / 2).toFixed(1)}px,${(firstRow - 36 - title.offsetHeight).toFixed(1)}px)`;
      const hidden = firstRow - 36 > height - FREE_BAND;
      title.style.opacity = hidden ? '0' : '';
      title.style.pointerEvents = hidden ? 'none' : '';
    }
    const seconds = (time - start.current) / 1000;
    if (liquid.current) {
      liquid.current.resize(width, height, scale);
      liquid.current.draw({ balls, count, groups, sessions, time: seconds, motion, band: FREE_BAND * scale }, colors.current);
    }
    if (drawLinks(scale, motion)) moving = true;
    if (moving) raf.current = requestAnimationFrame(frame);
  };

  /** 会话之间的连线：同一需求里从胶囊下边往下弯，跨需求从侧边出发；刚发过消息的亮起来，带流动的光点 */
  const drawLinks = (scale: number, motion: boolean): boolean => {
    const context = links.current?.getContext('2d');
    const { width, height } = live.current.size;
    if (!context || !links.current) return false;
    const w = Math.round(width * scale);
    const h = Math.round(height * scale);
    if (links.current.width !== w || links.current.height !== h) {
      links.current.width = w;
      links.current.height = h;
    }
    context.setTransform(scale, 0, 0, scale, 0, 0);
    context.clearRect(0, 0, width, height);
    let animating = false;
    let freshUntil = 0;
    const wall = Date.now();
    for (const channel of live.current.channels) {
      const a = points.current.get(channel.a);
      const b = points.current.get(channel.b);
      if (!a || !b || !shownIdsRef.current.has(channel.a) || !shownIdsRef.current.has(channel.b)) continue;
      const assignments = live.current.board.assignments;
      let from: { x: number; y: number };
      let to: { x: number; y: number };
      let mx: number;
      let my: number;
      if (assignments[channel.a] && assignments[channel.a] === assignments[channel.b]) {
        from = { x: a.x, y: a.y + 25 };
        to = { x: b.x, y: b.y + 25 };
        mx = (from.x + to.x) / 2;
        my = Math.max(from.y, to.y) + 38;
      } else {
        const dir = Math.sign(b.x - a.x) || 1;
        from = { x: a.x + dir * 72, y: a.y };
        to = { x: b.x - dir * 72, y: b.y };
        if (Math.abs(b.x - a.x) < 150) {
          from = { x: a.x, y: a.y + (b.y > a.y ? 25 : -25) };
          to = { x: b.x, y: b.y + (b.y > a.y ? -25 : 25) };
        }
        mx = (from.x + to.x) / 2;
        my = (from.y + to.y) / 2 + Math.min(90, Math.abs(from.x - to.x) * 0.18);
      }
      const color = colors.current.hueCss[hueOf(channel)]!;
      const age = wall - channel.last_ms;
      const fresh = age < LIVE_MS;
      if (fresh) freshUntil = Math.max(freshUntil, channel.last_ms + LIVE_MS);
      context.save();
      context.strokeStyle = color;
      context.lineCap = 'round';
      context.globalAlpha = fresh ? 0.85 : 0.28;
      context.lineWidth = fresh ? 2 : 1.4;
      if (fresh && motion) {
        context.shadowColor = color;
        context.shadowBlur = 10;
      }
      context.beginPath();
      context.moveTo(from.x, from.y);
      context.quadraticCurveTo(mx, my, to.x, to.y);
      context.stroke();
      if (fresh && motion) {
        animating = true;
        const reverse = channel.last_from === channel.b;
        context.fillStyle = color;
        for (let k = 0; k < 3; k++) {
          let u = (age / 900 + k * 0.12) % 1;
          if (reverse) u = 1 - u;
          const x = (1 - u) * (1 - u) * from.x + 2 * (1 - u) * u * mx + u * u * to.x;
          const y = (1 - u) * (1 - u) * from.y + 2 * (1 - u) * u * my + u * u * to.y;
          context.globalAlpha = 1 - k * 0.3;
          context.beginPath();
          context.arc(x, y, 3.2 - k * 0.6, 0, Math.PI * 2);
          context.fill();
        }
      }
      context.restore();
    }
    // 不播动画时没有下一帧，到点再画一次把连线变暗
    window.clearTimeout(linkTimer.current);
    if (freshUntil && !animating) linkTimer.current = window.setTimeout(kick, freshUntil - wall + 50);
    return animating;
  };
  const shownIdsRef = useRef(shownIds);
  shownIdsRef.current = shownIds;

  /** 数据、尺寸或拖动变了时重新开始画；已经在画就不重复预约 */
  const kick = () => {
    if (!raf.current) raf.current = requestAnimationFrame(frame);
  };
  useEffect(kick, [view, scroll, hover, board, snapshot]);
  useEffect(
    () => () => {
      cancelAnimationFrame(raf.current);
      raf.current = 0;
      window.clearTimeout(linkTimer.current);
    },
    [],
  );

  const onPointerDown = (event: React.PointerEvent, id: string) => {
    if (event.button !== 0) return;
    drag.current = { id, x0: event.clientX, y0: event.clientY, started: false, x: 0, y: 0 };
    const move = (moved: PointerEvent) => {
      const current = drag.current;
      if (!current) return;
      if (!current.started && Math.hypot(moved.clientX - current.x0, moved.clientY - current.y0) < 5) return;
      current.started = true;
      const box = stage.current!.getBoundingClientRect();
      current.x = moved.clientX - box.left;
      current.y = moved.clientY - box.top;
      setHover(dropTarget(live.current.view, current.x, current.y, live.current.size.height, live.current.scroll));
      kick();
    };
    const stop = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('blur', stop);
      const current = drag.current;
      drag.current = null;
      setHover(undefined);
      kick();
      return current;
    };
    const up = (released: PointerEvent) => {
      const current = stop();
      if (!current) return;
      if (!current.started) {
        setSelection({ kind: 'session', id });
        return;
      }
      // 松手的位置当场算，最后一次移动的落点可能还没来得及画到 hover 上
      const box = stage.current!.getBoundingClientRect();
      const { view, size, scroll } = live.current;
      const target = dropTarget(view, released.clientX - box.left, released.clientY - box.top, size.height, scroll);
      // 隐藏的已完成需求里的会话画在自由区，从自由区拖回自由区不算移动
      const assigned = live.current.board.assignments[id] ?? null;
      const from = view.groups.some((group) => group.requirement.key === assigned) ? assigned : null;
      if (target !== undefined && target !== from) {
        fay.moveConversation(id, target).catch((failure: Error) => actions.showError(failure.message));
      }
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    // 切走窗口算取消拖动，不算松手
    window.addEventListener('blur', stop);
  };

  const newTopic = async () => {
    const values = await dialogs.form({
      title: '新建本地主题',
      confirm: '创建',
      fields: [
        { name: 'title', label: '主题名称', placeholder: '例如：交易下单页性能', required: true },
        { name: 'brief', label: '底稿', rows: 5, placeholder: '目标、验收标准、已经定下来的事。放进这个主题的会话会在下一轮看到。' },
      ],
      help: '主题只存在这台电脑上，不进 Meegle。',
    });
    if (!values) return;
    try {
      const key = await fay.createTopic(values.title, values.brief);
      setSelection({ kind: 'requirement', key });
    } catch (failure) {
      actions.showError((failure as Error).message);
    }
  };

  const addTracker = async () => {
    if (!todos?.meegle) {
      await dialogs.notice({ title: 'Meegle 还不能用', body: todos?.setup ?? '' });
      return;
    }
    const values = await dialogs.form({
      title: '把 Meegle 需求放上面板',
      confirm: '放上面板',
      fields: [{ name: 'url', label: '工作项链接', placeholder: '粘贴 Meegle 工作项链接', required: true }],
      help: '底稿用需求描述生成，之后可以在右侧修改。',
    });
    if (!values) return;
    try {
      const key = await fay.addTrackerRequirement(values.url);
      setSelection({ kind: 'requirement', key });
    } catch (failure) {
      await dialogs.notice({ title: '没能放上面板', body: (failure as Error).message });
    }
  };

  const empty = view.groups.length === 0 && view.free.length === 0;
  const creatingBlocked = snapshot.creating || archiving(snapshot);

  const startInRequirement = (key: string) => {
    const projects = new Set<string>();
    for (const task of snapshot.tasks) {
      if (!task.archived && task.repository && task.repositoryExists && board.assignments[task.id] === key) {
        projects.add(task.repository);
      }
    }
    actions.startInDirectory(projects.size === 1 ? [...projects][0]! : null, key);
  };

  return (
    <div className="flex h-full min-h-0">
      <section aria-label="需求和会话" className="relative flex min-w-0 flex-1 flex-col">
        <div className="flex h-12 shrink-0 items-center gap-2 border-b border-border pr-3 pl-5">
          <h1 className="text-[13px] font-semibold">需求</h1>
          <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">把会话拖进需求，它就会带上需求的记忆；拖到下方变回自由水滴</span>
          {finishedCount > 0 && (
            <Button
              size="sm"
              selected={showFinished}
              aria-pressed={showFinished}
              onClick={() => setShowFinished((value) => !value)}
            >
              <CircleCheck className="size-4" />
              已完成 {finishedCount}
            </Button>
          )}
          <Button size="sm" onClick={newTopic}>
            <Plus className="size-4" />
            新主题
          </Button>
          <Button size="sm" onClick={addTracker}>
            <Plus className="size-4" />
            Meegle 需求
          </Button>
        </div>
        <div
          ref={stage}
          className="relative min-h-0 flex-1 overflow-hidden"
          onWheel={(event) => setScroll((current) => Math.min(maxScroll, Math.max(0, current + event.deltaY)))}
          // 焦点落到画面外的按钮时浏览器会自己滚动这个容器，画布跟着跑偏；滚动只由 scroll 状态决定
          onScroll={(event) => {
            event.currentTarget.scrollTop = 0;
            event.currentTarget.scrollLeft = 0;
          }}
        >
          <div ref={glHost} aria-hidden className="absolute inset-0" />
          <canvas ref={links} aria-hidden className="pointer-events-none absolute inset-0 h-full w-full" />
          {glFailed && <div className="absolute inset-x-4 bottom-36 text-xs text-muted-foreground">这台电脑上 WebGL2 不可用，画不出水滴，只显示会话卡片。</div>}
          <div aria-hidden className="pointer-events-none absolute inset-x-0 border-t border-dashed border-input opacity-70" style={{ bottom: FREE_BAND }} />
          <div className="pointer-events-none absolute left-5 flex items-baseline gap-2 text-xs text-muted-foreground" style={{ bottom: FREE_BAND - 26 }}>
            <b className="text-[13px] font-semibold text-foreground">自由水滴</b>
            <span>还没归入需求的会话，不带需求记忆{view.freeHidden > 0 ? ` · 另有 ${view.freeHidden} 个较早的会话没有画出来` : ''}</span>
          </div>
          {empty && (
            <div className="absolute inset-0 flex flex-col items-center justify-center gap-3 text-center text-muted-foreground">
              <Droplets className="size-8" />
              <div className="font-medium text-foreground">还没有需求</div>
              <div className="text-[13px]">新建一个本地主题，或者把 Meegle 需求放上面板，再把会话拖进去。</div>
            </div>
          )}
          <div className="pointer-events-none absolute inset-0">
            {view.groups.map((group) => (
              <div
                key={group.requirement.key}
                ref={(element) => {
                  if (element) titles.current.set(group.requirement.key, element);
                  else titles.current.delete(group.requirement.key);
                }}
                onFocus={() => reveal(group.cy - 34 - (group.rows - 1) * 35)}
                className="group/requirement pointer-events-auto absolute top-0 left-0"
              >
                <button
                  type="button"
                  onClick={() => setSelection({ kind: 'requirement', key: group.requirement.key })}
                  className={cx(
                    'block max-w-64 rounded-md px-2 py-1 text-center outline-none hover:bg-overlay focus-visible:ring-2 focus-visible:ring-ring',
                    selection?.kind === 'requirement' && selection.key === group.requirement.key && 'ring-1 ring-foreground',
                  )}
                >
                  <b className="block text-sm leading-snug font-semibold text-balance">{group.requirement.title}</b>
                  <span className="text-[11px] text-muted-foreground">
                    {group.requirement.finished ? '已完成' : group.requirement.source}
                    {group.requirement.stage && !group.requirement.finished && ` · ${group.requirement.stage}`} · {group.members.length + group.hidden} 个会话
                    {group.hidden > 0 && `，另外 ${group.hidden} 个没画出来`}
                  </span>
                </button>
                <div className="absolute inset-y-0 left-full flex items-center pl-1">
                  <IconButton
                    label={`在「${group.requirement.title}」中新建会话`}
                    disabled={creatingBlocked}
                    onClick={() => startInRequirement(group.requirement.key)}
                    className={cx(
                      'rounded-full! bg-overlay text-foreground/75 group-hover/requirement:text-foreground focus-visible:text-foreground',
                      'motion-safe:scale-90 motion-safe:transition-[scale,background-color,color] motion-safe:duration-200 motion-safe:ease-out',
                      'motion-safe:group-hover/requirement:scale-100 motion-safe:focus-visible:scale-100 motion-safe:active:scale-90 motion-reduce:transition-none',
                    )}
                  >
                    <Plus aria-hidden="true" className="size-4" />
                  </IconButton>
                </div>
              </div>
            ))}
            {visible.map((task) => (
              <button
                key={task.id}
                type="button"
                ref={(element) => {
                  if (element) labels.current.set(task.id, element);
                  else labels.current.delete(task.id);
                }}
                onPointerDown={(event) => onPointerDown(event, task.id)}
                onDoubleClick={() => actions.openConversation(task.id)}
                onFocus={() => {
                  const target = slot(view, task.id, size.height, 0);
                  if (target && !view.free.includes(task)) reveal(target.y);
                }}
                onKeyDown={(event) => {
                  if (event.key === 'Enter') actions.openConversation(task.id);
                  if (event.key === ' ') {
                    event.preventDefault();
                    setSelection({ kind: 'session', id: task.id });
                  }
                }}
                aria-label={`${task.title}，${STATUS_LABEL[dropStatus(task)]}${task.unread ? '，未读' : ''}；回车打开，空格查看详情，拖动换需求`}
                title={`${task.title}\n${STATUS_LABEL[dropStatus(task)]}`}
                className={cx(
                  'pointer-events-auto absolute top-0 left-0 grid h-[50px] w-36 touch-none grid-cols-[auto_1fr] content-center items-center gap-x-[7px] rounded-[25px] px-3.5 text-left outline-none select-none focus-visible:ring-2 focus-visible:ring-ring',
                  selection?.kind === 'session' && selection.id === task.id && 'ring-[1.5px] ring-foreground',
                  glFailed && 'border border-border bg-popover',
                )}
              >
                <i className={cx('row-span-2 size-[9px] rounded-full', dotClass(dropStatus(task)))} />
                <span className={cx('truncate text-[13px]', task.unread && 'font-semibold')}>{task.title}</span>
                <span className="col-start-2 truncate text-[11px] text-muted-foreground">
                  {task.repository?.split('/').pop() ?? '无项目'} · {task.agentLabel}
                </span>
              </button>
            ))}
          </div>
        </div>
      </section>
      <Detail selection={selection} snapshot={snapshot} board={board} now={now} shown={shownIds} onSelect={setSelection} />
    </div>
  );
}

function dotClass(status: DropStatus): string {
  return {
    running: 'bg-info',
    waiting: 'bg-warning',
    done: 'bg-success',
    failed: 'bg-danger',
    idle: 'bg-transparent shadow-[inset_0_0_0_1.5px_var(--muted-foreground)]',
  }[status];
}

/** 右侧详情：选中会话时看它的需求和交流，选中需求时编辑它的记忆 */
function Detail(props: {
  selection: Selection;
  snapshot: Snapshot;
  board: Board;
  now: number;
  shown: Set<string>;
  onSelect(selection: Selection): void;
}) {
  const { selection, snapshot, board, now } = props;
  const actions = useActions();
  const task = selection?.kind === 'session' ? snapshot.tasks.find((item) => item.id === selection.id) : undefined;
  const requirementKey = selection?.kind === 'requirement' ? selection.key : task ? board.assignments[task.id] : undefined;
  const requirement = board.requirements.find((item) => item.key === requirementKey);
  const title = (id: string) => sessionTitle(snapshot, id);
  const requirementTitle = (key: string) => board.requirements.find((item) => item.key === key)?.title ?? key;

  if (selection?.kind === 'requirement' && requirement) {
    return <RequirementDetail key={requirement.key} requirement={requirement} board={board} snapshot={snapshot} now={now} onSelect={props.onSelect} />;
  }
  if (!task) {
    return (
      <aside className="w-[340px] shrink-0 overflow-y-auto border-l border-border bg-sidebar p-5 text-[13px] leading-relaxed text-muted-foreground">
        点一个会话看它属于哪个需求、和谁交流过；点需求名称编辑它的记忆。双击会话打开它，拖动会话换需求，拖到下方就是解除归属。
      </aside>
    );
  }
  const talks = board.channels.filter((channel) => channel.a === task.id || channel.b === task.id);
  const history = (board.history[task.id] ?? []).filter((key) => key !== requirementKey);
  return (
    <aside aria-label="会话详情" className="flex w-[340px] shrink-0 flex-col gap-5 overflow-y-auto border-l border-border bg-sidebar p-5">
      <div>
        <h2 className="text-[15px] font-semibold text-balance">{task.title}</h2>
        <div className="text-xs text-muted-foreground">
          {task.repository?.split('/').pop() ?? '无项目'} · {task.agentLabel} · {task.statusLabel} · {shortAgo(task.lastActivityMs, now)}
        </div>
      </div>
      <Button variant="outline" size="sm" className="self-start" onClick={() => actions.openConversation(task.id)}>
        打开会话
      </Button>
      <label className="flex flex-col gap-1.5 text-xs text-muted-foreground">
        所属需求（拖动之外的另一种方式）
        <select
          value={requirementKey ?? ''}
          onChange={(event) => fay.moveConversation(task.id, event.target.value || null).catch((failure: Error) => actions.showError(failure.message))}
          className="h-8 w-full rounded-md border border-input bg-background px-2 text-[13px] text-foreground"
        >
          <option value="">自由水滴（不属于任何需求）</option>
          {board.requirements.map((item) => (
            <option key={item.key} value={item.key}>
              {item.title}
            </option>
          ))}
        </select>
        {history.length > 0 && <span>之前在：{history.map(requirementTitle).join('、')}</span>}
      </label>
      <section className="flex flex-col gap-2">
        <h3 className="text-xs font-medium text-muted-foreground">Agent 能看到的需求记忆</h3>
        {requirement ? (
          <>
            <pre className="rounded-xl border border-border bg-background p-3 font-sans text-xs leading-relaxed whitespace-pre-wrap select-text">{requirement.text}</pre>
            <div className="flex justify-between text-[11px] text-muted-foreground">
              <span>
                {requirement.text.length} 字 · 第 {requirement.revision + 1} 版
              </span>
              <span>{task.agent === 'Claude' ? '变化后的下一轮自动附上' : '只有 Claude Code 会自动附上'}</span>
            </div>
          </>
        ) : (
          <div className="text-xs text-muted-foreground">自由水滴不带需求记忆，不占上下文。</div>
        )}
      </section>
      <section className="flex flex-col gap-2">
        <h3 className="text-xs font-medium text-muted-foreground">Agent 之间的交流</h3>
        {talks.length === 0 && <div className="text-xs text-muted-foreground">还没有和其他会话交流过。派发子任务或用 fay send 发消息后，这里会出现连线。</div>}
        {talks.map((channel) => {
          const other = channel.a === task.id ? channel.b : channel.a;
          return (
            <button
              key={other}
              type="button"
              onClick={() => props.onSelect({ kind: 'session', id: other })}
              className="grid grid-cols-[10px_1fr_auto] items-start gap-2 rounded-lg border border-border bg-background px-2.5 py-2 text-left text-xs hover:bg-secondary"
              style={{ ['--hue' as string]: `var(--h${hueOf(channel) + 1})` }}
            >
              <span className="mt-1 size-2.5 rounded-[3px] bg-[var(--hue)]" />
              <span className="min-w-0">
                <span className="block truncate font-medium">{title(other)}</span>
                <span className="line-clamp-2 text-muted-foreground">
                  {channel.last_from === task.id ? '我：' : '对方：'}
                  {channel.last}
                </span>
              </span>
              <span className="text-[11px] text-muted-foreground tabular-nums">{channel.count} 条</span>
            </button>
          );
        })}
      </section>
    </aside>
  );
}

function RequirementDetail(props: { requirement: Board['requirements'][number]; board: Board; snapshot: Snapshot; now: number; onSelect(selection: Selection): void }) {
  const { requirement, board, snapshot, now } = props;
  const actions = useActions();
  const dialogs = useDialogs();
  const [title, setTitle] = useState(requirement.title);
  const [brief, setBrief] = useState(requirement.brief);
  // 后台补上底稿或别处改了记忆时跟着更新；用户已经改过的那一项不覆盖
  const [base, setBase] = useState({ title: requirement.title, brief: requirement.brief });
  if (base.title !== requirement.title || base.brief !== requirement.brief) {
    if (title === base.title) setTitle(requirement.title);
    if (brief === base.brief) setBrief(requirement.brief);
    setBase({ title: requirement.title, brief: requirement.brief });
  }
  const changed = title !== requirement.title || brief !== requirement.brief;
  const members = snapshot.tasks.filter((task) => board.assignments[task.id] === requirement.key && !task.archived);
  // 后台存的是去掉首尾空白的文字，这里也一样，否则保存后按钮还亮着
  const save = () => {
    setTitle(title.trim());
    setBrief(brief.trim());
    fay.editRequirement(requirement.key, title, brief).catch((failure: Error) => actions.showError(failure.message));
  };
  return (
    <aside aria-label="需求详情" className="flex w-[340px] shrink-0 flex-col gap-5 overflow-y-auto border-l border-border bg-sidebar p-5">
      <div className="flex items-center gap-2 text-xs text-muted-foreground">
        <span className="flex-1">
          {requirement.source}
          {requirement.stage && ` · ${requirement.stage}`}
          {requirement.finished && ' · 已完成'} · 第 {requirement.revision + 1} 版
        </span>
        {requirement.url && (
          <button type="button" onClick={() => fay.openExternal(requirement.url!)} className="flex items-center gap-1 text-info hover:underline">
            在 Meegle 中打开
            <ExternalLink className="size-3" />
          </button>
        )}
      </div>
      <label className="flex flex-col gap-1.5 text-xs text-muted-foreground">
        需求名称
        <input
          value={title}
          onChange={(event) => setTitle(event.target.value)}
          className="h-8 rounded-md border border-input bg-background px-2 text-[13px] text-foreground outline-none focus:ring-2 focus:ring-ring select-text"
        />
      </label>
      <label className="flex flex-col gap-1.5 text-xs text-muted-foreground">
        底稿（目标、验收标准、已经定下来的事）
        <textarea
          value={brief}
          rows={8}
          onChange={(event) => setBrief(event.target.value)}
          placeholder="放进这个需求的会话，在底稿变化后的下一轮会看到它。600 字以内，多出来的会截掉。"
          className="resize-none rounded-md border border-input bg-background px-2 py-1.5 text-[13px] leading-relaxed text-foreground outline-none focus:ring-2 focus:ring-ring select-text"
        />
      </label>
      <div className="flex gap-2">
        <Button size="sm" variant="primary" disabled={!changed} onClick={save}>
          保存记忆
        </Button>
        {changed && (
          <Button
            size="sm"
            onClick={() => {
              setTitle(requirement.title);
              setBrief(requirement.brief);
            }}
          >
            还原
          </Button>
        )}
      </div>
      <section className="flex flex-col gap-2">
        <h3 className="text-xs font-medium text-muted-foreground">Agent 记下的已定事项和进展</h3>
        {requirement.notes.length === 0 && <div className="text-xs text-muted-foreground">还没有。会话里的 Agent 定下事情时会用 fay_requirement_note 记在这里。</div>}
        {[...requirement.notes].reverse().map((note) => (
          <div key={`${note.at_ms}-${note.task_id}`} className="rounded-lg border border-border bg-background px-2.5 py-2 text-xs">
            <div className="select-text">{note.text}</div>
            <div className="mt-1 text-[11px] text-muted-foreground">
              {sessionTitle(snapshot, note.task_id)} · {shortAgo(note.at_ms, now)}
            </div>
          </div>
        ))}
      </section>
      <section className="flex flex-col gap-1.5">
        <h3 className="text-xs font-medium text-muted-foreground">里面的会话 · {members.length}</h3>
        {members.map((task) => (
          <button
            key={task.id}
            type="button"
            onClick={() => props.onSelect({ kind: 'session', id: task.id })}
            className="truncate rounded-md px-2 py-1 text-left text-[13px] hover:bg-secondary-hover"
          >
            {task.title}
          </button>
        ))}
      </section>
      {requirement.local && (
        <Button
          size="sm"
          className="self-start text-danger"
          onClick={async () => {
            const ok = await dialogs.confirm({
              title: '收起这个主题？',
              message: `「${requirement.title}」会从面板上移走，里面的 ${members.length} 个会话回到自由区。记忆会保留在本机。`,
              confirm: '收起主题',
              cancel: '取消',
            });
            if (!ok) return;
            fay.archiveTopic(requirement.key).catch((failure: Error) => actions.showError(failure.message));
            props.onSelect(null);
          }}
        >
          收起主题
        </Button>
      )}
    </aside>
  );
}
