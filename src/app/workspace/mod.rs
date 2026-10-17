use crate::{
    actions::{
        CloseConversationTab, CloseSearch, ExternalClaudeSync, NewTask, NextConversationTab,
        PreviousConversationTab, Quit, SaveFile, SearchConversations,
    },
    components::{
        brand::{self, PuppyIllustration},
        status,
        terminal_view::TerminalView,
    },
    notifications::{self, Ticket},
};
use fay::{
    agent::{self, Envelope, Event},
    document::Document,
    integrations::external::{self, ClaudeEvent, Monitor},
    session::{
        history, search,
        tabs::ConversationTabs,
        task::{AgentKind, Closure, Status, Task as AgentTask},
    },
    storage::store::Store,
    vcs::worktree,
};
use gpui_kit::component::{
    button::*,
    checkbox::Checkbox,
    input::{Editor, EditorState, Input, InputEvent, InputState, Textarea, TextareaState},
    list::ListItem,
    resizable::{h_resizable, resizable_panel, v_resizable},
    tree::{TreeItem, TreeState, tree},
    *,
};
use gpui_kit::{prelude::FluentBuilder, *};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

enum Persist {
    Task(AgentTask),
    Index(AgentTask),
    Flush(mpsc::Sender<()>),
    External(Vec<AgentTask>, i64, mpsc::Sender<bool>),
}

struct TaskView {
    task: AgentTask,
    agent_terminal: Option<Entity<TerminalView>>,
    show_code: bool,
    editor: Entity<EditorState>,
    document: Option<Document>,
    tree: Entity<TreeState>,
    terminal: Option<Entity<TerminalView>>,
    files_loading: bool,
    file_loading: bool,
    saving: bool,
    dirty: bool,
    archiving: bool,
    terminal_run: Option<u64>,
    archive_preview: Option<Entity<EditorState>>,
    inbox_preview: String,
    inbox_preview_revision: u64,
}

pub struct Workspace {
    store: Arc<Store>,
    persist: mpsc::Sender<Persist>,
    events: async_channel::Sender<Envelope>,
    tasks: Vec<TaskView>,
    selected: Option<String>,
    tabs: ConversationTabs,
    tab_scroll: ScrollHandle,
    worktree_filter: Option<PathBuf>,
    expanded_projects: BTreeSet<PathBuf>,
    show_form: bool,
    new_options_open: bool,
    inbox: bool,
    inbox_clock: Option<Task<()>>,
    archived: bool,
    project_filter: Option<PathBuf>,
    projects_open: bool,
    history_importing: bool,
    history_status: Option<String>,
    external_enabled: bool,
    external_changing: bool,
    external_status: String,
    searching: bool,
    search_query: Entity<InputState>,
    search_results: Vec<(AgentTask, String)>,
    search_revision: u64,
    search_loading: bool,
    search_indexing: bool,
    search_error: Option<String>,
    creating: bool,
    error: Option<String>,
    repository: Entity<InputState>,
    base: Entity<InputState>,
    title: Entity<InputState>,
    prompt: Entity<TextareaState>,
    executable: Entity<InputState>,
    agent: AgentKind,
    focus: FocusHandle,
    puppy: Entity<PuppyIllustration>,
    sidebar: Entity<Sidebar>,
    _subscriptions: Vec<Subscription>,
    notification_retries: Vec<Ticket>,
}

/// GPUI re-renders every ancestor of a refreshed terminal, so the sidebar rebuilds only when Workspace itself notifies.
struct Sidebar {
    workspace: WeakEntity<Workspace>,
    _workspace_changed: Subscription,
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.workspace
            .update(cx, |workspace, cx| workspace.sidebar(cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Workspace {
    pub fn new(
        store: Arc<Store>,
        tasks: Vec<AgentTask>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = cx.entity().downgrade();
        let handle = window.window_handle();
        cx.on_system_notification_response(move |response, cx| {
            let Some(id) = response.tag.strip_prefix("fay-task-").map(str::to_owned) else {
                return;
            };
            let _ = handle.update(cx, |_, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.tasks.iter().any(|v| v.task.id() == id) {
                        this.open_conversation(id, window, cx);
                        cx.activate(true);
                        window.activate_window();
                    }
                });
            });
        });
        let (events, receiver) = async_channel::unbounded::<Envelope>();
        let (persist, saves) = mpsc::channel();
        let db = store.clone();
        let errors = events.clone();
        std::thread::spawn(move || {
            for save in saves {
                let result = match save {
                    Persist::Task(task) => db.save(&task),
                    Persist::Index(task) => {
                        // A missing native transcript must not interfere with task persistence.
                        // The search view reports indexing failures when the user refreshes it.
                        let _ = search::index_task(&db, &task);
                        Ok(())
                    }
                    Persist::Flush(done) => {
                        let _ = done.send(());
                        Ok(())
                    }
                    Persist::External(tasks, through, done) => {
                        let result = db.save_external(&tasks, through);
                        let _ = done.send(result.is_ok());
                        result
                    }
                };
                if let Err(error) = result {
                    let _ = errors.send_blocking(Envelope {
                        task_id: String::new(),
                        run: 0,
                        event: Event::Failed(format!("保存任务失败：{error}")),
                    });
                }
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.receive(event, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let workspace = cx.entity();
        let sidebar = cx.new(|cx| Sidebar {
            workspace: workspace.downgrade(),
            _workspace_changed: cx.observe(&workspace, |_, _, cx| cx.notify()),
        });
        let mut this = Self {
            store,
            persist,
            events,
            tasks: vec![],
            selected: None,
            tabs: ConversationTabs::default(),
            tab_scroll: ScrollHandle::new(),
            worktree_filter: None,
            expanded_projects: BTreeSet::new(),
            show_form: false,
            new_options_open: false,
            inbox: false,
            inbox_clock: None,
            archived: false,
            project_filter: None,
            projects_open: true,
            history_importing: false,
            history_status: None,
            external_enabled: false,
            external_changing: true,
            external_status: "正在连接外部 Claude Code…".into(),
            searching: false,
            search_query: cx
                .new(|cx| InputState::new(window, cx).placeholder("搜索名称、描述和对话正文…")),
            search_results: vec![],
            search_revision: 0,
            search_loading: false,
            search_indexing: false,
            search_error: None,
            creating: false,
            error: None,
            repository: cx.new(|cx| InputState::new(window, cx).placeholder("选择本机 Git 仓库")),
            base: cx.new(|cx| InputState::new(window, cx).default_value("HEAD")),
            title: cx.new(|cx| InputState::new(window, cx).placeholder("例如：为登录页添加测试")),
            prompt: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(5)
                    .placeholder("描述你希望 Agent 完成的任务和验收要求…")
            }),
            executable: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(
                        agent::discover(AgentKind::Claude)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    )
                    .placeholder("选择或输入 CLI 可执行文件的绝对路径")
            }),
            agent: AgentKind::Claude,
            focus: cx.focus_handle(),
            puppy: cx.new(PuppyIllustration::new),
            sidebar,
            _subscriptions: vec![],
            notification_retries: vec![],
        };
        for task in tasks {
            this.add_view(task, window, cx);
        }
        this._subscriptions
            .push(cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    for ticket in std::mem::take(&mut this.notification_retries) {
                        this.send_completion_notice(ticket, cx);
                    }
                }
            }));
        this._subscriptions.push(cx.subscribe_in(
            &this.search_query,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.query_search(window, cx),
                InputEvent::PressEnter { .. } => {
                    if let Some((task, _)) = this.search_results.first() {
                        this.open_conversation(task.id().to_owned(), window, cx);
                    }
                }
                _ => {}
            },
        ));
        this.focus.focus(window, cx);
        this.import_history(window, cx);
        this.start_external_monitor(window, cx);
        this
    }

    fn start_external_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let initial = smol::unblock(move || {
                let enabled = external::enabled(store.root());
                let setup = if enabled {
                    std::env::current_exe()
                        .map_err(anyhow::Error::from)
                        .and_then(|exe| {
                            external::configure(store.root(), &external::claude_home(), &exe, true)
                        })
                } else {
                    Ok(())
                };
                (Monitor::new(store).map(Arc::new), enabled, setup)
            })
            .await;
            let (monitor, enabled, setup) = initial;
            let _ = this.update_in(cx, |this, _, cx| {
                this.external_changing = false;
                this.external_enabled = enabled && setup.is_ok();
                this.external_status = match setup {
                    Ok(()) if enabled => "已开启，外部会话会自动进入待处理。".into(),
                    Ok(()) => "已停用外部会话同步。".into(),
                    Err(error) => format!("外部 Claude Code 同步未启用：{error}"),
                };
                if let Err(error) = &monitor {
                    this.external_status = error.to_string();
                }
                cx.notify();
            });
            let Ok(monitor) = monitor else {
                return;
            };
            loop {
                let reader = monitor.clone();
                let batch = smol::unblock(move || -> anyhow::Result<_> {
                    let (through, events) = reader.pending()?;
                    let prepared = events
                        .into_iter()
                        .map(|event| {
                            let task = event.conversation();
                            (event, task)
                        })
                        .collect::<Vec<_>>();
                    Ok((through, prepared))
                })
                .await;
                match batch {
                    Ok((through, events)) if through != 0 => {
                        let received = this.update_in(cx, |this, window, cx| {
                            this.receive_external(through, events, window, cx)
                        });
                        let Ok(Some(done)) = received else {
                            if received.is_err() {
                                break;
                            }
                            smol::Timer::after(std::time::Duration::from_millis(500)).await;
                            continue;
                        };
                        let _ = smol::unblock(move || {
                            done.recv_timeout(std::time::Duration::from_secs(5))
                        })
                        .await;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if this
                            .update_in(cx, |this, _, cx| {
                                this.external_status = format!("外部会话暂时无法同步：{error}");
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                if this.read_with(cx, |_, _| ()).is_err() {
                    break;
                }
                smol::Timer::after(std::time::Duration::from_millis(500)).await;
            }
        })
        .detach();
    }

    fn receive_external(
        &mut self,
        through: i64,
        events: Vec<(ClaudeEvent, AgentTask)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<mpsc::Receiver<bool>> {
        // Archive's final snapshot owns its task until it finishes. Leave the queue intact.
        if self.history_importing
            || self.tasks.iter().any(|v| v.archiving)
            || (!self.external_enabled && !events.is_empty())
        {
            return None;
        }
        let mut changed = std::collections::BTreeSet::new();
        for (event, source) in events {
            let ix = if let Some(ix) = self.tasks.iter().position(|view| event.matches(&view.task))
            {
                ix
            } else {
                self.add_view(source.clone(), window, cx);
                self.tasks.len() - 1
            };
            if self.tasks[ix].task.is_archived()
                || self.tasks[ix]
                    .agent_terminal
                    .as_ref()
                    .is_some_and(|view| !view.read(cx).terminal().closed())
            {
                continue;
            }
            if event.sequence <= self.tasks[ix].task.external_sequence() {
                // Retry the current snapshot if the previous transaction failed; memory
                // advancing does not prove its state and queue cursor reached SQLite.
                changed.insert(ix);
                continue;
            }
            // Process teardown can carry its startup directory, not the latest working cwd.
            if event.status != Status::Interrupted {
                self.tasks[ix].task.refresh_history_metadata(&source);
                self.tasks[ix].task.set_worktree(event.cwd.clone());
            }
            let phase_changed = self.tasks[ix].task.sync_external(
                event.status,
                &event.preview,
                event.sequence,
                event.at_ms,
            );
            if phase_changed || event.status == Status::Running {
                self.tasks[ix].task.record_activity(event.at_ms);
            }
            if self.selected.as_deref() == Some(self.tasks[ix].task.id())
                && !self.show_form
                && !self.searching
                && !self.inbox
            {
                let task = &self.tasks[ix].task;
                self.tabs
                    .open(task, self.tasks.iter().map(|view| &view.task));
                self.worktree_filter = Some(task.checkout().to_path_buf());
                self.project_filter = task.repository().map(PathBuf::from);
            }
            self.tasks[ix].inbox_preview_revision += 1;
            if !event.preview.is_empty() {
                self.tasks[ix].inbox_preview = event.preview.clone();
            }
            self.tasks[ix].archive_preview = None;
            changed.insert(ix);
            if phase_changed && event.status == Status::Completed {
                self.send_completion_notice(Ticket::completed(&self.tasks[ix].task), cx);
            } else if phase_changed && event.status == Status::Waiting {
                self.send_completion_notice(Ticket::waiting(&self.tasks[ix].task), cx);
            }
            if self.selected.as_deref() == Some(self.tasks[ix].task.id())
                && !self.show_form
                && !self.searching
                && !self.inbox
            {
                self.load_archive(ix, window, cx);
            }
        }
        let tasks = changed
            .iter()
            .map(|ix| self.tasks[*ix].task.clone())
            .collect::<Vec<_>>();
        let (done, wait) = mpsc::channel();
        let _ = self
            .persist
            .send(Persist::External(tasks.clone(), through, done));
        for task in tasks {
            let _ = self.persist.send(Persist::Index(task));
        }
        if self.searching {
            self.query_search(window, cx);
        }
        cx.notify();
        Some(wait)
    }

    fn external_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.external_changing {
            return;
        }
        let enabled = !self.external_enabled;
        let body = format!(
            "{}\n\n{}\n\nFay 只同步状态，不会自动批准工具操作。停用时会保留其他应用的 hooks。",
            self.external_status,
            external::claude_home().join("settings.json").display()
        );
        let owner = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let owner = owner.clone();
            dialog
                .confirm()
                .title("外部 Claude Code 同步")
                .child(body.clone())
                .ok_text(if enabled {
                    "启用同步"
                } else {
                    "停用同步"
                })
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.set_external_enabled(enabled, window, cx)
                    });
                    true
                })
        });
    }

    fn set_external_enabled(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.external_changing {
            return;
        }
        self.external_changing = true;
        let root = self.store.root().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || {
                std::env::current_exe()
                    .map_err(anyhow::Error::from)
                    .and_then(|exe| {
                        external::configure(&root, &external::claude_home(), &exe, enabled)
                    })
            })
            .await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.external_changing = false;
                match result {
                    Ok(()) => {
                        this.external_enabled = enabled;
                        this.external_status = if enabled {
                            "已开启，外部会话会自动进入待处理。"
                        } else {
                            "已停用外部会话同步。"
                        }
                        .into();
                    }
                    Err(error) => this.error = Some(format!("无法更改外部会话同步：{error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn index(&self) -> Option<usize> {
        self.selected
            .as_ref()
            .and_then(|id| self.tasks.iter().position(|v| v.task.id() == id))
    }

    fn ordered_tasks(&self) -> Vec<usize> {
        let mut indices: Vec<_> = (0..self.tasks.len()).collect();
        indices.sort_by_key(|ix| std::cmp::Reverse(self.tasks[*ix].task.last_activity_ms()));
        indices
    }

    fn switch_worktree(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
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
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn close_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.tabs.close(id);
        if self.selected.as_deref() == Some(id) {
            if self.show_form || self.searching || self.inbox {
                self.selected = next;
                cx.notify();
                return;
            }
            if let Some(next) = next {
                // Closing a tab never launches a CLI in an automatically selected neighbour.
                let show_form = self.show_form;
                let searching = self.searching;
                let inbox = self.inbox;
                self.select(next, window, cx);
                self.show_form = show_form;
                self.searching = searching;
                self.inbox = inbox;
            } else {
                self.selected = None;
                self.focus.focus(window, cx);
            }
        }
        cx.notify();
    }

    fn cycle_tab(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.adjacent(backwards) {
            self.open_conversation(id, window, cx);
        }
    }

    fn title_bar(&self, window: &Window, cx: &mut Context<Self>) -> TitleBar {
        let visible: Vec<_> = self
            .tabs
            .ids()
            .iter()
            .filter_map(|id| self.tasks.iter().find(|view| view.task.id() == id))
            .collect();
        let selected = visible
            .iter()
            .position(|view| self.selected.as_deref() == Some(view.task.id()));
        let tab_ids: Vec<_> = visible
            .iter()
            .map(|view| view.task.id().to_owned())
            .collect();
        let tabs = tab::TabBar::new("conversation-tabs")
            .small()
            .flex_1()
            .min_w_0()
            .menu(true)
            .max_width(cx.theme().font_size * 16.)
            .track_scroll(&self.tab_scroll)
            .on_click(cx.listener(move |this, index: &usize, window, cx| {
                if let Some(id) = tab_ids.get(*index) {
                    this.open_conversation(id.clone(), window, cx);
                }
            }))
            .when(!self.show_form && !self.searching && !self.inbox, |bar| {
                bar.when_some(selected, |bar, index| bar.selected_index(index))
            })
            .children(visible.iter().map(|view| {
                let id = view.task.id().to_owned();
                let close_id = id.clone();
                let name = view.task.title().to_owned();
                tab::Tab::new()
                    .label(name.clone())
                    .aria_label(format!(
                        "会话标签：{name}，{}，{}{}",
                        view.task.checkout().display(),
                        view.task.status().label(),
                        if view.task.is_unread() {
                            "，未读"
                        } else {
                            ""
                        }
                    ))
                    .prefix(div().flex_shrink_0().when(view.task.is_unread(), |el| {
                        el.child(div().size_1p5().rounded_full().bg(cx.theme().danger))
                    }))
                    .suffix(
                        Button::new(SharedString::from(format!("close-tab-{id}")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .accessibility_label(format!("关闭会话标签：{name}，后台任务继续运行"))
                            .tooltip("关闭标签 · ⌘W，后台任务继续运行")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(&close_id, window, cx);
                            })),
                    )
            }))
            .suffix(
                Button::new("new-tab")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .accessibility_label("新会话标签")
                    .tooltip("在当前项目新建会话 · ⌘N")
                    .on_click(cx.listener(|this, _, window, cx| this.new_conversation(window, cx))),
            );
        TitleBar::new()
            .w_full()
            .pl_0()
            .bg(cx.theme().sidebar)
            .child(
                h_flex()
                    .w_72()
                    .h_full()
                    .flex_shrink_0()
                    .pl_20()
                    .pr_3()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Fay"),
            )
            .child(
                h_flex()
                    // The SDK title bar's inner flex row does not shrink to its viewport.
                    // Bound this row so all opened tabs retain their scroll/menu controls.
                    .w((window.viewport_size().width - window.rem_size() * 18.).max(px(0.)))
                    .flex_shrink_0()
                    .min_w_0()
                    .h_full()
                    .child(tabs),
            )
    }
    fn save_task(&self, ix: usize) {
        let _ = self
            .persist
            .send(Persist::Task(self.tasks[ix].task.clone()));
    }

    fn add_view(&mut self, task: AgentTask, window: &mut Window, cx: &mut Context<Self>) {
        let id = task.id().to_owned();
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false)
                .placeholder("从文件树打开文件")
        });
        let subscription = cx.subscribe(&editor, {
            let id = id.clone();
            move |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(view) = this.tasks.iter_mut().find(|v| v.task.id() == id)
                {
                    view.dirty = view
                        .document
                        .as_ref()
                        .is_some_and(|doc| doc.text() != state.read(cx).value().as_str());
                    cx.notify();
                }
            }
        });
        self._subscriptions.push(subscription);
        self.tasks.push(TaskView {
            agent_terminal: None,
            show_code: false,
            editor,
            tree: cx.new(|cx| TreeState::new(cx)),
            document: None,
            terminal: None,
            files_loading: false,
            file_loading: false,
            saving: false,
            dirty: false,
            archiving: false,
            terminal_run: None,
            archive_preview: None,
            inbox_preview: task.external_preview().unwrap_or_default().to_owned(),
            inbox_preview_revision: 0,
            task,
        });
    }

    fn send_completion_notice(&mut self, ticket: Ticket, cx: &mut Context<Self>) {
        if !self.tasks.iter().any(|view| ticket.current(&view.task)) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = match notifications::authorize().await {
                Ok(()) => {
                    let current = this
                        .update(cx, |this, _| {
                            this.tasks.iter().any(|view| ticket.current(&view.task))
                        })
                        .unwrap_or(false);
                    if !current {
                        return;
                    }
                    notifications::submit(&ticket.notice()).await
                }
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                let task = this
                    .tasks
                    .iter()
                    .find(|view| view.task.id() == ticket.id)
                    .map(|view| &view.task);
                if !task.is_some_and(|task| ticket.current(task)) {
                    // A read/archive racing with submission must not leave a stale notification.
                    // Never dismiss a newer turn's notification sharing the same conversation tag.
                    if task.is_some_and(|task| ticket.same_turn(task)) {
                        cx.dismiss_system_notification(&ticket.notice().tag);
                    }
                    return;
                }
                match result {
                    Ok(()) => {
                        if this
                            .error
                            .as_ref()
                            .is_some_and(|error| error.starts_with("无法发送系统通知："))
                        {
                            this.error = None;
                        }
                    }
                    Err(error) => {
                        this.error = Some(format!("无法发送系统通知：{error}"));
                        this.notification_retries.push(ticket);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn receive(&mut self, envelope: Envelope, window: &mut Window, cx: &mut Context<Self>) {
        if envelope.task_id.is_empty() {
            if let Event::Failed(error) = envelope.event {
                self.error = Some(error);
                cx.notify();
            }
            return;
        }
        let Some(ix) = self.tasks.iter().position(|v| {
            v.task.id() == envelope.task_id
                && v.task.accepts_events(envelope.run)
                && v.terminal_run == Some(envelope.run)
                && !v.archiving
        }) else {
            return;
        };
        let refresh = matches!(
            envelope.event,
            Event::Completed | Event::Failed(_) | Event::Exited(_)
        );
        let refresh_preview = refresh || matches!(envelope.event, Event::Waiting);
        let before = self.tasks[ix].task.status();
        let running = matches!(envelope.event, Event::Running);
        let mut completed = false;
        match envelope.event {
            Event::Running => self.tasks[ix].task.transition(Status::Running),
            Event::Waiting => {
                if self.tasks[ix].task.status() != Status::Completed {
                    self.tasks[ix].task.transition(Status::Waiting);
                }
            }
            Event::Session(id) => self.tasks[ix].task.set_session(id),
            Event::Completed => {
                completed = self.tasks[ix].task.complete();
            }
            Event::Failed(error) => {
                self.tasks[ix].task.transition(Status::Failed);
                self.error = Some(error);
            }
            Event::Exited(success) => {
                if !matches!(
                    self.tasks[ix].task.status(),
                    Status::Completed | Status::Interrupted
                ) {
                    self.tasks[ix].task.transition(if success {
                        Status::Interrupted
                    } else {
                        Status::Failed
                    });
                }
            }
        }
        if running || self.tasks[ix].task.status() != before {
            self.tasks[ix].task.record_activity_now();
        }
        if completed {
            self.send_completion_notice(Ticket::completed(&self.tasks[ix].task), cx);
        } else if self.tasks[ix].task.status() == Status::Waiting && before != Status::Waiting {
            self.send_completion_notice(Ticket::waiting(&self.tasks[ix].task), cx);
        }
        self.save_task(ix);
        if refresh {
            let _ = self
                .persist
                .send(Persist::Index(self.tasks[ix].task.clone()));
            if self.searching {
                self.refresh_search_index(window, cx);
            }
            if self.tasks[ix].show_code {
                self.refresh_files(envelope.task_id, window, cx);
            }
        }
        if refresh_preview && self.inbox {
            self.refresh_inbox_previews(window, cx);
        }
        cx.notify();
    }

    fn pick_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择 Git 仓库".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = result.await
                && let Some(path) = paths.first()
            {
                let path = path.clone();
                let path =
                    smol::unblock(move || history::repository_for(&path).unwrap_or(path)).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.project_filter = Some(path.clone());
                    this.repository.update(cx, |state, cx| {
                        state.set_value(path.to_string_lossy().into_owned(), window, cx)
                    });
                    this.error = None;
                    this.prompt.read(cx).focus_handle(cx).focus(window, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn create_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating || self.tasks.iter().any(|view| view.archiving) {
            return;
        }
        let repository = PathBuf::from(self.repository.read(cx).value().trim());
        let prompt = self.prompt.read(cx).value().trim().to_owned();
        let title = conversation_title(&self.title.read(cx).value(), &prompt);
        let executable = PathBuf::from(self.executable.read(cx).value().trim());
        let base = self.base.read(cx).value().trim().to_owned();
        let base = if base.is_empty() {
            "HEAD".to_owned()
        } else {
            base
        };
        if prompt.is_empty() || repository.as_os_str().is_empty() {
            self.error = Some(
                if repository.as_os_str().is_empty() {
                    "从左侧选择项目，或添加本地仓库。"
                } else {
                    "写下这次想让 Agent 完成的任务。"
                }
                .into(),
            );
            cx.notify();
            return;
        }
        if !agent::executable(&executable) {
            self.new_options_open = true;
            self.error = Some(format!(
                "没有找到可执行的 {}，请先安装或填写正确路径。",
                self.agent.label()
            ));
            cx.notify();
            return;
        }
        self.creating = true;
        self.error = None;
        let mut task = AgentTask::new(title, prompt, repository.clone(), self.agent, executable);
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || -> anyhow::Result<AgentTask> {
                let path =
                    worktree::create(&repository, &base, task.branch(), &worktree::default_root())?;
                task.set_worktree(path);
                history::resolve_locations(std::slice::from_mut(&mut task));
                Ok(task)
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.creating = false;
                match result {
                    Ok(task) => {
                        let id = task.id().to_owned();
                        this.add_view(task, window, cx);
                        this.select(id, window, cx);
                        this.show_form = false;
                        this.inbox = false;
                        this.archived = false;
                        let ix = this.tasks.len() - 1;
                        this.save_task(ix);
                        this.run(ix, window, cx);
                        this.title.update(cx, |s, cx| s.set_value("", window, cx));
                        this.prompt.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn new_directory_conversation(
        &mut self,
        directory: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.creating || self.tasks.iter().any(|view| view.archiving) {
            return;
        }
        let executable = PathBuf::from(self.executable.read(cx).value().trim());
        if !agent::executable(&executable) {
            self.error = Some(format!(
                "没有找到可执行的 {}，请在新会话的高级设置中填写正确路径。",
                self.agent.label()
            ));
            cx.notify();
            return;
        }
        self.creating = true;
        self.error = None;
        let agent = self.agent;
        cx.spawn_in(window, async move |this, cx| {
            let result =
                smol::unblock(move || directory_conversation(&directory, agent, executable)).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.creating = false;
                match result {
                    Ok(task) => {
                        let id = task.id().to_owned();
                        this.add_view(task, window, cx);
                        this.select(id.clone(), window, cx);
                        this.inbox = false;
                        this.show_form = false;
                        this.searching = false;
                        this.archived = false;
                        if let Some(ix) = this.tasks.iter().position(|view| view.task.id() == id) {
                            this.save_task(ix);
                            this.run(ix, window, cx);
                        }
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn run(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tasks[ix].task.is_archived() || self.tasks[ix].archiving {
            return;
        }
        if self.tasks[ix]
            .agent_terminal
            .as_ref()
            .is_some_and(|view| !view.read(cx).terminal().closed())
        {
            return;
        }
        if self.tasks[ix].task.imported()
            && self.tasks[ix].task.agent() == AgentKind::Claude
            && self.tasks[ix].task.transcript().is_some_and(|path| {
                std::fs::metadata(path)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            })
        {
            self.error = Some(
                "原 Claude Code 会话文件已不存在，无法恢复 CLI；已保存的正文仍可查看。".into(),
            );
            self.load_archive(ix, window, cx);
            cx.notify();
            return;
        }
        self.tasks[ix].terminal_run = None;
        self.tasks[ix].task.start();
        self.save_task(ix);
        let task = self.tasks[ix].task.clone();
        match agent::launch(
            &task,
            self.store.root(),
            self.events.clone(),
            crate::components::terminal_view::palette(cx.theme()),
        ) {
            Ok(terminal) => {
                let view = cx.new(|cx| TerminalView::new(terminal, window, cx));
                // A return key goes straight to the CLI; this only updates the sidebar's activity state.
                let id = task.id().to_owned();
                let run = task.run();
                self._subscriptions.push(cx.subscribe(
                    &view,
                    move |this, _, _: &crate::components::terminal_view::Submitted, cx| {
                        if let Some(ix) = this.tasks.iter().position(|v| {
                            v.task.id() == id
                                && v.task.accepts_events(run)
                                && v.terminal_run == Some(run)
                                && !v.archiving
                        }) {
                            this.tasks[ix].task.record_input();
                            this.save_task(ix);
                            cx.notify();
                        }
                    },
                ));
                view.read(cx).focus_handle().focus(window, cx);
                self.tasks[ix].terminal_run = Some(task.run());
                self.tasks[ix].agent_terminal = Some(view);
            }
            Err(error) => {
                self.tasks[ix].task.transition(Status::Failed);
                self.error = Some(error.to_string());
                self.save_task(ix);
            }
        }
        cx.notify();
    }

    fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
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

    fn open_conversation(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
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

    fn open_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.worktree_filter = None;
        self.inbox = true;
        self.archived = false;
        self.project_filter = None;
        self.searching = false;
        self.show_form = false;
        self.focus.focus(window, cx);
        // One timer for the visible inbox, never one timer or CLI per conversation.
        self.inbox_clock = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                smol::Timer::after(std::time::Duration::from_secs(60)).await;
                let visible = this.update_in(cx, |this, window, cx| {
                    if this.inbox && window.is_window_active() {
                        cx.notify();
                    }
                    this.inbox
                });
                if !matches!(visible, Ok(true)) {
                    break;
                }
            }
        }));
        self.refresh_inbox_previews(window, cx);
        cx.notify();
    }

    fn set_pending(&mut self, id: &str, pending: bool, cx: &mut Context<Self>) {
        let Some(ix) = self
            .tasks
            .iter()
            .position(|view| view.task.id() == id && !view.archiving)
        else {
            return;
        };
        if pending {
            self.tasks[ix].task.mark_pending();
        } else {
            self.tasks[ix].task.mark_handled();
            cx.dismiss_system_notification(&format!("fay-task-{id}"));
        }
        self.save_task(ix);
        cx.notify();
    }

    fn pending_action(&self, ix: usize, cx: &mut Context<Self>) -> Button {
        let task = &self.tasks[ix].task;
        let id = task.id().to_owned();
        let pending = task.needs_attention();
        Button::new(SharedString::from(format!("pending-action-{id}")))
            .ghost()
            .small()
            .label(if pending {
                "标记已处理"
            } else {
                "加入待处理"
            })
            .disabled(self.tasks[ix].archiving || task.is_archived())
            .on_click(cx.listener(move |this, _, _, cx| this.set_pending(&id, !pending, cx)))
    }

    fn refresh_inbox_previews(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tasks: Vec<_> = self
            .tasks
            .iter_mut()
            .filter(|view| view.task.needs_attention() && !view.archiving)
            .map(|view| {
                view.inbox_preview_revision += 1;
                (view.task.clone(), view.inbox_preview_revision)
            })
            .collect();
        if tasks.is_empty() {
            return;
        }
        let root = self.store.root().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let previews = smol::unblock(move || {
                tasks
                    .into_iter()
                    .filter_map(|(task, revision)| {
                        task.external_preview()
                            .map(str::to_owned)
                            .or_else(|| search::preview_task(&root, &task).ok().flatten())
                            .map(|preview| (task.id().to_owned(), task.run(), revision, preview))
                    })
                    .collect::<Vec<_>>()
            })
            .await;
            let _ = this.update_in(cx, |this, _, cx| {
                for (id, run, revision, preview) in previews {
                    if let Some(view) = this.tasks.iter_mut().find(|view| {
                        view.task.id() == id
                            && view.task.run() == run
                            && view.inbox_preview_revision == revision
                    }) {
                        view.inbox_preview = preview;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn inbox_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let now_ms = chrono::Local::now().timestamp_millis();
        let mut pending: Vec<_> = self
            .tasks
            .iter()
            .filter(|view| view.task.needs_attention())
            .collect();
        pending.sort_by_key(|view| {
            (
                std::cmp::Reverse(view.task.is_unread()),
                std::cmp::Reverse(view.task.last_activity_ms()),
            )
        });
        let unread = pending.iter().filter(|view| view.task.is_unread()).count();
        v_flex()
            .size_full()
            .min_h_0()
            .p_6()
            .gap_4()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_2()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("待处理"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{} 个待处理会话，{} 个未读",
                                        pending.len(),
                                        unread
                                    )),
                            ),
                    )
                    .child(
                        Button::new("leave-inbox")
                            .ghost()
                            .label("所有未归档会话")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.inbox = false;
                                this.focus.focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("inbox-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_3()
                    .children(pending.iter().map(|view| {
                        let task = &view.task;
                        let id = task.id().to_owned();
                        let handled_id = id.clone();
                        let project = task
                            .repository()
                            .and_then(Path::file_name)
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "无项目".into());
                        let reply = if view.inbox_preview.is_empty() {
                            "暂无回复"
                        } else {
                            &view.inbox_preview
                        };
                        let updated = status::local_time(task.last_activity_ms());
                        let waiting = status::waiting_time(task.attention_since_ms(), now_ms);
                        let details = format!(
                            "{}\n最新回复：{reply}\n会话目录：{}\nWorktree：{}\n最后更新：{updated}\n{waiting}",
                            task.title(),
                            task.worktree().display(),
                            task.checkout().display(),
                        );
                        v_flex()
                            .w_full()
                            .border_1()
                            .border_color(cx.theme().border)
                            .rounded_lg()
                            .child(Button::new(SharedString::from(format!("inbox-task-{id}")))
                            .ghost()
                            .w_full()
                            .h_auto()
                            .p_4()
                            .accessibility_label(format!("打开待处理会话：{details}"))
                            .tooltip(details)
                            .child(
                                v_flex()
                                    .w_full()
                                    .min_w_0()
                                    .gap_3()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .min_w_0()
                                            .gap_3()
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .text_left()
                                                            .line_clamp(2)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .child(task.title().to_owned()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_left()
                                                            .text_xs()
                                                            .text_color(cx.theme().muted_foreground)
                                                            .child(format!("{} · {project}", task.agent().label())),
                                                    ),
                                            )
                                            .when(task.is_unread(), |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_xs()
                                                        .text_color(cx.theme().danger)
                                                        .child("未读"),
                                                )
                                            })
                                            .when(!task.is_unread(), |el| {
                                                el.child(div().text_xs().text_color(cx.theme().muted_foreground).child("已查看 · 待处理"))
                                            })
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_md()
                                                    .bg(cx.theme().muted)
                                                    .child(status::status(task.status(), cx.theme())),
                                            )
                                            .child(
                                                Icon::new(IconName::ChevronRight)
                                                    .size_4()
                                                    .text_color(cx.theme().muted_foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .text_left()
                                            .text_sm()
                                            .line_clamp(3)
                                            .child(format!("最新回复：{reply}")),
                                    )
                                    .child(
                                        v_flex()
                                            .w_full()
                                            .min_w_0()
                                            .gap_1()
                                            .text_left()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(
                                                div()
                                                    .w_full()
                                                    .truncate()
                                                    .child(format!("会话目录：{}", task.worktree().display())),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .truncate()
                                                    .child(format!("Worktree：{}", task.checkout().display())),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_wrap()
                                                    .gap_x_4()
                                                    .gap_y_1()
                                                    .child(format!("最后更新：{updated}"))
                                                    .child(
                                                        div()
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(cx.theme().foreground)
                                                            .child(waiting),
                                                    ),
                                            ),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_conversation(id.clone(), window, cx);
                            })))
                            .child(h_flex().px_4().pb_3().justify_end().child(
                                Button::new(SharedString::from(format!("handle-inbox-{handled_id}")))
                                    .ghost().small().label("标记已处理")
                                    .on_click(cx.listener(move |this, _, _, cx| this.set_pending(&handled_id, false, cx)))
                            ))
                    }))
                    .when(pending.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .gap_3()
                                .py_12()
                                .child(
                                    Icon::new(IconName::Inbox)
                                        .size_8()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("暂无待处理会话"),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("需要关注的会话会显示在这里。"),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.searching = true;
        self.show_form = false;
        self.search_query
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.search_query
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        self.query_search(window, cx);
        self.refresh_search_index(window, cx);
    }

    fn new_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        self.searching = false;
        self.show_form = true;
        self.worktree_filter = None;
        self.inbox = false;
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

    fn import_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_importing || self.tasks.iter().any(|v| v.archiving) {
            return;
        }
        self.history_importing = true;
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || -> anyhow::Result<_> {
                let discovered = history::discover()?;
                let added = store.import_conversations(discovered.sessions())?;
                let mut tasks = store.load_snapshot()?;
                history::resolve_locations(&mut tasks);
                Ok((tasks, added, discovered.skipped()))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.history_importing = false;
                match result {
                    Ok((tasks, added, skipped)) => {
                        let stored_ids: BTreeSet<_> = tasks.iter().map(|task| task.id()).collect();
                        this.tasks.retain(|view| {
                            stored_ids.contains(view.task.id())
                                || !view.task.imported()
                                || view.task.is_external()
                                || view
                                    .agent_terminal
                                    .as_ref()
                                    .is_some_and(|terminal| !terminal.read(cx).terminal().closed())
                        });
                        this.tabs.sync(this.tasks.iter().map(|view| &view.task));
                        if this
                            .selected
                            .as_ref()
                            .is_some_and(|id| !this.tasks.iter().any(|view| view.task.id() == id))
                        {
                            this.selected = None;
                        }
                        let mut known: std::collections::BTreeSet<_> =
                            this.tasks.iter().map(|v| v.task.id().to_owned()).collect();
                        for task in &tasks {
                            if known.insert(task.id().to_owned()) {
                                this.add_view(task.clone(), window, cx);
                            } else if task.imported()
                                && let Some(view) = this
                                    .tasks
                                    .iter_mut()
                                    .find(|view| view.task.id() == task.id())
                                && view
                                    .agent_terminal
                                    .as_ref()
                                    .is_none_or(|terminal| terminal.read(cx).terminal().closed())
                            {
                                view.task.refresh_history_metadata(task);
                                view.task.sync_history_activity(task);
                            } else if let Some(view) = this
                                .tasks
                                .iter_mut()
                                .find(|view| view.task.id() == task.id())
                            {
                                view.task.sync_history_activity(task);
                            }
                        }
                        let order: BTreeMap<_, _> =
                            tasks.iter().enumerate().map(|(i, t)| (t.id(), i)).collect();
                        this.tasks
                            .sort_by_key(|v| order.get(v.task.id()).copied().unwrap_or(usize::MAX));
                        if !this.show_form
                            && !this.searching
                            && !this.inbox
                            && let Some(task) = this.index().map(|ix| this.tasks[ix].task.clone())
                        {
                            this.tabs
                                .open(&task, this.tasks.iter().map(|view| &view.task));
                            if this.worktree_filter.is_some() {
                                this.worktree_filter = Some(task.checkout().to_path_buf());
                            }
                            this.project_filter = task.repository().map(PathBuf::from);
                        }
                        this.history_status = Some(if skipped == 0 {
                            format!("本机会话已同步 · 新增 {added} 个")
                        } else {
                            format!("新增 {added} 个会话 · {skipped} 条记录无法读取")
                        });
                        this.refresh_search_index(window, cx);
                    }
                    Err(error) => this.history_status = Some(format!("导入失败：{error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh_search_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_indexing {
            return;
        }
        self.search_indexing = true;
        self.search_error = None;
        let tasks: Vec<_> = self.tasks.iter().map(|view| view.task.clone()).collect();
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let failures = smol::unblock(move || {
                tasks
                    .iter()
                    .filter(|task| search::index_task(&store, task).is_err())
                    .count()
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.search_indexing = false;
                if failures > 0 {
                    this.search_error = Some(format!(
                        "{failures} 个会话的正文暂时无法更新，仍可搜索已保存的内容。"
                    ));
                }
                if this.searching {
                    this.query_search(window, cx);
                }
                if this.inbox {
                    this.refresh_inbox_previews(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn query_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_revision += 1;
        let revision = self.search_revision;
        let query = self.search_query.read(cx).value().to_string();
        self.search_loading = true;
        self.search_results.clear();
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            if !query.trim().is_empty() {
                smol::Timer::after(std::time::Duration::from_millis(150)).await;
            }
            let current = this
                .read_with(cx, |this, _| {
                    this.search_revision == revision && this.searching
                })
                .unwrap_or(false);
            if !current {
                return;
            }
            let result = smol::unblock(move || store.search(&query)).await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.search_revision != revision {
                    return;
                }
                this.search_loading = false;
                match result {
                    Ok(results) => this.search_results = results,
                    Err(error) => this.search_error = Some(format!("搜索失败：{error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.searching = false;
        if self.inbox {
            self.focus.focus(window, cx);
        } else if let Some(id) = self.selected.clone() {
            self.select(id, window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn search_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let empty = self.search_query.read(cx).value().trim().is_empty();
        v_flex()
            .key_context("ConversationSearch")
            .size_full()
            .gap_4()
            .p_6()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("搜索会话"),
                    )
                    .child(
                        Button::new("refresh-search")
                            .ghost()
                            .label("更新正文")
                            .disabled(self.search_indexing)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.refresh_search_index(window, cx)
                            })),
                    )
                    .child(
                        Button::new("close-search")
                            .ghost()
                            .label(if self.inbox {
                                "返回待处理"
                            } else {
                                "返回会话"
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_search(window, cx)),
                            ),
                    ),
            )
            .child(
                Input::new(&self.search_query)
                    .aria_label("搜索所有会话")
                    .prefix(Icon::new(IconName::Search)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(if self.search_loading {
                        if empty {
                            "正在加载最近会话…"
                        } else {
                            "正在搜索…"
                        }
                        .to_owned()
                    } else if empty {
                        format!(
                            "最近 {} 个会话 · 输入关键词搜索全部历史",
                            self.search_results.len()
                        )
                    } else if self.search_indexing {
                        "正在更新本机会话正文…".to_owned()
                    } else {
                        format!(
                            "找到 {} 个会话{}",
                            self.search_results.len(),
                            if self.search_results.len() == 100 {
                                "，最多显示 100 条，请缩小搜索范围"
                            } else {
                                ""
                            }
                        )
                    }),
            )
            .when_some(self.search_error.clone(), |el, error| {
                el.child(div().text_sm().text_color(cx.theme().warning).child(error))
            })
            .child(
                v_flex()
                    .id("search-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_3()
                    .children(self.search_results.iter().map(|(task, excerpt)| {
                        let id = task.id().to_owned();
                        let project = task
                            .repository()
                            .and_then(Path::file_name)
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "无项目".into());
                        v_flex()
                            .gap_2()
                            .p_3()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(
                                h_flex()
                                    .gap_3()
                                    .child(
                                        Button::new(SharedString::from(format!("search-{id}")))
                                            .ghost()
                                            .label(task.title().to_owned())
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_conversation(id.clone(), window, cx)
                                            })),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!(
                                                "{}{}",
                                                task.agent().label(),
                                                if task.is_finished() {
                                                    " · 已完成并归档"
                                                } else if task.is_archived() {
                                                    " · 已归档"
                                                } else {
                                                    ""
                                                }
                                            )),
                                    ),
                            )
                            .when(!excerpt.is_empty(), |el| {
                                el.child(div().text_sm().child(excerpt.clone()))
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{project} · {} · 更新于 {}",
                                        task.branch(),
                                        status::local_time(task.last_activity_ms())
                                    )),
                            )
                    }))
                    .when(
                        !self.search_loading
                            && !self.search_indexing
                            && self.search_results.is_empty(),
                        |el| {
                            el.child(div().py_6().child(if empty {
                                "暂无历史会话"
                            } else {
                                "没有找到匹配的会话"
                            }))
                        },
                    ),
            )
            .into_any_element()
    }

    fn refresh_files(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.tasks.iter_mut().find(|v| v.task.id() == id) else {
            return;
        };
        if view.files_loading || view.archiving || view.task.is_archived() {
            return;
        }
        view.files_loading = true;
        let path = view.task.worktree().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || worktree::files(&path)).await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(view) = this.tasks.iter_mut().find(|v| v.task.id() == id) {
                    view.files_loading = false;
                    match result {
                        Ok(files) => view.tree.update(cx, |tree, cx| {
                            tree.set_items(file_items(&files, Path::new("")), cx)
                        }),
                        Err(error) => this.error = Some(error.to_string()),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_file(
        &mut self,
        id: String,
        relative: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.tasks.iter_mut().find(|v| v.task.id() == id) else {
            return;
        };
        if view.dirty {
            self.error = Some("当前文件有未保存的编辑。请先保存，或点击“放弃编辑”。".into());
            cx.notify();
            return;
        }
        if view.file_loading || view.saving || view.archiving || view.task.is_archived() {
            return;
        }
        view.file_loading = true;
        let root = view.task.worktree().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || Document::open(&root, &relative)).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(view) = this.tasks.iter_mut().find(|v| v.task.id() == id) {
                    view.file_loading = false;
                    match result {
                        Ok(document) => {
                            let language = match document
                                .path()
                                .extension()
                                .and_then(|s| s.to_str())
                                .unwrap_or("")
                            {
                                "rs" => "rust",
                                "ts" | "tsx" => "typescript",
                                "toml" => "toml",
                                "md" => "markdown",
                                _ => "plain_text",
                            };
                            view.editor.update(cx, |state, cx| {
                                state.set_highlighter(language, cx);
                                state.set_value(document.text(), window, cx);
                            });
                            view.document = Some(document);
                            view.dirty = false;
                        }
                        Err(error) => this.error = Some(error.to_string()),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn save_file(&mut self, _: &SaveFile, _: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index() else {
            return;
        };
        let view = &mut self.tasks[ix];
        if view.saving || view.archiving || view.task.is_archived() {
            return;
        }
        let Some(mut document) = view.document.clone() else {
            return;
        };
        let value = view.editor.read(cx).value().to_string();
        let id = view.task.id().to_owned();
        view.saving = true;
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || document.save(&value).map(|_| document)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(view) = this.tasks.iter_mut().find(|v| v.task.id() == id) {
                    view.saving = false;
                    match result {
                        Ok(doc) => {
                            view.dirty = view.editor.read(cx).value().as_str() != doc.text();
                            view.document = Some(doc);
                            this.error = None;
                        }
                        Err(error) => this.error = Some(error.to_string()),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index() else {
            return;
        };
        let id = self.tasks[ix].task.id().to_owned();
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let id = id.clone();
            let view = view.clone();
            dialog
                .confirm()
                .title("放弃未保存的编辑？")
                .child("磁盘上的文件会保留，编辑器将重新读取该文件。")
                .ok_text("放弃编辑")
                .cancel_text("继续编辑")
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if let Some(ix) = this.tasks.iter().position(|v| v.task.id() == id) {
                            this.tasks[ix].dirty = false;
                            if let Some(doc) = &this.tasks[ix].document {
                                let relative = doc
                                    .path()
                                    .strip_prefix(this.tasks[ix].task.worktree())
                                    .unwrap_or(doc.path())
                                    .to_path_buf();
                                this.open_file(id.clone(), relative, window, cx);
                            }
                        }
                    });
                    true
                })
        });
    }

    fn open_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index() else {
            return;
        };
        if self.tasks[ix].terminal.is_some()
            || self.tasks[ix].archiving
            || self.tasks[ix].task.is_archived()
        {
            return;
        }
        let path = self.tasks[ix].task.worktree().to_path_buf();
        match fay::terminal::Terminal::open(
            &path,
            crate::components::terminal_view::palette(cx.theme()),
        ) {
            Ok(terminal) => {
                self.tasks[ix].terminal =
                    Some(cx.new(|cx| TerminalView::new(Arc::new(terminal), window, cx)))
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tasks.iter().any(|v| v.archiving) {
            self.error = Some("正在归档会话，请完成后再退出。".into());
            cx.notify();
            return;
        }
        let active = self.tasks.iter().any(|v| {
            [&v.agent_terminal, &v.terminal]
                .into_iter()
                .flatten()
                .any(|t| !t.read(cx).terminal().closed())
        });
        let dirty = self.tasks.iter().any(|v| v.dirty);
        if !active && !dirty {
            self.finish_quit(cx);
            return;
        }
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            dialog.confirm().title("退出 fay？")
                .child("正在运行的 Agent 和终端会停止，未保存的编辑会丢失。任务、会话记录和 worktree 会保留。")
                .ok_text("停止任务并退出").cancel_text("继续工作")
                .on_ok(move |_, _, cx| { let _ = view.update(cx, |this, cx| this.finish_quit(cx)); true })
        });
    }

    fn finish_quit(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.tasks.len() {
            if self.tasks[ix].task.status().active() && !self.tasks[ix].task.is_external() {
                self.tasks[ix].task.transition(Status::Interrupted);
            }
            self.save_task(ix);
        }
        let terminals: Vec<_> = self
            .tasks
            .iter()
            .flat_map(|view| [&view.terminal, &view.agent_terminal])
            .flatten()
            .map(|view| view.read(cx).terminal())
            .collect();
        let (done, wait) = mpsc::channel();
        let _ = self.persist.send(Persist::Flush(done));
        cx.spawn(async move |_, cx| {
            let _ = smol::unblock(move || {
                for terminal in terminals {
                    terminal.shutdown();
                }
                wait.recv_timeout(std::time::Duration::from_secs(3))
            })
            .await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    fn request_archive(&mut self, closure: Closure, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index() else {
            return;
        };
        if self.tasks[ix].task.is_archived() || self.tasks.iter().any(|v| v.archiving) {
            return;
        }
        if closure == Closure::Completed && !self.tasks[ix].task.imported() {
            let id = self.tasks[ix].task.id().to_owned();
            let title = self.tasks[ix].task.title().to_owned();
            let path = self.tasks[ix].task.worktree().display().to_string();
            let message = if self.tasks[ix].task.uses_existing_directory() {
                format!(
                    "{title}\n\nFay 会停止这个会话的终端，并归档会话。原目录、文件和 Git 分支都会保留：\n{path}"
                )
            } else {
                format!(
                    "{title}\n\nFay 会停止这个会话的终端，并清理其独占 worktree：\n{path}\n\n对话记录和 Git 分支会保留。共享目录不会删除；未提交或被忽略的文件会阻止清理。"
                )
            };
            let owner = cx.entity().downgrade();
            window.open_alert_dialog(cx, move |dialog, _, _| {
                let owner = owner.clone();
                let id = id.clone();
                dialog
                    .confirm()
                    .title("完成并归档会话？")
                    .child(message.clone())
                    .ok_text("完成并归档")
                    .cancel_text("取消")
                    .on_ok(move |_, window, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.archive_conversation(id.clone(), closure, window, cx)
                        });
                        true
                    })
            });
        } else {
            self.archive_conversation(self.tasks[ix].task.id().to_owned(), closure, window, cx);
        }
    }

    fn archive_conversation(
        &mut self,
        id: String,
        closure: Closure,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.tasks.iter().position(|v| v.task.id() == id) else {
            return;
        };
        if self.tasks[ix].task.is_archived() || self.tasks.iter().any(|v| v.archiving) {
            return;
        }
        if self.history_importing || self.creating {
            self.error = Some("请等待会话同步或创建完成后再归档。".into());
            cx.notify();
            return;
        }
        if self.tasks[ix].dirty || self.tasks[ix].saving || self.tasks[ix].file_loading {
            self.error = Some("请先保存或放弃当前编辑，并等待文件操作完成后再归档。".into());
            cx.notify();
            return;
        }
        self.tasks[ix].archiving = true;
        self.error = None;
        self.history_status = None;
        let terminals: Vec<_> = [&self.tasks[ix].agent_terminal, &self.tasks[ix].terminal]
            .into_iter()
            .flatten()
            .map(|view| view.read(cx).terminal())
            .collect();
        let task = self.tasks[ix].task.clone();
        let peers: Vec<_> = self.tasks.iter().map(|v| v.task.clone()).collect();
        let store = self.store.clone();
        let (done, wait) = mpsc::channel();
        let _ = self.persist.send(Persist::Flush(done));
        cx.dismiss_system_notification(&format!("fay-task-{id}"));
        cx.spawn_in(window, async move |this, cx| {
            let (result, final_task) = smol::unblock(move || {
                let mut task = task;
                let result = (|| -> anyhow::Result<(bool, Option<String>)> {
                    // Flush old saves and reject late process events while the conversation closes.
                    wait.recv_timeout(std::time::Duration::from_secs(5))?;
                    for terminal in terminals {
                        terminal.shutdown();
                        anyhow::ensure!(
                            terminal.exit_success().is_some(),
                            "终端尚未停止，worktree 已保留。"
                        );
                    }
                    search::capture_session(store.root(), &mut task)?;
                    // A missing native file must not erase previously indexed messages.
                    let _ = search::index_task(&store, &task);
                    task.archive(closure);
                    // Persist first: a crash during cleanup must never reopen a removed directory.
                    if let Err(error) = store.save(&task) {
                        task.unarchive();
                        return Err(error);
                    }
                    let removed = if closure == Closure::Completed {
                        match worktree::remove_for_completion(
                            &task,
                            &peers,
                            &worktree::default_root(),
                            &store.root().join("worktrees"),
                        ) {
                            Ok(removed) => removed,
                            Err(error) => {
                                if std::fs::symlink_metadata(task.worktree()).is_err_and(|error| {
                                    error.kind() == std::io::ErrorKind::NotFound
                                }) {
                                    return Ok((
                                        true,
                                        Some(format!(
                                            "会话已归档，目录已移除，但 Git 清理报告错误：{error}"
                                        )),
                                    ));
                                }
                                task.unarchive();
                                task.transition(Status::Interrupted);
                                store.save(&task)?;
                                return Err(error);
                            }
                        }
                    } else {
                        false
                    };
                    Ok((removed, None))
                })();
                (result, task)
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(ix) = this.tasks.iter().position(|v| v.task.id() == id) {
                    this.tasks[ix].archiving = false;
                    this.tasks[ix].task = final_task;
                    match result {
                        Ok((removed, warning)) => {
                            this.error = warning;
                            this.tasks[ix].terminal_run = None;
                            this.tasks[ix].agent_terminal = None;
                            this.tasks[ix].terminal = None;
                            this.tasks[ix].document = None;
                            this.tasks[ix].show_code = false;
                            this.tasks[ix].archive_preview = None;
                            this.history_status = Some(
                                if removed {
                                    "会话已完成并归档，worktree 已删除，Git 分支已保留。"
                                } else {
                                    "会话已归档，原目录已保留。"
                                }
                                .into(),
                            );
                            if this.selected.as_deref() == Some(id.as_str()) {
                                this.archived = true;
                                this.inbox = false;
                                this.project_filter = None;
                                this.focus.focus(window, cx);
                                this.load_archive(ix, window, cx);
                            }
                            if this.searching {
                                this.query_search(window, cx);
                            }
                        }
                        Err(error) => {
                            this.tasks[ix].task.transition(Status::Interrupted);
                            this.error = Some(format!("未能归档：{error}"));
                            this.save_task(ix);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_archive(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tasks[ix].archive_preview.is_some() {
            return;
        }
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(false)
                .soft_wrap(true)
        });
        editor.update(cx, |state, cx| {
            state.set_value("正在读取已保存的对话…", window, cx)
        });
        self.tasks[ix].archive_preview = Some(editor.clone());
        let store = self.store.clone();
        let task = self.tasks[ix].task.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || {
                if task.is_external() {
                    let _ = search::index_task(&store, &task);
                }
                store.conversation_text(task.id()).map(|text| {
                    text.filter(|s| !s.is_empty()).unwrap_or_else(|| {
                        format!(
                            "{}\n\n{}",
                            task.prompt(),
                            task.external_preview().unwrap_or("暂无保存的对话正文。")
                        )
                    })
                })
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(text) => editor.update(cx, |state, cx| state.set_value(text, window, cx)),
                    Err(error) => {
                        editor.update(cx, |state, cx| {
                            state.set_value("无法读取已保存的对话。", window, cx)
                        });
                        this.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn unarchive_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index() else {
            return;
        };
        if !self.tasks[ix].task.is_archived() {
            return;
        }
        if !self.tasks[ix].task.worktree().is_dir() {
            self.error =
                Some("原 worktree 已删除。已归档的对话仍可查看和搜索；请新建会话继续工作。".into());
            cx.notify();
            return;
        }
        self.tasks[ix].task.unarchive();
        self.save_task(ix);
        self.archived = false;
        self.error = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn archived_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .px_4()
                    .py_3()
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(view.task.title().to_owned()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(if view.task.is_finished() {
                                        "已完成并归档 · 对话记录只读"
                                    } else {
                                        "已归档 · 对话记录只读"
                                    }),
                            ),
                    )
                    .child(
                        Button::new("unarchive-conversation")
                            .outline()
                            .small()
                            .label("取消归档")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.unarchive_conversation(window, cx)
                            })),
                    ),
            )
            .child(div().flex_1().min_h_0().p_4().when_some(
                view.archive_preview.clone(),
                |el, editor| {
                    el.child(
                        Editor::new(&editor)
                            .readonly(true)
                            .bordered(false)
                            .h(relative(1.))
                            .aria_label("已归档对话正文"),
                    )
                },
            ))
            .into_any_element()
    }

    fn conversation_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        let id = view.task.id().to_owned();
        let status = view.task.status();
        let selected =
            self.selected.as_deref() == Some(id.as_str()) && !self.show_form && !self.searching;
        div()
            .px_3()
            .py_0p5()
            .child(
                Button::new(SharedString::from(format!("task-{id}")))
                    .ghost()
                    .w_full()
                    .selected(selected)
                    .accessibility_label(format!(
                        "{}，{}{}",
                        view.task.title(),
                        view.task.agent().label(),
                        if view.task.is_unread() {
                            "，未读"
                        } else {
                            ""
                        }
                    ))
                    .tooltip(format!(
                        "{}\n{} · {}\n{}",
                        view.task.title(),
                        view.task.agent().label(),
                        status.label(),
                        view.task.branch()
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_left()
                                    .truncate()
                                    .when(view.task.is_unread(), |el| {
                                        el.font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .child(view.task.title().to_owned()),
                            )
                            .when(view.task.is_unread(), |el| {
                                el.child(
                                    div()
                                        .size_1p5()
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(cx.theme().danger),
                                )
                            })
                            .when(status.active() || view.task.needs_attention(), |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .child(status::status(status, cx.theme())),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.inbox {
                            this.open_conversation(id.clone(), window, cx);
                        } else {
                            this.select(id.clone(), window, cx);
                            if let Some(ix) = this.index()
                                && this.tasks[ix].task.imported()
                                && !this.tasks[ix].task.is_external()
                            {
                                this.run(ix, window, cx);
                            }
                        }
                    })),
            )
            .into_any_element()
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = self
            .tasks
            .iter()
            .filter(|v| v.task.needs_attention())
            .count();
        let unread = self.tasks.iter().filter(|v| v.task.is_unread()).count();
        let ordered = self.ordered_tasks();
        let mut projects = Vec::new();
        let mut project_counts = BTreeMap::<PathBuf, usize>::new();
        let mut project_checkouts = BTreeMap::<PathBuf, Vec<PathBuf>>::new();
        let mut checkout_counts = BTreeMap::<PathBuf, usize>::new();
        for ix in &ordered {
            let task = &self.tasks[*ix].task;
            if task.is_archived() == self.archived
                && let Some(repository) = task.repository()
            {
                if !project_counts.contains_key(repository) {
                    projects.push(repository.to_path_buf());
                }
                *project_counts.entry(repository.to_path_buf()).or_default() += 1;
                let checkout = task.checkout().to_path_buf();
                if !checkout_counts.contains_key(&checkout) {
                    project_checkouts
                        .entry(repository.to_path_buf())
                        .or_default()
                        .push(checkout.clone());
                }
                *checkout_counts.entry(checkout).or_default() += 1;
            }
        }
        let visible: Vec<_> = ordered
            .iter()
            .copied()
            .filter(|ix| {
                let view = &self.tasks[*ix];
                view.task.is_archived() == self.archived
                    && (!self.inbox || view.task.needs_attention())
                    && self
                        .project_filter
                        .as_ref()
                        .is_none_or(|project| view.task.repository() == Some(project.as_path()))
                    && self
                        .worktree_filter
                        .as_ref()
                        .is_none_or(|path| view.task.checkout() == path)
            })
            .collect();
        let empty = visible.is_empty();
        let mut scope = self
            .project_filter
            .as_deref()
            .map(|path| {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| "所有项目".into());
        if let Some(path) = &self.worktree_filter {
            scope.push_str(" / ");
            scope.push_str(&checkout_name(path, self.project_filter.as_deref()));
        }
        let scope_path = self
            .worktree_filter
            .as_ref()
            .or(self.project_filter.as_ref())
            .map(|path| path.to_string_lossy().into_owned());
        let list_label = if self.inbox {
            "待处理"
        } else if self.archived {
            "已归档"
        } else {
            "未归档"
        };
        let project_rows =
            v_flex()
                .w_full()
                .id("project-list")
                .max_h(rems(16.))
                .overflow_y_scroll()
                .pl_4()
                .gap_2()
                .children(projects.iter().map(|path| {
                    let project = path.clone();
                    let directory = path.clone();
                    let toggle_project = project.clone();
                    let count = project_counts.get(path).copied().unwrap_or(0);
                    let expanded = self.expanded_projects.contains(path);
                    let label = path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned();
                    let checkouts = project_checkouts
                        .get(path)
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    let first_checkout = checkouts.first().cloned();
                    let project_selected = self.project_filter.as_ref() == Some(path)
                        && self.worktree_filter.is_none();
                    let project_button =
                        Button::new(SharedString::from(format!("project-{}", path.display())))
                            .ghost()
                            .flex_1()
                            .min_w_0()
                            .disabled(self.creating)
                            .selected(project_selected)
                            .accessibility_label(format!("项目 {label}"))
                            .tooltip(format!(
                                "{}\n{count} 个{}会话 · 点击新建会话",
                                path.display(),
                                if self.archived {
                                    "已归档"
                                } else {
                                    "未归档"
                                }
                            ))
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .gap_2()
                                    .child(
                                        Icon::new(IconName::FolderClosed)
                                            .size_4()
                                            .text_color(cx.theme().muted_foreground),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_left()
                                            .truncate()
                                            .child(label.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(count.to_string()),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.creating {
                                    return;
                                }
                                this.project_filter = Some(project.clone());
                                this.expanded_projects.insert(project.clone());
                                if let Some(path) = &first_checkout {
                                    this.tabs.switch(
                                        path,
                                        this.tasks.iter().map(|view| &view.task),
                                        false,
                                    );
                                }
                                this.new_conversation(window, cx);
                            }));
                    gpui_kit::component::collapsible::Collapsible::new()
                        .open(expanded)
                        .gap_1()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "expand-project-{}",
                                        path.display()
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .icon(if expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .accessibility_label(format!(
                                        "{}项目 {} 的 worktree",
                                        if expanded { "收起" } else { "展开" },
                                        path.file_name()
                                            .unwrap_or(path.as_os_str())
                                            .to_string_lossy()
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.expanded_projects.remove(&toggle_project) {
                                            this.expanded_projects.insert(toggle_project.clone());
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(project_button)
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "new-in-directory-{}",
                                        path.display()
                                    )))
                                    .ghost()
                                    .small()
                                    .icon(IconName::Plus)
                                    .disabled(
                                        self.creating
                                            || self.tasks.iter().any(|view| view.archiving),
                                    )
                                    .accessibility_label(format!("在项目 {label} 目录新建会话"))
                                    .tooltip(format!(
                                        "在 {} 中直接新建 {} 会话",
                                        path.display(),
                                        self.agent.label()
                                    ))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.new_directory_conversation(
                                            directory.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                                ),
                        )
                        .content(
                            v_flex()
                                .ml_8()
                                .pl_3()
                                .py_1()
                                .border_l_1()
                                .border_color(cx.theme().border)
                                .gap_1()
                                .children(checkouts.iter().filter(|_| expanded).map(|checkout| {
                                    let checkout = checkout.clone();
                                    let name = checkout_name(&checkout, Some(path));
                                    let count =
                                        checkout_counts.get(&checkout).copied().unwrap_or(0);
                                    Button::new(SharedString::from(format!(
                                        "worktree-{}",
                                        checkout.display()
                                    )))
                                    .ghost()
                                    .small()
                                    .w_full()
                                    .selected(self.worktree_filter.as_ref() == Some(&checkout))
                                    .accessibility_label(format!(
                                        "Worktree {name}，项目 {}，{count} 个会话",
                                        path.file_name()
                                            .unwrap_or(path.as_os_str())
                                            .to_string_lossy()
                                    ))
                                    .tooltip(format!(
                                        "{}\n{count} 个会话 · 查看此目录的会话",
                                        checkout.display()
                                    ))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .min_w_0()
                                            .gap_2()
                                            .child(
                                                Icon::new(IconName::Folder)
                                                    .size_3p5()
                                                    .text_color(cx.theme().muted_foreground),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_left()
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(count.to_string()),
                                            ),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.switch_worktree(checkout.clone(), window, cx)
                                    }))
                                })),
                        )
                }))
                .when(projects.is_empty(), |el| {
                    el.child(
                        div()
                            .px_2()
                            .py_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("新会话会自动添加项目"),
                    )
                });
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                v_flex()
                    .p_3()
                    .gap_1()
                    .child(
                        h_flex()
                            .px_2()
                            .pb_3()
                            .gap_2()
                            .child(img(brand::mark()).size_8().flex_shrink_0())
                            .child(
                                div()
                                    .flex_1()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Fay"),
                            )
                            .child(
                                Button::new("import-history")
                                    .ghost()
                                    .small()
                                    .icon(IconName::RefreshCw)
                                    .accessibility_label("同步本机会话")
                                    .tooltip("导入 Claude Code 和 Codex 历史会话")
                                    .disabled(self.history_importing)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.import_history(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("search-conversations")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Search)
                                    .accessibility_label("搜索会话")
                                    .tooltip("搜索所有会话 ⌘K")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_search(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        Button::new("new-task")
                            .ghost()
                            .w_full()
                            .disabled(self.creating)
                            .selected(self.show_form)
                            .accessibility_label("新会话")
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(Icon::new(IconName::Plus).size_4())
                                    .child("新会话"),
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.new_conversation(window, cx)
                                }),
                            ),
                    )
                    .child(
                        Button::new("inbox")
                            .ghost()
                            .w_full()
                            .selected(self.inbox)
                            .accessibility_label(format!("待处理 {count}，未读 {unread}"))
                            .tooltip(format!("{count} 个待处理会话，{unread} 个未读"))
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(Icon::new(IconName::Inbox).size_4())
                                    .child(div().flex_1().text_left().child(if count > 0 {
                                        format!("待处理 {count}")
                                    } else {
                                        "待处理".into()
                                    }))
                                    .when(unread > 0, |el| {
                                        el.child(
                                            div()
                                                .h_5()
                                                .min_w_5()
                                                .px_1p5()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded_full()
                                                .bg(cx.theme().danger)
                                                .text_color(cx.theme().danger_foreground)
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(if unread > 99 {
                                                    "99+".into()
                                                } else {
                                                    unread.to_string()
                                                }),
                                        )
                                    }),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_inbox(window, cx);
                            })),
                    )
                    .child(
                        gpui_kit::component::collapsible::Collapsible::new()
                            .motion_id("projects-reveal")
                            .open(self.projects_open)
                            .child(
                                Button::new("projects")
                                    .ghost()
                                    .w_full()
                                    .accessibility_label(if self.projects_open {
                                        "收起项目"
                                    } else {
                                        "展开项目"
                                    })
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_2()
                                            .child(Icon::new(IconName::Folder).size_4())
                                            .child(div().flex_1().text_left().child("项目"))
                                            .child(
                                                Icon::new(if self.projects_open {
                                                    IconName::ChevronDown
                                                } else {
                                                    IconName::ChevronRight
                                                })
                                                .size_4()
                                                .text_color(cx.theme().muted_foreground),
                                            ),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.projects_open = !this.projects_open;
                                        cx.notify();
                                    })),
                            )
                            .content(project_rows),
                    ),
            )
            .child(
                v_flex()
                    .px_3()
                    .pt_4()
                    .pb_2()
                    .gap_2()
                    .child(
                        h_flex()
                            .px_2()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if self.inbox {
                                        "待处理会话"
                                    } else {
                                        "会话"
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("{} 个", visible.len())),
                            ),
                    )
                    .child(
                        h_flex()
                            .px_2()
                            .min_w_0()
                            .gap_2()
                            .child(
                                Icon::new(IconName::FolderClosed)
                                    .size_3p5()
                                    .flex_shrink_0()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                div()
                                    .id("conversation-project-scope")
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .truncate()
                                    .child(scope.clone())
                                    .when_some(scope_path.clone(), |el, path| {
                                        el.tooltip(move |window, cx| {
                                            tooltip::Tooltip::new(path.clone()).build(window, cx)
                                        })
                                    }),
                            )
                            .when(self.project_filter.is_some(), |el| {
                                el.child(
                                    Button::new("all-projects")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .accessibility_label(format!(
                                            "当前项目 {scope}，清除项目筛选，显示所有项目"
                                        ))
                                        .tooltip(format!(
                                            "{}\n显示所有项目，保留归档状态",
                                            scope_path.as_deref().unwrap_or_default()
                                        ))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.project_filter = None;
                                            this.worktree_filter = None;
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .when(!self.inbox, |el| {
                        el.child(
                            ButtonGroup::new("conversation-status")
                                .small()
                                .w_full()
                                .child(
                                    Button::new("unarchived-conversations")
                                        .flex_1()
                                        .label("未归档")
                                        .selected(!self.archived)
                                        .accessibility_label(format!("显示{scope}的未归档会话")),
                                )
                                .child(
                                    Button::new("archived-conversations")
                                        .flex_1()
                                        .label("已归档")
                                        .selected(self.archived)
                                        .accessibility_label(format!("显示{scope}的已归档会话")),
                                )
                                .on_click(cx.listener(|this, selected: &Vec<usize>, _, cx| {
                                    this.archived = selected.contains(&1);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(self.inbox, |el| {
                        el.child(
                            Button::new("all-conversations")
                                .small()
                                .w_full()
                                .label("查看所有未归档会话")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.inbox = false;
                                    this.focus.focus(window, cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(!empty, |el| {
                el.child(
                    uniform_list(
                        "conversation-list",
                        visible.len(),
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|row| this.conversation_row(visible[row], cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h_0(),
                )
            })
            .when(empty, |el| {
                el.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .px_5()
                        .py_3()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("暂无{list_label}会话")),
                )
            })
            .child(
                v_flex()
                    .px_3()
                    .py_3()
                    .gap_1()
                    .child(
                        Button::new("external-claude-settings")
                            .ghost()
                            .xsmall()
                            .label(if self.external_changing {
                                "外部 Claude：正在连接…"
                            } else if self.external_enabled {
                                "外部 Claude：已开启"
                            } else {
                                "外部 Claude：未启用"
                            })
                            .tooltip(self.external_status.clone())
                            .disabled(self.external_changing)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.external_settings(window, cx)
                            })),
                    )
                    .child(
                        div()
                            .px_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(if self.history_importing {
                                "正在导入本机会话…".to_owned()
                            } else if self.search_indexing {
                                "正在准备历史正文搜索…".to_owned()
                            } else {
                                self.history_status.clone().unwrap_or_default()
                            }),
                    ),
            )
            .into_any_element()
    }

    fn form(&self, cx: &mut Context<Self>) -> AnyElement {
        let repository = self.repository.read(cx).value().trim().to_owned();
        let project = Path::new(&repository)
            .file_name()
            .unwrap_or(Path::new(&repository).as_os_str())
            .to_string_lossy()
            .into_owned();
        v_flex()
            .id("new-conversation-form")
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .items_center()
            .p_8()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(42.))
                    .flex_shrink_0()
                    .my_auto()
                    .gap_6()
                    .child(v_flex().gap_2()
                        .child(div().text_2xl().font_weight(FontWeight::SEMIBOLD).child("新会话"))
                        .child(div().text_sm().text_color(cx.theme().muted_foreground)
                            .child("写下任务，Agent 会在独立 worktree 中开始工作。")))
                    .child(h_flex().gap_3()
                        .child(Icon::new(IconName::FolderClosed).size_4().text_color(cx.theme().muted_foreground))
                        .child(div().flex_1().min_w_0().truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(if repository.is_empty() { "从左侧选择项目".to_owned() } else { project }))
                        .child(Button::new("choose-repo").ghost().small()
                            .tooltip(if repository.is_empty() { "选择本地 Git 仓库".to_owned() } else { repository.clone() })
                            .label(if repository.is_empty() { "添加项目…" } else { "更换…" })
                            .disabled(self.creating)
                            .on_click(cx.listener(|this, _, window, cx| this.pick_repository(window, cx)))))
                    .child(v_flex().gap_2()
                        .child("任务")
                        .child(Textarea::new(&self.prompt).h(rems(8.)).disabled(self.creating).aria_label("任务")))
                    .child(v_flex().gap_2()
                        .child(div().text_sm().text_color(cx.theme().muted_foreground).child("Agent"))
                        .child(h_flex().gap_2().flex_wrap().children(AgentKind::ALL.map(|agent| {
                            Button::new(agent.executable()).outline().selected(self.agent == agent)
                                .label(agent.label()).disabled(self.creating)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.agent = agent;
                                    let path = agent::discover(agent)
                                        .map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                                    if path.is_empty() { this.new_options_open = true; }
                                    this.executable.update(cx, |state, cx| state.set_value(path, window, cx));
                                    this.error = None;
                                    cx.notify();
                                }))
                        }))))
                    .child(v_flex().gap_4().items_start()
                        .child(Button::new("new-options").ghost().small()
                            .icon(if self.new_options_open { IconName::ChevronDown } else { IconName::ChevronRight })
                            .label("高级设置").accessibility_label(if self.new_options_open { "收起高级设置" } else { "展开高级设置" })
                            .disabled(self.creating)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.new_options_open = !this.new_options_open;
                                cx.notify();
                            })))
                        .when(self.new_options_open, |el| el.child(v_flex().w_full().gap_4()
                            .child(v_flex().gap_2().child("自定义名称（可选）")
                                .child(Input::new(&self.title).disabled(self.creating).aria_label("自定义名称")))
                            .child(v_flex().gap_2().child("起始分支")
                                .child(Input::new(&self.base).disabled(self.creating).aria_label("起始分支")))
                            .child(v_flex().gap_2().child("本机 CLI 路径")
                                .child(Input::new(&self.executable).disabled(self.creating).aria_label("CLI 路径")))
                            .child(div().text_xs().text_color(cx.theme().muted_foreground)
                                .child("名称默认取任务第一行。worktree 不包含原目录未提交的修改。")))))
                    .child(h_flex().justify_end().gap_2()
                        .child(Button::new("cancel-new").ghost().label("取消").disabled(self.creating)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_form = false;
                                if let Some(id) = this.selected.clone() { this.select(id, window, cx); }
                                cx.notify();
                            })))
                        .child(Button::new("create-task").primary()
                            .label(if self.creating { "正在创建 worktree…" } else { "开始任务" })
                            .disabled(self.creating)
                            .on_click(cx.listener(|this, _, window, cx| this.create_task(window, cx)))))
            )
            .into_any_element()
    }

    fn conversation_heading(&self, task: &AgentTask, cx: &Context<Self>) -> AnyElement {
        // Use the CLI cwd, not the repository or the containing checkout.
        let path = task.worktree().to_string_lossy().into_owned();
        let label = if path.chars().count() > 48 {
            let tail = task
                .worktree()
                .components()
                .rev()
                .take(2)
                .collect::<Vec<_>>();
            format!(
                "…/{}",
                tail.into_iter()
                    .rev()
                    .map(|part| part.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/")
            )
        } else {
            path.clone()
        };
        h_flex()
            .min_w_0()
            .gap_3()
            .child(
                div()
                    .max_w(relative(0.5))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(task.title().to_owned()),
            )
            .child(
                h_flex()
                    .id("conversation-working-directory")
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(Icon::new(IconName::FolderClosed).size_3p5().flex_shrink_0())
                    .child(div().min_w_0().truncate().child(label))
                    .tooltip(move |window, cx| {
                        tooltip::Tooltip::new(format!("终端工作目录：{path}")).build(window, cx)
                    }),
            )
            .into_any_element()
    }

    fn external_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .px_4()
                    .py_3()
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(self.conversation_heading(&view.task, cx))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "外部 Claude Code · {}",
                                        view.task.status().label()
                                    )),
                            ),
                    )
                    .child(self.pending_action(ix, cx))
                    .child(
                        Button::new("archive-external")
                            .ghost()
                            .small()
                            .label("归档")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.request_archive(Closure::Archived, window, cx)
                            })),
                    )
                    .child(
                        Button::new("resume-external")
                            .outline()
                            .small()
                            .label("在 Fay 中继续…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.resume_external(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .px_4()
                    .py_3()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(if view.task.status() == Status::Waiting {
                        "请回到原应用处理授权。Fay 会自动同步后续状态。"
                    } else {
                        "此会话来自其他应用。查看记录不会启动新的 Agent。"
                    }),
            )
            .child(div().flex_1().min_h_0().p_4().when_some(
                view.archive_preview.clone(),
                |el, editor| {
                    el.child(
                        Editor::new(&editor)
                            .readonly(true)
                            .bordered(false)
                            .h(relative(1.))
                            .aria_label("外部会话正文"),
                    )
                },
            ))
            .into_any_element()
    }

    fn resume_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index() else {
            return;
        };
        let id = self.tasks[ix].task.id().to_owned();
        let owner = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let owner = owner.clone(); let id = id.clone();
            dialog.confirm().title("在 Fay 中继续此会话？")
                .child("请先在原应用中停止同一会话，避免两个 Agent 同时修改文件。Fay 会在原目录恢复 Claude Code。")
                .ok_text("在 Fay 中继续").cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        if let Some(ix) = this.tasks.iter().position(|v| v.task.id() == id) { this.run(ix, window, cx); }
                    }); true
                })
        });
    }

    fn task_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        if self.tasks[ix].task.is_archived() {
            return self.archived_content(ix, cx);
        }
        if self.tasks[ix].task.is_external() {
            return self.external_content(ix, cx);
        }
        if self.tasks[ix].archiving {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child("正在保存会话并停止终端…")
                .into_any_element();
        }
        let view = &self.tasks[ix];
        let task_id = view.task.id().to_owned();
        let conversation = v_flex()
            .size_full()
            .min_h_0()
            .when_some(view.agent_terminal.clone(), |el, terminal| {
                el.child(terminal)
            })
            .when(view.agent_terminal.is_none(), |el| {
                el.when_some(view.archive_preview.clone(), |el, editor| {
                    el.child(Editor::new(&editor).readonly(true).bordered(false).aria_label("历史会话缓存正文"))
                })
            })
            .when(
                view.agent_terminal.is_none()
                    || view
                        .agent_terminal
                        .as_ref()
                        .is_some_and(|v| v.read(cx).terminal().closed()),
                |el| {
                    el.child(
                        v_flex()
                            .p_4()
                            .gap_3()
                            .items_start()
                            .child(if view.task.imported() { "这是导入的历史会话。打开后会在原目录恢复 CLI，不会创建新的 worktree。" } else { "会话已停止，worktree 和 CLI 历史记录已保留。" })
                            .child(
                                Button::new("resume-agent")
                                    .primary()
                                    .label("打开 CLI 会话")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(ix) = this.index() {
                                            this.run(ix, window, cx);
                                        }
                                    })),
                            ),
                    )
                },
            );
        let owner = cx.entity().downgrade();
        let id_for_tree = task_id.clone();
        let files = v_flex()
            .size_full()
            .min_h_0()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .px_2()
                    .h_10()
                    .gap_1()
                    .child(div().flex_1().text_sm().child("文件"))
                    .child(
                        Button::new("refresh-files")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("刷新文件")
                            .disabled(view.files_loading)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.refresh_files(task_id.clone(), window, cx)
                            })),
                    ),
            )
            .child(
                tree(&view.tree, move |_, entry, _, _, _cx| {
                    let item = entry.item().clone();
                    let id = id_for_tree.clone();
                    let owner = owner.clone();
                    ListItem::new(SharedString::from(format!("file-{}", item.id)))
                        .pl(rems(0.5 + entry.depth() as f32))
                        .py_1()
                        .px_2()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(if entry.is_folder() {
                                    IconName::Folder
                                } else {
                                    IconName::File
                                })
                                .child(item.label.clone()),
                        )
                        .on_click(move |_, window, cx| {
                            if !item.is_folder() {
                                let _ = owner.update(cx, |this, cx| {
                                    this.open_file(
                                        id.clone(),
                                        PathBuf::from(item.id.as_str()),
                                        window,
                                        cx,
                                    )
                                });
                            }
                        })
                })
                .flex_1(),
            );
        let file_name = view
            .document
            .as_ref()
            .and_then(|doc| doc.path().file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "编辑器".into());
        let editor = v_flex()
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .px_3()
                    .h_10()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().text_sm().child(format!(
                        "{file_name}{}",
                        if view.dirty { " · 未保存" } else { "" }
                    )))
                    .child(
                        Button::new("discard-file")
                            .ghost()
                            .xsmall()
                            .label("放弃编辑")
                            .disabled(!view.dirty || view.saving)
                            .on_click(cx.listener(|this, _, window, cx| this.discard(window, cx))),
                    )
                    .child(
                        Button::new("save-file")
                            .outline()
                            .xsmall()
                            .label(if view.saving {
                                "保存中…"
                            } else {
                                "保存 ⌘S"
                            })
                            .disabled(!view.dirty || view.saving)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_file(&SaveFile, window, cx)
                            })),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    Editor::new(&view.editor)
                        .bordered(false)
                        .readonly(view.document.is_none())
                        .h(relative(1.))
                        .aria_label("文件编辑器"),
                ),
            );
        let code = h_resizable("code-panes")
            .child(
                resizable_panel()
                    .size(cx.theme().font_size * 11.)
                    .child(files),
            )
            .child(resizable_panel().child(editor));
        let main = if view.show_code {
            h_resizable("conversation-code")
                .child(resizable_panel().child(conversation))
                .child(
                    resizable_panel()
                        .size(cx.theme().font_size * 35.)
                        .child(code),
                )
                .into_any_element()
        } else {
            conversation.into_any_element()
        };
        let body = if let Some(terminal) = &view.terminal {
            v_resizable("workspace-terminal")
                .child(resizable_panel().child(main))
                .child(
                    resizable_panel()
                        .size(cx.theme().font_size * 17.)
                        .child(terminal.clone()),
                )
                .into_any_element()
        } else {
            main
        };
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .px_4()
                    .h(rems(3.5))
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(self.conversation_heading(&view.task, cx))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{}  ·  {}  ·  {}",
                                        view.task.agent().label(),
                                        view.task.branch(),
                                        view.task.status().label()
                                    )),
                            ),
                    )
                    .child(self.pending_action(ix, cx))
                    .child(Checkbox::new("finish-conversation").label("完成").on_click(
                        cx.listener(|this, checked: &bool, window, cx| {
                            if *checked {
                                this.request_archive(Closure::Completed, window, cx);
                            }
                        }),
                    ))
                    .child(
                        Button::new("archive-conversation")
                            .ghost()
                            .small()
                            .label("归档")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.request_archive(Closure::Archived, window, cx);
                            })),
                    )
                    .child(
                        Button::new("copy-worktree")
                            .ghost()
                            .small()
                            .label("复制路径")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(ix) = this.index() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        this.tasks[ix]
                                            .task
                                            .worktree()
                                            .to_string_lossy()
                                            .into_owned(),
                                    ));
                                }
                            })),
                    )
                    .child(
                        Button::new("toggle-code")
                            .outline()
                            .small()
                            .label(if view.show_code {
                                "收起文件"
                            } else {
                                "文件与编辑器"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(ix) = this.index() {
                                    this.tasks[ix].show_code = !this.tasks[ix].show_code;
                                    if this.tasks[ix].show_code {
                                        let id = this.tasks[ix].task.id().to_owned();
                                        this.refresh_files(id, window, cx);
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("open-terminal")
                            .outline()
                            .small()
                            .label("打开终端")
                            .disabled(view.terminal.is_some())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_terminal(window, cx)),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let terminal_page = !self.show_form && !self.searching && !self.inbox;
        for view in &self.tasks {
            let visible = terminal_page
                && self.selected.as_deref() == Some(view.task.id())
                && !view.task.is_archived()
                && !view.task.is_external();
            if let Some(terminal) = &view.agent_terminal {
                terminal.update(cx, |terminal, cx| terminal.set_visible(visible, cx));
            }
            if let Some(terminal) = &view.terminal {
                terminal.update(cx, |terminal, cx| terminal.set_visible(visible, cx));
            }
        }
        let content_key = if self.searching {
            "search".to_owned()
        } else if self.show_form {
            "new".to_owned()
        } else if self.inbox {
            "inbox".to_owned()
        } else {
            self.selected.clone().unwrap_or_else(|| "welcome".into())
        };
        let content = if self.searching {
            self.search_content(cx)
        } else if self.show_form {
            self.form(cx)
        } else if self.inbox {
            self.inbox_content(cx)
        } else if let Some(ix) = self.index() {
            self.task_content(ix, cx)
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_4()
                .child(self.puppy.clone())
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("让 Agent 在独立 worktree 中工作"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("创建任务，复用本机 CLI，随时查看代码和运行结果。"),
                )
                .child(
                    Button::new("first-task")
                        .primary()
                        .label("新会话")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.new_conversation(window, cx)),
                        ),
                )
                .into_any_element()
        };
        let motion = cx.theme().motion_tokens();
        let easing = motion.easing_enter.clone();
        let content = div().size_full().child(content);
        // GPUI reuses a cached view's paint at the opacity it was drawn with, so a fading page would leave terminal rows invisible.
        let shows_terminal = terminal_page && self.index().is_some();
        let content = if cx.reduce_motion() || shows_terminal {
            content.into_any_element()
        } else {
            content
                .with_animation(
                    SharedString::from(format!("page-{content_key}")),
                    Animation::new(motion.duration_normal)
                        .with_easing(move |delta| easing.sample(delta)),
                    |el, delta| el.opacity(delta),
                )
                .into_any_element()
        };
        v_flex()
            .items_stretch()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &NewTask, window, cx| this.new_conversation(window, cx)),
            )
            .on_action(cx.listener(Self::save_file))
            .on_action(cx.listener(|this, _: &CloseConversationTab, window, cx| {
                if !this.show_form
                    && !this.searching
                    && !this.inbox
                    && let Some(id) = this.selected.clone()
                {
                    this.close_tab(&id, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NextConversationTab, window, cx| {
                this.cycle_tab(false, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &PreviousConversationTab, window, cx| {
                    this.cycle_tab(true, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ExternalClaudeSync, window, cx| {
                this.external_settings(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SearchConversations, window, cx| {
                    this.open_search(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &CloseSearch, window, cx| {
                if this.searching {
                    this.close_search(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.request_quit(window, cx)))
            .child(self.title_bar(window, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(
                        div().w_72().flex_shrink_0().child(
                            self.sidebar
                                .clone()
                                .cached(StyleRefinement::default().size_full()),
                        ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .when_some(self.error.clone(), |el, error| {
                                el.child(
                                    h_flex()
                                        .p_3()
                                        .gap_2()
                                        .bg(cx.theme().muted)
                                        .text_color(cx.theme().danger)
                                        .child(div().flex_1().child(error))
                                        .child(
                                            Button::new("dismiss-error")
                                                .ghost()
                                                .small()
                                                .label("关闭")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.error = None;
                                                    cx.notify();
                                                })),
                                        ),
                                )
                            })
                            .child(div().flex_1().min_h_0().child(content)),
                    ),
            )
    }
}

fn checkout_name(path: &Path, repository: Option<&Path>) -> String {
    if repository == Some(path) {
        "主工作区".into()
    } else {
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}

fn directory_conversation(
    directory: &Path,
    agent: AgentKind,
    executable: PathBuf,
) -> anyhow::Result<AgentTask> {
    use anyhow::Context;
    let directory = directory.canonicalize().context("项目目录不存在")?;
    anyhow::ensure!(directory.is_dir(), "项目路径不是目录");
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(&directory)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .context("无法读取项目分支")?;
    anyhow::ensure!(output.status.success(), "项目不是有效的 Git 工作目录");
    let branch = String::from_utf8(output.stdout)?.trim().to_owned();
    let mut task = AgentTask::in_directory("新会话".into(), directory, branch, agent, executable);
    task.use_history_title();
    history::resolve_locations(std::slice::from_mut(&mut task));
    Ok(task)
}

fn file_items(paths: &[PathBuf], prefix: &Path) -> Vec<TreeItem> {
    let mut groups: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for path in paths {
        if let Ok(relative) = path.strip_prefix(prefix)
            && let Some(name) = relative.components().next()
        {
            groups
                .entry(name.as_os_str().to_string_lossy().into_owned())
                .or_default()
                .push(path.clone());
        }
    }
    groups
        .into_iter()
        .map(|(name, paths)| {
            let path = prefix.join(&name);
            let item = TreeItem::new(path.to_string_lossy().into_owned(), name);
            if paths.iter().any(|p| p != &path) {
                item.children(file_items(&paths, &path))
            } else {
                item
            }
        })
        .collect()
}

fn conversation_title(custom: &str, prompt: &str) -> String {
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
    use fay::session::task::AgentKind;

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
    fn direct_conversation_rejects_missing_or_non_git_directories() {
        let temp = tempfile::tempdir().unwrap();
        for directory in [temp.path().to_path_buf(), temp.path().join("missing")] {
            assert!(
                directory_conversation(&directory, AgentKind::Claude, "claude".into()).is_err()
            );
        }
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
