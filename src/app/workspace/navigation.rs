use super::*;

impl Workspace {
    pub(crate) fn switch_worktree(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_filter = self
            .tasks
            .iter()
            .find(|view| view.task.checkout() == path)
            .and_then(|view| view.task.repository().map(Path::to_path_buf));
        let selected = self.tabs.switch(
            &path,
            self.ordered_tasks()
                .into_iter()
                .map(|ix| &self.tasks[ix].task),
            self.archived,
        );
        self.worktree_filter = Some(path);
        if let Some(id) = selected {
            self.inbox = false;
            self.select(id, window, cx);
        } else {
            self.selected = None;
            self.show_form = false;
            self.searching = false;
            self.inbox = false;
            self.todos_open = false;
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn close_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.tabs.close(id);
        if self.selected.as_deref() == Some(id) {
            if self.covering_page() {
                self.selected = next;
                cx.notify();
                return;
            }
            if let Some(next) = next {
                // Closing a tab never launches a CLI in an automatically selected neighbour.
                let show_form = self.show_form;
                let searching = self.searching;
                let inbox = self.inbox;
                let todos_open = self.todos_open;
                self.select(next, window, cx);
                self.show_form = show_form;
                self.searching = searching;
                self.inbox = inbox;
                self.todos_open = todos_open;
            } else {
                self.selected = None;
                self.focus.focus(window, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn cycle_tab(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.tabs.adjacent(backwards) {
            self.open_conversation(id, window, cx);
        }
    }

    /// Command-Shift-T: reopens like a sidebar click, including resuming its CLI when needed.
    pub(crate) fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self
            .tabs
            .take_recently_closed(self.tasks.iter().map(|view| &view.task))
        {
            self.open_conversation(id, window, cx);
        }
    }

    pub(crate) fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(task) = self
            .tasks
            .iter()
            .find(|view| view.task.id() == id)
            .map(|view| view.task.clone())
        {
            self.archived = task.is_archived();
            self.tabs
                .open(&task, self.tasks.iter().map(|view| &view.task));
            self.worktree_filter = Some(task.checkout().to_path_buf());
            self.project_filter = task.repository().map(Path::to_path_buf);
            if let Some(project) = &self.project_filter {
                self.expanded_projects.insert(project.clone());
            }
            if let Some(index) = self.tabs.ids().iter().position(|tab| tab == &id) {
                self.tab_scroll.scroll_to_item(index);
            }
        }
        cx.dismiss_system_notification(&format!("fay-task-{id}"));
        self.searching = false;
        self.todos_open = false;
        self.selected = Some(id);
        self.show_form = false;
        if let Some(ix) = self.index() {
            if self.tasks[ix].archiving {
                cx.notify();
                return;
            }
            if self.tasks[ix].task.is_archived() || self.tasks[ix].task.is_external() {
                self.load_archive(ix, window, cx);
            }
            if let Some(view) = &self.tasks[ix].agent_terminal {
                view.read(cx).focus_handle().focus(window, cx);
            } else {
                self.focus.focus(window, cx);
            }
            self.tasks[ix].task.acknowledge();
            self.save_task(ix);
        }
        cx.notify();
    }

    pub(crate) fn open_conversation(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inbox = false;
        self.archived = self
            .tasks
            .iter()
            .any(|v| v.task.id() == id && v.task.is_archived());
        self.select(id, window, cx);
        if let Some(ix) = self.index()
            && !self.tasks[ix].task.is_external()
            && (self.tasks[ix].task.run() > 0 || self.tasks[ix].task.session().is_some())
            && self.tasks[ix]
                .agent_terminal
                .as_ref()
                .is_none_or(|view| view.read(cx).terminal().closed())
        {
            self.run(ix, window, cx);
        }
    }

    pub(crate) fn new_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        // 表单已经开着时（比如在侧栏换项目）保留待关联的待办；新打开的表单不带旧关联
        if !self.show_form {
            self.todo.pending = None;
            self.todo.declined = None;
            self.todo.pending_slack = None;
        }
        self.searching = false;
        self.show_form = true;
        self.worktree_filter = None;
        self.inbox = false;
        self.todos_open = false;
        self.archived = false;
        self.error = None;
        if let Some(project) = &self.project_filter {
            let path = project.to_string_lossy().into_owned();
            self.repository
                .update(cx, |state, cx| state.set_value(path, window, cx));
        }
        self.prompt.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }
}
