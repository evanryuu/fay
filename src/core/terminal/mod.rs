use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Config, Term, TermMode, cell::Flags},
    vte::ansi::{Color, CursorShape, Processor, Rgb},
};
use anyhow::{Context, Result};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

/// The application supplies one palette for both rendering and OSC color replies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TerminalPalette {
    foreground: u32,
    background: u32,
    ansi: [u32; 16],
}

impl TerminalPalette {
    pub fn new(foreground: u32, background: u32, ansi: [u32; 16]) -> Self {
        Self {
            foreground,
            background,
            ansi,
        }
    }
    pub fn color(&self, color: Color) -> u32 {
        match color {
            Color::Spec(color) => (color.r as u32) << 16 | (color.g as u32) << 8 | color.b as u32,
            Color::Named(color) => self.indexed(color as usize),
            Color::Indexed(index) => self.indexed(index as usize),
        }
    }
    fn indexed(&self, index: usize) -> u32 {
        match index {
            0..16 => self.ansi[index],
            // The extended xterm palette is terminal data, independent of app colors.
            16..232 => {
                let n = index - 16;
                let channel = |v| if v == 0 { 0 } else { 55 + v * 40 };
                ((channel(n / 36) << 16) | (channel(n / 6 % 6) << 8) | channel(n % 6)) as u32
            }
            232..256 => {
                let c = (8 + (index - 232) * 10) as u32;
                c << 16 | c << 8 | c
            }
            256 => self.foreground,
            257 => self.background,
            259..267 => self.ansi[index - 259],
            _ => self.foreground,
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct ScreenSpan {
    pub range: std::ops::Range<usize>,
    pub column: usize,
    pub width: usize,
    pub foreground: Color,
    pub background: Color,
    pub bold: bool,
    pub inverse: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct ScreenLine {
    pub text: String,
    pub spans: Vec<ScreenSpan>,
}

/// 按程序打开的鼠标编码写一次报告（SGR、UTF-8 或最早的 X10）；X10 坐标超过 222 发不出去时返回 None。
/// SGR 用 `m` 表示松开，另外两种松开一律用 3 号按钮
fn mouse_report(
    mode: TermMode,
    button: u8,
    release: bool,
    row: usize,
    col: usize,
) -> Option<Vec<u8>> {
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{button};{};{}{end}", col + 1, row + 1).into_bytes());
    }
    let button = if release { 3 } else { button };
    if mode.contains(TermMode::UTF8_MOUSE) {
        return Some(
            format!(
                "\x1b[M{}{}{}",
                char::from(button + 32),
                char::from_u32(col as u32 + 33)?,
                char::from_u32(row as u32 + 33)?
            )
            .into_bytes(),
        );
    }
    (row < 223 && col < 223)
        .then(|| vec![27, b'[', b'M', button + 32, col as u8 + 33, row as u8 + 33])
}

#[derive(Clone)]
struct Listener {
    writer: mpsc::Sender<Vec<u8>>,
    bell: Arc<AtomicBool>,
    size: Arc<Mutex<Size>>,
    palette: Arc<Mutex<TerminalPalette>>,
}
impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let reply = match event {
            Event::PtyWrite(text) => Some(text),
            Event::Bell => {
                self.bell.store(true, Ordering::Release);
                None
            }
            Event::ColorRequest(index, format) => {
                let color = self.palette.lock().unwrap().indexed(index);
                Some(format(Rgb {
                    r: (color >> 16) as u8,
                    g: (color >> 8) as u8,
                    b: color as u8,
                }))
            }
            Event::TextAreaSizeRequest(format) => {
                let size = *self.size.lock().unwrap();
                Some(format(WindowSize {
                    num_lines: size.rows as u16,
                    num_cols: size.cols as u16,
                    cell_width: 8,
                    cell_height: 18,
                }))
            }
            _ => None,
        };
        if let Some(text) = reply {
            let _ = self.writer.send(text.into_bytes());
        }
    }
}
#[derive(Clone, Copy)]
struct Size {
    rows: usize,
    cols: usize,
}
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// 窗口重连时能重放的原始输出上限，超过就丢掉最早的部分
const OUTPUT_RING: usize = 2 << 20;

/// PTY 原始输出：留一段给重连的窗口重放，同时转发给订阅中的窗口
#[derive(Default)]
struct Output {
    ring: VecDeque<u8>,
    truncated: bool,
    subscribers: Vec<mpsc::Sender<Vec<u8>>>,
}

impl Output {
    fn push(&mut self, bytes: &[u8]) {
        self.ring.extend(bytes);
        let excess = self.ring.len().saturating_sub(OUTPUT_RING);
        if excess > 0 {
            self.ring.drain(..excess);
            self.truncated = true;
        }
        self.subscribers
            .retain(|subscriber| subscriber.send(bytes.to_vec()).is_ok());
    }
}

/// 缓冲开头被丢掉时，丢掉的那段里打开的终端模式要先补上，否则重放会从错误的屏幕和按键模式开始
fn mode_prefix(mode: TermMode) -> Vec<u8> {
    let mut prefix = String::new();
    for (flag, code) in [
        (TermMode::ALT_SCREEN, "?1049"),
        (TermMode::APP_CURSOR, "?1"),
        (TermMode::ORIGIN, "?6"),
        (TermMode::MOUSE_REPORT_CLICK, "?1000"),
        (TermMode::MOUSE_DRAG, "?1002"),
        (TermMode::MOUSE_MOTION, "?1003"),
        (TermMode::FOCUS_IN_OUT, "?1004"),
        (TermMode::UTF8_MOUSE, "?1005"),
        (TermMode::SGR_MOUSE, "?1006"),
        (TermMode::ALTERNATE_SCROLL, "?1007"),
        (TermMode::BRACKETED_PASTE, "?2004"),
    ] {
        if mode.contains(flag) {
            prefix.push_str(&format!("\x1b[{code}h"));
        }
    }
    if !mode.contains(TermMode::SHOW_CURSOR) {
        prefix.push_str("\x1b[?25l");
    }
    if !mode.contains(TermMode::LINE_WRAP) {
        prefix.push_str("\x1b[?7l");
    }
    if mode.contains(TermMode::APP_KEYPAD) {
        prefix.push_str("\x1b=");
    }
    prefix.into_bytes()
}

pub struct Terminal {
    term: Arc<Mutex<Term<Listener>>>,
    output: Arc<Mutex<Output>>,
    writer: mpsc::Sender<Vec<u8>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    dirty: Arc<AtomicBool>,
    changes: async_channel::Receiver<()>,
    changed_signal: async_channel::Sender<()>,
    closed: Arc<AtomicBool>,
    size: Arc<Mutex<Size>>,
    bell: Arc<AtomicBool>,
    palette: Arc<Mutex<TerminalPalette>>,
}

impl Terminal {
    pub fn open(cwd: &Path, palette: TerminalPalette) -> Result<Self> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let mut command = CommandBuilder::new(shell);
        command.arg("-l");
        command.cwd(cwd);
        Self::spawn(command, palette)
    }
    pub fn spawn(mut command: CommandBuilder, palette: TerminalPalette) -> Result<Self> {
        let size = Size {
            rows: 32,
            cols: 100,
        };
        let pair = native_pty_system().openpty(PtySize {
            rows: 32,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        let child = pair.slave.spawn_command(command).context("无法启动终端")?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let shared_size = Arc::new(Mutex::new(size));
        let bell = Arc::new(AtomicBool::new(false));
        let palette = Arc::new(Mutex::new(palette));
        let term = Arc::new(Mutex::new(Term::new(
            Config::default(),
            &size,
            Listener {
                writer: tx.clone(),
                bell: bell.clone(),
                size: shared_size.clone(),
                palette: palette.clone(),
            },
        )));
        let dirty = Arc::new(AtomicBool::new(true));
        // One pending redraw is enough, even while the view is hidden.
        let (changed_signal, changes) = async_channel::bounded(1);
        let closed = Arc::new(AtomicBool::new(false));
        thread::spawn(move || {
            for bytes in rx {
                if writer
                    .write_all(&bytes)
                    .and_then(|_| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let (screen, changed, ended) = (term.clone(), dirty.clone(), closed.clone());
        let screen_signal = changed_signal.clone();
        let output = Arc::new(Mutex::new(Output::default()));
        let raw = output.clone();
        thread::spawn(move || {
            let mut parser: Processor = Processor::new();
            let mut buffer = [0u8; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        raw.lock().unwrap().push(&buffer[..n]);
                        parser.advance(&mut *screen.lock().unwrap(), &buffer[..n]);
                        changed.store(true, Ordering::Release);
                        let _ = screen_signal.try_send(());
                    }
                }
            }
            ended.store(true, Ordering::Release);
            raw.lock().unwrap().subscribers.clear();
            changed.store(true, Ordering::Release);
            let _ = screen_signal.try_send(());
        });
        Ok(Self {
            term,
            output,
            writer: tx,
            master: Mutex::new(pair.master),
            child: Mutex::new(child),
            dirty,
            changes,
            changed_signal,
            closed,
            size: shared_size,
            bell,
            palette,
        })
    }
    pub fn palette(&self) -> TerminalPalette {
        *self.palette.lock().unwrap()
    }
    /// 重放用的原始输出加上之后的实时输出；两者在同一把锁下取得，中间不漏也不重
    pub fn subscribe(&self) -> (Vec<u8>, mpsc::Receiver<Vec<u8>>) {
        let mut output = self.output.lock().unwrap();
        let (sender, receiver) = mpsc::channel();
        let ring: Vec<u8> = output.ring.iter().copied().collect();
        let replay = if output.truncated {
            // 从第一个换行之后开始，避开被截断的转义序列和多字节字符
            let start = ring.iter().position(|&b| b == b'\n').map_or(0, |at| at + 1);
            let mut replay = mode_prefix(*self.term.lock().unwrap().mode());
            replay.extend_from_slice(&ring[start..]);
            replay
        } else {
            ring
        };
        if !self.closed() {
            output.subscribers.push(sender);
        }
        (replay, receiver)
    }
    pub fn set_palette(&self, palette: TerminalPalette) {
        let mut current = self.palette.lock().unwrap();
        if *current != palette {
            *current = palette;
            self.mark_changed();
        }
    }
    pub fn take_bell(&self) -> bool {
        self.bell.swap(false, Ordering::AcqRel)
    }
    pub fn exit_success(&self) -> Option<bool> {
        self.child
            .lock()
            .unwrap()
            .try_wait()
            .ok()
            .flatten()
            .map(|status| status.success())
    }
    pub fn shutdown(&self) {
        let mut child = self.child.lock().unwrap();
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
    pub fn cursor(&self) -> (usize, usize) {
        let term = self.term.lock().unwrap();
        let content = term.renderable_content();
        (
            (content.cursor.point.line.0 + content.display_offset as i32).max(0) as usize,
            content.cursor.point.column.0,
        )
    }
    pub fn application_cursor(&self) -> bool {
        self.term
            .lock()
            .unwrap()
            .mode()
            .contains(TermMode::APP_CURSOR)
    }
    pub fn write(&self, bytes: &[u8]) -> Result<()> {
        let mut term = self.term.lock().unwrap();
        let redraw = term.selection.take().is_some() || term.grid().display_offset() != 0;
        term.scroll_display(Scroll::Bottom);
        drop(term);
        if redraw {
            self.mark_changed();
        }
        self.writer.send(bytes.to_vec()).context("终端已关闭")
    }
    /// CLI 已经画出输入框；在这之前粘贴，每个换行都会变成一次回车
    pub fn bracketed_paste(&self) -> bool {
        self.term
            .lock()
            .unwrap()
            .mode()
            .contains(TermMode::BRACKETED_PASTE)
    }

    pub fn paste(&self, text: &str) -> Result<()> {
        let bracketed = self.bracketed_paste();
        let text = text.replace('\x1b', "");
        if bracketed {
            self.write(format!("\x1b[200~{text}\x1b[201~").as_bytes())
        } else {
            self.write(text.replace('\n', "\r").as_bytes())
        }
    }
    pub fn changed(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }
    fn mark_changed(&self) {
        self.dirty.store(true, Ordering::Release);
        let _ = self.changed_signal.try_send(());
    }
    /// Wait without polling; hidden and exited terminals do not require a timer.
    pub async fn wait_for_change(&self) {
        while !self.drain_changes() {
            let _ = self.changes.recv().await;
        }
    }
    pub fn wait_for_change_blocking(&self) {
        while !self.drain_changes() {
            let _ = self.changes.recv_blocking();
        }
    }
    fn drain_changes(&self) -> bool {
        while self.changes.try_recv().is_ok() {}
        self.dirty.load(Ordering::Acquire)
    }
    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let (rows, cols) = (rows.clamp(2, 120), cols.clamp(10, 300));
        let mut size = self.size.lock().unwrap();
        if size.rows == rows as usize && size.cols == cols as usize {
            return Ok(());
        }
        self.master.lock().unwrap().resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        *size = Size {
            rows: rows as usize,
            cols: cols as usize,
        };
        let dimensions = *size;
        drop(size);
        self.term.lock().unwrap().resize(dimensions);
        self.mark_changed();
        Ok(())
    }
    pub fn scroll(&self, lines: i32) {
        self.term
            .lock()
            .unwrap()
            .scroll_display(Scroll::Delta(lines));
        self.mark_changed();
    }
    /// 在可见区域的一格单击：程序打开了鼠标模式时按它要的编码发按下和松开，返回 true；没打开时什么都不做
    pub fn click(&self, row: usize, col: usize) -> Result<bool> {
        let term = self.term.lock().unwrap();
        let mode = *term.mode();
        if !mode.intersects(TermMode::MOUSE_MODE) {
            return Ok(false);
        }
        let row = row.min(term.screen_lines() - 1);
        let col = col.min(term.columns() - 1);
        drop(term);
        let (Some(mut packet), Some(release)) = (
            mouse_report(mode, 0, false, row, col),
            mouse_report(mode, 0, true, row, col),
        ) else {
            return Ok(false);
        };
        packet.extend(release);
        self.writer.send(packet).context("终端已关闭")?;
        Ok(true)
    }
    /// Scroll terminal history or report the wheel to the application at a viewport cell.
    pub fn scroll_wheel(
        &self,
        lines: i32,
        row: usize,
        col: usize,
        shift: bool,
        alt: bool,
        control: bool,
    ) -> Result<()> {
        if lines == 0 {
            return Ok(());
        }
        let mut term = self.term.lock().unwrap();
        let mode = *term.mode();
        let packet = if !shift && mode.intersects(TermMode::MOUSE_MODE) {
            let button = if lines > 0 { 64 } else { 65 }
                | if alt { 8 } else { 0 }
                | if control { 16 } else { 0 };
            let row = row.min(term.screen_lines() - 1);
            let col = col.min(term.columns() - 1);
            let Some(packet) = mouse_report(mode, button, false, row, col) else {
                return Ok(());
            };
            packet
        } else if !shift && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let prefix = if mode.contains(TermMode::APP_CURSOR) {
                b'O'
            } else {
                b'['
            };
            vec![27, prefix, if lines > 0 { b'A' } else { b'B' }]
        } else {
            term.scroll_display(Scroll::Delta(lines));
            self.mark_changed();
            return Ok(());
        };
        drop(term);
        // Wheel reports must not reset the viewport or clear a text selection as typing does.
        self.writer
            .send(packet.repeat(lines.unsigned_abs() as usize))
            .context("终端已关闭")
    }
    pub fn screen(&self) -> Vec<String> {
        self.styled_screen()
            .into_iter()
            .map(|line| line.text)
            .collect()
    }
    /// Start a selection using a cell and half-cell in the current visible viewport.
    pub fn start_selection(&self, row: usize, col: usize, right_half: bool, kind: SelectionType) {
        let mut term = self.term.lock().unwrap();
        let point = viewport_point(&term, row, col);
        term.selection = Some(Selection::new(
            kind,
            point,
            if right_half { Side::Right } else { Side::Left },
        ));
        self.mark_changed();
    }
    pub fn update_selection(&self, row: usize, col: usize, right_half: bool) -> bool {
        let mut term = self.term.lock().unwrap();
        let point = viewport_point(&term, row, col);
        if let Some(selection) = term.selection.as_mut() {
            selection.update(point, if right_half { Side::Right } else { Side::Left });
            self.mark_changed();
            return true;
        }
        false
    }
    /// Select the entire active buffer, including available scrollback.
    pub fn select_all(&self) {
        let mut term = self.term.lock().unwrap();
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(term.topmost_line(), Column(0)),
            Side::Left,
        );
        selection.update(
            Point::new(term.bottommost_line(), term.last_column()),
            Side::Right,
        );
        term.selection = Some(selection);
        self.mark_changed();
    }
    pub fn clear_selection(&self) {
        if self.term.lock().unwrap().selection.take().is_some() {
            self.mark_changed();
        }
    }
    pub fn selection_text(&self) -> Option<String> {
        self.term.lock().unwrap().selection_to_string()
    }
    /// Return an HTTP(S) link under a visible cell, without opening it.
    pub fn link_at(&self, row: usize, col: usize) -> Option<String> {
        let term = self.term.lock().unwrap();
        if row >= term.screen_lines() || col >= term.columns() {
            return None;
        }
        let mut point = viewport_point(&term, row, col);
        let grid = term.grid();
        if grid[point].flags.contains(Flags::WIDE_CHAR_SPACER) && point.column.0 > 0 {
            point.column -= 1;
        }
        let cell = &grid[point];
        if cell.flags.contains(Flags::HIDDEN) {
            return None;
        }
        if let Some(link) = cell.hyperlink() {
            return http_link(link.uri()).then(|| link.uri().to_owned());
        }

        // A URL may span soft-wrapped rows. Keep byte offsets tied to grid cells so
        // wide characters before a URL do not shift the clickable area.
        let mut first = point.line;
        while first > term.topmost_line()
            && grid[first - 1i32][term.last_column()]
                .flags
                .contains(Flags::WRAPLINE)
        {
            first -= 1;
        }
        let mut last = point.line;
        while last < term.bottommost_line()
            && grid[last][term.last_column()]
                .flags
                .contains(Flags::WRAPLINE)
        {
            last += 1;
        }
        let mut text = String::new();
        let mut hit = None;
        for line in first.0..=last.0 {
            for column in 0..term.columns() {
                let current = Point::new(Line(line), Column(column));
                let cell = &grid[current];
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                if current == point {
                    hit = Some(text.len());
                }
                text.push(if cell.flags.contains(Flags::HIDDEN) {
                    ' '
                } else {
                    cell.c
                });
                if let Some(chars) = cell.zerowidth() {
                    text.extend(chars);
                }
            }
        }
        plain_link_at(&text, hit?)
    }
    pub fn styled_screen(&self) -> Vec<ScreenLine> {
        let term = self.term.lock().unwrap();
        let content = term.renderable_content();
        let mut rows = vec![ScreenLine::default(); term.screen_lines()];
        for cell in content.display_iter {
            let row = cell.point.line.0 + content.display_offset as i32;
            if row >= 0
                && (row as usize) < rows.len()
                && !cell
                    .cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                let line = &mut rows[row as usize];
                let start = line.text.len();
                line.text.push(if cell.cell.flags.contains(Flags::HIDDEN) {
                    ' '
                } else {
                    cell.cell.c
                });
                if let Some(chars) = cell.cell.zerowidth() {
                    line.text.extend(chars);
                }
                let cursor = content.cursor.shape != CursorShape::Hidden
                    && content.cursor.point == cell.point;
                line.spans.push(ScreenSpan {
                    range: start..line.text.len(),
                    column: cell.point.column.0,
                    width: if cell.cell.flags.contains(Flags::WIDE_CHAR) {
                        2
                    } else {
                        1
                    },
                    foreground: cell.cell.fg,
                    background: cell.cell.bg,
                    bold: cell.cell.flags.contains(Flags::BOLD),
                    inverse: cell.cell.flags.contains(Flags::INVERSE) ^ cursor,
                    selected: content.selection.is_some_and(|selection| {
                        selection.contains_cell(&cell, content.cursor.point, content.cursor.shape)
                    }),
                });
            }
        }
        rows
    }
}

fn viewport_point(term: &Term<Listener>, row: usize, col: usize) -> Point {
    Point::new(
        Line(row.min(term.screen_lines() - 1) as i32 - term.grid().display_offset() as i32),
        Column(col.min(term.columns() - 1)),
    )
}

fn http_link(uri: &str) -> bool {
    let Some((scheme, rest)) = uri.split_once("://") else {
        return false;
    };
    (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && !uri
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        && !rest
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .is_empty()
}

fn plain_link_at(text: &str, hit: usize) -> Option<String> {
    for (start, _) in text.char_indices() {
        let tail = &text[start..];
        if !tail
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
            && !tail
                .get(..8)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
        {
            continue;
        }
        // Do not treat the HTTP portion of another scheme as a separate link.
        if text[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-'))
        {
            continue;
        }
        let end = tail
            .char_indices()
            .find(|(_, c)| {
                c.is_whitespace()
                    || c.is_control()
                    || matches!(
                        c,
                        '<' | '>'
                            | '"'
                            | '\''
                            | '`'
                            | '\\'
                            | '，'
                            | '。'
                            | '；'
                            | '！'
                            | '？'
                            | '、'
                            | '“'
                            | '”'
                            | '‘'
                            | '’'
                            | '〈'
                            | '〉'
                            | '《'
                            | '》'
                            | '「'
                            | '」'
                            | '『'
                            | '』'
                    )
            })
            .map_or(tail.len(), |(offset, _)| offset);
        let mut link = tail[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        while let Some(last) = link.chars().next_back() {
            let opening = match last {
                ')' => '(',
                ']' => '[',
                '}' => '{',
                _ => break,
            };
            if link.chars().filter(|c| *c == last).count()
                <= link.chars().filter(|c| *c == opening).count()
            {
                break;
            }
            link = link[..link.len() - last.len_utf8()]
                .trim_end_matches(['.', ',', ';', ':', '!', '?']);
        }
        if (start..start + link.len()).contains(&hit) && http_link(link) {
            return Some(link.to_owned());
        }
    }
    None
}
impl Drop for Terminal {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_output_keeps_a_bounded_replay_and_forwards_new_bytes() {
        let mut output = Output::default();
        let (sender, receiver) = mpsc::channel();
        output.subscribers.push(sender);
        output.push(b"first line\r\n");
        assert_eq!(receiver.try_recv().unwrap(), b"first line\r\n");
        assert!(!output.truncated);
        output.push(&vec![b'x'; OUTPUT_RING]);
        assert!(output.truncated);
        assert_eq!(output.ring.len(), OUTPUT_RING);
        drop(receiver);
        output.push(b"after the window left");
        assert!(output.subscribers.is_empty());
    }

    #[test]
    fn replay_after_truncation_reopens_modes_that_were_cut_off() {
        let prefix = String::from_utf8(mode_prefix(
            TermMode::ALT_SCREEN | TermMode::BRACKETED_PASTE | TermMode::LINE_WRAP,
        ))
        .unwrap();
        assert!(prefix.contains("\x1b[?1049h"));
        assert!(prefix.contains("\x1b[?2004h"));
        assert!(prefix.contains("\x1b[?25l"), "a hidden cursor stays hidden");
        assert!(
            !prefix.contains("?7l"),
            "line wrap is on, so nothing turns it off"
        );
        assert!(
            mode_prefix(TermMode::SHOW_CURSOR | TermMode::LINE_WRAP).is_empty(),
            "a terminal in its default modes needs no prefix"
        );
    }

    fn palette() -> TerminalPalette {
        TerminalPalette::new(0xe4e4e7, 0x18181b, [0x808080; 16])
    }

    fn screen_fixture(rows: u16, cols: u16, text: &str) -> Terminal {
        let terminal = Terminal::spawn(CommandBuilder::new("/usr/bin/true"), palette()).unwrap();
        terminal.shutdown();
        while !terminal.closed() {
            thread::yield_now();
        }
        terminal.resize(rows, cols).unwrap();
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *terminal.term.lock().unwrap(), text.as_bytes());
        terminal
    }

    #[test]
    fn screen_changes_sleep_when_idle_and_wake_for_interactions_after_exit() {
        use std::{future::Future, task::Context};

        let terminal = screen_fixture(4, 40, "one two\r\nthree four");
        terminal.changed();
        let mut context = Context::from_waker(std::task::Waker::noop());
        let mut change = Box::pin(terminal.wait_for_change());
        assert!(change.as_mut().poll(&mut context).is_pending());
        terminal.start_selection(0, 0, false, SelectionType::Semantic);
        assert!(change.as_mut().poll(&mut context).is_ready());
        assert_eq!(terminal.selection_text().as_deref(), Some("one"));
        drop(change);
        terminal.changed();
        let mut change = Box::pin(terminal.wait_for_change());
        assert!(change.as_mut().poll(&mut context).is_pending());
        terminal.clear_selection();
        assert!(change.as_mut().poll(&mut context).is_ready());
        assert!(terminal.selection_text().is_none());
    }

    #[test]
    fn hidden_terminal_changes_remain_bounded_and_latest_content_is_available() {
        let terminal = screen_fixture(4, 40, "latest output");
        terminal.changed();
        for _ in 0..10_000 {
            terminal.scroll(1);
        }
        assert_eq!(terminal.changes.len(), 1);
        assert!(terminal.changed());
        assert!(terminal.screen().join("\n").contains("latest output"));
        assert!(terminal.closed());
    }

    #[test]
    fn selection_copies_only_dragged_text_in_both_directions() {
        let terminal = screen_fixture(4, 40, "before selected after");
        terminal.start_selection(0, 7, false, SelectionType::Simple);
        assert_eq!(
            terminal.selection_text(),
            None,
            "click alone has no selection"
        );
        terminal.update_selection(0, 14, true);
        assert_eq!(terminal.selection_text().as_deref(), Some("selected"));
        let line = &terminal.styled_screen()[0];
        let selected: String = line
            .spans
            .iter()
            .filter(|span| span.selected)
            .map(|span| &line.text[span.range.clone()])
            .collect();
        assert_eq!(selected, "selected");
        terminal.start_selection(0, 14, true, SelectionType::Simple);
        terminal.update_selection(0, 7, false);
        assert_eq!(terminal.selection_text().as_deref(), Some("selected"));
        terminal.clear_selection();
        assert_eq!(terminal.selection_text(), None);
    }

    #[test]
    fn selection_preserves_hard_newlines_but_joins_soft_wraps() {
        let terminal = screen_fixture(4, 10, "abcdefghijklm\r\nnext line");
        terminal.start_selection(0, 7, false, SelectionType::Simple);
        terminal.update_selection(2, 3, true);
        assert_eq!(terminal.selection_text().as_deref(), Some("hijklm\nnext"));
    }

    #[test]
    fn double_click_selects_a_word_and_drag_extends_by_words() {
        let terminal = screen_fixture(4, 40, "alpha BRAVO charlie\r\n中文部署 不会触发");
        terminal.start_selection(0, 8, false, SelectionType::Semantic);
        terminal.update_selection(0, 8, false);
        assert_eq!(terminal.selection_text().as_deref(), Some("BRAVO"));
        terminal.update_selection(0, 14, true);
        assert_eq!(terminal.selection_text().as_deref(), Some("BRAVO charlie"));
        terminal.start_selection(1, 3, false, SelectionType::Semantic);
        assert_eq!(terminal.selection_text().as_deref(), Some("中文部署"));
    }

    #[test]
    fn triple_click_selects_the_complete_logical_line_across_soft_wraps() {
        let terminal = screen_fixture(4, 10, "abcdefghijklm\r\nnext");
        terminal.start_selection(1, 1, false, SelectionType::Lines);
        terminal.update_selection(1, 1, false);
        assert_eq!(
            terminal.selection_text().as_deref(),
            Some("abcdefghijklm\n")
        );
    }

    #[test]
    fn extending_selection_preserves_the_anchor_and_word_boundaries() {
        let terminal = screen_fixture(4, 40, "alpha BRAVO charlie");
        assert!(!terminal.update_selection(0, 5, false));
        terminal.start_selection(0, 6, false, SelectionType::Simple);
        assert!(terminal.update_selection(0, 10, true));
        assert_eq!(terminal.selection_text().as_deref(), Some("BRAVO"));
        assert!(terminal.update_selection(0, 18, true));
        assert_eq!(terminal.selection_text().as_deref(), Some("BRAVO charlie"));
        terminal.start_selection(0, 8, false, SelectionType::Semantic);
        terminal.update_selection(0, 2, false);
        assert_eq!(terminal.selection_text().as_deref(), Some("alpha BRAVO"));
    }

    #[test]
    fn select_all_includes_history_and_unicode_without_sending_input() {
        let mut terminal = screen_fixture(3, 40, "oldest\r\nsecond\r\n中文🙂e\u{301}\r\nnewest");
        let (tx, rx) = mpsc::channel();
        terminal.writer = tx;
        assert!(!terminal.screen()[0].contains("oldest"));
        terminal.changed();
        terminal.select_all();
        assert_eq!(
            terminal.selection_text().as_deref(),
            Some("oldest\nsecond\n中文🙂e\u{301}\nnewest")
        );
        assert!(terminal.changed());
        assert!(
            rx.try_recv().is_err(),
            "select all must not type into the CLI"
        );
        terminal.scroll(1);
        terminal.select_all();
        assert!(terminal.selection_text().unwrap().starts_with("oldest\n"));
    }

    #[test]
    fn selection_and_links_use_scrolled_viewport_coordinates() {
        let terminal = screen_fixture(
            3,
            40,
            "old https://example.com/first\r\nsecond\r\nthird\r\nfourth",
        );
        terminal.scroll(1);
        terminal.start_selection(0, 4, false, SelectionType::Simple);
        terminal.update_selection(0, 28, true);
        assert_eq!(
            terminal.selection_text().as_deref(),
            Some("https://example.com/first")
        );
        assert_eq!(
            terminal.link_at(0, 12).as_deref(),
            Some("https://example.com/first")
        );
        assert_eq!(terminal.link_at(1, 12), None);
    }

    #[test]
    fn wheel_reports_sgr_mouse_instead_of_scrolling_the_history() {
        let mut terminal = screen_fixture(
            3,
            40,
            "old\r\nsecond\r\nthird\r\nfourth\x1b[?1000h\x1b[?1006h",
        );
        let (tx, rx) = mpsc::channel();
        terminal.writer = tx;
        let before = terminal.screen();
        terminal.scroll_wheel(2, 1, 7, false, false, false).unwrap();
        assert_eq!(
            rx.try_recv().unwrap_or_default(),
            b"\x1b[<64;8;2M\x1b[<64;8;2M"
        );
        assert_eq!(terminal.screen(), before);
        terminal.scroll_wheel(-1, 1, 7, false, true, true).unwrap();
        assert_eq!(rx.try_recv().unwrap_or_default(), b"\x1b[<89;8;2M");
    }

    #[test]
    fn a_click_is_reported_only_while_the_program_asked_for_mouse_reports() {
        let mut terminal = screen_fixture(3, 300, "prompt");
        let (tx, rx) = mpsc::channel();
        terminal.writer = tx;
        assert!(
            !terminal.click(1, 7).unwrap(),
            "no mouse mode, nothing is sent"
        );
        assert!(rx.try_recv().is_err());
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut *terminal.term.lock().unwrap(),
            b"\x1b[?1000h\x1b[?1006h",
        );
        assert!(terminal.click(1, 7).unwrap());
        assert_eq!(
            rx.try_recv().unwrap_or_default(),
            b"\x1b[<0;8;2M\x1b[<0;8;2m"
        );
        // 最早的 X10 编码：松开用 3 号按钮，坐标是一个字节
        parser.advance(&mut *terminal.term.lock().unwrap(), b"\x1b[?1006l");
        assert!(terminal.click(1, 7).unwrap());
        assert_eq!(
            rx.try_recv().unwrap_or_default(),
            b"\x1b[M (\x22\x1b[M#(\x22"
        );
        // 终端重置（比如 shell 里敲 reset）之后不再上报
        parser.advance(&mut *terminal.term.lock().unwrap(), b"\x1bc");
        assert!(!terminal.click(1, 7).unwrap());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn wheel_routes_alternate_screen_to_application_cursor_keys() {
        let mut terminal = screen_fixture(3, 40, "\x1b[?1049h\x1b[?1hfull screen");
        let (tx, rx) = mpsc::channel();
        terminal.writer = tx;
        terminal.scroll_wheel(2, 0, 0, false, false, false).unwrap();
        assert_eq!(rx.try_recv().unwrap_or_default(), b"\x1bOA\x1bOA");
        terminal
            .scroll_wheel(-1, 0, 0, false, false, false)
            .unwrap();
        assert_eq!(rx.try_recv().unwrap_or_default(), b"\x1bOB");
    }

    #[test]
    fn wheel_supports_legacy_reports_and_respects_disabled_alternate_scroll() {
        let mut terminal = screen_fixture(3, 300, "\x1b[?1000h");
        let (tx, rx) = mpsc::channel();
        terminal.writer = tx;
        terminal.scroll_wheel(1, 1, 7, false, true, true).unwrap();
        assert_eq!(rx.try_recv().unwrap_or_default(), b"\x1b[Mx(\x22");
        terminal.scroll_wheel(0, 0, 0, false, false, false).unwrap();
        terminal
            .scroll_wheel(1, 1, 250, false, false, false)
            .unwrap();
        assert!(rx.try_recv().is_err());
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *terminal.term.lock().unwrap(), b"\x1b[?1005h");
        terminal
            .scroll_wheel(1, 1, 250, false, false, false)
            .unwrap();
        assert_eq!(rx.try_recv().unwrap_or_default(), "\x1b[M`ě\x22".as_bytes());
        parser.advance(
            &mut *terminal.term.lock().unwrap(),
            b"\x1b[?1000l\x1b[?1049h\x1b[?1007l",
        );
        terminal.scroll_wheel(1, 0, 0, false, false, false).unwrap();
        assert!(
            rx.try_recv().is_err(),
            "disabled alternate scrolling must not send keys"
        );
    }

    #[test]
    fn wheel_keeps_local_history_and_shift_override_available() {
        let mut terminal = screen_fixture(3, 40, "old\r\nsecond\r\nthird\r\nfourth");
        let (tx, rx) = mpsc::channel();
        terminal.writer = tx;
        terminal.scroll_wheel(1, 0, 0, false, false, false).unwrap();
        assert!(terminal.screen()[0].starts_with("old"));
        terminal
            .scroll_wheel(-1, 0, 0, false, false, false)
            .unwrap();
        assert!(terminal.screen()[0].starts_with("second"));
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut *terminal.term.lock().unwrap(),
            b"\x1b[?1000h\x1b[?1006h",
        );
        terminal.scroll_wheel(1, 0, 0, true, false, false).unwrap();
        assert!(terminal.screen()[0].starts_with("old"));
        assert!(
            rx.try_recv().is_err(),
            "local scrolling must not type into the CLI"
        );
    }

    #[test]
    fn selection_keeps_chinese_emoji_and_combining_characters_intact() {
        let terminal = screen_fixture(4, 40, "A中文🙂e\u{301}Z");
        terminal.start_selection(0, 2, false, SelectionType::Simple);
        terminal.update_selection(0, 7, true);
        assert_eq!(terminal.selection_text().as_deref(), Some("中文🙂e\u{301}"));
        let line = &terminal.styled_screen()[0];
        assert_eq!(
            line.spans
                .iter()
                .take(6)
                .map(|span| (&line.text[span.range.clone()], span.column, span.width))
                .collect::<Vec<_>>(),
            vec![
                ("A", 0, 1),
                ("中", 1, 2),
                ("文", 3, 2),
                ("🙂", 5, 2),
                ("e\u{301}", 7, 1),
                ("Z", 8, 1),
            ]
        );
        let selected: String = line
            .spans
            .iter()
            .filter(|span| span.selected)
            .map(|span| &line.text[span.range.clone()])
            .collect();
        assert_eq!(selected, "中文🙂e\u{301}");
    }

    #[test]
    fn ordinary_input_waits_for_echo_instead_of_redrawing_unchanged_content() {
        let terminal = screen_fixture(4, 40, "中文输入");
        terminal.changed();
        let before = terminal.screen();
        let _ = terminal.write(b"a");
        assert_eq!(terminal.screen(), before);
        assert!(
            !terminal.changed(),
            "unchanged screen must wait for PTY echo"
        );

        let mut parser: Processor = Processor::new();
        parser.advance(&mut *terminal.term.lock().unwrap(), b"\r\n1\r\n2\r\n3\r\n4");
        terminal.scroll(2);
        terminal.changed();
        let _ = terminal.write(b"b");
        assert_eq!(terminal.term.lock().unwrap().grid().display_offset(), 0);
        assert!(
            terminal.changed(),
            "typing must still redraw when returning to bottom"
        );
    }

    #[test]
    fn typing_and_paste_clear_selection_and_request_redraw() {
        let terminal = screen_fixture(4, 40, "selection");
        terminal.changed();
        terminal.start_selection(0, 0, false, SelectionType::Simple);
        assert!(terminal.changed());
        terminal.update_selection(0, 8, true);
        assert!(terminal.changed());
        let _ = terminal.write(b"a");
        assert_eq!(terminal.selection_text(), None);
        assert!(terminal.changed());
        terminal.start_selection(0, 0, false, SelectionType::Simple);
        terminal.update_selection(0, 8, true);
        let _ = terminal.paste("text");
        assert_eq!(terminal.selection_text(), None);
    }

    #[test]
    fn plain_links_are_hit_tested_and_trim_sentence_punctuation() {
        let terminal = screen_fixture(
            5,
            100,
            "MR: https://example.com/mr/3327。 next\r\n(https://example.com/a_(b)).",
        );
        assert_eq!(
            terminal.link_at(0, 12).as_deref(),
            Some("https://example.com/mr/3327")
        );
        assert_eq!(terminal.link_at(0, 0), None);
        assert_eq!(
            terminal.link_at(0, 31),
            None,
            "punctuation is not clickable"
        );
        assert_eq!(
            terminal.link_at(1, 15).as_deref(),
            Some("https://example.com/a_(b)")
        );
    }

    #[test]
    fn plain_links_join_soft_wraps_and_keep_wide_prefix_offsets() {
        let terminal = screen_fixture(5, 20, "中文 https://example.com/long/path");
        assert_eq!(
            terminal.link_at(0, 10).as_deref(),
            Some("https://example.com/long/path")
        );
        assert_eq!(
            terminal.link_at(1, 4).as_deref(),
            Some("https://example.com/long/path")
        );
        assert_eq!(terminal.link_at(0, 1), None);
        assert_eq!(terminal.link_at(4, 19), None);
    }

    #[test]
    fn osc8_links_accept_http_and_https_and_reject_other_schemes() {
        let terminal = screen_fixture(
            5,
            80,
            "\x1b]8;;https://example.com/target\x1b\\中文 link\x1b]8;;\x1b\\\r\n\x1b]8;;file:///tmp/a\x1b\\https://example.com/display\x1b]8;;\x1b\\\r\nmailto:a@example.com ftp://example.com javascript:alert(1)\r\n\x1b]8;;http://localhost:8080/test\x1b\\local\x1b]8;;\x1b\\ HTTP://example.com/plain",
        );
        assert_eq!(
            terminal.link_at(0, 1).as_deref(),
            Some("https://example.com/target")
        );
        assert_eq!(
            terminal.link_at(0, 6).as_deref(),
            Some("https://example.com/target")
        );
        assert_eq!(terminal.link_at(1, 10), None);
        assert_eq!(terminal.link_at(2, 25), None);
        assert_eq!(
            terminal.link_at(3, 1).as_deref(),
            Some("http://localhost:8080/test")
        );
        assert_eq!(
            terminal.link_at(3, 15).as_deref(),
            Some("HTTP://example.com/plain")
        );
        assert_eq!(terminal.link_at(100, 100), None);
    }

    #[test]
    fn pty_uses_worktree_and_accepts_unicode_and_resize() {
        let dir = tempfile::tempdir().unwrap();
        let terminal = Terminal::open(dir.path(), palette()).unwrap();
        terminal.resize(20, 90).unwrap();
        terminal
            .write(b"printf 'PTY_OK:'; pwd; printf '\\344\\270\\255\\346\\226\\207\\n'\r")
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let text = terminal.screen().join("\n");
            if text.contains("PTY_OK:")
                && text.contains(
                    &dir.path()
                        .canonicalize()
                        .unwrap()
                        .to_string_lossy()
                        .to_string(),
                )
                && text.contains("中文")
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "PTY output: {text}");
            thread::sleep(std::time::Duration::from_millis(50));
        }
        terminal.write(b"sleep 30\r").unwrap();
        terminal.write(&[3]).unwrap();
    }
}
