import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { WebglAddon } from '@xterm/addon-webgl';
import { fay } from './api';

/** 一个会话这一轮终端的 xterm；切走时只把元素摘下来，画面和滚动历史都留着 */
interface Entry {
  run: number | null;
  term: Terminal;
  fit: FitAddon;
  host: HTMLDivElement;
  opened: boolean;
  webgl: WebglAddon | null;
  /** 重放内容写进去之前到达的输出，写完重放再按顺序补上 */
  pending: Uint8Array[] | null;
  size: { cols: number; rows: number } | null;
}

const entries = new Map<string, Entry>();

fay.onOutput((id, data) => {
  const entry = entries.get(id);
  if (!entry) return;
  if (entry.pending) entry.pending.push(data);
  else entry.term.write(data);
});

/** 后台服务里的 alacritty 是终端查询的唯一回答方，xterm.js 只负责显示，不能再回一遍 */
function silenceQueries(term: Terminal) {
  const quiet = () => true;
  const csi = [
    { final: 'c' },
    { prefix: '>', final: 'c' },
    { prefix: '=', final: 'c' },
    { final: 'n' },
    { prefix: '?', final: 'n' },
    { final: 't' },
    { prefix: '?', intermediates: '$', final: 'p' },
    { intermediates: '$', final: 'p' },
    { prefix: '>', final: 'q' },
    { prefix: '?', final: 'u' },
  ];
  for (const id of csi) term.parser.registerCsiHandler(id, quiet);
  for (const code of [4, 10, 11, 12, 104, 110, 111, 112]) {
    term.parser.registerOscHandler(code, (data) => data.includes('?'));
  }
  term.parser.registerDcsHandler({ intermediates: '$', final: 'q' }, quiet);
}

function cssColor(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

function theme() {
  const dark = document.documentElement.classList.contains('dark');
  const foreground = cssColor('--foreground');
  const background = cssColor('--background');
  const muted = cssColor('--muted-foreground');
  const color = (name: string) => cssColor(`--ansi-${name}`);
  return {
    foreground,
    background,
    cursor: foreground,
    selectionBackground: cssColor('--selection'),
    black: dark ? background : foreground,
    red: color('red'),
    green: color('green'),
    yellow: color('yellow'),
    blue: color('blue'),
    magenta: color('magenta'),
    cyan: color('cyan'),
    white: dark ? foreground : muted,
    brightBlack: muted,
    brightRed: color('red'),
    brightGreen: color('green'),
    brightYellow: color('yellow'),
    brightBlue: color('blue'),
    brightMagenta: color('magenta'),
    brightCyan: color('cyan'),
    brightWhite: foreground,
  };
}

const hex = (value: string) => Number.parseInt(value.replace('#', '').slice(0, 6), 16) || 0;

/** 主题变了要同时告诉 xterm 和后台服务：CLI 查询终端颜色时由后台服务回答 */
export function applyTheme() {
  const colors = theme();
  const ansi = [
    colors.black, colors.red, colors.green, colors.yellow, colors.blue, colors.magenta, colors.cyan, colors.white,
    colors.brightBlack, colors.brightRed, colors.brightGreen, colors.brightYellow, colors.brightBlue,
    colors.brightMagenta, colors.brightCyan, colors.brightWhite,
  ];
  fay.setPalette(hex(colors.foreground), hex(colors.background), ansi.map(hex));
  for (const entry of entries.values()) entry.term.options.theme = colors;
}

function create(id: string, run: number | null): Entry {
  const term = new Terminal({
    fontFamily: "'SF Mono', Menlo, Monaco, monospace",
    fontSize: 13,
    lineHeight: 1.38,
    scrollback: 10000,
    allowProposedApi: true,
    macOptionClickForcesSelection: true,
    theme: theme(),
  });
  silenceQueries(term);
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.onData((data) => fay.write(id, data));
  term.onBinary((data) => fay.write(id, data, true));
  const host = document.createElement('div');
  host.className = 'h-full w-full';
  const entry: Entry = { run, term, fit, host, opened: false, webgl: null, pending: [], size: null };
  fay
    .attach(id)
    .then((replay) => {
      if (replay) term.write(replay);
    })
    .catch(() => {})
    .finally(() => {
      for (const chunk of entry.pending ?? []) term.write(chunk);
      entry.pending = null;
    });
  return entry;
}

function dispose(id: string) {
  const entry = entries.get(id);
  if (!entry) return;
  entry.webgl?.dispose();
  entry.term.dispose();
  entry.host.remove();
  entries.delete(id);
}

/** 把会话的终端放进容器；同一轮终端复用原来的 xterm，换了一轮就重新建 */
export function show(id: string, run: number | null, container: HTMLElement): () => void {
  let entry = entries.get(id);
  if (entry && entry.run !== run) {
    dispose(id);
    entry = undefined;
  }
  if (!entry) {
    entry = create(id, run);
    entries.set(id, entry);
  }
  const current = entry;
  container.appendChild(current.host);
  if (!current.opened) {
    current.term.open(current.host);
    current.opened = true;
  }
  if (!current.webgl) {
    try {
      current.webgl = new WebglAddon();
      current.webgl.onContextLoss(() => {
        current.webgl?.dispose();
        current.webgl = null;
      });
      current.term.loadAddon(current.webgl);
    } catch {
      current.webgl = null;
    }
  }
  const fit = () => {
    if (!current.host.isConnected || current.host.clientWidth === 0) return;
    current.fit.fit();
    const { cols, rows } = current.term;
    if (current.size?.cols !== cols || current.size?.rows !== rows) {
      current.size = { cols, rows };
      fay.resize(id, cols, rows);
    }
  };
  const observer = new ResizeObserver(fit);
  observer.observe(container);
  requestAnimationFrame(() => {
    fit();
    current.term.focus();
  });
  return () => {
    observer.disconnect();
    // 同时显示的终端很少，看不见的那些交还 WebGL 上下文，浏览器对上下文个数有上限
    current.webgl?.dispose();
    current.webgl = null;
    current.host.remove();
  };
}

export function focus(id: string) {
  entries.get(id)?.term.focus();
}

/** 会话被删掉或归档后丢掉它的 xterm */
export function forget(keep: Set<string>) {
  for (const id of [...entries.keys()]) if (!keep.has(id)) dispose(id);
}
