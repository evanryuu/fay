//! 一个会话进程的两种样子：终端里的 CLI，或者图形界面用的无界面 Claude
use crate::{
    chat::ChatSession,
    terminal::{Terminal, TerminalPalette},
};
use anyhow::Result;
use std::sync::{Arc, Weak, mpsc};

#[derive(Clone)]
pub enum Screen {
    Terminal(Arc<Terminal>),
    Chat(Arc<ChatSession>),
}

pub enum WeakScreen {
    Terminal(Weak<Terminal>),
    Chat(Weak<ChatSession>),
}

impl WeakScreen {
    pub fn upgrade(&self) -> Option<Screen> {
        match self {
            Self::Terminal(terminal) => terminal.upgrade().map(Screen::Terminal),
            Self::Chat(chat) => chat.upgrade().map(Screen::Chat),
        }
    }
}

impl Screen {
    pub fn downgrade(&self) -> WeakScreen {
        match self {
            Self::Terminal(terminal) => WeakScreen::Terminal(Arc::downgrade(terminal)),
            Self::Chat(chat) => WeakScreen::Chat(Arc::downgrade(chat)),
        }
    }

    pub fn terminal(&self) -> Option<&Arc<Terminal>> {
        match self {
            Self::Terminal(terminal) => Some(terminal),
            Self::Chat(_) => None,
        }
    }

    pub fn chat(&self) -> Option<&Arc<ChatSession>> {
        match self {
            Self::Terminal(_) => None,
            Self::Chat(chat) => Some(chat),
        }
    }

    pub fn closed(&self) -> bool {
        match self {
            Self::Terminal(terminal) => terminal.closed(),
            Self::Chat(chat) => chat.closed(),
        }
    }

    pub fn exit_success(&self) -> Option<bool> {
        match self {
            Self::Terminal(terminal) => terminal.exit_success(),
            Self::Chat(chat) => chat.exit_success(),
        }
    }

    pub fn shutdown(&self) {
        match self {
            Self::Terminal(terminal) => terminal.shutdown(),
            Self::Chat(chat) => chat.shutdown(),
        }
    }

    pub fn subscribe(&self) -> (Vec<u8>, mpsc::Receiver<Vec<u8>>) {
        match self {
            Self::Terminal(terminal) => terminal.subscribe(),
            Self::Chat(chat) => chat.subscribe(),
        }
    }

    pub fn palette(&self) -> TerminalPalette {
        match self {
            Self::Terminal(terminal) => terminal.palette(),
            Self::Chat(chat) => chat.palette(),
        }
    }

    pub fn set_palette(&self, palette: TerminalPalette) {
        match self {
            Self::Terminal(terminal) => terminal.set_palette(palette),
            Self::Chat(chat) => chat.set_palette(palette),
        }
    }

    /// 最后一屏文字；图形界面会话只有后台命令数这一行
    pub fn screen(&self) -> Vec<String> {
        match self {
            Self::Terminal(terminal) => terminal.screen(),
            Self::Chat(chat) => chat.status_line(),
        }
    }

    /// 能收下一条多行消息了：终端要等 CLI 打开括号粘贴，图形界面会话随时可以
    pub fn accepts_messages(&self, reported: bool) -> bool {
        match self {
            Self::Terminal(terminal) => reported && terminal.bracketed_paste(),
            Self::Chat(_) => true,
        }
    }

    /// 发出一条消息；终端里是粘贴再回车
    pub fn submit(&self, text: &str) -> Result<()> {
        match self {
            Self::Terminal(terminal) => {
                terminal.paste(text)?;
                terminal.write(b"\r")
            }
            Self::Chat(chat) => chat.send(text, vec![]),
        }
    }

    /// 等到画面有变化；图形界面会话的变化走订阅，这里只等它退出
    pub fn wait_for_change_blocking(&self) {
        match self {
            Self::Terminal(terminal) => {
                terminal.wait_for_change_blocking();
                terminal.changed();
            }
            Self::Chat(chat) => chat.wait_closed(),
        }
    }
}
