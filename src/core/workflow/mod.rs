//! 会话流程：和桌面界面无关的规则，桌面界面通过 fay-node 调用
pub mod archive;
pub mod create;
pub mod events;
pub mod external;
pub mod idle;
pub mod import;
pub mod notice;
pub mod overseer;
pub mod persist;
pub mod projects;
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
