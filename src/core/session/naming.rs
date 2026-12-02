use super::{
    history,
    task::{AgentKind, Task},
};
use std::path::{Path, PathBuf};

pub fn checkout_name(path: &Path, repository: Option<&Path>) -> String {
    if repository == Some(path) {
        "主工作区".into()
    } else {
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}

pub fn directory_conversation(
    directory: &Path,
    agent: AgentKind,
    executable: PathBuf,
) -> anyhow::Result<Task> {
    use anyhow::Context;
    let directory = directory.canonicalize().context("项目目录不存在")?;
    anyhow::ensure!(directory.is_dir(), "项目路径不是目录");
    // 不是 Git 仓库的文件夹也能开会话，这时没有分支
    let branch = std::process::Command::new("git")
        .arg("-C")
        .arg(&directory)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    let mut task = Task::in_directory("新会话".into(), directory, branch, agent, executable);
    task.use_history_title();
    history::resolve_locations(std::slice::from_mut(&mut task));
    Ok(task)
}

pub fn conversation_title(custom: &str, prompt: &str) -> String {
    let custom = custom.trim();
    if !custom.is_empty() {
        return custom.to_owned();
    }
    let first_line = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let mut chars = first_line.chars();
    let mut title: String = chars.by_ref().take(40).collect();
    if chars.next().is_some() {
        title.push('…');
    }
    title
}

#[cfg(test)]
mod tests {
    use super::{conversation_title, directory_conversation};
    use crate::session::task::AgentKind;

    #[test]
    fn direct_conversation_preserves_checkout_subdirectory_and_git_state() {
        use std::{fs, process::Command};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repository = root.join("project");
        fs::create_dir(&repository).unwrap();
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .arg("-C")
                .arg(&repository)
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            String::from_utf8(result.stdout).unwrap()
        };
        git(&["init", "-b", "main"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ]);
        let linked = root.join("existing-worktree");
        git(&[
            "worktree",
            "add",
            "-b",
            "existing",
            linked.to_str().unwrap(),
        ]);
        let nested = linked.join("client");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("uncommitted.txt"), "keep").unwrap();
        let worktrees = git(&["worktree", "list", "--porcelain"]);
        let refs = git(&["show-ref"]);
        for (directory, checkout, branch) in [
            (&repository, &repository, "main"),
            (&linked, &linked, "existing"),
            (&nested, &linked, "existing"),
        ] {
            let task =
                directory_conversation(directory, AgentKind::Claude, "claude".into()).unwrap();
            assert_eq!(task.worktree(), directory);
            assert_eq!(task.checkout(), checkout);
            assert_eq!(task.repository(), Some(repository.as_path()));
            assert_eq!(task.branch(), branch);
            assert!(task.uses_existing_directory());
            assert!(task.prompt().is_empty());
        }
        assert_eq!(git(&["worktree", "list", "--porcelain"]), worktrees);
        assert_eq!(git(&["show-ref"]), refs);
        assert_eq!(
            fs::read_to_string(nested.join("uncommitted.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn direct_conversation_rejects_a_missing_directory() {
        let temp = tempfile::tempdir().unwrap();
        assert!(
            directory_conversation(
                &temp.path().join("missing"),
                AgentKind::Claude,
                "claude".into()
            )
            .is_err()
        );
    }

    #[test]
    fn direct_conversation_works_in_a_plain_folder_without_a_branch() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let task = directory_conversation(&folder, AgentKind::Claude, "claude".into()).unwrap();
        assert_eq!(task.worktree(), folder);
        assert_eq!(task.repository(), Some(folder.as_path()));
        assert_eq!(task.branch(), "");
        assert!(task.uses_existing_directory());
    }

    #[test]
    fn new_conversation_uses_the_task_without_requiring_a_separate_name() {
        assert_eq!(
            conversation_title("", "\n  给登录页补测试  \n验收：登录失败时显示原因"),
            "给登录页补测试"
        );
        assert_eq!(conversation_title("  我的任务  ", "自动名称"), "我的任务");
        assert_eq!(conversation_title("", "\n \n"), "");
    }

    #[test]
    fn automatic_conversation_names_truncate_unicode_without_splitting_it() {
        let prompt = "中文🙂".repeat(20);
        assert_eq!(
            conversation_title("", &prompt),
            prompt.chars().take(40).collect::<String>() + "…"
        );
        assert_eq!(conversation_title("", &"中".repeat(40)), "中".repeat(40));
    }
}
