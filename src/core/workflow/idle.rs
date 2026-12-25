//! 没固定、没在看、停在输入框很久的会话停掉后台的 CLI，省得一直占内存和 CPU；再打开会话时自动接着聊
use crate::session::task::{Status, Task};

/// 空闲这么久才停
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

/// 停 CLI 之前要知道的会话情况：是不是固定了或正在看、是不是在等 Slack 回复、终端最后一屏
pub struct Situation<'a> {
    /// 固定在侧栏，或者是当前选中的会话
    pub kept: bool,
    /// 用户上次从这个会话切走的时间；比 Agent 最后的动静晚时，空闲从这时起算
    pub left_ms: Option<i64>,
    pub waiting_for_slack: bool,
    /// 还在推进目标的总管；停掉就没法叫醒了
    pub overseeing: bool,
    pub screen: &'a [String],
}

/// Claude Code 底部状态栏写着「3 shells」「2 shells still running」时还有后台命令在跑，停 CLI 会把它们一起杀掉
pub fn background_shells(screen: &[String]) -> bool {
    screen.iter().any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words.windows(2).any(|pair| {
            pair[0].parse::<u32>().is_ok_and(|count| count > 0)
                && matches!(
                    pair[1].trim_end_matches(|c: char| !c.is_alphanumeric()),
                    "shell" | "shells"
                )
                && !words.contains(&"Ran")
        })
    })
}

/// 可以停掉 CLI：没固定也不是当前选中的、没在等 Slack 回复、不是总管、不是派发出来的子任务（父会话可能还要给它发消息）、没有后台命令、
/// 不是外部会话、停在输入框（没在干活也没在等授权）、超过空闲时限没有动静。窗口看到的状态可能落后，调用方停之前还要问一次后台服务
pub fn should_stop(task: &Task, situation: &Situation, now_ms: i64) -> bool {
    !situation.kept
        && !situation.waiting_for_slack
        && !situation.overseeing
        && task.parent().is_none()
        && !background_shells(situation.screen)
        && !task.is_external()
        && !task.is_archived()
        && matches!(
            task.status(),
            Status::Ready | Status::Completed | Status::Failed | Status::Interrupted
        )
        && now_ms
            - task
                .last_activity_ms()
                .max(situation.left_ms.unwrap_or(i64::MIN))
            >= idle_stop_ms()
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

    fn closed() -> Situation<'static> {
        Situation {
            kept: false,
            left_ms: None,
            waiting_for_slack: false,
            overseeing: false,
            screen: &[],
        }
    }

    fn finished(mut task: Task) -> Task {
        task.start();
        task.transition(Status::Completed);
        task
    }

    #[test]
    fn only_long_idle_conversations_that_are_neither_pinned_nor_selected_are_stopped() {
        let idle = finished(task());
        let quiet = idle.last_activity_ms() + IDLE_STOP_MS;
        assert!(should_stop(&idle, &closed(), quiet));
        let open = Situation {
            kept: true,
            ..closed()
        };
        assert!(
            !should_stop(&idle, &open, quiet),
            "a pinned or selected conversation keeps the CLI"
        );
        let lead = Situation {
            overseeing: true,
            ..closed()
        };
        assert!(
            !should_stop(&idle, &lead, quiet),
            "an overseer is idle between wakes"
        );
        let slack = Situation {
            waiting_for_slack: true,
            ..closed()
        };
        assert!(
            !should_stop(&idle, &slack, quiet),
            "a Slack reply is still expected"
        );
        let just_left = Situation {
            left_ms: Some(quiet - 1),
            ..closed()
        };
        assert!(
            !should_stop(&idle, &just_left, quiet),
            "a conversation the user just switched away from gets the full idle time again"
        );
        let footer = ["  auto mode on · 3 shells · esc to interrupt".to_string()];
        let shells = Situation {
            screen: &footer,
            ..closed()
        };
        assert!(
            !should_stop(&idle, &shells, quiet),
            "background shells would be killed"
        );
        assert!(
            !should_stop(&idle, &closed(), quiet - 1),
            "not idle long enough"
        );
        let mut child = task();
        child.set_parent("parent".into());
        let child = finished(child);
        let later = child.last_activity_ms() + IDLE_STOP_MS;
        assert!(
            !should_stop(&child, &closed(), later),
            "the parent may still send it work"
        );
        for status in [Status::Running, Status::Waiting] {
            let mut busy = task();
            busy.start();
            busy.transition(status);
            let later = busy.last_activity_ms() + IDLE_STOP_MS;
            assert!(
                !should_stop(&busy, &closed(), later),
                "{status:?} is left alone"
            );
        }
    }

    #[test]
    fn the_shell_count_in_the_claude_footer_is_recognised() {
        let line = |text: &str| vec![text.to_string()];
        assert!(background_shells(&line(
            "Crunched for 1m 31s · done 10:27 AM · 2 shells still running"
        )));
        assert!(background_shells(&line(
            "▸▸ auto mode on · 1 shell · ← for agents"
        )));
        assert!(!background_shells(&line(
            "▸▸ auto mode on (shift+tab to cycle) · ← for agents"
        )));
        assert!(
            !background_shells(&line("Ran 2 shell commands")),
            "a past tool call is not a running shell"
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
