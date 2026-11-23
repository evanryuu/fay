//! 外部 Claude Code 同步：启动时装 hook、开关、状态说明，以及窗口什么时候先不收外部事件
use super::Confirmation;
use crate::{
    integrations::external::{self, Monitor},
    storage::store::Store,
};
use std::{path::Path, sync::Arc};

/// 窗口打开时的结果；`monitor` 为 None 时另一个窗口正在同步，或者数据库打不开
pub struct Started {
    pub monitor: Option<Arc<Monitor>>,
    pub enabled: bool,
    pub status: String,
}

/// 会阻塞。只有默认数据目录会在启动时自动装 hook
pub fn start(store: Arc<Store>, exe: &Path) -> Started {
    let enabled = external::enabled_on_launch(store.root());
    let setup = if enabled {
        external::configure(store.root(), &external::claude_home(), exe, true)
    } else {
        Ok(())
    };
    let mut status = match &setup {
        Ok(()) => status(enabled),
        Err(error) => format!("外部 Claude Code 同步未启用：{error}"),
    };
    let monitor = match Monitor::new(store) {
        Ok(monitor) => Some(Arc::new(monitor)),
        Err(error) => {
            status = error.to_string();
            None
        }
    };
    Started {
        monitor,
        enabled: enabled && setup.is_ok(),
        status,
    }
}

pub fn status(enabled: bool) -> String {
    if enabled {
        "已开启，外部会话会自动进入待处理。"
    } else {
        "已停用外部会话同步。"
    }
    .into()
}

pub fn sync_failed(error: &anyhow::Error) -> String {
    format!("外部会话暂时无法同步：{error}")
}

/// 设置菜单里这一项的文字
pub fn menu_label(changing: bool, enabled: bool) -> &'static str {
    if changing {
        "外部 Claude Code：正在连接…"
    } else if enabled {
        "外部 Claude Code：已开启…"
    } else {
        "外部 Claude Code：未启用…"
    }
}

/// 点开设置后的确认：说明当前状态和要改的 settings.json，确认就切到另一种状态
pub fn confirmation(status: &str, enabled: bool) -> Confirmation {
    Confirmation {
        title: "外部 Claude Code 同步",
        message: format!(
            "{status}\n\n{}\n\nFay 只同步状态，不会自动批准工具操作。停用时会保留其他应用的 hooks。",
            external::claude_home().join("settings.json").display()
        ),
        confirm: if enabled {
            "停用同步"
        } else {
            "启用同步"
        },
        cancel: "取消",
    }
}

/// 会阻塞。切换开关，成功返回新的状态说明，失败返回给人看的原因
pub fn set_enabled(root: &Path, exe: &Path, enabled: bool) -> Result<String, String> {
    external::configure(root, &external::claude_home(), exe, enabled)
        .map(|()| status(enabled))
        .map_err(|error| format!("无法更改外部会话同步：{error}"))
}

/// 这一批外部事件要先放着、稍后再收：导入和归档期间会话列表会被整份替换；停用后有新事件也不收
pub fn holds(importing: bool, archiving: bool, enabled: bool, has_events: bool) -> bool {
    importing || archiving || (!enabled && has_events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_waits_while_the_list_is_being_replaced_or_sync_is_off() {
        assert!(holds(true, false, true, false));
        assert!(holds(false, true, true, true));
        assert!(holds(false, false, false, true));
        assert!(!holds(false, false, false, false));
        assert!(!holds(false, false, true, true));
    }

    #[test]
    fn the_settings_dialog_offers_the_opposite_of_the_current_state() {
        assert_eq!(confirmation("x", true).confirm, "停用同步");
        assert_eq!(confirmation("x", false).confirm, "启用同步");
        assert_eq!(menu_label(true, true), "外部 Claude Code：正在连接…");
    }
}
