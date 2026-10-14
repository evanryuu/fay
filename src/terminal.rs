use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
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
    pub foreground: Color,
    pub background: Color,
    pub bold: bool,
    pub inverse: bool,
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
        self.term.lock().unwrap().scroll_display(Scroll::Bottom);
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
    pub fn styled_screen(&self) -> Vec<ScreenLine> {
        let term = self.term.lock().unwrap();
        let content = term.renderable_content();
        let mut rows = vec![ScreenLine::default(); term.screen_lines()];
        for cell in content.display_iter {
            let row = cell.point.line.0 + content.display_offset as i32;
            if row >= 0
                && (row as usize) < rows.len()
                && !cell.cell.flags.contains(Flags::WIDE_CHAR_SPACER)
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
                    foreground: cell.cell.fg,
                    background: cell.cell.bg,
                    bold: cell.cell.flags.contains(Flags::BOLD),
                    inverse: cell.cell.flags.contains(Flags::INVERSE) ^ cursor,
                });
            }
        }
        rows
    }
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
