use crate::{
    actions::{
        CloseConversationTab, CloseSearch, ExternalClaudeSync, FollowSystemAppearance, NewTask,
        NextConversationTab, PreviousConversationTab, Quit, QuitStoppingTasks,
        ReopenClosedConversationTab, SaveFile, SearchConversations, SearchFiles, UseDarkAppearance,
        UseLightAppearance, VoiceInput,
    },
    appearance::Appearance,
    components::{brand::PuppyIllustration, status, terminal_view::TerminalView},
    notifications::{self, Ticket},
};
use fay::{
    agent::{self, Envelope, Event},
    daemon::{Client, Kind, Notice, RemoteTerminal, TerminalInfo},
    document::Document,
    integrations::external::{self, ClaudeEvent, Monitor},
    session::{
        history,
        naming::{conversation_title, directory_conversation},
        search,
        tabs::ConversationTabs,
        task::{AgentKind, Closure, Status, Task as AgentTask},
    },
    storage::store::Store,
    tracker::registry::Trackers,
    vcs::worktree,
};
use gpui_kit::component::{
    button::*,
    input::{
        Editor, EditorState, Input, InputEvent, InputState, Position, Textarea, TextareaState,
    },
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

mod files;
mod lifecycle;
mod navigation;
mod pages;
mod sidebar;
mod sync;
mod title_bar;
mod voice;

enum Persist {
    Task(AgentTask),
    Index(AgentTask),
    Flush(mpsc::Sender<()>),
    External(Vec<AgentTask>, i64, mpsc::Sender<bool>),
}

impl TaskView {
    /// 收起只隐藏面板，终端进程继续运行
    fn shown_terminal(&self) -> Option<&Entity<TerminalView>> {
        self.terminal.as_ref().filter(|_| self.show_terminal)
    }
}

struct TaskView {
    task: AgentTask,
    agent_terminal: Option<Entity<TerminalView>>,
    show_code: bool,
    editor: Entity<EditorState>,
    document: Option<Document>,
    tree: Entity<TreeState>,
    file_query: Entity<InputState>,
    file_results: Option<worktree::SearchResults>,
    file_search_revision: u64,
    file_search_loading: bool,
    terminal: Option<Entity<TerminalView>>,
    show_terminal: bool,
    terminal_hide: Option<Subscription>,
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

/// 窗口启动时和后台服务建立的连接；连不上时窗口照样能浏览历史，只是不能运行 Agent
pub struct DaemonLink {
    client: Result<Client, String>,
    terminals: Vec<TerminalInfo>,
    /// 连上的是旧版本的后台服务时，里面还在运行的 Agent 数
    stale: Option<usize>,
    events: async_channel::Sender<Notice>,
    received: async_channel::Receiver<Notice>,
}

impl DaemonLink {
    pub fn connect(root: &Path) -> Self {
        let (events, received) = async_channel::unbounded();
        let connected = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| Client::connect_or_spawn(root, &exe, events.clone()))
            .and_then(|(client, stale)| {
                client.own()?;
                let terminals = client.terminals()?;
                Ok((client, terminals, stale))
            });
        match connected {
            Ok((client, terminals, stale)) => Self {
                client: Ok(client),
                terminals,
                stale,
                events,
                received,
            },
            Err(error) => Self {
                client: Err(format!("无法连接后台服务，暂时不能运行 Agent：{error}")),
                terminals: vec![],
                stale: None,
                events,
                received,
            },
        }
    }

    pub fn alive(&self) -> BTreeSet<String> {
        self.terminals
            .iter()
            .filter(|info| info.kind == Kind::Agent && !info.closed)
            .map(|info| info.task_id.clone())
            .collect()
    }
}

pub struct Workspace {
    store: Arc<Store>,
    persist: mpsc::Sender<Persist>,
    daemon: Result<Client, String>,
    /// 换后台服务时新连接也要把通知送进同一个队列
    daemon_events: async_channel::Sender<Notice>,
    /// 连着的后台服务来自另一个版本的 Fay
    daemon_stale: bool,
    daemon_upgrading: bool,
    /// 提示条在 Agent 还忙时可以收起，它们都停下来后会重新出现
    update_banner_hidden: bool,
    voice: Option<voice::Listening>,
    voice_sessions: u64,
    /// 退出前要把已经转过来、还没处理的事件处理完
    received: async_channel::Receiver<Notice>,
    tasks: Vec<TaskView>,
    selected: Option<String>,
    tabs: ConversationTabs,
    tab_scroll: ScrollHandle,
    /// 侧栏里收起的项目；默认全部展开
    collapsed_projects: BTreeSet<PathBuf>,
    /// 侧栏里点过「显示其余」、列出全部会话的项目
    expanded_lists: BTreeSet<PathBuf>,
    show_form: bool,
    new_options_open: bool,
    inbox: bool,
    inbox_clock: Option<Task<()>>,
    todos_open: bool,
    todo: pages::todos::TodoState,
    trackers: Trackers,
    archived: bool,
    project_filter: Option<PathBuf>,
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
    appearance: Appearance,
    window_active: bool,
    sidebar: Entity<Part>,
    page: Entity<Part>,
    _subscriptions: Vec<Subscription>,
    notification_retries: Vec<Ticket>,
}

/// 侧栏宽度，标题栏左段和侧栏共用这一个值才能对齐
pub(crate) const SIDEBAR_REMS: f32 = 16.5;

/// 缩进成圆角卡片：贴边的底色会盖住主面板左上角的圆角
fn banner(cx: &App) -> Div {
    h_flex()
        .mx_3()
        .mt_3()
        .px_3()
        .py_2()
        .gap_3()
        .rounded(cx.theme().radius_lg)
        .bg(cx.theme().muted)
        .text_sm()
}

/// GPUI 会连带重画所有祖先视图，缓存后的区域只在 Workspace 通知或自身动画时重建；缓存视图的尺寸只看样式，所以只能用在由父级撑开的区域
struct Part {
    workspace: WeakEntity<Workspace>,
    render: fn(&mut Workspace, &mut Context<Workspace>) -> AnyElement,
    _workspace_changed: Subscription,
}

impl Part {
    fn new(
        workspace: &Entity<Workspace>,
        render: fn(&mut Workspace, &mut Context<Workspace>) -> AnyElement,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| Self {
            workspace: workspace.downgrade(),
            render,
            _workspace_changed: cx.observe(workspace, |_, _, cx| cx.notify()),
        })
    }
}

impl Render for Part {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.workspace
            .update(cx, self.render)
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Workspace {
    pub fn new(
        store: Arc<Store>,
        tasks: Vec<AgentTask>,
        appearance: Appearance,
        link: DaemonLink,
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
        let DaemonLink {
            client: daemon,
            terminals,
            stale,
            events,
            received,
        } = link;
        let daemon_events = events.clone();
        let receiver = received.clone();
        let (persist, saves) = mpsc::channel();
        let db = store.clone();
        let errors = events;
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
                    let _ = errors.send_blocking(Notice::Agent(Envelope {
                        task_id: String::new(),
                        run: 0,
                        event: Event::Failed(format!("保存任务失败：{error}")),
                    }));
                }
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(notice) = receiver.recv().await {
                if this
                    .update_in(cx, |this, window, cx| match notice {
                        Notice::Agent(envelope) => this.receive(envelope, window, cx),
                        Notice::Spawned { task, terminal } => {
                            this.receive_spawned(*task, terminal, window, cx)
                        }
                        Notice::SlackTodos => this.reload_slack_todos(cx),
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // 侧栏和列表里的「5分钟」只在重画时更新，窗口在前台时每分钟重画一次
        cx.spawn_in(window, async move |this, cx| {
            loop {
                smol::Timer::after(std::time::Duration::from_secs(60)).await;
                let alive = this.update_in(cx, |_, window, cx| {
                    if window.is_window_active() {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let workspace = cx.entity();
        let sidebar = Part::new(&workspace, |this, cx| this.sidebar(cx), cx);
        let page = Part::new(&workspace, |this, cx| this.page(cx), cx);
        let trackers = Trackers::detect(&store);
        let mut this = Self {
            store,
            persist,
            daemon,
            daemon_events,
            daemon_stale: stale.is_some(),
            daemon_upgrading: false,
            update_banner_hidden: false,
            voice: None,
            voice_sessions: 0,
            received,
            tasks: vec![],
            selected: None,
            tabs: ConversationTabs::default(),
            tab_scroll: ScrollHandle::new(),
            collapsed_projects: BTreeSet::new(),
            expanded_lists: BTreeSet::new(),
            show_form: false,
            new_options_open: false,
            inbox: false,
            inbox_clock: None,
            todos_open: false,
            todo: Default::default(),
            trackers,
            archived: false,
            project_filter: None,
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
            appearance,
            window_active: window.is_window_active(),
            sidebar,
            page,
            _subscriptions: vec![],
            notification_retries: vec![],
        };
        for task in tasks {
            this.add_view(task, window, cx);
        }
        this.error = this.daemon.as_ref().err().cloned();
        this.reattach(terminals, window, cx);
        this.switch_daemon_on_open(window, cx);
        this._subscriptions
            .push(cx.observe_window_appearance(window, |this, window, cx| {
                if this.appearance == Appearance::System {
                    Appearance::System.apply(Some(window), cx);
                }
            }));
        this._subscriptions
            .push(cx.observe_window_activation(window, |this, window, cx| {
                this.window_active = window.is_window_active();
                cx.notify();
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
        this.reload_link_index(cx);
        this.reload_slack_todos(cx);
        this
    }

    /// 新会话表单、搜索、待处理、待办这类整页视图盖住了选中的会话时为 true
    pub(crate) fn covering_page(&self) -> bool {
        self.show_form || self.searching || self.inbox || self.todos_open
    }

    pub(crate) fn index(&self) -> Option<usize> {
        self.selected
            .as_ref()
            .and_then(|id| self.tasks.iter().position(|v| v.task.id() == id))
    }

    pub(crate) fn ordered_tasks(&self) -> Vec<usize> {
        let mut indices: Vec<_> = (0..self.tasks.len()).collect();
        indices.sort_by_key(|ix| std::cmp::Reverse(self.tasks[*ix].task.last_activity_ms()));
        indices
    }

    pub(crate) fn save_task(&self, ix: usize) {
        let _ = self
            .persist
            .send(Persist::Task(self.tasks[ix].task.clone()));
    }

    pub(crate) fn add_view(
        &mut self,
        task: AgentTask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let file_query = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索文件名和内容")
                .clean_on_escape()
        });
        let subscription = cx.subscribe_in(&file_query, window, {
            let id = id.clone();
            move |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query_files(id.clone(), window, cx);
                }
            }
        });
        self._subscriptions.push(subscription);
        self.tasks.push(TaskView {
            agent_terminal: None,
            show_code: false,
            editor,
            tree: cx.new(|cx| TreeState::new(cx)),
            file_query,
            file_results: None,
            file_search_revision: 0,
            file_search_loading: false,
            document: None,
            terminal: None,
            show_terminal: false,
            terminal_hide: None,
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
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let terminal_page = !self.covering_page();
        for view in &self.tasks {
            let visible = terminal_page
                && self.selected.as_deref() == Some(view.task.id())
                && !view.task.is_archived()
                && !view.task.is_external();
            if let Some(terminal) = &view.agent_terminal {
                terminal.update(cx, |terminal, cx| terminal.set_visible(visible, cx));
            }
            if let Some(terminal) = &view.terminal {
                let visible = visible && view.show_terminal;
                terminal.update(cx, |terminal, cx| terminal.set_visible(visible, cx));
            }
        }
        v_flex()
            .relative()
            .items_stretch()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .track_focus(&self.focus)
            // 在终端之前截住：终端会把 Esc 和 ⌘⇧Space 当作按键发给 CLI
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if this.voice.is_some() && key.key == "escape" {
                    cx.stop_propagation();
                    this.cancel_voice(cx);
                } else if key.key == "space"
                    && key.modifiers.platform
                    && key.modifiers.shift
                    && !key.modifiers.control
                    && !key.modifiers.alt
                {
                    cx.stop_propagation();
                    if !event.is_held {
                        this.voice_pressed(voice::Trigger::Key, window, cx);
                    }
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, window, cx| {
                if event.keystroke.key == "space" {
                    this.voice_released(voice::Trigger::Key, window, cx);
                }
            }))
            // ⌘ 还按着时 macOS 不会把 Space 的松开发给窗口，所以 ⌘ 或 ⇧ 先松开也算松手
            .on_modifiers_changed(
                cx.listener(|this, event: &ModifiersChangedEvent, window, cx| {
                    if !(event.modifiers.platform && event.modifiers.shift) {
                        this.voice_released(voice::Trigger::Key, window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &VoiceInput, window, cx| {
                this.voice_pressed(voice::Trigger::Menu, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &NewTask, window, cx| this.new_conversation(window, cx)),
            )
            .on_action(cx.listener(Self::save_file))
            .on_action(cx.listener(|this, _: &CloseConversationTab, window, cx| {
                if !this.covering_page()
                    && let Some(id) = this.selected.clone()
                {
                    this.close_tab(&id, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(
                cx.listener(|this, _: &ReopenClosedConversationTab, window, cx| {
                    this.reopen_closed_tab(window, cx)
                }),
            )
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
            .on_action(cx.listener(Self::search_files))
            .on_action(cx.listener(|this, _: &CloseSearch, window, cx| {
                if this.searching {
                    this.close_search(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.request_quit(window, cx)))
            .on_action(cx.listener(|this, _: &QuitStoppingTasks, window, cx| {
                this.request_quit_stopping_tasks(window, cx)
            }))
            .on_action(cx.listener(|this, _: &FollowSystemAppearance, window, cx| {
                this.set_appearance(Appearance::System, window, cx)
            }))
            .on_action(cx.listener(|this, _: &UseLightAppearance, window, cx| {
                this.set_appearance(Appearance::Light, window, cx)
            }))
            .on_action(cx.listener(|this, _: &UseDarkAppearance, window, cx| {
                this.set_appearance(Appearance::Dark, window, cx)
            }))
            .child(self.title_bar(window, cx))
            .children(self.voice_bar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .bg(cx.theme().sidebar)
                    .child(
                        div().w(rems(SIDEBAR_REMS)).flex_shrink_0().child(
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
                            .bg(cx.theme().background)
                            .border_l_1()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .rounded_tl(cx.theme().radius_lg)
                            .when_some(self.update_banner(cx), |el, text| {
                                let switching = self.daemon_upgrading;
                                let confirm = !self.switch_effects(cx).is_empty();
                                el.child(
                                    banner(cx)
                                        .child(
                                            Icon::new(IconName::Info)
                                                .size_4()
                                                .flex_shrink_0()
                                                .text_color(cx.theme().muted_foreground),
                                        )
                                        .child(div().flex_1().min_w_0().child(text))
                                        .when(!switching, |el| {
                                            el.child(
                                                Button::new("dismiss-update")
                                                    .ghost()
                                                    .small()
                                                    .label("收起")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.update_banner_hidden = true;
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                Button::new("switch-daemon")
                                                    .outline()
                                                    .small()
                                                    .label(if confirm {
                                                        "切换到当前版本…"
                                                    } else {
                                                        "切换到当前版本"
                                                    })
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.request_daemon_switch(window, cx)
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                            })
                            .when_some(self.error.clone(), |el, error| {
                                el.child(
                                    banner(cx)
                                        .child(
                                            Icon::new(IconName::CircleAlert)
                                                .size_4()
                                                .flex_shrink_0()
                                                .text_color(cx.theme().danger),
                                        )
                                        .child(div().flex_1().min_w_0().child(error))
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
                            .child(
                                div().flex_1().min_h_0().child(
                                    self.page
                                        .clone()
                                        .cached(StyleRefinement::default().size_full()),
                                ),
                            ),
                    ),
            )
    }
}

impl Workspace {
    fn page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let terminal_page = !self.covering_page();
        let content_key = if self.searching {
            "search".to_owned()
        } else if self.show_form {
            "new".to_owned()
        } else if self.todos_open {
            "todos".to_owned()
        } else if self.inbox {
            "inbox".to_owned()
        } else {
            self.selected.clone().unwrap_or_else(|| "welcome".into())
        };
        let content = if self.searching {
            self.search_content(cx)
        } else if self.show_form {
            self.form(cx)
        } else if self.todos_open {
            self.todos_content(cx)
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
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("让 Agent 在独立 worktree 中工作"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("用本机的 Claude Code、Codex 或 pi，随时查看代码和运行结果。"),
                )
                .child(
                    h_flex()
                        .pt_2()
                        .gap_2()
                        .child(
                            Button::new("first-task")
                                .primary()
                                .label("新会话")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.new_conversation(window, cx)
                                })),
                        )
                        .child(
                            Button::new("welcome-search")
                                .outline()
                                .label("搜索会话")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.open_search(window, cx)),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("⌘N 新会话 · ⌘K 搜索 · ⌘W 关闭标签"),
                )
                .into_any_element()
        };
        let motion = cx.theme().motion_tokens();
        let easing = motion.easing_enter.clone();
        let content = div().size_full().child(content);
        // GPUI reuses a cached view's paint at the opacity it was drawn with, so a fading page would leave terminal rows invisible.
        let shows_terminal = terminal_page && self.index().is_some();
        if cx.reduce_motion() || shows_terminal {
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
        }
    }
}

impl Workspace {
    pub(crate) fn set_appearance(
        &mut self,
        appearance: Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.appearance = appearance;
        appearance.apply(Some(window), cx);
        if let Err(error) = appearance.save(self.store.root()) {
            self.error = Some(format!("外观设置没有保存，重启后会恢复原来的外观：{error}"));
        }
        cx.notify();
    }
}
