use fay::task::Task;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// View navigation only: tab operations never own or stop a CLI process.
#[derive(Default)]
pub(crate) struct ConversationTabs {
    ids: Vec<String>,
    selected: Option<String>,
    last_selected: BTreeMap<PathBuf, String>,
}

impl ConversationTabs {
    pub(crate) fn sync<'a>(&mut self, tasks: impl Iterator<Item = &'a Task>) {
        let tasks: Vec<_> = tasks.collect();
        // Keep opened identities even when history refresh changes their checkout path.
        self.ids
            .retain(|id| tasks.iter().any(|task| task.id() == id));
        self.last_selected.retain(|_, id| self.ids.contains(id));
        if self
            .selected
            .as_ref()
            .is_some_and(|id| !self.ids.contains(id))
        {
            self.selected = None;
        }
    }

    pub(crate) fn open<'a>(&mut self, task: &Task, tasks: impl Iterator<Item = &'a Task>) {
        self.sync(tasks);
        if !self.ids.iter().any(|id| id == task.id()) {
            self.ids.push(task.id().to_owned());
        }
        self.selected = Some(task.id().to_owned());
        self.last_selected
            .insert(task.checkout().to_path_buf(), task.id().to_owned());
    }

    pub(crate) fn switch<'a>(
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

    pub(crate) fn ids(&self) -> &[String] {
        &self.ids
    }

    pub(crate) fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub(crate) fn close(&mut self, id: &str) -> Option<String> {
        if let Some(index) = self.ids.iter().position(|item| item == id) {
            self.ids.remove(index);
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

    pub(crate) fn adjacent(&self, backwards: bool) -> Option<String> {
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
    use super::ConversationTabs;
    use fay::task::{AgentKind, Task};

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
        tasks[0].transition(fay::task::Status::Running);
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
        tasks[0].archive(fay::task::Closure::Archived);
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
        tasks[2].archive(fay::task::Closure::Archived);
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
