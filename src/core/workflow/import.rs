//! 导入本机 Claude Code 和 Codex 的历史会话，并合并进窗口里已有的会话
use crate::{
    session::{history, task::Task},
    storage::store::Store,
};
use std::collections::{BTreeMap, BTreeSet};

pub struct Scan {
    /// 数据库里的全部会话，按最近活动排好
    pub tasks: Vec<Task>,
    pub added: usize,
    pub skipped: usize,
}

impl Scan {
    pub fn status(&self) -> String {
        if self.skipped == 0 {
            format!("本机会话已同步 · 新增 {} 个", self.added)
        } else {
            format!(
                "新增 {} 个会话 · {} 条记录无法读取",
                self.added, self.skipped
            )
        }
    }

    pub fn stored_ids(&self) -> BTreeSet<&str> {
        self.tasks.iter().map(Task::id).collect()
    }

    /// 窗口按这个顺序排会话
    pub fn order(&self) -> BTreeMap<String, usize> {
        self.tasks
            .iter()
            .enumerate()
            .map(|(at, task)| (task.id().to_owned(), at))
            .collect()
    }
}

/// 会阻塞
pub fn scan(store: &Store) -> anyhow::Result<Scan> {
    // 没变过的历史文件用上次读出的内容，缓存读写失败只是这次慢一点
    let mut cache = store.history_cache().unwrap_or_default();
    let discovered = history::discover(&mut cache)?;
    let _ = store.save_history_cache(&cache);
    let added = store.import_conversations(discovered.sessions())?;
    let mut tasks = store.load_snapshot()?;
    history::resolve_locations(&mut tasks);
    Ok(Scan {
        tasks,
        added,
        skipped: discovered.skipped(),
    })
}

/// 数据库里已经没有的导入会话从窗口移除；Fay 建的、外部的和正在运行的留着
pub fn keep(task: &Task, stored: &BTreeSet<&str>, running: bool) -> bool {
    stored.contains(task.id()) || !task.imported() || task.is_external() || running
}

/// 导入的会话没在 Fay 里运行时才刷新标题和位置，其余只同步最近活动
pub fn merge(existing: &mut Task, stored: &Task, running: bool) {
    if stored.imported() && !running {
        existing.refresh_history_metadata(stored);
    }
    existing.sync_history_activity(stored);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::task::AgentKind;

    fn task(title: &str) -> Task {
        Task::new(
            title.into(),
            "任务".into(),
            "/repo".into(),
            AgentKind::Claude,
            "claude".into(),
        )
    }

    #[test]
    fn the_status_line_counts_new_and_unreadable_sessions() {
        let scan = Scan {
            tasks: vec![task("a"), task("b")],
            added: 3,
            skipped: 0,
        };
        assert_eq!(scan.status(), "本机会话已同步 · 新增 3 个");
        assert_eq!(scan.order().len(), 2);
        let scan = Scan {
            tasks: vec![],
            added: 1,
            skipped: 2,
        };
        assert_eq!(scan.status(), "新增 1 个会话 · 2 条记录无法读取");
    }

    #[test]
    fn conversations_created_in_fay_stay_even_when_the_database_snapshot_lacks_them() {
        let own = task("Fay 建的会话");
        assert!(keep(&own, &BTreeSet::new(), false));
    }
}
