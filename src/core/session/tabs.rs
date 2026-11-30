use crate::session::task::Task;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// View navigation only: tab operations never own or stop a CLI process.
#[derive(Default)]
pub struct ConversationTabs {
    ids: Vec<String>,
    selected: Option<String>,
    last_selected: BTreeMap<PathBuf, String>,
    /// Recently closed tabs, most recent last, for Command-Shift-T.
    closed: Vec<String>,
    /// 上次写进数据目录的内容，没变就不再写盘
    saved: RefCell<Option<Saved>>,
}

/// 重启后恢复的内容：打开的标签和选中的那个
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    ids: Vec<String>,
    selected: Option<String>,
}

const FILE: &str = "tabs.json";

/// Enough to undo a burst of accidental closes without growing forever.
const CLOSED_HISTORY: usize = 20;

impl ConversationTabs {
    /// 读回上次打开的标签；文件不存在或读不了时是空的。已经删掉的会话由之后的 sync 剔除
    pub fn load(root: &Path) -> Self {
        let saved: Saved = fs::read(root.join(FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            ids: saved.ids.clone(),
            selected: saved.selected.clone(),
            saved: RefCell::new(Some(saved)),
            ..Self::default()
        }
    }

    /// 标签和上次写盘时不同才写；写失败只影响下次重启的恢复，所以不报错
    pub fn save(&self, root: &Path) {
        let current = Saved {
            ids: self.ids.clone(),
            selected: self.selected.clone(),
        };
        if self.saved.borrow().as_ref() == Some(&current) {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&current) else {
            return;
        };
        let temporary = root.join(format!("{FILE}.tmp"));
        if fs::write(&temporary, bytes).is_ok() && fs::rename(&temporary, root.join(FILE)).is_ok() {
            *self.saved.borrow_mut() = Some(current);
        }
    }

    pub fn sync<'a>(&mut self, tasks: impl Iterator<Item = &'a Task>) {
        let tasks: Vec<_> = tasks.collect();
        // Keep opened identities even when history refresh changes their checkout path.
        self.ids
            .retain(|id| tasks.iter().any(|task| task.id() == id));
        self.last_selected.retain(|_, id| self.ids.contains(id));
        self.closed
            .retain(|id| tasks.iter().any(|task| task.id() == id));
        if self
            .selected
            .as_ref()
            .is_some_and(|id| !self.ids.contains(id))
        {
            self.selected = None;
        }
    }

    pub fn open<'a>(&mut self, task: &Task, tasks: impl Iterator<Item = &'a Task>) {
        self.sync(tasks);
        if !self.ids.iter().any(|id| id == task.id()) {
            self.ids.push(task.id().to_owned());
        }
        self.selected = Some(task.id().to_owned());
        self.last_selected
            .insert(task.checkout().to_path_buf(), task.id().to_owned());
    }

    pub fn switch<'a>(
        &mut self,
        path: &Path,
        tasks: impl Iterator<Item = &'a Task>,
        archived: bool,
    ) -> Option<String> {
        let tasks: Vec<_> = tasks.collect();
        self.sync(tasks.iter().copied());
        let eligible = |id: &String| {
            tasks.iter().any(|task| {
                task.id() == id && task.checkout() == path && task.is_archived() == archived
            })
        };
        self.selected = self
            .last_selected
            .get(path)
            .filter(|id| eligible(id))
            .cloned()
            .or_else(|| self.ids.iter().rev().find(|id| eligible(id)).cloned());
        if let Some(id) = &self.selected {
            self.last_selected.insert(path.to_path_buf(), id.clone());
        }
        self.selected.clone()
    }

    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn close(&mut self, id: &str) -> Option<String> {
        if let Some(index) = self.ids.iter().position(|item| item == id) {
            self.ids.remove(index);
            self.closed.retain(|closed| closed != id);
            self.closed.push(id.to_owned());
            if self.closed.len() > CLOSED_HISTORY {
                self.closed.remove(0);
            }
            self.last_selected.retain(|_, selected| selected != id);
            if self.selected.as_deref() == Some(id) {
                self.selected = self
                    .ids
                    .get(index.saturating_sub(1))
                    .or_else(|| self.ids.first())
                    .cloned();
            }
        }
        self.selected.clone()
    }

    /// 拖拽排序：把标签挪到 `to`，`to` 按挪走之后的位置算，超出末尾就放到最后
    pub fn move_tab(&mut self, id: &str, to: usize) {
        if let Some(index) = self.ids.iter().position(|item| item == id) {
            let id = self.ids.remove(index);
            self.ids.insert(to.min(self.ids.len()), id);
        }
    }

    /// The most recently closed conversation that still exists and is not open again already.
    /// Removes it from the history; the caller opens it like any other conversation.
    pub fn take_recently_closed<'a>(
        &mut self,
        tasks: impl Iterator<Item = &'a Task>,
    ) -> Option<String> {
        self.sync(tasks);
        while let Some(id) = self.closed.pop() {
            if !self.ids.contains(&id) {
                return Some(id);
            }
        }
        None
    }

    pub fn adjacent(&self, backwards: bool) -> Option<String> {
        let ids = self.ids();
        if ids.is_empty() {
            return None;
        }
        let index = ids
            .iter()
            .position(|id| Some(id.as_str()) == self.selected())
            .unwrap_or(0);
        let next = if backwards {
            (index + ids.len() - 1) % ids.len()
        } else {
            (index + 1) % ids.len()
        };
        Some(ids[next].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{CLOSED_HISTORY, ConversationTabs};
    use crate::session::task::{AgentKind, Task};

    fn task(path: &str) -> Task {
        let mut task = Task::new(
            path.into(),
            "task".into(),
            "/project".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.set_worktree(path.into());
        task
    }

    #[test]
    fn a_dragged_tab_keeps_its_new_place_after_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let tasks = [task("/a"), task("/b"), task("/c")];
        let mut tabs = ConversationTabs::default();
        for task in &tasks {
            tabs.open(task, tasks.iter());
        }
        let id = |ix: usize| tasks[ix].id().to_owned();
        tabs.move_tab(tasks[2].id(), 0);
        assert_eq!(tabs.ids(), [id(2), id(0), id(1)]);
        tabs.move_tab(tasks[2].id(), 99);
        assert_eq!(tabs.ids(), [id(0), id(1), id(2)]);
        tabs.move_tab("missing", 0);
        assert_eq!(tabs.ids(), [id(0), id(1), id(2)]);
        tabs.move_tab(tasks[0].id(), 1);
        tabs.save(root.path());
        assert_eq!(
            ConversationTabs::load(root.path()).ids(),
            [id(1), id(0), id(2)]
        );
        assert_eq!(
            tabs.selected(),
            Some(tasks[2].id()),
            "moving does not change the selection"
        );
    }

    #[test]
    fn open_tabs_and_the_selected_one_come_back_after_a_restart_without_deleted_conversations() {
        let root = tempfile::tempdir().unwrap();
        let tasks = [task("/project"), task("/project"), task("/project")];
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[0], tasks.iter());
        tabs.open(&tasks[1], tasks.iter());
        tabs.open(&tasks[2], tasks.iter());
        tabs.open(&tasks[1], tasks.iter());
        tabs.save(root.path());

        let mut restored = ConversationTabs::load(root.path());
        assert_eq!(
            restored.ids(),
            &[tasks[0].id(), tasks[1].id(), tasks[2].id()]
        );
        assert_eq!(restored.selected(), Some(tasks[1].id()));
        restored.sync([&tasks[0], &tasks[2]].into_iter());
        assert_eq!(restored.ids(), &[tasks[0].id(), tasks[2].id()]);
        assert_eq!(restored.selected(), None);
        assert!(
            ConversationTabs::load(&root.path().join("missing"))
                .ids()
                .is_empty()
        );
    }

    #[test]
    fn opening_a_conversation_adds_only_that_tab_and_reopening_does_not_duplicate_it() {
        let tasks = [task("/project"), task("/project"), task("/project")];
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[1], tasks.iter());
        assert_eq!(tabs.ids(), &[tasks[1].id()]);
        tabs.open(&tasks[0], tasks.iter());
        assert_eq!(tabs.ids(), &[tasks[1].id(), tasks[0].id()]);
        tabs.open(&tasks[1], tasks.iter());
        assert_eq!(tabs.ids(), &[tasks[1].id(), tasks[0].id()]);
        assert_eq!(tabs.selected(), Some(tasks[1].id()));
    }

    #[test]
    fn worktree_switches_keep_all_open_tabs_and_remember_the_selected_conversation() {
        let tasks = [task("/project"), task("/project"), task("/linked")];
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[1], tasks.iter());
        assert_eq!(tabs.ids(), &[tasks[1].id()]);
        assert_eq!(tabs.switch(tasks[2].checkout(), tasks.iter(), false), None);
        assert_eq!(tabs.ids(), &[tasks[1].id()]);
        tabs.open(&tasks[2], tasks.iter());
        assert_eq!(tabs.ids(), &[tasks[1].id(), tasks[2].id()]);
        assert_eq!(
            tabs.switch(tasks[0].checkout(), tasks.iter(), false)
                .as_deref(),
            Some(tasks[1].id())
        );
    }

    #[test]
    fn a_notification_reopens_a_closed_tab_in_its_own_worktree_without_duplicates() {
        let tasks = [task("/project"), task("/linked"), task("/project")];
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[0], tasks.iter());
        tabs.close(tasks[0].id());
        tabs.open(&tasks[1], tasks.iter());
        tabs.open(&tasks[0], tasks.iter());
        tabs.open(&tasks[0], tasks.iter());
        assert_eq!(tabs.ids(), &[tasks[1].id(), tasks[0].id()]);
        assert_eq!(tabs.selected(), Some(tasks[0].id()));
    }

    #[test]
    fn closing_a_tab_keeps_its_running_task_and_does_not_reopen_it_on_group_switch() {
        let mut tasks = [task("/project"), task("/project")];
        tasks[0].start();
        tasks[0].transition(crate::session::task::Status::Running);
        let run = tasks[0].run();
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[1], tasks.iter());
        tabs.open(&tasks[0], tasks.iter());
        assert_eq!(tabs.close(tasks[0].id()).as_deref(), Some(tasks[1].id()));
        tabs.switch(tasks[0].checkout(), tasks.iter(), false);
        assert_eq!(tabs.ids(), &[tasks[1].id()]);
        assert!(tasks[0].status().active());
        assert!(!tasks[0].is_archived());
        assert_eq!(tasks[0].run(), run);
    }

    #[test]
    fn switching_an_unarchived_worktree_does_not_restore_its_archived_selected_tab() {
        let mut tasks = [task("/project"), task("/project")];
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[1], tasks.iter());
        tabs.open(&tasks[0], tasks.iter());
        tasks[0].archive(crate::session::task::Closure::Archived);
        assert_eq!(
            tabs.switch(tasks[0].checkout(), tasks.iter(), false)
                .as_deref(),
            Some(tasks[1].id())
        );
        assert_eq!(
            tabs.switch(tasks[0].checkout(), tasks.iter(), true)
                .as_deref(),
            Some(tasks[0].id())
        );
    }

    #[test]
    fn closing_every_open_tab_leaves_the_group_empty_despite_unopened_history() {
        let tasks = [task("/project"), task("/project"), task("/project")];
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[0], tasks.iter());
        tabs.open(&tasks[1], tasks.iter());
        tabs.close(tasks[0].id());
        assert_eq!(tabs.close(tasks[1].id()), None);
        assert!(tabs.ids().is_empty());
        assert_eq!(tabs.switch(tasks[0].checkout(), tasks.iter(), false), None);
        assert!(tabs.ids().is_empty());
        assert_eq!(tabs.adjacent(false), None);
        assert!(tasks.iter().all(|task| !task.is_archived()));
    }

    #[test]
    fn refreshing_history_or_archive_filters_does_not_open_conversations() {
        let mut tasks = [task("/project"), task("/project"), task("/project")];
        tasks[2].archive(crate::session::task::Closure::Archived);
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[0], tasks[..1].iter());
        tabs.switch(tasks[0].checkout(), tasks.iter(), false);
        assert_eq!(tabs.ids(), &[tasks[0].id()]);
        assert_eq!(tabs.switch(tasks[0].checkout(), tasks.iter(), true), None);
        assert_eq!(tabs.ids(), &[tasks[0].id()]);
        tabs.open(&tasks[2], tasks.iter());
        assert_eq!(tabs.ids(), &[tasks[0].id(), tasks[2].id()]);
        tabs.close(tasks[2].id());
        assert_eq!(tabs.switch(tasks[0].checkout(), tasks.iter(), true), None);
        assert_eq!(tabs.ids(), &[tasks[0].id()]);
    }
    #[test]
    fn recently_closed_tabs_reopen_newest_first_and_skip_open_or_deleted_ones() {
        let tasks = [task("/a"), task("/b"), task("/c"), task("/d")];
        let mut tabs = ConversationTabs::default();
        for task in &tasks {
            tabs.open(task, tasks.iter());
        }
        tabs.close(tasks[0].id());
        tabs.close(tasks[1].id());
        tabs.close(tasks[2].id());
        // Reopened from the sidebar in the meantime: not offered again.
        tabs.open(&tasks[2], tasks.iter());
        assert_eq!(
            tabs.take_recently_closed(tasks.iter()).as_deref(),
            Some(tasks[1].id())
        );
        // Deleted conversations are dropped from the history.
        let remaining = [tasks[2].clone(), tasks[3].clone()];
        assert_eq!(tabs.take_recently_closed(remaining.iter()), None);
    }

    #[test]
    fn closing_the_same_tab_twice_remembers_it_once_and_history_is_bounded() {
        let tasks: Vec<_> = (0..CLOSED_HISTORY + 5).map(|_| task("/p")).collect();
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[0], tasks.iter());
        tabs.close(tasks[0].id());
        tabs.open(&tasks[0], tasks.iter());
        tabs.close(tasks[0].id());
        assert_eq!(tabs.closed, [tasks[0].id()]);
        for task in &tasks[1..] {
            tabs.open(task, tasks.iter());
            tabs.close(task.id());
        }
        assert_eq!(tabs.closed.len(), CLOSED_HISTORY);
        assert_eq!(
            tabs.closed.last().map(String::as_str),
            tasks.last().map(|t| t.id())
        );
    }

    #[test]
    fn changed_checkout_keeps_background_tabs_and_global_close_and_cycle() {
        let mut tasks = [task("/project-a"), task("/project-b"), task("/project-c")];
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[0], tasks.iter());
        tabs.open(&tasks[1], tasks.iter());
        tasks[0].set_worktree("/canonical-a".into());
        tabs.switch(tasks[2].checkout(), tasks.iter(), false);
        assert_eq!(tabs.ids(), &[tasks[0].id(), tasks[1].id()]);
        assert_eq!(
            tabs.switch(tasks[0].checkout(), tasks.iter(), false)
                .as_deref(),
            Some(tasks[0].id())
        );
        assert_eq!(tabs.adjacent(false).as_deref(), Some(tasks[1].id()));
        assert_eq!(tabs.close(tasks[1].id()).as_deref(), Some(tasks[0].id()));
        assert_eq!(tabs.ids(), &[tasks[0].id()]);
        tabs.switch(tasks[1].checkout(), tasks.iter(), false);
        assert_eq!(tabs.ids(), &[tasks[0].id()]);
    }
}
