use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentKind {
    #[default]
    Claude,
    Codex,
    Pi,
}

impl AgentKind {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Pi];
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Pi => "pi",
        }
    }
    pub fn executable(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Pi => "pi",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Ready,
    Running,
    Waiting,
    Completed,
    Failed,
    Interrupted,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "准备就绪",
            Self::Running => "运行中",
            Self::Waiting => "等待回答",
            Self::Completed => "已完成",
            Self::Failed => "失败",
            Self::Interrupted => "已中断",
        }
    }
    pub fn active(self) -> bool {
        matches!(self, Self::Running | Self::Waiting)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) prompt: String,
    pub(crate) repository: PathBuf,
    pub(crate) worktree: PathBuf,
    pub(crate) branch: String,
    pub(crate) agent: AgentKind,
    pub(crate) executable: PathBuf,
    pub(crate) session: Option<String>,
    pub(crate) status: Status,
    pub(crate) attention: bool,
    pub(crate) run: u64,
}

impl Task {
    pub fn new(
        title: String,
        prompt: String,
        repository: PathBuf,
        agent: AgentKind,
        executable: PathBuf,
    ) -> Self {
        let id = uuid::Uuid::new_v4().to_string();
        Self {
            branch: format!("agent/{}", &id[..12]),
            id,
            title,
            prompt,
            repository,
            worktree: PathBuf::new(),
            agent,
            executable,
            session: None,
            status: Status::Ready,
            attention: false,
            run: 0,
        }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn worktree(&self) -> &std::path::Path {
        &self.worktree
    }
    pub fn branch(&self) -> &str {
        &self.branch
    }
    pub fn agent(&self) -> AgentKind {
        self.agent
    }
    pub fn executable(&self) -> &std::path::Path {
        &self.executable
    }
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn needs_attention(&self) -> bool {
        self.attention
    }
    pub fn prompt(&self) -> &str {
        &self.prompt
    }
    pub fn run(&self) -> u64 {
        self.run
    }
    pub fn set_worktree(&mut self, path: PathBuf) {
        self.worktree = path;
    }
    pub fn set_session(&mut self, session: String) {
        self.session = Some(session);
    }
    pub fn start(&mut self) {
        self.run += 1;
        self.status = Status::Running;
        self.attention = false;
    }
    pub fn transition(&mut self, status: Status) {
        self.status = status;
        self.attention = matches!(
            status,
            Status::Waiting | Status::Completed | Status::Failed | Status::Interrupted
        );
    }
    pub fn acknowledge(&mut self) {
        if self.status != Status::Waiting {
            self.attention = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opening_a_question_does_not_resolve_it() {
        let mut task = Task::new(
            "a".into(),
            "b".into(),
            ".".into(),
            AgentKind::Codex,
            "codex".into(),
        );
        task.start();
        task.transition(Status::Waiting);
        task.acknowledge();
        assert!(task.needs_attention());
        task.transition(Status::Completed);
        task.acknowledge();
        assert!(!task.needs_attention());
    }
}
