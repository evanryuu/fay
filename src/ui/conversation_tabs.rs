use fay::task::Task;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Default)]
struct Group {
    ids: Vec<String>,
    closed: BTreeSet<String>,
    selected: Option<String>,
}

/// View navigation only: tab operations never own or stop a CLI process.
#[derive(Default)]
pub(crate) struct ConversationTabs {
    groups: BTreeMap<PathBuf, Group>,
    current: Option<PathBuf>,
}

impl ConversationTabs {
    fn sync<'a>(&mut self, path: &Path, tasks: impl Iterator<Item = &'a Task>) {
        let tasks: Vec<_> = tasks.filter(|task| task.checkout() == path).collect();
        let group = self.groups.entry(path.to_path_buf()).or_default();
        group
            .ids
            .retain(|id| tasks.iter().any(|task| task.id() == id));
        for task in tasks {
            if !task.is_archived()
                && !group.closed.contains(task.id())
                && !group.ids.iter().any(|id| id == task.id())
            {
                group.ids.push(task.id().to_owned());
            }
        }
        if !group
            .selected
            .as_ref()
            .is_some_and(|id| group.ids.contains(id))
        {
            group.selected = group.ids.first().cloned();
        }
    }

    pub(crate) fn open<'a>(&mut self, task: &Task, tasks: impl Iterator<Item = &'a Task>) {
        let path = task.checkout();
        self.sync(path, tasks);
        let group = self.groups.get_mut(path).unwrap();
        group.closed.remove(task.id());
        if !group.ids.iter().any(|id| id == task.id()) {
            group.ids.push(task.id().to_owned());
        }
        group.selected = Some(task.id().to_owned());
        self.current = Some(path.to_path_buf());
    }

    pub(crate) fn switch<'a>(
        &mut self,
        path: &Path,
        tasks: impl Iterator<Item = &'a Task>,
        archived: bool,
    ) -> Option<String> {
        let tasks: Vec<_> = tasks.filter(|task| task.checkout() == path).collect();
        self.sync(path, tasks.iter().copied());
        self.current = Some(path.to_path_buf());
        let group = self.groups.get_mut(path).unwrap();
        if !tasks.iter().any(|task| {
            group.selected.as_deref() == Some(task.id()) && task.is_archived() == archived
        }) {
            group.selected = tasks
                .iter()
                .find(|task| {
                    task.is_archived() == archived
                        && (archived || group.ids.iter().any(|id| id == task.id()))
                })
                .map(|task| task.id().to_owned());
        }
        if let Some(id) = &group.selected
            && !group.ids.contains(id)
        {
            group.ids.push(id.clone());
        }
        group.selected.clone()
    }

    pub(crate) fn current(&self) -> Option<&Path> {
        self.current.as_deref()
    }

    pub(crate) fn ids(&self) -> &[String] {
        self.current
            .as_ref()
            .and_then(|path| self.groups.get(path))
            .map(|group| group.ids.as_slice())
            .unwrap_or_default()
    }

    pub(crate) fn selected(&self) -> Option<&str> {
        self.current
            .as_ref()
            .and_then(|path| self.groups.get(path))
            .and_then(|group| group.selected.as_deref())
    }

    pub(crate) fn close(&mut self, id: &str) -> Option<String> {
        let group = self
            .current
            .as_ref()
            .and_then(|path| self.groups.get_mut(path))?;
        if let Some(index) = group.ids.iter().position(|item| item == id) {
            group.ids.remove(index);
            group.closed.insert(id.to_owned());
            if group.selected.as_deref() == Some(id) {
                group.selected = group
                    .ids
                    .get(index.saturating_sub(1))
                    .or_else(|| group.ids.first())
                    .cloned();
            }
        }
        group.selected.clone()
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
    fn worktrees_keep_independent_tabs_and_remember_the_selected_conversation() {
        let tasks = [task("/project"), task("/project"), task("/linked")];
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[1], tasks.iter());
        assert_eq!(tabs.ids(), &[tasks[0].id(), tasks[1].id()]);
        tabs.switch(tasks[2].checkout(), tasks.iter(), false);
        assert_eq!(tabs.ids(), &[tasks[2].id()]);
        assert_eq!(
            tabs.switch(tasks[0].checkout(), tasks.iter(), false)
                .as_deref(),
            Some(tasks[1].id())
        );
    }

    #[test]
    fn a_notification_reopens_a_closed_tab_in_its_own_worktree_without_duplicates() {
        let tasks = [task("/project"), task("/linked")];
        let mut tabs = ConversationTabs::default();
        tabs.open(&tasks[0], tasks.iter());
        tabs.close(tasks[0].id());
        tabs.open(&tasks[1], tasks.iter());
        tabs.open(&tasks[0], tasks.iter());
        tabs.open(&tasks[0], tasks.iter());
        assert_eq!(tabs.current(), Some(tasks[0].checkout()));
        assert_eq!(tabs.ids(), &[tasks[0].id()]);
        assert_eq!(tabs.selected(), Some(tasks[0].id()));
    }

    #[test]
    fn closing_a_tab_keeps_its_running_task_and_does_not_reopen_it_on_group_switch() {
        let mut tasks = [task("/project"), task("/project")];
        tasks[0].start();
        let run = tasks[0].run();
        let mut tabs = ConversationTabs::default();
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
}
