import { Terminal, type ILink } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { WebglAddon } from '@xterm/addon-webgl';
import { Unicode11Addon } from '@xterm/addon-unicode11';
import { WebLinksAddon } from '@xterm/addon-web-links';
import { fay } from './api';
import { hex } from './colors';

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
  /** CLI 打开了鼠标模式；xterm 自己不进这个模式，拖动始终是本地选中文字，单击由 forwardClicks 转给 CLI */
  mouse: boolean;
}

/** 鼠标报告相关的 DEC 私有模式：按键、拖动、移动，以及几种坐标编码 */
const MOUSE_MODES = new Set([9, 1000, 1001, 1002, 1003, 1005, 1006, 1015]);

/** 只把滚轮交给 CLI，拖动始终是本地选中：拦下鼠标模式的开关，自己记住 CLI 要不要滚轮报告 */
function trackMouse(term: Terminal, entry: Entry) {
  const handler = (on: boolean) => (params: (number | number[])[]) => {
    const modes = params.flat();
    if (modes.some((mode) => MOUSE_MODES.has(mode) && mode !== 1005 && mode !== 1006 && mode !== 1015)) entry.mouse = on;
    // 只含鼠标模式时整条拦下；混着别的模式时交给 xterm，少见，宁可让它也进鼠标模式
    return modes.every((mode) => MOUSE_MODES.has(mode));
  };
  term.parser.registerCsiHandler({ prefix: '?', final: 'h' }, handler(true));
  term.parser.registerCsiHandler({ prefix: '?', final: 'l' }, handler(false));
}

/** CLI 打开了鼠标模式时，原地单击（按下和松开之间几乎没动）交给后台服务按 CLI 要的编码发出去，像 Claude Code 的「Jump to bottom」就靠它。
 * 拖动、双击三击仍是本地选中文字，按住 Option 的点击留给链接，翻看历史时点的格子和 CLI 的屏幕对不上所以不发 */
function forwardClicks(term: Terminal, entry: Entry, key: string) {
  let down: { x: number; y: number } | null = null;
  entry.host.addEventListener(
    'mousedown',
    (event) => {
      const plain = event.button === 0 && !event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey;
      down = entry.mouse && plain && event.detail === 1 ? { x: event.clientX, y: event.clientY } : null;
    },
    true,
  );
  entry.host.addEventListener(
    'mouseup',
    (event) => {
      const start = down;
      down = null;
      if (!start || event.button !== 0 || event.detail !== 1 || Math.hypot(event.clientX - start.x, event.clientY - start.y) > 4) return;
      const buffer = term.buffer.active;
      if (buffer.viewportY !== buffer.baseY) return;
      const screen = entry.host.querySelector('.xterm-screen')?.getBoundingClientRect();
      if (!screen) return;
      const x = event.clientX - screen.left;
      const y = event.clientY - screen.top;
      if (x < 0 || y < 0 || x >= screen.width || y >= screen.height) return;
      fay.click(key, Math.floor((y / screen.height) * term.rows), Math.floor((x / screen.width) * term.cols));
    },
    true,
  );
}

/** 鼠标模式或备用屏幕里，滚轮交给后台服务的终端去发报告或方向键；其余时候 xterm 自己滚历史 */
function forwardWheel(term: Terminal, entry: Entry, key: string) {
  let remainder = 0;
  let direction = 0;
  entry.host.addEventListener(
    'wheel',
    (event) => {
      if (event.shiftKey || (!entry.mouse && term.buffer.active.type !== 'alternate')) return;
      event.preventDefault();
      event.stopPropagation();
      const screen = entry.host.querySelector('.xterm-screen')?.getBoundingClientRect();
      if (!screen) return;
      const cellHeight = screen.height / term.rows;
      // 换了滚动方向就丢掉上一段剩下的距离，免得反向的第一下迟钝
      const sign = Math.sign(event.deltaY);
      if (sign !== direction) remainder = 0;
      direction = sign;
      remainder += event.deltaMode === 1 ? event.deltaY * cellHeight : event.deltaY;
      const lines = Math.trunc(remainder / cellHeight);
      if (lines === 0) return;
      remainder -= lines * cellHeight;
      const row = Math.max(0, Math.floor((event.clientY - screen.top) / cellHeight));
      const col = Math.max(0, Math.floor(((event.clientX - screen.left) / screen.width) * term.cols));
      fay.wheel(key, -lines, row, col, event.shiftKey, event.altKey, event.ctrlKey);
    },
    { capture: true, passive: false },
  );
}

const entries = new Map<string, Entry>();
/** 每个终端最后一次抢焦点用的标记；同一次显示里因为布局变化重新挂载时不再抢 */
const focusedTokens = new Map<string, string>();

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
    scrollbarSliderBackground: cssColor('--scrollbar'),
    scrollbarSliderHoverBackground: cssColor('--scrollbar-hover'),
    scrollbarSliderActiveBackground: cssColor('--scrollbar-active'),
    black: dark ? background : foreground,
    red: color('red'),
    green: color('green'),
    yellow: color('yellow'),
    blue: color('blue'),
    magenta: color('magenta'),
    cyan: color('cyan'),
    white: dark ? foreground : muted,
    brightBlack: muted,
    brightRed: color('bright-red'),
    brightGreen: color('bright-green'),
    brightYellow: color('bright-yellow'),
    brightBlue: color('bright-blue'),
    brightMagenta: color('bright-magenta'),
    brightCyan: color('bright-cyan'),
    brightWhite: foreground,
  };
}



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

/** 和 macOS 终端、iTerm 默认一样的 Option 按词编辑，readline 和 Claude Code 都认 */
const OPTION_EDIT: Record<string, string> = {
  ArrowLeft: '\x1bb',
  ArrowRight: '\x1bf',
  Backspace: '\x1b\x7f',
};

/** 鼠标停着的那一行的链接；按下或松开 Option 时更新它们的下划线和手形指针，不用等鼠标再动 */
let hovered: ILink[] = [];
let optionHeld = false;
function setOption(held: boolean) {
  if (held === optionHeld) return;
  optionHeld = held;
  for (const link of hovered) link.decorations = { pointerCursor: held, underline: held };
}
for (const name of ['mousemove', 'mousedown', 'keydown', 'keyup'] as const) {
  window.addEventListener(name, (event) => setOption(event.altKey), true);
}
window.addEventListener('blur', () => setOption(false));

/** 链接里成对的括号算链接的一部分（维基百科 Foo_(bar) 这种），末尾的标点和单个右括号不算；在 xterm 自带规则的基础上加了括号 */
const URL_PATTERN = /(https?|HTTPS?):[/]{2}(?:[^\s"'!*(){}|\\^<>`]|\([^\s"'(){}<>`]*\))*(?:\([^\s"'(){}<>`]*\)|[^\s"':,.!?{}|\\^~\[\]`()<>])/;

/** 按住 Option 点击才打开链接，普通点击留给选中文字 */
function openWithOption(event: MouseEvent, url: string) {
  if (event.altKey) fay.openExternal(url);
}

/** 终端自己处理的按键：返回要执行的动作，null 表示交给 xterm 处理 */
function action(term: Terminal, id: string, event: KeyboardEvent): (() => void) | null {
  // 输入法还在选字时，回车、退格、方向键都是给输入法的
  if (event.isComposing || event.keyCode === 229) return null;
  const plain = !event.metaKey && !event.ctrlKey && !event.altKey;
  if (event.metaKey && !event.ctrlKey && !event.altKey) {
    if (event.key === 'a') return () => term.selectAll();
    if (event.key === 'c') return () => term.hasSelection() && navigator.clipboard.writeText(term.getSelection());
    return null;
  }
  if (event.key === 'Enter' && (event.shiftKey || event.altKey)) return () => fay.write(id, '\x1b\r');
  if (event.altKey && !event.metaKey && !event.ctrlKey && OPTION_EDIT[event.key]) {
    const bytes = OPTION_EDIT[event.key]!;
    return () => fay.write(id, bytes);
  }
  // PageUp/PageDown 翻看终端的历史，不发给 CLI
  if ((event.key === 'PageUp' || event.key === 'PageDown') && plain) {
    return () => term.scrollLines(event.key === 'PageUp' ? -12 : 12);
  }
  return null;
}

/** 会打出字符的物理键；输入法处理回车、退格、方向键时也报 229，那些仍交给 xterm */
const CHARACTER_KEY = /^(Key|Digit|Numpad\d|Space|Backquote|Minus|Equal|Bracket|Backslash|Semicolon|Quote|Comma|Period|Slash|Intl)/;

/** 不带 Command、Control、Option 的打字键、死键，以及输入法正在处理、还没进入组合的字符键（keyCode 229） */
function typing(event: KeyboardEvent): boolean {
  if (event.type === 'keyup' || event.metaKey || event.ctrlKey || event.altKey) return false;
  if (event.key.length === 1 || event.key === 'Dead') return true;
  return event.keyCode === 229 && !event.isComposing && CHARACTER_KEY.test(event.code);
}

/** 打字键只放行到文本框，文字统一在 input 事件里发：中文输入法的全角标点在按键之后才上屏，xterm 自己处理会发成英文标点或者丢掉（xterm.js #4486） */
function typeThroughInput(term: Terminal, area: HTMLTextAreaElement) {
  let held = false;
  let settling = false;
  area.addEventListener('keydown', () => (held = true), true);
  // Option+←、⌘←、⌘A 和鼠标点击会挪走文本框光标；组合输入插到旧字前面时，xterm 按旧长度截取会发出旧字或丢字，所以组合开始时把光标放回末尾
  area.addEventListener('compositionstart', () => area.setSelectionRange(area.value.length, area.value.length), true);
  area.addEventListener('keyup', () => (held = false), true);
  // 组合结束后 xterm 用一个 0 毫秒定时器读文本框里组合出的字和紧跟着打的字；这个定时器排在它后面，期间文字全交给 xterm
  area.addEventListener('compositionend', () => {
    settling = true;
    setTimeout(() => (settling = false), 0);
  });
  area.addEventListener('input', (event) => {
    const input = event as InputEvent;
    // 没有按键按着时 xterm 自己会发这段文字，组合输入由 xterm 在组合结束时发
    if (!held || settling || input.inputType !== 'insertText' || !input.data || input.isComposing) return;
    term.input(input.data);
    area.value = '';
  });
}

/** 接管的按键在 keydown 时执行，同一个按键的 keypress 和 keyup 也要拦下，否则 xterm 会再发一次回车 */
function keys(term: Terminal, id: string) {
  term.attachCustomKeyEventHandler((event) => {
    if (typing(event)) return false;
    const run = action(term, id, event);
    if (!run) return true;
    if (event.type === 'keydown') run();
    return false;
  });
}

function create(id: string, run: number | null): Entry {
  const term = new Terminal({
    fontFamily: "'SF Mono', Menlo, Monaco, monospace",
    fontSize: 13,
    lineHeight: 1.38,
    scrollback: 10000,
    allowProposedApi: true,
    // Option 留给按词编辑和点击链接：Option 加字母发 ESC 前缀
    macOptionIsMeta: true,
    // Option 点击只打开链接，不能顺手发方向键挪光标；Option 拖动是普通选中，不是按列选中
    altClickMovesCursor: false,
    macOptionClickForcesSelection: true,
    // 右键打开终端菜单，不顺手选中一个词
    rightClickSelectsWord: false,
    // 和后台服务用的 alacritty 一样，双击 src/a.rs:12 只选中路径
    wordSeparator: ',│`|:"\' ()[]{}<>\t',
    theme: theme(),
    linkHandler: { activate: openWithOption },
  });
  silenceQueries(term);
  // 表情按 Unicode 11 的宽度表算 2 格，和后台服务的 alacritty、Claude Code 的排版对齐；Unicode 12 以后新增的表情仍按 1 格
  term.loadAddon(new Unicode11Addon());
  term.unicode.activeVersion = '11';
  const fit = new FitAddon();
  term.loadAddon(fit);
  // 链接一直识别，打开要按住 Option；下划线和手形指针只在按住 Option 时出现
  const register = term.registerLinkProvider.bind(term);
  term.registerLinkProvider = (provider) =>
    register({
      provideLinks: (line, callback) =>
        provider.provideLinks(line, (links) => {
          for (const link of links ?? []) link.decorations = { pointerCursor: optionHeld, underline: optionHeld };
          hovered = links ?? [];
          callback(links);
        }),
    });
  term.loadAddon(new WebLinksAddon(openWithOption, { urlRegex: URL_PATTERN }));
  keys(term, id);
  term.onData((data) => fay.write(id, data));
  term.onBinary((data) => fay.write(id, data, true));
  const host = document.createElement('div');
  host.className = 'h-full w-full';
  // 剪贴板里是图片时发 Ctrl-V：Claude Code 和 Codex 收到 Ctrl-V 会自己去系统剪贴板读图片
  host.addEventListener(
    'paste',
    (event) => {
      const data = event.clipboardData;
      if (!data) return;
      if (data.types.includes('text/plain')) {
        event.preventDefault();
        event.stopPropagation();
        pasteText(term, data.getData('text/plain'));
        return;
      }
      if ([...data.items].some((item) => item.type.startsWith('image/'))) {
        event.preventDefault();
        event.stopPropagation();
        fay.write(id, '\x16');
      }
    },
    true,
  );
  // 拖进来的文件按 macOS 终端的写法粘贴路径：空格和 shell 特殊字符加反斜杠，中文等文字原样保留
  host.addEventListener('dragover', (event) => {
    if (!event.dataTransfer?.types.includes('Files')) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = 'copy';
  });
  host.addEventListener('drop', (event) => {
    const files = [...(event.dataTransfer?.files ?? [])];
    if (!files.length) return;
    event.preventDefault();
    const paths = files.map((file) => fay.pathForFile(file)).filter(Boolean);
    if (paths.length) pasteText(term, paths.map((path) => path.replace(/([^\p{L}\p{N}\p{M}_@%+=:,./-])/gu, '\\$1')).join(' ') + ' ');
    term.focus();
  });
  const entry: Entry = { run, term, fit, host, opened: false, webgl: null, pending: [], size: null, mouse: false };
  trackMouse(term, entry);
  forwardWheel(term, entry, id);
  forwardClicks(term, entry, id);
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
/** `focusToken` 和上次不同时把焦点给这个终端；传 null 表示不抢焦点 */
export function show(id: string, run: number | null, container: HTMLElement, focusToken: string | null): () => void {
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
    typeThroughInput(current.term, current.term.textarea!);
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
  const focus = focusToken !== null && focusedTokens.get(id) !== focusToken;
  if (focus) focusedTokens.set(id, focusToken);
  requestAnimationFrame(() => {
    fit();
    if (focus) current.term.focus();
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

export function hasSelection(key: string): boolean {
  return entries.get(key)?.term.hasSelection() ?? false;
}

export function copySelection(key: string) {
  const term = entries.get(key)?.term;
  if (term?.hasSelection()) navigator.clipboard.writeText(term.getSelection());
}

export function selectAll(key: string) {
  entries.get(key)?.term.selectAll();
}

/** 当前屏幕上看得到的每一行，去掉行尾空格 */
export function screenText(key: string): string {
  const term = entries.get(key)?.term;
  if (!term) return '';
  const buffer = term.buffer.active;
  const lines: string[] = [];
  for (let row = 0; row < term.rows; row++) lines.push(buffer.getLine(buffer.viewportY + row)?.translateToString(true) ?? '');
  return lines.join('\n');
}

/** 去掉粘贴内容里的 ESC：文字里夹着括号粘贴的结束标记时，后面的内容会被 CLI 当成按键执行 */
function pasteText(term: Terminal, text: string) {
  term.paste(text.replace(/\x1b/g, ''));
}

/** 把文字按粘贴填进终端的输入框并聚焦，不按回车；终端还没创建时返回 false */
export function pasteInto(key: string, text: string): boolean {
  const term = entries.get(key)?.term;
  if (!term) return false;
  pasteText(term, text);
  term.focus();
  return true;
}

/** CLI 开着括号粘贴模式，粘贴多行文字时换行不会被当成回车发出去 */
export const takesPaste = (key: string) => entries.get(key)?.term.modes.bracketedPasteMode ?? false;

/** 和 ⌘V 一样：有文字就按粘贴发送（CLI 开着括号粘贴模式时会自动包上），只有图片时发 Ctrl-V */
export async function paste(key: string) {
  const term = entries.get(key)?.term;
  if (!term) return;
  const text = await navigator.clipboard.readText().catch(() => '');
  if (text) {
    pasteText(term, text);
    return;
  }
  const items = await navigator.clipboard.read().catch(() => []);
  if (items.some((item) => item.types.some((type) => type.startsWith('image/')))) fay.write(key, '\x16');
}

/** 剪贴板里有能粘贴的文字或图片 */
export async function canPaste(): Promise<boolean> {
  const items = await navigator.clipboard.read().catch(() => []);
  return items.some((item) => item.types.some((type) => type === 'text/plain' || type.startsWith('image/')));
}

/** 会话被删掉或归档后丢掉它的 xterm */
export function forget(keep: Set<string>) {
  for (const id of [...entries.keys()]) if (!keep.has(id)) dispose(id);
}
