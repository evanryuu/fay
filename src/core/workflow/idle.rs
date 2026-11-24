//! 关了标签、停在输入框很久的会话停掉后台的 CLI，省得一直占内存和 CPU；再打开会话时自动接着聊
use crate::session::task::{Status, Task};

/// 关了标签之后空闲这么久才停
pub const IDLE_STOP_MS: i64 = 30 * 60 * 1000;

/// 调试版可以用 FAY_IDLE_STOP_MS 改短，端到端测试不用等半小时；正式版只用 IDLE_STOP_MS
fn idle_stop_ms() -> i64 {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("FAY_IDLE_STOP_MS")
        .ok()
        .and_then(|value| value.parse().ok())
    {
        return ms;
    }
    IDLE_STOP_MS
}

/// 可以停掉 CLI：标签没开着、不是外部会话、停在输入框（没在干活也没在等授权）、超过空闲时限没有动静
pub fn should_stop(task: &Task, tab_open: bool, now_ms: i64) -> bool {
    !tab_open
        && !task.is_external()
        && !task.is_archived()
        && matches!(
            task.status(),
            Status::Ready | Status::Completed | Status::Failed | Status::Interrupted
        )
        && now_ms - task.last_activity_ms() >= idle_stop_ms()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::task::AgentKind;

    fn task() -> Task {
        Task::new(
            "任务".into(),
            String::new(),
            "/project".into(),
            AgentKind::Claude,
            "claude".into(),
        )
    }

    #[test]
    fn only_long_idle_conversations_without_an_open_tab_are_stopped() {
        let mut idle = task();
        idle.start();
        idle.transition(Status::Completed);
        let quiet = idle.last_activity_ms() + IDLE_STOP_MS;
        assert!(should_stop(&idle, false, quiet));
        assert!(
            !should_stop(&idle, true, quiet),
            "an open tab keeps the CLI"
        );
        assert!(
            !should_stop(&idle, false, quiet - 1),
            "not idle long enough"
        );
        let mut busy = task();
        busy.start();
        busy.transition(Status::Running);
        assert!(!should_stop(
            &busy,
            false,
            busy.last_activity_ms() + IDLE_STOP_MS
        ));
        let mut asking = task();
        asking.start();
        asking.transition(Status::Waiting);
        assert!(
            !should_stop(&asking, false, asking.last_activity_ms() + IDLE_STOP_MS),
            "a permission question waits for the user"
        );
    }

    #[test]
    fn starting_the_cli_again_clears_the_idle_stop_mark() {
        let mut task = task();
        task.mark_idle_stopped();
        assert!(task.idle_stopped());
        task.start();
        assert!(!task.idle_stopped());
    }
}
