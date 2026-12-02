//! Agent 事件和外部 Claude Code 事件落到会话上的规则
use super::notice::Ticket;
use crate::{
    agent::{self, Event},
    integrations::external::ClaudeEvent,
    session::task::{Status, Task},
};

/// 窗口只接受当前这一轮终端发出的事件，旧一轮和正在归档的会话都不再改状态
pub fn accepts(task: &Task, run: u64, attached_run: Option<u64>, archiving: bool) -> bool {
    task.accepts_events(run) && attached_run == Some(run) && !archiving
}

#[derive(Debug, Default)]
pub struct AgentOutcome {
    pub error: Option<String>,
    pub notice: Option<Ticket>,
    /// 这一轮结束了，对话正文要重新进搜索索引
    pub reindex: bool,
    /// 待处理列表里的最新回复要重新读
    pub refresh_preview: bool,
}

pub fn apply_agent_event(task: &mut Task, event: Event) -> AgentOutcome {
    let reindex = matches!(
        event,
        Event::Completed | Event::Failed(_) | Event::Exited(_) | Event::Interrupted
    );
    let refresh_preview = reindex || matches!(event, Event::Waiting);
    let applied = agent::apply(task, event);
    let notice = if applied.completed {
        Some(Ticket::completed(task))
    } else if applied.waiting_started {
        Some(Ticket::waiting(task))
    } else {
        None
    };
    AgentOutcome {
        error: applied.error,
        notice,
        reindex,
        refresh_preview,
    }
}

#[derive(Debug, Default)]
pub struct ExternalOutcome {
    /// 只是重试上一次没写进数据库的状态，会话本身没变
    pub retry_only: bool,
    pub notice: Option<Ticket>,
}

/// 外部会话的一次状态变化；归档了或已经在 Fay 里接着跑的会话不受外部事件影响，返回 None
pub fn apply_external_event(
    task: &mut Task,
    event: &ClaudeEvent,
    source: &Task,
    running_in_fay: bool,
) -> Option<ExternalOutcome> {
    if task.is_archived() || running_in_fay {
        return None;
    }
    if event.sequence <= task.external_sequence() {
        // 内存里的序号前进了不代表上次的状态和队列游标已经写进 SQLite，再写一次
        return Some(ExternalOutcome {
            retry_only: true,
            notice: None,
        });
    }
    // 进程退出时带的是启动目录，不是最后的工作目录
    if event.status != Status::Interrupted {
        task.refresh_history_metadata(source);
        task.set_worktree(event.cwd.clone());
    }
    let phase_changed =
        task.sync_external(event.status, &event.preview, event.sequence, event.at_ms);
    task.set_external_transcript(event.transcript.clone(), event.transcript_len);
    if phase_changed || event.status == Status::Running {
        task.record_activity(event.at_ms);
    }
    let notice = match (phase_changed, event.status) {
        (true, Status::Completed) => Some(Ticket::completed(task)),
        (true, Status::Waiting) => Some(Ticket::waiting(task)),
        _ => None,
    };
    Some(ExternalOutcome {
        retry_only: false,
        notice,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        history,
        task::{AgentKind, Closure},
    };
    use std::path::Path;

    fn running() -> Task {
        let mut task = Task::new(
            "侧边对话".into(),
            "任务".into(),
            "/worktree".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.start();
        task.transition(Status::Running);
        task
    }

    #[test]
    fn a_finished_turn_notifies_and_refreshes_search_and_the_inbox() {
        let mut task = running();
        let outcome = apply_agent_event(&mut task, Event::Completed);
        assert_eq!(outcome.notice.unwrap().title(), "侧边对话 · 本轮已完成");
        assert!(outcome.reindex && outcome.refresh_preview);
        assert_eq!(task.status(), Status::Completed);
    }

    #[test]
    fn a_permission_wait_notifies_and_refreshes_the_inbox_without_reindexing() {
        let mut task = running();
        let outcome = apply_agent_event(&mut task, Event::Waiting);
        assert_eq!(outcome.notice.unwrap().title(), "侧边对话 · 等待授权");
        assert!(outcome.refresh_preview && !outcome.reindex);
        let again = apply_agent_event(&mut task, Event::Running);
        assert!(again.notice.is_none() && !again.refresh_preview);
    }

    #[test]
    fn a_waiting_notice_says_what_claude_wants_and_the_request_clears_when_work_resumes() {
        let mut task = running();
        apply_agent_event(&mut task, Event::Request("运行命令：git push".into()));
        assert_eq!(task.request(), None);
        let outcome = apply_agent_event(&mut task, Event::Waiting);
        assert_eq!(
            outcome.notice.unwrap().body(),
            "Claude Code 想运行命令：git push。点击返回会话确认。"
        );
        assert_eq!(task.request(), Some("运行命令：git push"));
        apply_agent_event(&mut task, Event::Request("读取文件：b.md".into()));
        assert_eq!(task.request(), Some("运行命令：git push"));
        apply_agent_event(&mut task, Event::Running);
        assert_eq!(task.request(), None);
    }

    #[test]
    fn an_auto_approved_request_never_marks_the_conversation_as_waiting() {
        let mut task = running();
        let outcome = apply_agent_event(&mut task, Event::Request("运行命令：npm test".into()));
        assert!(outcome.notice.is_none());
        assert_eq!(task.status(), Status::Running);
        apply_agent_event(&mut task, Event::Running);
        apply_agent_event(&mut task, Event::Waiting);
        assert_eq!(task.request(), None);
    }

    #[test]
    fn events_from_an_earlier_run_or_an_archiving_conversation_are_ignored() {
        let task = running();
        assert!(accepts(&task, task.run(), Some(task.run()), false));
        assert!(!accepts(&task, task.run(), Some(task.run() + 1), false));
        assert!(!accepts(&task, task.run(), None, false));
        assert!(!accepts(&task, task.run(), Some(task.run()), true));
    }

    fn external(status: Status, sequence: i64, cwd: &str) -> (ClaudeEvent, Task) {
        let event = ClaudeEvent {
            at_ms: 1_000 * sequence,
            sequence,
            session: "session-1".into(),
            home: "/home/.claude".into(),
            cwd: cwd.into(),
            transcript: "/missing.jsonl".into(),
            status,
            preview: format!("回复 {sequence}"),
            transcript_len: 0,
        };
        let source =
            history::claude_event_task(&event.home, &event.session, &event.transcript, &event.cwd);
        (event, source)
    }

    #[test]
    fn external_sessions_follow_their_events_until_archived_or_continued_in_fay() {
        let (event, source) = external(Status::Waiting, 1, "/repo");
        let mut task = source.clone();
        let outcome = apply_external_event(&mut task, &event, &source, false).unwrap();
        assert!(!outcome.retry_only);
        assert_eq!(
            outcome.notice.unwrap().title(),
            format!("{} · 等待授权", task.title())
        );
        assert_eq!(task.status(), Status::Waiting);

        let (later, source) = external(Status::Completed, 2, "/repo");
        assert!(apply_external_event(&mut task, &later, &source, true).is_none());
        assert_eq!(
            task.status(),
            Status::Waiting,
            "a session running in Fay ignores outside events"
        );
        task.archive(Closure::Archived);
        assert!(apply_external_event(&mut task, &later, &source, false).is_none());
    }

    #[test]
    fn a_session_started_in_fay_and_continued_in_a_terminal_remembers_the_hook_transcript() {
        let (event, source) = external(Status::Running, 1, "/repo");
        let mut task = running();
        assert!(task.transcript().is_none());
        apply_external_event(&mut task, &event, &source, false).unwrap();
        assert_eq!(
            task.external_transcript(),
            Some((Path::new("/missing.jsonl"), 0))
        );
    }

    #[test]
    fn a_repeated_event_only_retries_the_write_and_an_exit_keeps_the_working_directory() {
        let (event, source) = external(Status::Running, 3, "/repo/sub");
        let mut task = source.clone();
        apply_external_event(&mut task, &event, &source, false).unwrap();
        let retry = apply_external_event(&mut task, &event, &source, false).unwrap();
        assert!(retry.retry_only && retry.notice.is_none());
        let (exit, source) = external(Status::Interrupted, 4, "/startup");
        apply_external_event(&mut task, &exit, &source, false).unwrap();
        assert_eq!(task.worktree(), Path::new("/repo/sub"));
    }
}
