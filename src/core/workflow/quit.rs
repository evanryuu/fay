//! 退出：确认、停止任务，以及交还后台服务后补写还没处理的 Agent 事件
use super::{Confirmation, overseer};
use crate::{
    agent::{self, Envelope, Event},
    session::task::{Status, Task},
    storage::store::Store,
};

/// 有未保存的编辑时才问；Agent 会在后台继续运行
pub fn confirm_quit() -> Confirmation {
    Confirmation {
        title: "退出 fay？",
        message: "未保存的编辑会丢失。Agent 会在后台继续运行，下次打开 Fay 可以接着看。".into(),
        confirm: "退出",
        cancel: "继续工作",
    }
}

pub fn confirm_stop() -> Confirmation {
    Confirmation {
        title: "停止所有任务并退出？",
        message:
            "正在运行的 Agent 和终端会停止，未保存的编辑会丢失。任务、会话记录和 worktree 会保留。"
                .into(),
        confirm: "停止任务并退出",
        cancel: "继续工作",
    }
}

/// 「停止所有任务」打断的这一轮标成已中断；外部会话的进程不归 Fay 管
pub fn stop(task: &mut Task) {
    if task.status().active() && !task.is_external() {
        task.transition(Status::Interrupted);
    }
}

/// 交还事件之后队列里剩下的一条：窗口显示着的会话传 `shown`；窗口里根本没有的（还没来得及显示的子任务）从数据库读出来补写
pub fn settle(store: &Store, envelope: Envelope, shown: Option<&mut Task>, known: bool) {
    if let Some(task) = shown {
        apply(store, task, envelope.event);
        let _ = store.save(task);
    } else if !known
        && let Ok(Some(mut task)) = store.task(&envelope.task_id)
        && task.accepts_events(envelope.run)
    {
        apply(store, &mut task, envelope.event);
        let _ = store.save(&task);
    }
}

fn apply(store: &Store, task: &mut Task, event: Event) {
    let quiet = overseer::quiet_completion(store, task, &event);
    agent::apply(task, event);
    if quiet {
        task.mark_handled();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::task::AgentKind;

    fn running() -> Task {
        let mut task = Task::new(
            "子任务".into(),
            "任务".into(),
            "/repo".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.start();
        task.transition(Status::Running);
        task
    }

    #[test]
    fn stopping_everything_interrupts_running_turns() {
        let mut task = running();
        stop(&mut task);
        assert_eq!(task.status(), Status::Interrupted);
    }

    #[test]
    fn a_child_the_window_never_showed_still_gets_its_last_event_saved() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let task = running();
        store.save(&task).unwrap();
        let envelope = Envelope {
            task_id: task.id().to_owned(),
            run: task.run(),
            event: Event::Completed,
        };
        settle(&store, envelope, None, false);
        assert_eq!(
            store.task(task.id()).unwrap().unwrap().status(),
            Status::Completed
        );
    }
}
