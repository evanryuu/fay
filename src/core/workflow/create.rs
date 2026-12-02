//! 新建会话和启动 Agent 之前的规则
use crate::{
    agent,
    session::{
        history,
        naming::{conversation_title, directory_conversation},
        projects,
        task::{AgentKind, Task},
    },
    vcs::worktree,
};
use std::path::{Path, PathBuf};

/// 新会话表单里填的东西
pub struct Draft {
    pub repository: PathBuf,
    pub prompt: String,
    /// 自定义名称，留空就用任务第一行
    pub title: String,
    /// 起始分支，留空就是 HEAD
    pub base: String,
    pub agent: AgentKind,
    pub executable: PathBuf,
    /// 同一个任务同时跑几份时是第几份；「方案 N」放在名称最前面，侧栏和标签截断长名称时也看得见
    pub variant: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Invalid {
    MissingRepository,
    MissingPrompt,
    /// 找不到 CLI 时界面应该展开高级设置，让人填路径
    MissingExecutable(AgentKind),
}

impl Invalid {
    pub fn message(&self) -> String {
        match self {
            Self::MissingRepository => "从左侧选择项目，或添加一个项目文件夹。".into(),
            Self::MissingPrompt => "写下这次想让 Agent 完成的任务。".into(),
            Self::MissingExecutable(agent) => {
                format!(
                    "没有找到可执行的 {}，请先安装或填写正确路径。",
                    agent.label()
                )
            }
        }
    }
}

impl Draft {
    pub fn validate(&self) -> Result<(), Invalid> {
        if self.repository.as_os_str().is_empty() {
            return Err(Invalid::MissingRepository);
        }
        if self.prompt.trim().is_empty() {
            return Err(Invalid::MissingPrompt);
        }
        if !agent::executable(&self.executable) {
            return Err(Invalid::MissingExecutable(self.agent));
        }
        Ok(())
    }

    pub fn base(&self) -> &str {
        match self.base.trim() {
            "" => "HEAD",
            base => base,
        }
    }

    /// 还没有 worktree 的会话；名称默认取任务第一行，完整任务照样交给 CLI
    pub fn task(&self) -> Task {
        let prompt = self.prompt.trim().to_owned();
        let title = conversation_title(&self.title, &prompt);
        let title = match self.variant {
            Some(n) => format!("方案 {n} · {title}"),
            None => title,
        };
        Task::new(
            title,
            prompt,
            self.repository.clone(),
            self.agent,
            self.executable.clone(),
        )
    }
}

/// 会阻塞：从起始分支新建 worktree，再找到 CLI 写会话记录的位置
pub fn create_worktree(mut task: Task, repository: &Path, base: &str) -> anyhow::Result<Task> {
    let path = worktree::create(repository, base, task.branch(), &worktree::default_root())?;
    task.set_worktree(path);
    history::resolve_locations(std::slice::from_mut(&mut task));
    Ok(task)
}

/// 会阻塞：Git 仓库从起始分支新建 worktree；普通文件夹没法建 worktree，Agent 直接在文件夹里工作
pub fn create_conversation(draft: &Draft) -> anyhow::Result<Task> {
    if projects::can_branch(&draft.repository) {
        return create_worktree(draft.task(), &draft.repository, draft.base());
    }
    // 几份都在原地工作就会互相覆盖文件，宁可一份都不建
    anyhow::ensure!(
        draft.variant.is_none(),
        "这个文件夹没有 Git 提交，建不了 worktree，不能同时跑几份；请改成 1 份"
    );
    let mut task =
        directory_conversation(&draft.repository, draft.agent, draft.executable.clone())?;
    let template = draft.task();
    task.set_prompt(template.prompt().to_owned(), template.title().to_owned());
    Ok(task)
}

/// 在项目目录里直接开 CLI，不建 worktree；找不到 CLI 时返回给人看的说明
pub fn check_directory_executable(agent: AgentKind, executable: &Path) -> Result<(), String> {
    if agent::executable(executable) {
        Ok(())
    } else {
        Err(format!(
            "没有找到可执行的 {}，请在新会话的高级设置中填写正确路径。",
            agent.label()
        ))
    }
}

/// 启动或恢复 CLI 之前的检查：导入的 Claude Code 会话原文件没了就恢复不了
pub fn check_launch(task: &Task) -> Result<(), String> {
    let missing_transcript = task.imported()
        && task.agent() == AgentKind::Claude
        && task.transcript().is_some_and(|path| {
            std::fs::metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        });
    if missing_transcript {
        Err("原 Claude Code 会话文件已不存在，无法恢复 CLI；已保存的正文仍可查看。".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Draft {
        Draft {
            repository: "/repo".into(),
            prompt: "\n  修复登录页按钮被遮住的问题\n验收：窄窗口下能点到".into(),
            title: String::new(),
            base: "  ".into(),
            agent: AgentKind::Claude,
            executable: "/bin/sh".into(),
            variant: None,
        }
    }

    #[test]
    fn parallel_copies_are_refused_where_no_worktree_can_be_made() {
        let temp = tempfile::tempdir().unwrap();
        let mut draft = draft();
        draft.repository = temp.path().canonicalize().unwrap();
        draft.variant = Some(1);
        assert!(create_conversation(&draft).is_err());
    }

    #[test]
    fn parallel_copies_of_one_task_are_named_by_their_number() {
        let mut draft = draft();
        draft.variant = Some(2);
        assert_eq!(draft.task().title(), "方案 2 · 修复登录页按钮被遮住的问题");
        draft.title = "登录页".into();
        assert_eq!(draft.task().title(), "方案 2 · 登录页");
    }

    #[test]
    fn a_plain_folder_starts_in_place_with_the_typed_task() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let mut draft = draft();
        draft.repository = folder.clone();
        let task = create_conversation(&draft).unwrap();
        assert_eq!(task.worktree(), folder);
        assert!(task.uses_existing_directory());
        assert_eq!(
            task.prompt(),
            "修复登录页按钮被遮住的问题\n验收：窄窗口下能点到"
        );
        assert_eq!(task.title(), "修复登录页按钮被遮住的问题");
        assert_eq!(task.branch(), "");
    }

    #[test]
    fn a_draft_names_the_conversation_after_the_first_task_line_and_starts_from_head() {
        let draft = draft();
        assert_eq!(draft.validate(), Ok(()));
        assert_eq!(draft.base(), "HEAD");
        let task = draft.task();
        assert_eq!(task.title(), "修复登录页按钮被遮住的问题");
        assert!(task.prompt().contains("验收：窄窗口下能点到"));
    }

    #[test]
    fn a_custom_name_and_branch_win_over_the_defaults() {
        let mut draft = draft();
        draft.title = "登录页".into();
        draft.base = "release".into();
        assert_eq!(draft.task().title(), "登录页");
        assert_eq!(draft.base(), "release");
    }

    #[test]
    fn missing_fields_are_reported_in_the_order_the_form_shows_them() {
        let mut draft = draft();
        draft.executable = "/no/such/claude".into();
        assert_eq!(
            draft.validate(),
            Err(Invalid::MissingExecutable(AgentKind::Claude))
        );
        draft.prompt = " ".into();
        assert_eq!(draft.validate(), Err(Invalid::MissingPrompt));
        draft.repository = PathBuf::new();
        assert_eq!(draft.validate(), Err(Invalid::MissingRepository));
        assert!(
            Invalid::MissingExecutable(AgentKind::Codex)
                .message()
                .contains("Codex")
        );
    }
}
