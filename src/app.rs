use crate::{NewTask, Quit, SaveFile, ui::terminal::TerminalView};
use fay::{
    agent::{self, Envelope, Event},
    editor::Document,
    store::Store,
    task::{AgentKind, Status, Task as AgentTask},
    worktree,
};
use gpui_kit::component::{
    button::*,
    input::{Editor, EditorState, Input, InputEvent, InputState, Textarea, TextareaState},
    list::ListItem,
    resizable::{h_resizable, resizable_panel, v_resizable},
    tree::{TreeItem, TreeState, tree},
    *,
};
use gpui_kit::{prelude::FluentBuilder, *};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

enum Persist {
    Task(AgentTask),
    Flush(mpsc::Sender<()>),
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
}

pub struct Workspace {
    store: Arc<Store>,
    persist: mpsc::Sender<Persist>,
    events: async_channel::Sender<Envelope>,
    tasks: Vec<TaskView>,
    selected: Option<String>,
    show_form: bool,
    inbox: bool,
    creating: bool,
    error: Option<String>,
    repository: Entity<InputState>,
    base: Entity<InputState>,
    title: Entity<InputState>,
    prompt: Entity<TextareaState>,
    executable: Entity<InputState>,
    agent: AgentKind,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(
        store: Arc<Store>,
        tasks: Vec<AgentTask>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events, receiver) = async_channel::unbounded::<Envelope>();
        let (persist, saves) = mpsc::channel();
        let db = store.clone();
        let errors = events.clone();
        std::thread::spawn(move || {
            for save in saves {
                let result = match save {
                    Persist::Task(task) => db.save(&task),
                    Persist::Flush(done) => {
                        let _ = done.send(());
                        Ok(())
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
        let mut this = Self {
            store,
            persist,
            events,
            tasks: vec![],
            selected: None,
            show_form: false,
            inbox: false,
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
            _subscriptions: vec![],
        };
        for task in tasks {
            this.add_view(task, window, cx);
        }
        this.focus.focus(window, cx);
        this
    }

    fn index(&self) -> Option<usize> {
        self.selected
            .as_ref()
            .and_then(|id| self.tasks.iter().position(|v| v.task.id() == id))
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
            task,
        });
        self.selected = Some(id.clone());
        self.refresh_files(id, window, cx);
    }

    fn receive(&mut self, envelope: Envelope, window: &mut Window, cx: &mut Context<Self>) {
        if envelope.task_id.is_empty() {
            if let Event::Failed(error) = envelope.event {
                self.error = Some(error);
                cx.notify();
            }
            return;
        }
        let Some(ix) = self
            .tasks
            .iter()
            .position(|v| v.task.id() == envelope.task_id && v.task.run() == envelope.run)
        else {
            return;
        };
        let refresh = matches!(
            envelope.event,
            Event::Completed | Event::Failed(_) | Event::Exited(_)
        );
        match envelope.event {
            Event::Running => self.tasks[ix].task.transition(Status::Running),
            Event::Waiting => {
                if self.tasks[ix].task.status() != Status::Completed {
                    self.tasks[ix].task.transition(Status::Waiting);
                }
            }
            Event::Session(id) => self.tasks[ix].task.set_session(id),
            Event::Completed => self.tasks[ix].task.transition(Status::Completed),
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
        self.save_task(ix);
        if refresh {
            self.refresh_files(envelope.task_id, window, cx);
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
                let path = path.to_string_lossy().into_owned();
                let _ = this.update_in(cx, |this, window, cx| {
                    this.repository
                        .update(cx, |state, cx| state.set_value(path, window, cx));
                });
            }
        })
        .detach();
    }

    fn create_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        let repository = PathBuf::from(self.repository.read(cx).value().trim());
        let title = self.title.read(cx).value().trim().to_owned();
        let prompt = self.prompt.read(cx).value().trim().to_owned();
        let executable = PathBuf::from(self.executable.read(cx).value().trim());
        let base = self.base.read(cx).value().trim().to_owned();
        if title.is_empty() || prompt.is_empty() || repository.as_os_str().is_empty() {
            self.error = Some("请填写仓库、任务名称和任务描述。".into());
            cx.notify();
            return;
        }
        if !agent::executable(&executable) {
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
        let root = self.store.root().join("worktrees");
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || -> anyhow::Result<AgentTask> {
                let path = worktree::create(&repository, &base, task.branch(), &root, task.id())?;
                task.set_worktree(path);
                Ok(task)
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.creating = false;
                match result {
                    Ok(task) => {
                        this.add_view(task, window, cx);
                        this.show_form = false;
                        this.inbox = false;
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

    fn run(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tasks[ix]
            .agent_terminal
            .as_ref()
            .is_some_and(|view| !view.read(cx).terminal().closed())
        {
            return;
        }
        self.tasks[ix].task.start();
        self.save_task(ix);
        let task = self.tasks[ix].task.clone();
        match agent::launch(&task, self.store.root(), self.events.clone()) {
            Ok(terminal) => {
                let view = cx.new(|cx| TerminalView::new(terminal, window, cx));
                // A return key goes straight to the CLI; this only updates the sidebar's activity state.
                let id = task.id().to_owned();
                self._subscriptions.push(cx.subscribe(
                    &view,
                    move |this, _, _: &crate::ui::terminal::Submitted, cx| {
                        if let Some(ix) = this.tasks.iter().position(|v| v.task.id() == id) {
                            this.tasks[ix].task.transition(Status::Running);
                            this.save_task(ix);
                            cx.notify();
                        }
                    },
                ));
                view.read(cx).focus_handle().focus(window, cx);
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
        self.selected = Some(id);
        self.show_form = false;
        if let Some(ix) = self.index() {
            if let Some(view) = &self.tasks[ix].agent_terminal {
                view.read(cx).focus_handle().focus(window, cx);
            }
            self.tasks[ix].task.acknowledge();
            self.save_task(ix);
        }
        cx.notify();
    }

    fn refresh_files(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.tasks.iter_mut().find(|v| v.task.id() == id) else {
            return;
        };
        if view.files_loading {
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
        if view.file_loading || view.saving {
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
        if view.saving {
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
        if self.tasks[ix].terminal.is_some() {
            return;
        }
        let path = self.tasks[ix].task.worktree().to_path_buf();
        match fay::terminal::Terminal::open(&path) {
            Ok(terminal) => {
                self.tasks[ix].terminal =
                    Some(cx.new(|cx| TerminalView::new(Arc::new(terminal), window, cx)))
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            if self.tasks[ix].task.status().active() {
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

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = self
            .tasks
            .iter()
            .filter(|v| v.task.needs_attention())
            .count();
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                v_flex()
                    .p_4()
                    .gap_3()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("fay"))
                    .child(
                        Button::new("new-task")
                            .primary()
                            .label("新建任务")
                            .icon(IconName::Plus)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_form = true;
                                this.error = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("all-tasks")
                                    .ghost()
                                    .small()
                                    .selected(!self.inbox)
                                    .label("全部任务")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inbox = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("inbox")
                                    .ghost()
                                    .small()
                                    .selected(self.inbox)
                                    .label(format!("待处理 {count}"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inbox = true;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .id("task-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .gap_1()
                    .children(
                        self.tasks
                            .iter()
                            .filter(|v| !self.inbox || v.task.needs_attention())
                            .map(|view| {
                                let id = view.task.id().to_owned();
                                let selected = self.selected.as_deref() == Some(&id);
                                v_flex()
                                    .p_2()
                                    .gap_1()
                                    .rounded_md()
                                    .when(selected, |e| e.bg(cx.theme().muted))
                                    .child(
                                        Button::new(SharedString::from(format!("task-{id}")))
                                            .ghost()
                                            .w_full()
                                            .label(view.task.title().to_owned())
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.select(id.clone(), window, cx)
                                            })),
                                    )
                                    .child(
                                        h_flex()
                                            .px_2()
                                            .gap_2()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(view.task.agent().label())
                                            .child("·")
                                            .child(view.task.status().label()),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(view.task.branch().to_owned()),
                                    )
                            }),
                    )
                    .when(self.inbox && count == 0, |el| {
                        el.child(
                            div()
                                .p_4()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child("暂时没有待处理任务"),
                        )
                    }),
            )
            .child(
                div()
                    .p_4()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("本机 Agent · 独立 worktree"),
            )
            .into_any_element()
    }

    fn form(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .p_8()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(42.))
                    .gap_4()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("新建任务"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("选择仓库，写下目标。Agent 会在独立 worktree 中工作。"),
                    )
                    .child(
                        v_flex().gap_2().child("Git 仓库").child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .child(Input::new(&self.repository).aria_label("Git 仓库")),
                                )
                                .child(Button::new("choose-repo").label("选择…").on_click(
                                    cx.listener(|this, _, w, cx| this.pick_repository(w, cx)),
                                )),
                        ),
                    )
                    .child(
                        h_flex()
                            .gap_4()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_2()
                                    .child("任务名称")
                                    .child(Input::new(&self.title).aria_label("任务名称")),
                            )
                            .child(
                                v_flex()
                                    .w_40()
                                    .gap_2()
                                    .child("起始分支")
                                    .child(Input::new(&self.base).aria_label("起始分支")),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child("Agent")
                            .child(h_flex().gap_2().children(AgentKind::ALL.map(|agent| {
                                Button::new(agent.executable())
                                    .outline()
                                    .selected(self.agent == agent)
                                    .label(agent.label())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.agent = agent;
                                        let path = agent::discover(agent)
                                            .map(|p| p.to_string_lossy().into_owned())
                                            .unwrap_or_default();
                                        this.executable.update(cx, |state, cx| {
                                            state.set_value(path, window, cx)
                                        });
                                        cx.notify();
                                    }))
                            }))),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().text_sm().child("本机 CLI 路径"))
                            .child(Input::new(&self.executable).aria_label("CLI 路径")),
                    )
                    .child(
                        v_flex().gap_2().child("任务描述").child(
                            Textarea::new(&self.prompt)
                                .h(rems(8.))
                                .aria_label("任务描述"),
                        ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("worktree 从已提交的起点创建，不包含原目录未提交的修改。"),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("cancel-new")
                                    .ghost()
                                    .label("取消")
                                    .disabled(self.creating)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_form = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("create-task")
                                    .primary()
                                    .label(if self.creating {
                                        "正在创建 worktree…"
                                    } else {
                                        "创建并运行"
                                    })
                                    .disabled(self.creating)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.create_task(window, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn task_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        let task_id = view.task.id().to_owned();
        let conversation = v_flex()
            .size_full()
            .min_h_0()
            .when_some(view.agent_terminal.clone(), |el, terminal| {
                el.child(terminal)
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
                            .gap_2()
                            .child("会话已停止，worktree 和 CLI 历史记录已保留。")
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
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(view.task.title().to_owned()),
                            )
                            .child(
                                div()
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
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(ix) = this.index() {
                                    this.tasks[ix].show_code = !this.tasks[ix].show_code;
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = if self.show_form {
            self.form(cx)
        } else if let Some(ix) = self.index() {
            self.task_content(ix, cx)
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_4()
                .child(
                    Icon::new(IconName::Folder)
                        .size_12()
                        .text_color(cx.theme().muted_foreground),
                )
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
                        .label("创建第一个任务")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_form = true;
                            cx.notify();
                        })),
                )
                .into_any_element()
        };
        h_flex()
            .items_stretch()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewTask, _, cx| {
                this.show_form = true;
                cx.notify();
            }))
            .on_action(cx.listener(Self::save_file))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.request_quit(window, cx)))
            .child(div().w_64().flex_shrink_0().child(self.sidebar(cx)))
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
            )
    }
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
