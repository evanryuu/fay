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
    io::{Read, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

// Keep OSC color-query replies and the renderer on the same terminal palette.
pub const DEFAULT_FOREGROUND: u32 = 0xe4e4e7;
pub const DEFAULT_BACKGROUND: u32 = 0x18181b;

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct ScreenLine {
    pub text: String,
    pub spans: Vec<ScreenSpan>,
}

#[derive(Clone)]
struct Listener {
    writer: mpsc::Sender<Vec<u8>>,
    bell: Arc<AtomicBool>,
    size: Arc<Mutex<Size>>,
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
                let color = if index == 257 {
                    DEFAULT_BACKGROUND
                } else {
                    DEFAULT_FOREGROUND
                };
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

pub struct Terminal {
    term: Arc<Mutex<Term<Listener>>>,
    writer: mpsc::Sender<Vec<u8>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    dirty: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    size: Arc<Mutex<Size>>,
    bell: Arc<AtomicBool>,
}

impl Terminal {
    pub fn open(cwd: &Path) -> Result<Self> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let mut command = CommandBuilder::new(shell);
        command.arg("-l");
        command.cwd(cwd);
        Self::spawn(command)
    }
    pub fn spawn(mut command: CommandBuilder) -> Result<Self> {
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
        let term = Arc::new(Mutex::new(Term::new(
            Config::default(),
            &size,
            Listener {
                writer: tx.clone(),
                bell: bell.clone(),
                size: shared_size.clone(),
            },
        )));
        let dirty = Arc::new(AtomicBool::new(true));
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
        thread::spawn(move || {
            let mut parser: Processor = Processor::new();
            let mut buffer = [0u8; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        parser.advance(&mut *screen.lock().unwrap(), &buffer[..n]);
                        changed.store(true, Ordering::Release);
                    }
                }
            }
            ended.store(true, Ordering::Release);
            changed.store(true, Ordering::Release);
        });
        Ok(Self {
            term,
            writer: tx,
            master: Mutex::new(pair.master),
            child: Mutex::new(child),
            dirty,
            closed,
            size: shared_size,
            bell,
        })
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
        term.selection = None;
        term.scroll_display(Scroll::Bottom);
        drop(term);
        self.dirty.store(true, Ordering::Release);
        self.writer.send(bytes.to_vec()).context("终端已关闭")
    }
    pub fn paste(&self, text: &str) -> Result<()> {
        let bracketed = self
            .term
            .lock()
            .unwrap()
            .mode()
            .contains(TermMode::BRACKETED_PASTE);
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
        self.dirty.store(true, Ordering::Release);
        Ok(())
    }
    pub fn scroll(&self, lines: i32) {
        self.term
            .lock()
            .unwrap()
            .scroll_display(Scroll::Delta(lines));
        self.dirty.store(true, Ordering::Release);
    }
    pub fn screen(&self) -> Vec<String> {
        self.styled_screen()
            .into_iter()
            .map(|line| line.text)
            .collect()
    }
    /// Start a selection using a cell and half-cell in the current visible viewport.
    pub fn start_selection(&self, row: usize, col: usize, right_half: bool) {
        let mut term = self.term.lock().unwrap();
        let point = viewport_point(&term, row, col);
        term.selection = Some(Selection::new(
            SelectionType::Simple,
            point,
            if right_half { Side::Right } else { Side::Left },
        ));
        self.dirty.store(true, Ordering::Release);
    }
    pub fn update_selection(&self, row: usize, col: usize, right_half: bool) {
        let mut term = self.term.lock().unwrap();
        let point = viewport_point(&term, row, col);
        if let Some(selection) = term.selection.as_mut() {
            selection.update(point, if right_half { Side::Right } else { Side::Left });
            self.dirty.store(true, Ordering::Release);
        }
    }
    pub fn clear_selection(&self) {
        if self.term.lock().unwrap().selection.take().is_some() {
            self.dirty.store(true, Ordering::Release);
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

    fn screen_fixture(rows: u16, cols: u16, text: &str) -> Terminal {
        let terminal = Terminal::spawn(CommandBuilder::new("/usr/bin/true")).unwrap();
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
    fn selection_copies_only_dragged_text_in_both_directions() {
        let terminal = screen_fixture(4, 40, "before selected after");
        terminal.start_selection(0, 7, false);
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
        terminal.start_selection(0, 14, true);
        terminal.update_selection(0, 7, false);
        assert_eq!(terminal.selection_text().as_deref(), Some("selected"));
        terminal.clear_selection();
        assert_eq!(terminal.selection_text(), None);
    }

    #[test]
    fn selection_preserves_hard_newlines_but_joins_soft_wraps() {
        let terminal = screen_fixture(4, 10, "abcdefghijklm\r\nnext line");
        terminal.start_selection(0, 7, false);
        terminal.update_selection(2, 3, true);
        assert_eq!(terminal.selection_text().as_deref(), Some("hijklm\nnext"));
    }

    #[test]
    fn selection_and_links_use_scrolled_viewport_coordinates() {
        let terminal = screen_fixture(
            3,
            40,
            "old https://example.com/first\r\nsecond\r\nthird\r\nfourth",
        );
        terminal.scroll(1);
        terminal.start_selection(0, 4, false);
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
    fn selection_keeps_chinese_emoji_and_combining_characters_intact() {
        let terminal = screen_fixture(4, 40, "A中文🙂e\u{301}Z");
        terminal.start_selection(0, 2, false);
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
    fn typing_and_paste_clear_selection_and_request_redraw() {
        let terminal = screen_fixture(4, 40, "selection");
        terminal.changed();
        terminal.start_selection(0, 0, false);
        assert!(terminal.changed());
        terminal.update_selection(0, 8, true);
        assert!(terminal.changed());
        let _ = terminal.write(b"a");
        assert_eq!(terminal.selection_text(), None);
        assert!(terminal.changed());
        terminal.start_selection(0, 0, false);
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
        let terminal = Terminal::open(dir.path()).unwrap();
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
