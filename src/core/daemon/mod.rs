//! 后台服务：持有所有终端进程，窗口退出后任务继续运行；窗口通过数据目录里的 Unix socket 连接它
pub mod cli;
mod client;
mod server;

pub use client::{Client, RemoteTerminal};
pub use server::serve;

use crate::{
    agent::{Envelope, Event},
    chat::ChatCommand,
    session::task::Task,
    terminal::{ScreenLine, ScreenSpan, TerminalPalette},
};
use alacritty_terminal::{selection::SelectionType, vte::ansi::Color};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn socket_path(root: &Path) -> PathBuf {
    root.join("fayd.sock")
}

/// 同一个可执行文件重新编译或升级后，这个值会变
fn build_id(exe: &Path) -> String {
    let stamp = std::fs::metadata(exe)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_nanos());
    format!("{}-{stamp}", env!("CARGO_PKG_VERSION"))
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Agent,
    Shell,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct TerminalInfo {
    pub id: u64,
    pub task_id: String,
    pub kind: Kind,
    pub run: u64,
    pub closed: bool,
    pub palette: TerminalPalette,
    /// 图形界面会话；旧版本的后台服务没有这个字段
    #[serde(default)]
    pub chat: bool,
}

/// 后台服务转给接管事件的窗口的消息
#[derive(Debug)]
pub enum Notice {
    Agent(Envelope),
    /// fay_spawn 建出来的新会话；任务已经写进数据库，终端已经在跑
    Spawned {
        task: Box<Task>,
        terminal: TerminalInfo,
    },
    /// 后台服务同步过一次 Slack，待办和同步状态要从数据库重新读
    SlackTodos,
}

/// Agent 走到了哪一步；等待子任务时，等的是 Starting 和 Running 以外的任何一种
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Starting,
    Running,
    /// 恢复出来的会话停在输入框上，在收到新指令之前不会有任何事件
    Idle,
    Waiting,
    Completed,
    Failed,
    Exited,
}

impl Phase {
    pub fn settled(self) -> bool {
        !matches!(self, Self::Starting | Self::Running)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Starting => "正在启动",
            Self::Running => "运行中",
            Self::Idle => "停在输入框",
            Self::Waiting => "等授权或等选择",
            Self::Completed => "完成了一轮",
            Self::Failed => "出错停下",
            Self::Exited => "没有在运行",
        }
    }

    /// 和 agent::apply 推进会话状态的规则一致：已经完成的一轮不会因为终端响铃退回等待
    fn after(self, event: &Event) -> Self {
        match event {
            Event::Running => Self::Running,
            Event::Waiting if self != Self::Completed => Self::Waiting,
            // 授权框弹出 6 秒后 Claude 才发 Notification，这期间 fay_send 粘进去的回车会被当成「同意」，所以请求一到就先当成在等
            Event::Request(_) if self != Self::Completed => Self::Waiting,
            Event::Completed => Self::Completed,
            Event::Failed(_) => Self::Failed,
            Event::Exited(_) => Self::Exited,
            Event::Interrupted if self == Self::Running => Self::Idle,
            _ => self,
        }
    }
}

/// 派发出去的会话现在的情况，给发起派发的 Agent 看
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Progress {
    pub task_id: String,
    pub title: String,
    pub phase: Phase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
}

/// 总管看到的一个会话
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Session {
    pub task_id: String,
    pub title: String,
    pub phase: Phase,
    /// 终端活着，可以给它发消息
    pub running: bool,
    pub directory: PathBuf,
    pub last_activity_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// 所在项目的路径，手动移动过的以移动后的为准
    pub project: Option<PathBuf>,
    /// 最近一条回复的开头，只有在运行的会话才读
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
struct Frame {
    lines: Vec<WireLine>,
    cursor: (usize, usize),
    application_cursor: bool,
}

/// 一行画面在 socket 上的样子：每格一个区段转成 JSON 一屏有上 MB，所以把样式相同的连续格子合成一段
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
struct WireLine {
    text: String,
    cells: Vec<Cells>,
}

/// 列、格数、每格宽度、文字字节数、前景、背景、粗体/反色/选中；格数大于 1 时每格恰好一个字符
#[derive(Serialize, Deserialize, Debug, Clone)]
struct Cells(usize, usize, usize, usize, Color, Color, u8);

impl WireLine {
    fn encode(line: &ScreenLine) -> Self {
        let mut cells: Vec<Cells> = Vec::new();
        let mut single = false;
        for span in &line.spans {
            let flags = span.bold as u8 | (span.inverse as u8) << 1 | (span.selected as u8) << 2;
            let bytes = span.range.len();
            let one_char = line.text[span.range.clone()].chars().count() == 1;
            if let Some(last) = cells.last_mut()
                && single
                && one_char
                && last.2 == 1
                && span.width == 1
                && span.column == last.0 + last.1
                && (last.4, last.5, last.6) == (span.foreground, span.background, flags)
            {
                last.1 += 1;
                last.3 += bytes;
                continue;
            }
            single = one_char;
            cells.push(Cells(
                span.column,
                1,
                span.width,
                bytes,
                span.foreground,
                span.background,
                flags,
            ));
        }
        Self {
            text: line.text.clone(),
            cells,
        }
    }

    fn decode(self) -> ScreenLine {
        let mut spans = Vec::new();
        let mut start = 0;
        for Cells(column, count, width, bytes, foreground, background, flags) in self.cells {
            // 旧版本的后台服务可能还在运行，收到对不上的数据时宁可少画几格也不能让窗口崩溃
            let Some(segment) = self.text.get(start..start + bytes) else {
                break;
            };
            let span = |range, column| ScreenSpan {
                range,
                column,
                width,
                foreground,
                background,
                bold: flags & 1 != 0,
                inverse: flags & 2 != 0,
                selected: flags & 4 != 0,
            };
            if count == 1 {
                spans.push(span(start..start + bytes, column));
            } else {
                for (i, (offset, ch)) in segment.char_indices().enumerate() {
                    let at = start + offset;
                    spans.push(span(at..at + ch.len_utf8(), column + i));
                }
            }
            start += bytes;
        }
        ScreenLine {
            text: self.text,
            spans,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
enum Selection {
    Simple,
    Block,
    Semantic,
    Lines,
}

impl From<SelectionType> for Selection {
    fn from(kind: SelectionType) -> Self {
        match kind {
            SelectionType::Simple => Self::Simple,
            SelectionType::Block => Self::Block,
            SelectionType::Semantic => Self::Semantic,
            SelectionType::Lines => Self::Lines,
        }
    }
}

impl From<Selection> for SelectionType {
    fn from(kind: Selection) -> Self {
        match kind {
            Selection::Simple => Self::Simple,
            Selection::Block => Self::Block,
            Selection::Semantic => Self::Semantic,
            Selection::Lines => Self::Lines,
        }
    }
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "method", rename_all = "snake_case")]
enum Request {
    Hello {
        build: String,
    },
    Terminals,
    Launch {
        task: Box<Task>,
        palette: TerminalPalette,
        /// 用图形界面打开，只对 Claude 有效
        #[serde(default)]
        chat: bool,
    },
    Chat {
        terminal: u64,
        command: ChatCommand,
    },
    Shell {
        task_id: String,
        cwd: PathBuf,
        palette: TerminalPalette,
    },
    /// 这个连接接管 Agent 事件，后台服务不再自己写任务状态
    Own,
    Release,
    Watch {
        terminal: u64,
    },
    Write {
        terminal: u64,
        bytes: Vec<u8>,
    },
    Paste {
        terminal: u64,
        text: String,
    },
    Resize {
        terminal: u64,
        rows: u16,
        cols: u16,
    },
    Scroll {
        terminal: u64,
        lines: i32,
    },
    /// 鼠标模式由终端里的程序决定，所以滚轮要交给持有终端状态的后台服务换算
    ScrollWheel {
        terminal: u64,
        lines: i32,
        row: usize,
        col: usize,
        shift: bool,
        alt: bool,
        control: bool,
    },
    /// 单击也要按程序打开的鼠标模式和编码换算，和滚轮一样交给后台服务
    Click {
        terminal: u64,
        row: usize,
        col: usize,
    },
    SetPalette {
        terminal: u64,
        palette: TerminalPalette,
    },
    StartSelection {
        terminal: u64,
        row: usize,
        col: usize,
        right_half: bool,
        kind: Selection,
    },
    UpdateSelection {
        terminal: u64,
        row: usize,
        col: usize,
        right_half: bool,
    },
    SelectAll {
        terminal: u64,
    },
    ClearSelection {
        terminal: u64,
    },
    SelectionText {
        terminal: u64,
    },
    LinkAt {
        terminal: u64,
        row: usize,
        col: usize,
    },
    Frame {
        terminal: u64,
    },
    /// 回复重放用的原始输出（base64），之后这个连接持续收到 Output 推送
    Subscribe {
        terminal: u64,
    },
    Text {
        terminal: u64,
    },
    Shutdown {
        terminal: u64,
    },
    Exit,
    /// in_place 为 false 时从父会话当前的提交新建 worktree
    Spawn {
        parent: String,
        prompt: String,
        title: Option<String>,
        in_place: bool,
        /// 在哪个项目目录里做；不传就用发起派发的会话的目录
        #[serde(default)]
        directory: Option<PathBuf>,
    },
    Send {
        task: String,
        text: String,
        /// 发消息的会话；总管页用它判断和哪些会话有来往，旧调用方不传
        #[serde(default)]
        from: Option<String>,
    },
    /// 用户在总管页上说的话；对方在干活时由 CLI 自己排队
    Tell {
        task: String,
        text: String,
    },
    /// 任意一个会话停下来（等授权、完成、失败、退出）或者超时就返回全部会话的情况
    Wait {
        tasks: Vec<String>,
        timeout_ms: u64,
    },
    Read {
        task: String,
    },
    Children {
        parent: String,
    },
    /// 除了 `from` 自己、其他总管和用户设成「总管别管」的，列出在运行的和最近有动静的会话
    Sessions {
        from: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Call {
    id: u64,
    request: Request,
}

#[derive(Serialize, Deserialize)]
enum Incoming {
    Reply {
        id: u64,
        result: Result<serde_json::Value, String>,
    },
    Changed(u64),
    Closed(u64),
    /// 订阅过的终端新产生的原始输出，base64
    Output {
        id: u64,
        data: String,
    },
    /// 订阅的原始输出已经全部发完（终端进程退出了），排在最后一条 Output 之后
    OutputEnd(u64),
    Agent(Envelope),
    Spawned {
        task: Box<Task>,
        terminal: TerminalInfo,
    },
    SlackTodos,
}

#[cfg(test)]
mod tests {
    use super::{Phase, WireLine};
    use crate::agent::Event;

    #[test]
    fn a_permission_request_counts_as_waiting_so_fay_send_cannot_answer_the_dialog() {
        let phase = Phase::Running.after(&Event::Request("运行命令：git push".into()));
        assert_eq!(phase, Phase::Waiting);
        assert_eq!(phase.after(&Event::Running), Phase::Running);
        assert_eq!(
            Phase::Completed.after(&Event::Request("x".into())),
            Phase::Completed
        );
    }
    use crate::terminal::{Terminal, TerminalPalette};
    use alacritty_terminal::selection::SelectionType;
    use std::time::{Duration, Instant};

    #[test]
    fn screen_lines_survive_the_socket_encoding_unchanged() {
        let mut command = portable_pty::CommandBuilder::new("/bin/sh");
        command.args([
            "-c",
            r"printf 'plain ascii \033[31mred\033[1;44m bold-on-blue\033[0m 中文宽字 e\314\201 combining \033[7minverse\033[0m end\n'; printf '\033[38;2;1;2;3mtruecolor\033[0m  \033[38;5;200mindexed\033[0m'",
        ]);
        let terminal =
            Terminal::spawn(command, TerminalPalette::new(0xffffff, 0, [0; 16])).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !terminal.closed() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        terminal.start_selection(0, 3, false, SelectionType::Simple);
        terminal.update_selection(1, 4, true);
        let screen = terminal.styled_screen();
        assert!(screen[0].text.contains("中文宽字"));
        let mut cells = 0;
        for line in &screen {
            let wire = WireLine::encode(line);
            cells += wire.cells.len();
            assert_eq!(&wire.decode(), line);
        }
        assert!(
            cells * 4 < screen.iter().map(|line| line.spans.len()).sum::<usize>(),
            "styled runs should collapse into far fewer segments than cells"
        );
    }
}
