use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

/// Branch `fay/<ASCII words of the title>-<first 4 id digits>`, which also names the worktree directory.
fn branch_name(title: &str, id: &str) -> String {
    let mut slug = String::new();
    for word in title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        if !slug.is_empty() && slug.len() + 1 + word.len() > 32 {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.extend(word.chars().take(32).map(|c| c.to_ascii_lowercase()));
    }
    if slug.is_empty() {
        slug.push_str("task");
    }
    format!("fay/{slug}-{}", &id[..4])
}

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
            Self::Completed => "本轮已完成",
            Self::Failed => "失败",
            Self::Interrupted => "已中断",
        }
    }
    pub fn active(self) -> bool {
        matches!(self, Self::Running | Self::Waiting)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Closure {
    Archived,
    Completed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ExternalState {
    preview: String,
    sequence: i64,
    /// hook 报来的记录文件；Fay 里新建、后来在终端里接着聊的会话没有 Task::transcript
    #[serde(default)]
    transcript: Option<std::path::PathBuf>,
    /// 打断标记要写在这个字节数之后才算这一轮被打断
    #[serde(default)]
    transcript_len: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) prompt: String,
    #[serde(default)]
    pub(crate) repository: Option<PathBuf>,
    pub(crate) worktree: PathBuf,
    #[serde(default)]
    pub(crate) checkout: Option<PathBuf>,
    #[serde(default)]
    pub(crate) last_activity_ms: i64,
    #[serde(default)]
    pub(crate) activity_inferred: bool,
    pub(crate) branch: String,
    pub(crate) agent: AgentKind,
    pub(crate) executable: PathBuf,
    pub(crate) session: Option<String>,
    pub(crate) status: Status,
    pub(crate) attention: bool,
    #[serde(default)]
    attention_since_ms: Option<i64>,
    #[serde(default)]
    pub(crate) read: bool,
    pub(crate) run: u64,
    // Identifies each completed turn or permission wait, independent of transcript metadata.
    #[serde(default)]
    completion_epoch: u64,
    #[serde(default)]
    pub(crate) imported: bool,
    #[serde(default)]
    existing_directory: bool,
    #[serde(default)]
    pub(crate) transcript: Option<PathBuf>,
    #[serde(default)]
    pub(crate) agent_home: Option<PathBuf>,
    #[serde(default)]
    pub(crate) closure: Option<Closure>,
    #[serde(default)]
    external: Option<ExternalState>,
    /// 占位名称会跟随原生会话的标题，用户在 Fay 里起的名字不会被覆盖
    #[serde(default)]
    placeholder_title: bool,
    /// 用户在 Fay 里改过名，原生会话的标题以后都不再覆盖它
    #[serde(default)]
    renamed: bool,
    /// 等授权时 Claude 想做的事；离开等待状态就清掉
    #[serde(default)]
    request: Option<String>,
    /// 最近一次在 CLI 里用 /rename 起的名字；只在它变化时才覆盖标题，否则会盖掉之后在 Fay 里改的名
    #[serde(default)]
    pub(crate) native_title: Option<String>,
    /// 派发这个会话的父会话；只有通过 fay_spawn 或 fay spawn 建出来的会话才有
    #[serde(default)]
    parent: Option<String>,
    /// 关了标签又空闲太久，Fay 停掉了后台的 CLI；再打开这个会话时自动接着聊，CLI 重新启动后清掉
    #[serde(default)]
    idle_stopped: bool,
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
            branch: branch_name(&title, &id),
            id,
            title,
            prompt,
            repository: Some(repository),
            worktree: PathBuf::new(),
            checkout: None,
            last_activity_ms: now_ms(),
            activity_inferred: false,
            agent,
            executable,
            session: None,
            status: Status::Ready,
            attention: false,
            attention_since_ms: None,
            read: false,
            run: 0,
            completion_epoch: 0,
            imported: false,
            existing_directory: false,
            transcript: None,
            agent_home: None,
            closure: None,
            external: None,
            placeholder_title: false,
            renamed: false,
            request: None,
            native_title: None,
            parent: None,
            idle_stopped: false,
        }
    }
    pub fn in_directory(
        title: String,
        directory: PathBuf,
        branch: String,
        agent: AgentKind,
        executable: PathBuf,
    ) -> Self {
        let mut task = Self::new(title, String::new(), directory.clone(), agent, executable);
        task.worktree = directory;
        task.branch = branch;
        task.existing_directory = true;
        task
    }
    pub fn parent(&self) -> Option<&str> {
        self.parent.as_deref()
    }
    pub fn idle_stopped(&self) -> bool {
        self.idle_stopped
    }
    pub fn mark_idle_stopped(&mut self) {
        self.idle_stopped = true;
    }
    pub fn set_parent(&mut self, parent: String) {
        self.parent = Some(parent);
    }
    pub fn use_history_title(&mut self) {
        self.placeholder_title = true;
    }
    pub fn set_request(&mut self, text: String) {
        self.request = Some(text);
    }
    /// 只在等授权时有值
    pub fn request(&self) -> Option<&str> {
        (self.status == Status::Waiting)
            .then_some(self.request.as_deref())
            .flatten()
    }
    /// 从表单开始的会话带着任务：第一次启动 CLI 时交给它，名称用表单里的
    pub fn set_prompt(&mut self, prompt: String, title: String) {
        self.prompt = prompt;
        self.title = title;
        self.placeholder_title = false;
    }
    /// 空白名称不改，返回值表示标题是否真的变了
    pub fn rename(&mut self, title: &str) -> bool {
        let title = title.trim();
        if title.is_empty() || title == self.title {
            return false;
        }
        self.title = title.to_owned();
        self.placeholder_title = false;
        self.renamed = true;
        true
    }
    fn adopt_native_rename(&mut self, source: &Self) {
        let Some(name) = source
            .native_title
            .as_ref()
            .filter(|_| self.session == source.session)
        else {
            return;
        };
        if self.native_title.as_ref() == Some(name) {
            return;
        }
        self.native_title = Some(name.clone());
        self.rename(name);
    }
    pub fn uses_existing_directory(&self) -> bool {
        self.existing_directory
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn repository(&self) -> Option<&std::path::Path> {
        self.repository.as_deref()
    }
    /// The Git checkout containing the CLI cwd; the cwd itself remains unchanged.
    pub fn checkout(&self) -> &std::path::Path {
        self.checkout.as_deref().unwrap_or(&self.worktree)
    }
    pub fn last_activity_ms(&self) -> i64 {
        self.last_activity_ms
    }
    pub fn record_activity(&mut self, at_ms: i64) {
        self.restore_attention_time();
        self.last_activity_ms = self.last_activity_ms.max(at_ms);
        if at_ms > 0 {
            self.activity_inferred = false;
        }
    }
    pub fn sync_history_activity(&mut self, source: &Self) {
        self.restore_attention_time();
        self.adopt_native_rename(source);
        // 原生会话还没有对话时，标题只是「Claude · 会话 ID」这种兜底名，不比占位名更有用
        if self.placeholder_title
            && self.session == source.session
            && !source.prompt.trim().is_empty()
        {
            self.title = source.title.clone();
        }
        if self.activity_inferred && source.last_activity_ms > 0 {
            self.last_activity_ms = source.last_activity_ms;
            self.activity_inferred = source.activity_inferred;
        } else {
            self.record_activity(source.last_activity_ms);
        }
    }
    pub fn record_activity_now(&mut self) {
        self.record_activity(now_ms());
    }
    pub fn imported(&self) -> bool {
        self.imported
    }
    pub fn is_external(&self) -> bool {
        self.external.is_some()
    }
    pub fn external_preview(&self) -> Option<&str> {
        self.external
            .as_ref()
            .map(|state| state.preview.as_str())
            .filter(|s| !s.is_empty())
    }
    pub fn external_sequence(&self) -> i64 {
        self.external
            .as_ref()
            .map(|state| state.sequence)
            .unwrap_or(0)
    }
    /// Duplicate status signals preserve read state; only a new phase requests attention.
    pub fn sync_external(
        &mut self,
        status: Status,
        preview: &str,
        sequence: i64,
        at_ms: i64,
    ) -> bool {
        if self.is_archived() || sequence <= self.external_sequence() {
            return false;
        }
        if status == Status::Interrupted && !self.status.active() {
            if let Some(state) = self.external.as_mut() {
                state.sequence = sequence;
            }
            return false;
        }
        let changed = self.status != status || !self.is_external();
        self.external = Some(ExternalState {
            preview: preview.to_owned(),
            sequence,
            transcript: None,
            transcript_len: 0,
        });
        if changed {
            self.transition_at(status, at_ms);
        }
        changed
    }
    /// 外部会话的记录文件和打断标记要在其后的字节数；旧版本存下的会话没有记文件，用导入时的记录
    pub fn external_transcript(&self) -> Option<(&std::path::Path, u64)> {
        let state = self.external.as_ref()?;
        let path = state.transcript.as_deref().or(self.transcript.as_deref())?;
        Some((path, state.transcript_len))
    }
    pub fn set_external_transcript(&mut self, path: std::path::PathBuf, len: u64) {
        if let Some(state) = self.external.as_mut() {
            state.transcript = Some(path);
            state.transcript_len = len;
        }
    }
    pub fn transcript(&self) -> Option<&std::path::Path> {
        self.transcript.as_deref()
    }
    pub fn agent_home(&self) -> Option<&std::path::Path> {
        self.agent_home.as_deref()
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
    pub fn closure(&self) -> Option<Closure> {
        self.closure
    }
    pub fn is_archived(&self) -> bool {
        self.closure.is_some()
    }
    pub fn is_finished(&self) -> bool {
        self.closure == Some(Closure::Completed)
    }
    pub fn needs_attention(&self) -> bool {
        !self.is_archived() && self.attention
    }
    pub fn attention_since_ms(&self) -> Option<i64> {
        self.needs_attention()
            .then(|| {
                self.attention_since_ms
                    .filter(|time| *time > 0)
                    .or_else(|| (self.last_activity_ms > 0).then_some(self.last_activity_ms))
            })
            .flatten()
    }
    pub(crate) fn restore_attention_time(&mut self) {
        self.attention_since_ms = self.attention_since_ms();
    }
    pub fn is_unread(&self) -> bool {
        self.needs_attention() && !self.read
    }
    pub fn prompt(&self) -> &str {
        &self.prompt
    }
    pub fn run(&self) -> u64 {
        self.run
    }
    pub fn accepts_events(&self, run: u64) -> bool {
        self.run == run && !self.is_archived()
    }
    pub fn archive(&mut self, closure: Closure) {
        self.closure = Some(closure);
        self.attention = false;
        self.attention_since_ms = None;
        self.read = true;
        if self.status.active() {
            self.status = Status::Interrupted;
        }
    }
    pub fn unarchive(&mut self) {
        self.closure = None;
    }
    pub fn set_worktree(&mut self, path: PathBuf) {
        self.worktree = path;
    }
    pub fn set_repository(&mut self, repository: Option<PathBuf>) {
        self.repository = repository;
    }
    pub fn set_session(&mut self, session: String) {
        self.session = Some(session);
    }
    pub fn refresh_history_metadata(&mut self, source: &Self) {
        self.adopt_native_rename(source);
        if self.imported && source.imported && self.session == source.session {
            if !self.renamed {
                self.title = source.title.clone();
            }
            self.prompt = source.prompt.clone();
            self.transcript = source.transcript.clone();
            self.repository = source.repository.clone();
            self.checkout = source.checkout.clone();
            self.worktree = source.worktree.clone();
            self.branch = source.branch.clone();
            self.agent_home = source.agent_home.clone();
        }
    }
    pub fn start(&mut self) {
        if self.is_archived() {
            return;
        }
        // Starting a CLI can only restore its input prompt. Claude and pi report
        // real work through hooks; Codex has no corresponding submit hook.
        let submits_prompt = self.agent == AgentKind::Codex
            && self.run == 0
            && !self.imported
            && self.session.is_none()
            && !self.prompt.is_empty();
        self.run += 1;
        self.idle_stopped = false;
        self.record_activity(now_ms());
        self.external = None;
        if submits_prompt {
            self.status = Status::Running;
        } else if self.status == Status::Running {
            self.status = Status::Ready;
        }
        if !self.needs_attention() {
            self.read = false;
        }
    }
    /// 换后台服务时重新拉起 CLI：不算一次新的活动，会话列表的顺序保持不变
    pub fn restart(&mut self) {
        let at = self.last_activity_ms;
        self.start();
        self.last_activity_ms = at;
    }
    /// Enter can select a CLI menu. Prefer submit hooks when the CLI provides them.
    pub fn record_input(&mut self) {
        if !self.is_archived() {
            self.record_activity_now();
            if self.agent == AgentKind::Codex {
                self.status = Status::Running;
            }
        }
    }
    pub fn transition(&mut self, status: Status) {
        self.transition_at(status, now_ms());
    }
    fn transition_at(&mut self, status: Status, at_ms: i64) {
        if self.is_archived() {
            return;
        }
        if self.status == status && status != Status::Running {
            return;
        }
        self.restore_attention_time();
        if status != Status::Waiting {
            self.request = None;
        }
        if matches!(status, Status::Completed | Status::Waiting) && self.status != status {
            self.completion_epoch = self.completion_epoch.saturating_add(1);
        }
        self.status = status;
        self.attention = matches!(
            status,
            Status::Waiting | Status::Completed | Status::Failed | Status::Interrupted
        );
        if self.attention {
            self.attention_since_ms
                .get_or_insert_with(|| if at_ms > 0 { at_ms } else { now_ms() });
            self.read = false;
        } else {
            self.attention_since_ms = None;
        }
    }
    /// Returns true once per completed turn, including when the previous notice was read.
    pub fn complete(&mut self) -> bool {
        if self.is_archived() || self.status == Status::Completed {
            return false;
        }
        self.transition(Status::Completed);
        true
    }
    pub fn completion_epoch(&self) -> u64 {
        self.completion_epoch
    }
    pub fn acknowledge(&mut self) {
        self.restore_attention_time();
        self.read = true;
    }
    pub fn mark_handled(&mut self) {
        self.attention = false;
        self.attention_since_ms = None;
        self.read = true;
    }
    pub fn mark_pending(&mut self) {
        if !self.is_archived() && !self.needs_attention() {
            self.attention = true;
            self.attention_since_ms = Some(now_ms());
            self.read = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_names_read_like_the_task_title_and_stay_short() {
        let id = "0cd4bd30-4d72-4402-bb12-449067a8c459";
        assert_eq!(
            branch_name("Fix login page tests", id),
            "fay/fix-login-page-tests-0cd4"
        );
        assert_eq!(
            branch_name("项目中的终端太卡了，没有原生 Claude Code 流畅", id),
            "fay/claude-code-0cd4"
        );
        assert_eq!(branch_name("为登录页添加测试", id), "fay/task-0cd4");
        let long = branch_name(&"word ".repeat(20), id);
        assert!(long.len() <= "fay/".len() + 32 + "-0cd4".len());
        assert_eq!(
            branch_name(&"a".repeat(80), id),
            format!("fay/{}-0cd4", "a".repeat(32))
        );
    }

    #[test]
    fn directory_conversations_keep_their_mode_and_independent_identity() {
        let directory = PathBuf::from("/project/client");
        let task = Task::in_directory(
            "新会话".into(),
            directory.clone(),
            "main".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        assert!(task.uses_existing_directory());
        assert_eq!(task.worktree(), directory);
        assert_eq!(task.branch(), "main");
        assert!(task.prompt().is_empty());
        assert!(!task.imported());
        let mut json = serde_json::to_value(&task).unwrap();
        let restored: Task = serde_json::from_value(json.clone()).unwrap();
        assert!(restored.uses_existing_directory());
        assert_eq!(restored.id(), task.id());
        json.as_object_mut().unwrap().remove("existing_directory");
        assert!(
            !serde_json::from_value::<Task>(json)
                .unwrap()
                .uses_existing_directory()
        );
        let another = Task::in_directory(
            "新会话".into(),
            directory,
            "main".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        assert_ne!(task.id(), another.id());
    }

    #[test]
    fn viewing_and_resuming_do_not_resolve_a_pending_conversation() {
        for status in [
            Status::Completed,
            Status::Interrupted,
            Status::Failed,
            Status::Waiting,
        ] {
            let mut task = task();
            task.transition_at(status, 1000);
            task.acknowledge();
            assert!(!task.is_unread());
            assert!(
                task.needs_attention(),
                "viewing {status:?} must keep it pending"
            );
            assert_eq!(task.attention_since_ms(), Some(1000));
            task.start();
            assert!(
                task.needs_attention(),
                "resuming {status:?} must keep it pending"
            );
            assert!(!task.is_unread());
            assert_eq!(task.attention_since_ms(), Some(1000));
            let restored: Task =
                serde_json::from_slice(&serde_json::to_vec(&task).unwrap()).unwrap();
            assert!(restored.needs_attention());
            assert!(!restored.is_unread());
            assert_eq!(restored.attention_since_ms(), Some(1000));
        }
    }

    #[test]
    fn attention_clock_survives_reading_duplicates_and_history_refresh() {
        let mut task = task();
        task.transition_at(Status::Waiting, 1000);
        task.acknowledge();
        assert_eq!(task.attention_since_ms(), Some(1000));
        task.transition_at(Status::Waiting, 2000);
        task.record_activity(3000);
        let mut history = task.clone();
        history.last_activity_ms = task.last_activity_ms() + 1000;
        task.sync_history_activity(&history);
        assert_eq!(task.attention_since_ms(), Some(1000));
        task.transition_at(Status::Completed, 4000);
        assert_eq!(task.attention_since_ms(), Some(1000));
        task.acknowledge();
        assert_eq!(task.attention_since_ms(), Some(1000));
        task.mark_handled();
        assert_eq!(task.attention_since_ms(), None);
        task.transition_at(Status::Running, 5000);
        task.transition_at(Status::Waiting, 6000);
        assert_eq!(task.attention_since_ms(), Some(6000));
        task.start();
        assert_eq!(task.attention_since_ms(), Some(6000));
        task.transition_at(Status::Running, 7000);
        assert_eq!(task.attention_since_ms(), None);
    }

    #[test]
    fn archived_and_resolved_tasks_clear_the_attention_clock() {
        for status in [Status::Completed, Status::Failed, Status::Interrupted] {
            let mut task = task();
            task.transition_at(status, 1000);
            task.acknowledge();
            assert_eq!(task.attention_since_ms(), Some(1000));
            task.mark_handled();
            assert_eq!(task.attention_since_ms(), None);
            task.transition_at(Status::Waiting, 2000);
            task.archive(Closure::Archived);
            task.unarchive();
            assert_eq!(task.attention_since_ms(), None);
        }
    }

    #[test]
    fn legacy_attention_time_is_frozen_before_history_changes_it() {
        let mut task = task();
        task.transition_at(Status::Completed, 1000);
        task.last_activity_ms = 2000;
        let mut value = serde_json::to_value(task).unwrap();
        value.as_object_mut().unwrap().remove("attention_since_ms");
        let mut legacy: Task = serde_json::from_value(value).unwrap();
        assert_eq!(legacy.attention_since_ms(), Some(2000));
        legacy.record_activity(9000);
        assert_eq!(legacy.attention_since_ms(), Some(2000));
        let restored: Task =
            serde_json::from_str(&serde_json::to_string(&legacy).unwrap()).unwrap();
        assert_eq!(restored.attention_since_ms(), Some(2000));
    }

    #[test]
    fn external_attention_uses_event_time_instead_of_queue_processing_time() {
        let mut task = task();
        task.sync_external(Status::Waiting, "等待授权", 1, 1000);
        task.acknowledge();
        task.sync_external(Status::Waiting, "仍在等待授权", 2, 2000);
        assert_eq!(task.attention_since_ms(), Some(1000));
        assert!(!task.is_unread());
        task.sync_external(Status::Running, "", 3, 3000);
        assert_eq!(task.attention_since_ms(), None);
        task.sync_external(Status::Completed, "完成", 4, 4000);
        assert_eq!(task.attention_since_ms(), Some(4000));
    }

    fn task() -> Task {
        Task::new(
            "task".into(),
            "prompt".into(),
            ".".into(),
            AgentKind::Claude,
            "claude".into(),
        )
    }

    #[test]
    fn blank_conversation_takes_the_native_title_but_named_ones_keep_theirs() {
        let mut blank = Task::in_directory(
            "新会话".into(),
            ".".into(),
            "main".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        blank.use_history_title();
        blank.set_session(blank.id().to_owned());
        let mut history = blank.clone();
        history.title = "Claude · 12345678".into();
        blank.sync_history_activity(&history);
        assert_eq!(blank.title(), "新会话", "没有对话时不换成兜底名");

        history.prompt = "看下 DUO 适配的 bug".into();
        history.title = "看下 DUO 适配的 bug".into();
        blank.sync_history_activity(&history);
        assert_eq!(blank.title(), "看下 DUO 适配的 bug");
        history.title = "Review DUO adaptation bugs".into();
        blank.sync_history_activity(&history);
        assert_eq!(blank.title(), "Review DUO adaptation bugs");

        let mut named = task();
        named.set_session("named".into());
        let mut history = named.clone();
        history.title = "原生标题".into();
        named.sync_history_activity(&history);
        assert_eq!(named.title(), "task");
    }

    #[test]
    fn a_renamed_conversation_keeps_its_name_through_native_syncs() {
        let mut blank = Task::in_directory(
            "新会话".into(),
            ".".into(),
            "main".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        blank.use_history_title();
        blank.set_session(blank.id().to_owned());
        assert!(blank.rename("  登录页测试  "));
        let mut history = blank.clone();
        history.prompt = "原生对话".into();
        history.title = "原生标题".into();
        blank.sync_history_activity(&history);
        assert_eq!(blank.title(), "登录页测试");

        let mut imported = task();
        imported.imported = true;
        imported.set_session("native".into());
        let mut history = imported.clone();
        history.title = "原生标题".into();
        assert!(imported.rename("我的名字"));
        imported.refresh_history_metadata(&history);
        assert_eq!(imported.title(), "我的名字");

        assert!(!imported.rename("   "), "空白名称不改");
        assert!(!imported.rename("我的名字"), "名字没变时不算改名");
        assert_eq!(imported.title(), "我的名字");
    }

    #[test]
    fn a_cli_rename_names_the_conversation_until_fay_renames_it_again() {
        let mut named = task();
        named.set_session("native".into());
        let mut history = named.clone();
        history.prompt = "原生对话".into();
        history.title = "合并前端 MR".into();
        history.native_title = Some("合并前端 MR".into());
        named.sync_history_activity(&history);
        assert_eq!(
            named.title(),
            "合并前端 MR",
            "Fay 起名的会话也要跟随 /rename"
        );

        assert!(named.rename("我在 Fay 改的名"));
        named.sync_history_activity(&history);
        named.refresh_history_metadata(&history);
        assert_eq!(
            named.title(),
            "我在 Fay 改的名",
            "同一个 /rename 名字不能反复覆盖"
        );

        history.native_title = Some("又用 /rename 改了".into());
        named.sync_history_activity(&history);
        assert_eq!(named.title(), "又用 /rename 改了");

        let mut other = task();
        other.set_session("other".into());
        other.sync_history_activity(&history);
        assert_eq!(other.title(), "task", "别的会话的名字不能拿来用");
    }

    #[test]
    fn reopening_a_completed_cli_keeps_its_turn_state() {
        for agent in [AgentKind::Claude, AgentKind::Pi, AgentKind::Codex] {
            let mut task = task();
            task.agent = agent;
            task.set_session("existing-session".into());
            task.transition_at(Status::Completed, 1000);
            task.acknowledge();
            let epoch = task.completion_epoch();
            task.start();
            assert_eq!(task.status(), Status::Completed, "{agent:?}");
            assert!(task.needs_attention());
            assert!(!task.is_unread());
            assert_eq!(task.attention_since_ms(), Some(1000));
            assert_eq!(task.completion_epoch(), epoch);
            assert!(!task.complete(), "reopening is not a new completed turn");
        }
    }

    #[test]
    fn hook_driven_agents_only_run_after_a_real_submit_event() {
        for agent in [AgentKind::Claude, AgentKind::Pi] {
            let mut task = task();
            task.agent = agent;
            task.start();
            assert_eq!(task.status(), Status::Ready, "{agent:?}");
            task.record_input();
            assert_eq!(task.status(), Status::Ready, "menu Enter is not a turn");
            task.transition(Status::Running);
            assert_eq!(task.status(), Status::Running);
            assert!(task.complete());
            task.acknowledge();
            task.record_input();
            assert_eq!(
                task.status(),
                Status::Completed,
                "empty Enter is not a turn"
            );
            assert!(task.needs_attention());
            assert!(!task.is_unread());
            task.transition(Status::Running);
            assert!(task.complete());
            assert!(task.is_unread());
        }
    }

    #[test]
    fn codex_submission_still_marks_the_turn_running() {
        let mut task = task();
        task.agent = AgentKind::Codex;
        task.start();
        assert_eq!(task.status(), Status::Running);
        task.complete();
        task.record_input();
        assert_eq!(task.status(), Status::Running);

        let mut blank = Task::in_directory(
            "新会话".into(),
            ".".into(),
            "main".into(),
            AgentKind::Codex,
            "codex".into(),
        );
        blank.start();
        assert_eq!(blank.status(), Status::Ready);
    }

    #[test]
    fn completion_identity_changes_per_turn_in_the_same_cli_run() {
        let mut task = task();
        task.start();
        let run = task.run();
        assert!(task.complete());
        let first = task.completion_epoch();
        assert!(!task.complete());
        task.transition(Status::Completed);
        task.record_activity_now();
        assert_eq!(task.completion_epoch(), first);
        task.transition(Status::Running);
        assert!(task.complete());
        assert_eq!(task.run(), run);
        assert_eq!(task.completion_epoch(), first + 1);
    }

    #[test]
    fn completion_identity_defaults_for_old_tasks_and_survives_reload() {
        let mut original = task();
        original.complete();
        let json = serde_json::to_value(&original).unwrap();
        let restored: Task = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(restored.completion_epoch(), original.completion_epoch());
        let mut legacy = json;
        legacy.as_object_mut().unwrap().remove("completion_epoch");
        let restored: Task = serde_json::from_value(legacy).unwrap();
        assert_eq!(restored.completion_epoch(), 0);
        assert!(restored.is_unread());
    }

    #[test]
    fn native_history_replaces_an_inferred_legacy_save_time() {
        let mut legacy = task();
        legacy.last_activity_ms = 9000;
        legacy.activity_inferred = true;
        let mut native = legacy.clone();
        native.last_activity_ms = 1000;
        native.activity_inferred = false;
        legacy.sync_history_activity(&native);
        assert_eq!(legacy.last_activity_ms(), 1000);
        legacy.record_activity(3000);
        legacy.sync_history_activity(&native);
        assert_eq!(legacy.last_activity_ms(), 3000);
    }

    #[test]
    fn old_json_without_closure_stays_active() {
        let mut original = task();
        original.start();
        original.transition(Status::Running);
        let mut json = serde_json::to_value(&original).unwrap();
        json.as_object_mut().unwrap().remove("closure");
        let restored: Task = serde_json::from_value(json).unwrap();
        assert_eq!(restored.closure(), None);
        assert!(!restored.is_archived());
        assert!(!restored.is_finished());
        assert_eq!(restored.status(), Status::Running);
        assert!(restored.accepts_events(original.run()));
    }

    #[test]
    fn old_json_without_read_marks_pending_attention_unread() {
        for status in [
            Status::Waiting,
            Status::Completed,
            Status::Failed,
            Status::Interrupted,
        ] {
            let mut original = task();
            original.transition(status);
            let mut json = serde_json::to_value(original).unwrap();
            json.as_object_mut().unwrap().remove("read");
            let restored: Task = serde_json::from_value(json).unwrap();
            assert!(restored.needs_attention(), "{status:?}");
            assert!(restored.is_unread(), "{status:?}");
        }
    }

    #[test]
    fn reading_a_waiting_question_clears_unread_without_resolving_attention() {
        let mut task = task();
        task.start();
        task.transition(Status::Waiting);
        assert!(task.is_unread());
        task.acknowledge();
        assert!(!task.is_unread());
        assert!(task.needs_attention());
        assert_eq!(task.status(), Status::Waiting);
    }

    #[test]
    fn new_attention_events_become_unread_after_previous_events_were_read() {
        let mut task = task();
        for status in [
            Status::Waiting,
            Status::Completed,
            Status::Failed,
            Status::Interrupted,
        ] {
            task.transition(status);
            assert!(task.is_unread(), "{status:?}");
            task.acknowledge();
            assert!(!task.is_unread(), "{status:?}");
        }
        task.start();
        assert!(!task.is_unread());
        assert!(task.complete());
        assert!(task.is_unread());
        task.acknowledge();
        assert!(!task.is_unread());
        assert!(!task.complete());
        assert!(!task.is_unread());
    }

    #[test]
    fn archiving_and_unarchiving_do_not_restore_unread_attention() {
        for closure in [Closure::Archived, Closure::Completed] {
            let mut task = task();
            task.transition(Status::Waiting);
            assert!(task.is_unread());
            task.archive(closure);
            assert!(!task.is_unread());
            task.unarchive();
            assert!(!task.is_unread());
            assert!(!task.needs_attention());
        }
    }

    #[test]
    fn manual_archive_and_finish_are_distinct_from_agent_completion() {
        let mut completed_turn = task();
        completed_turn.start();
        assert!(completed_turn.complete());
        assert_eq!(completed_turn.status(), Status::Completed);
        assert_eq!(completed_turn.closure(), None);
        assert!(!completed_turn.is_archived());
        assert!(!completed_turn.is_finished());
        assert!(completed_turn.needs_attention());

        let mut archived = completed_turn.clone();
        archived.archive(Closure::Archived);
        assert_eq!(archived.closure(), Some(Closure::Archived));
        assert!(archived.is_archived());
        assert!(!archived.is_finished());
        assert!(!archived.needs_attention());

        completed_turn.archive(Closure::Completed);
        assert_eq!(completed_turn.closure(), Some(Closure::Completed));
        assert!(completed_turn.is_archived());
        assert!(completed_turn.is_finished());
        assert!(!completed_turn.needs_attention());
    }

    #[test]
    fn archived_tasks_reject_pending_events_and_state_changes() {
        for closure in [Closure::Archived, Closure::Completed] {
            for status in [Status::Running, Status::Waiting] {
                let mut task = task();
                task.start();
                task.transition(status);
                let run = task.run();
                assert!(task.accepts_events(run));
                assert!(!task.accepts_events(run - 1));
                task.archive(closure);
                assert_eq!(task.status(), Status::Interrupted);
                assert!(!task.needs_attention());
                assert!(!task.accepts_events(run));
                task.start();
                task.transition(Status::Waiting);
                assert!(!task.complete());
                assert_eq!(task.status(), Status::Interrupted);
                assert_eq!(task.run(), run);
                assert_eq!(task.closure(), Some(closure));
                assert!(!task.needs_attention());
            }
        }
    }

    #[test]
    fn unarchiving_does_not_start_a_run_or_restore_pending_attention() {
        for closure in [Closure::Archived, Closure::Completed] {
            let mut task = task();
            task.start();
            task.transition(Status::Waiting);
            let run = task.run();
            task.archive(closure);
            task.unarchive();
            assert_eq!(task.closure(), None);
            assert!(!task.is_archived());
            assert!(!task.is_finished());
            assert_eq!(task.status(), Status::Interrupted);
            assert_eq!(task.run(), run);
            assert!(!task.needs_attention());
            task.start();
            assert_eq!(task.run(), run + 1);
            assert!(!task.accepts_events(run));
            assert!(task.accepts_events(run + 1));
        }
    }

    #[test]
    fn legacy_repository_paths_and_new_tasks_preserve_project() {
        let path = PathBuf::from("/projects/example");
        let task = Task::new(
            "task".into(),
            "prompt".into(),
            path.clone(),
            AgentKind::Claude,
            "claude".into(),
        );
        assert_eq!(task.repository(), Some(path.as_path()));
        let mut old_json = serde_json::to_value(&task).unwrap();
        old_json["repository"] = serde_json::json!("/projects/legacy");
        let restored: Task = serde_json::from_value(old_json).unwrap();
        assert_eq!(
            restored.repository(),
            Some(std::path::Path::new("/projects/legacy"))
        );
    }

    #[test]
    fn restarting_for_a_new_background_service_keeps_the_conversation_in_place() {
        let mut task = Task::new(
            "task".into(),
            "prompt".into(),
            ".".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.last_activity_ms = 1_000;
        task.restart();
        assert_eq!(task.last_activity_ms(), 1_000);
        assert_eq!(task.run(), 1);
        task.start();
        assert!(task.last_activity_ms() > 1_000);
    }

    #[test]
    fn completion_notifies_once_per_turn_and_not_again_after_acknowledgement() {
        let mut task = Task::new(
            "task".into(),
            "prompt".into(),
            ".".into(),
            AgentKind::Pi,
            "pi".into(),
        );
        task.start();
        assert!(task.complete());
        task.acknowledge();
        assert!(!task.complete());
        assert!(task.needs_attention());
        assert!(!task.is_unread());
        task.transition(Status::Running);
        assert!(task.complete());
        assert!(task.needs_attention());
    }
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
        assert!(task.needs_attention());
        task.mark_handled();
        assert!(!task.needs_attention());
    }

    #[test]
    fn explicitly_handling_and_restoring_pending_work_keeps_the_conversation() {
        let mut task = task();
        task.transition_at(Status::Completed, 1000);
        let worktree = task.worktree.clone();
        task.mark_handled();
        assert!(!task.needs_attention());
        assert!(!task.is_archived());
        assert_eq!(task.status(), Status::Completed);
        assert_eq!(task.worktree(), worktree);
        task.mark_pending();
        assert!(task.needs_attention());
        assert!(!task.is_unread());
        let since = task.attention_since_ms();
        task.mark_pending();
        assert_eq!(task.attention_since_ms(), since);
        task.record_input();
        assert!(task.needs_attention());
        assert_eq!(task.attention_since_ms(), since);
        task.transition(Status::Running);
        assert!(!task.needs_attention());
        task.complete();
        assert!(task.needs_attention() && task.is_unread());
        task.archive(Closure::Archived);
        task.mark_pending();
        assert!(!task.needs_attention());
    }

    #[test]
    fn duplicate_waiting_hooks_do_not_reopen_read_or_handled_requests() {
        let mut task = task();
        task.transition_at(Status::Waiting, 1000);
        let epoch = task.completion_epoch();
        task.acknowledge();
        task.transition_at(Status::Waiting, 2000);
        assert!(!task.is_unread());
        assert!(task.needs_attention());
        task.mark_handled();
        task.transition_at(Status::Waiting, 3000);
        assert!(!task.needs_attention());
        assert_eq!(task.completion_epoch(), epoch);
        task.transition(Status::Running);
        task.transition_at(Status::Waiting, 4000);
        assert!(task.needs_attention() && task.is_unread());
        assert!(task.completion_epoch() > epoch);
    }
}
