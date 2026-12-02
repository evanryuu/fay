//! 本轮完成、等待授权的系统通知：内容和「这条通知还算不算数」
use crate::session::task::{Status, Task};

#[derive(Clone, Debug)]
pub struct Ticket {
    pub id: String,
    run: u64,
    epoch: u64,
    status: Status,
    title: String,
    body: String,
}

impl Ticket {
    pub fn completed(task: &Task) -> Self {
        Self {
            id: task.id().to_owned(),
            run: task.run(),
            epoch: task.completion_epoch(),
            status: Status::Completed,
            title: format!("{} · 本轮已完成", task.title()),
            body: format!("{} 已完成本轮任务，点击返回会话。", task.agent().label()),
        }
    }

    pub fn waiting(task: &Task) -> Self {
        Self {
            id: task.id().to_owned(),
            run: task.run(),
            epoch: task.completion_epoch(),
            status: Status::Waiting,
            title: format!("{} · 等待授权", task.title()),
            body: match task.request() {
                Some(request) => {
                    format!("{} 想{request}。点击返回会话确认。", task.agent().label())
                }
                None => format!("{} 正在等待你的授权，点击返回会话。", task.agent().label()),
            },
        }
    }

    pub fn current(&self, task: &Task) -> bool {
        self.same_turn(task) && task.status() == self.status && task.is_unread()
    }

    pub fn same_turn(&self, task: &Task) -> bool {
        task.id() == self.id && task.run() == self.run && task.completion_epoch() == self.epoch
    }

    /// 同一个会话的通知共用一个标签，新的一轮替换旧的
    pub fn tag(&self) -> String {
        tag(&self.id)
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn body(&self) -> &str {
        &self.body
    }
}

pub fn tag(task_id: &str) -> String {
    format!("fay-task-{task_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::task::{AgentKind, Closure};
    fn completed() -> Task {
        let mut task = Task::new(
            "通知目标".into(),
            "任务".into(),
            "/worktree".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.start();
        task.complete();
        task
    }
    #[test]
    fn authorization_wait_must_not_deliver_after_reading_or_archiving() {
        let mut task = completed();
        let ticket = Ticket::completed(&task);
        assert!(ticket.current(&task));
        task.acknowledge();
        assert!(!ticket.current(&task));
        task.archive(Closure::Archived);
        assert!(!ticket.current(&task));
    }
    #[test]
    fn authorization_wait_must_not_deliver_a_previous_run() {
        let mut task = completed();
        let ticket = Ticket::completed(&task);
        task.start();
        task.complete();
        assert!(!ticket.current(&task));
    }
    #[test]
    fn history_metadata_does_not_cancel_an_unread_completion_waiting_for_authorization() {
        let mut task = completed();
        let ticket = Ticket::completed(&task);
        task.record_activity(task.last_activity_ms() + 1000);
        assert!(ticket.current(&task));
        task.transition(Status::Running);
        task.complete();
        assert!(!ticket.current(&task));
    }
    #[test]
    fn notice_retains_the_exact_conversation_identity_for_tab_navigation() {
        let task = completed();
        let ticket = Ticket::completed(&task);
        assert_eq!(ticket.tag(), format!("fay-task-{}", task.id()));
        assert_eq!(ticket.id, task.id());
    }

    #[test]
    fn a_completed_turn_does_not_claim_the_whole_task_is_finished() {
        let task = completed();
        assert_eq!(Ticket::completed(&task).title(), "通知目标 · 本轮已完成");
    }

    #[test]
    fn waiting_notice_is_cancelled_by_reading_resuming_or_archiving() {
        let mut task = completed();
        task.transition(Status::Running);
        task.transition(Status::Waiting);
        let ticket = Ticket::waiting(&task);
        assert!(ticket.current(&task));
        assert_eq!(ticket.title(), "通知目标 · 等待授权");
        assert!(ticket.body().contains("点击返回会话"));
        assert_eq!(ticket.tag(), Ticket::completed(&task).tag());
        task.record_activity(task.last_activity_ms() + 1000);
        assert!(
            ticket.current(&task),
            "metadata updates must not discard a pending permission notice"
        );
        task.acknowledge();
        assert!(!ticket.current(&task));
        task.transition(Status::Running);
        assert!(!ticket.current(&task));
        task.transition(Status::Waiting);
        let newest = Ticket::waiting(&task);
        assert!(newest.current(&task));
        task.archive(Closure::Archived);
        assert!(!newest.current(&task));
    }

    #[test]
    fn a_later_permission_request_cannot_reuse_a_previous_notice() {
        let mut task = completed();
        task.transition(Status::Running);
        task.transition(Status::Waiting);
        let first = Ticket::waiting(&task);
        task.transition(Status::Waiting);
        assert!(
            first.same_turn(&task),
            "duplicate waiting signals must share one notification"
        );
        task.transition(Status::Running);
        task.transition(Status::Waiting);
        assert!(!first.same_turn(&task));
        assert!(!first.current(&task));
        assert!(Ticket::waiting(&task).current(&task));
        task.complete();
        assert!(!Ticket::waiting(&task).current(&task));
    }
}
