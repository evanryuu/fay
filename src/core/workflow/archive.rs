//! 归档和「完成并归档」：停终端、保存正文、先存归档状态再清理 worktree
use super::Confirmation;
use crate::{
    daemon::RemoteTerminal,
    session::{
        search,
        task::{Closure, Task},
    },
    storage::store::Store,
    vcs::worktree,
};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

/// 只有「完成并归档」一个 Fay 建的会话会动目录，所以只有它需要确认
pub fn confirmation(task: &Task, closure: Closure) -> Option<Confirmation> {
    if closure != Closure::Completed || task.imported() {
        return None;
    }
    let title = task.title();
    let path = task.worktree().display();
    let message = if task.uses_existing_directory() {
        format!(
            "{title}\n\nFay 会停止这个会话的终端，并归档会话。原目录、文件和 Git 分支都会保留：\n{path}"
        )
    } else {
        format!(
            "{title}\n\nFay 会停止这个会话的终端，并清理其独占 worktree：\n{path}\n\n对话记录和 Git 分支会保留。共享目录不会删除；worktree 里有未提交、未跟踪或被忽略的文件时只归档、不删目录。"
        )
    };
    Some(Confirmation {
        title: "完成并归档会话？",
        message,
        confirm: "完成并归档",
        cancel: "取消",
    })
}

pub struct Closed {
    /// worktree 目录已经删掉
    pub removed: bool,
    /// 归档成功但清理有问题时给人看的说明
    pub warning: Option<String>,
}

impl Closed {
    pub fn status(&self) -> &'static str {
        if self.removed {
            "会话已完成并归档，worktree 已删除，Git 分支已保留。"
        } else {
            "会话已归档，原目录已保留。"
        }
    }
}

/// 会阻塞。`flushed` 是写库线程的刷盘回执：等旧的保存写完，关闭期间迟到的进程事件不会再改状态。
/// 返回值里的 Task 总是最终状态，失败时也要拿它替换窗口里的那份。
pub fn close(
    mut task: Task,
    closure: Closure,
    terminals: Vec<Arc<RemoteTerminal>>,
    peers: &[Task],
    store: &Store,
    flushed: mpsc::Receiver<()>,
) -> (anyhow::Result<Closed>, Task) {
    let result = (|| -> anyhow::Result<Closed> {
        flushed.recv_timeout(Duration::from_secs(5))?;
        for terminal in terminals {
            terminal.shutdown();
            anyhow::ensure!(
                terminal.exit_success().is_some(),
                "终端尚未停止，worktree 已保留。"
            );
        }
        search::capture_session(store.root(), &mut task)?;
        // 本机 CLI 的会话文件没了也不能抹掉之前已经索引的对话
        let _ = search::index_task(store, &task);
        task.archive(closure);
        // 先存归档状态：清理到一半崩溃也不会重新打开已经删掉的目录
        if let Err(error) = store.save(&task) {
            task.unarchive();
            return Err(error);
        }
        if closure != Closure::Completed {
            return Ok(Closed {
                removed: false,
                warning: None,
            });
        }
        match worktree::remove_for_completion(
            &task,
            peers,
            &worktree::default_root(),
            &store.root().join("worktrees"),
        ) {
            Ok(removed) => Ok(Closed {
                removed,
                warning: None,
            }),
            Err(error)
                if std::fs::symlink_metadata(task.worktree())
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
            {
                Ok(Closed {
                    removed: true,
                    warning: Some(format!(
                        "会话已归档，目录已移除，但 Git 清理报告错误：{error}"
                    )),
                })
            }
            // 目录里还有改动、未跟踪或被忽略的文件（比如 node_modules）时只是不删目录，会话照样归档
            Err(error) => Ok(Closed {
                removed: false,
                warning: Some(format!(
                    "会话已归档，但没有删除 worktree：{error:#}\n目录：{}",
                    task.worktree().display()
                )),
            }),
        }
    })();
    (result, task)
}

/// 取消归档前的检查：worktree 已经删掉的会话只能查看，不能再接着做
pub fn check_reopen(task: &Task) -> Result<(), String> {
    if task.worktree().is_dir() {
        Ok(())
    } else {
        Err("原 worktree 已删除。已归档的对话仍可查看和搜索；请新建会话继续工作。".into())
    }
}

/// 会阻塞。归档和外部会话页显示的正文；没有保存正文时用任务描述和最后的回复代替
pub fn transcript(store: &Store, task: &Task) -> anyhow::Result<String> {
    if task.is_external() {
        let _ = search::index_task(store, task);
    }
    Ok(store
        .conversation_text(task.id())?
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| {
            format!(
                "{}\n\n{}",
                task.prompt(),
                task.external_preview().unwrap_or("暂无保存的对话正文。")
            )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::task::AgentKind;

    fn task() -> Task {
        Task::new(
            "侧边对话".into(),
            "任务".into(),
            "/repo".into(),
            AgentKind::Claude,
            "claude".into(),
        )
    }

    #[test]
    fn only_completing_a_fay_conversation_asks_before_touching_its_directory() {
        let task = task();
        assert!(confirmation(&task, Closure::Archived).is_none());
        let ask = confirmation(&task, Closure::Completed).unwrap();
        assert_eq!(ask.confirm, "完成并归档");
        assert!(ask.message.contains("清理其独占 worktree"));
    }

    #[test]
    fn completing_with_leftover_files_still_archives_and_keeps_the_directory() {
        let temporary = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temporary.path()).unwrap();
        let store = Store::open(&root.join("data")).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        };
        run(&["init", "-q"]);
        std::fs::write(repo.join(".gitignore"), "node_modules/\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "fixture"]);
        let mut owned = Task::new(
            "owned".into(),
            "prompt".into(),
            repo.clone(),
            AgentKind::Claude,
            "claude".into(),
        );
        // 数据目录下按会话 ID 命名的 worktree，close 会尝试清理它
        let path = store.root().join("worktrees").join(owned.id());
        run(&[
            "worktree",
            "add",
            "-q",
            "-b",
            owned.branch(),
            path.to_str().unwrap(),
            "HEAD",
        ]);
        owned.set_worktree(path.clone());
        std::fs::create_dir_all(path.join("node_modules")).unwrap();
        std::fs::write(path.join("node_modules/pkg.js"), "installed").unwrap();
        let (done, flushed) = mpsc::channel();
        done.send(()).unwrap();
        let (result, task) = close(owned, Closure::Completed, vec![], &[], &store, flushed);
        let closed = result.unwrap();
        assert!(!closed.removed);
        assert!(closed.warning.unwrap().contains("没有删除 worktree"));
        assert!(task.is_archived());
        assert!(store.task(task.id()).unwrap().unwrap().is_archived());
        assert!(
            path.join("node_modules/pkg.js").exists(),
            "nothing is deleted"
        );
    }

    #[test]
    fn archiving_keeps_the_directory_and_says_so() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let (done, flushed) = mpsc::channel();
        done.send(()).unwrap();
        let (result, task) = close(task(), Closure::Archived, vec![], &[], &store, flushed);
        let closed = result.unwrap();
        assert!(!closed.removed);
        assert_eq!(closed.status(), "会话已归档，原目录已保留。");
        assert!(task.is_archived());
        assert!(store.task(task.id()).unwrap().unwrap().is_archived());
    }
}
