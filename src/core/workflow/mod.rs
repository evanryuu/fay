//! 会话流程：桌面界面无关的规则，GPUI 窗口和 Electron 窗口共用
pub mod archive;
pub mod create;
pub mod events;
pub mod external;
pub mod import;
pub mod notice;
pub mod persist;
pub mod quit;
pub mod switch;
pub mod todos;

/// 要先让人确认的一步：标题、说明和两个按钮
pub struct Confirmation {
    pub title: &'static str,
    pub message: String,
    pub confirm: &'static str,
    pub cancel: &'static str,
}
