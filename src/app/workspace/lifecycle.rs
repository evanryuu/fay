use super::*;

/// 谁让 Agent 启动：用户自己点的要记一次活动并聚焦；换后台服务后接着运行的保持列表顺序，只给原来选中的会话焦点
#[derive(Clone, Copy)]
enum Launch {
    User,
    Switch { focus: bool },
}

impl Workspace {
    pub(crate) fn pick_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(crate) fn create_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating || self.daemon_upgrading || self.tasks.iter().any(|view| view.archiving) {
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
        let link_prompt = prompt.clone();
        let link_intent = self.take_link_intent();
        let create_requirement = self.todo.create_requirement && !link_intent.started_from_todo();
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
                        this.link_new_conversation(id.clone(), link_prompt, link_intent, cx);
                        this.add_view(task, window, cx);
                        this.select(id.clone(), window, cx);
                        this.show_form = false;
                        this.inbox = false;
                        this.archived = false;
                        let ix = this.tasks.len() - 1;
                        this.save_task(ix);
                        this.run(ix, window, cx);
                        this.title.update(cx, |s, cx| s.set_value("", window, cx));
                        this.prompt.update(cx, |s, cx| s.set_value("", window, cx));
                        this.todo.create_requirement = false;
                        if create_requirement {
                            this.create_requirement_for_new_conversation(id, window, cx);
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

    pub(crate) fn new_directory_conversation(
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

    pub(crate) fn run(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.start_agent(ix, Launch::User, window, cx);
    }

    fn start_agent(
        &mut self,
        ix: usize,
        launch: Launch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 切换期间新开的终端会落到正要退出的旧后台服务里
        if self.daemon_upgrading || self.tasks[ix].task.is_archived() || self.tasks[ix].archiving {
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
        match launch {
            Launch::User => self.tasks[ix].task.start(),
            Launch::Switch { .. } => self.tasks[ix].task.restart(),
        }
        self.save_task(ix);
        let task = self.tasks[ix].task.clone();
        let launched = match &self.daemon {
            Ok(client) => {
                client.launch(&task, crate::components::terminal_view::palette(cx.theme()))
            }
            Err(error) => Err(anyhow::anyhow!(error.clone())),
        };
        match launched {
            Ok(terminal) => {
                let view = self.attach_agent(ix, terminal, task.run(), window, cx);
                if matches!(launch, Launch::User | Launch::Switch { focus: true }) {
                    view.read(cx).focus_handle().focus(window, cx);
                }
            }
            Err(error) => {
                self.tasks[ix].task.transition(Status::Failed);
                self.error = Some(error.to_string());
                self.save_task(ix);
            }
        }
        cx.notify();
    }

    fn attach_agent(
        &mut self,
        ix: usize,
        terminal: Arc<RemoteTerminal>,
        run: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        let view = cx.new(|cx| TerminalView::new(terminal, window, cx));
        // A return key goes straight to the CLI; this only updates the sidebar's activity state.
        let id = self.tasks[ix].task.id().to_owned();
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
        self.tasks[ix].terminal_run = Some(run);
        self.tasks[ix].agent_terminal = Some(view.clone());
        view
    }

    /// 别的会话用 fay_spawn 派发出来的会话：放进列表并接上终端，不抢当前选中的会话
    pub(crate) fn receive_spawned(
        &mut self,
        task: AgentTask,
        terminal: TerminalInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(client) = self.daemon.clone() else {
            return;
        };
        // 窗口启动时可能已经从数据库读到了这一行，那就只补上终端
        let ix = match self
            .tasks
            .iter()
            .position(|view| view.task.id() == task.id())
        {
            Some(ix) if self.tasks[ix].agent_terminal.is_some() => return,
            Some(ix) => ix,
            None => {
                self.add_view(task, window, cx);
                self.tasks.len() - 1
            }
        };
        match client.attach(&terminal) {
            Ok(remote) => {
                self.attach_agent(ix, remote, terminal.run, window, cx);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    /// 连着另一个版本的后台服务时的提示；忙的 Agent 数每次绘制现算，不会停在旧数字上
    pub(crate) fn update_banner(&self, cx: &App) -> Option<String> {
        if self.daemon_upgrading {
            return Some("正在切换到当前版本的后台服务，Agent 会接着原来的对话重新启动…".into());
        }
        if !self.daemon_stale {
            return None;
        }
        let (live, busy) = self.daemon_agents(cx);
        // 收起只管 Agent 还在忙的这段时间，它们都停下来后提示重新出现，不然就找不到切换入口了
        if self.update_banner_hidden && busy > 0 {
            return None;
        }
        Some(if live.is_empty() {
            "后台服务还是另一个版本的 Fay 启动的。现在没有 Agent 在运行，可以切换到当前版本。"
                .into()
        } else if busy == 0 {
            "后台服务还是另一个版本的 Fay 启动的。现在所有 Agent 都停在输入框，可以切换到当前版本。"
                .into()
        } else {
            format!(
                "后台服务还是另一个版本的 Fay 启动的。还有 {busy} 个 Agent 正在工作或等你授权，等它们停下来后再点「切换到当前版本」，就不会打断这一轮。"
            )
        })
    }

    /// 后台服务里还活着的 Agent，以及其中正在干活或等授权的个数
    fn daemon_agents(&self, cx: &App) -> (Vec<usize>, usize) {
        let live: Vec<usize> = (0..self.tasks.len())
            .filter(|ix| {
                self.tasks[*ix]
                    .agent_terminal
                    .as_ref()
                    .is_some_and(|view| !view.read(cx).terminal().closed())
            })
            .collect();
        let busy = live
            .iter()
            .filter(|ix| self.tasks[**ix].task.status().active())
            .count();
        (live, busy)
    }

    /// 打开窗口时如果 Agent 都停在输入框就直接切换：shell 在关窗口时已经结束，代价是退出前输入框里没发出的草稿会丢
    pub(crate) fn switch_daemon_on_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.daemon_stale && self.daemon_agents(cx).1 == 0 {
            self.switch_daemon(window, cx);
        }
    }

    /// 切换会带来的影响，一条一句；为空时切换不影响任何正在用的东西，不用确认
    pub(crate) fn switch_effects(&self, cx: &App) -> Vec<String> {
        let (live, busy) = self.daemon_agents(cx);
        let shells = self
            .tasks
            .iter()
            .filter(|view| {
                view.terminal
                    .as_ref()
                    .is_some_and(|view| !view.read(cx).terminal().closed())
            })
            .count();
        let idle = live.len() - busy;
        let mut effects = Vec::new();
        if busy > 0 {
            effects.push(format!("正在工作或等授权的 {busy} 个 Agent 会中断这一轮。"));
        }
        if idle > 0 {
            effects.push(format!(
                "停在输入框的 {idle} 个 Agent 会接着原来的对话重新启动，输入框里还没发出的文字会丢失。"
            ));
        }
        if shells > 0 {
            effects.push(format!("打开着的 {shells} 个终端会关闭。"));
        }
        effects
    }

    /// 提示条上的「切换到当前版本」：会打断这一轮或关掉终端时先说清楚再切
    pub(crate) fn request_daemon_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating || self.tasks.iter().any(|v| v.archiving) {
            self.error = Some("正在新建或归档会话，完成后再切换后台服务。".into());
            cx.notify();
            return;
        }
        let effects = self.switch_effects(cx);
        if effects.is_empty() {
            self.switch_daemon(window, cx);
            return;
        }
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            dialog
                .confirm()
                .title("切换到当前版本的后台服务？")
                .child(v_flex().gap_1().children(effects.clone()))
                .ok_text("切换")
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| this.switch_daemon(window, cx));
                    true
                })
        });
    }

    /// 结束旧后台服务里的终端、换成当前版本的后台服务，再用 CLI 的原生恢复接着运行原来的 Agent
    fn switch_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daemon_stale
            || self.daemon_upgrading
            || self.creating
            || self.tasks.iter().any(|v| v.archiving)
        {
            return;
        }
        let Ok(old) = self.daemon.clone() else {
            return;
        };
        self.daemon_upgrading = true;
        let live = self.daemon_agents(cx).0;
        // 和「退出并停止所有任务」一样：被打断的这一轮标成已中断，恢复后不会还显示「运行中」或「等待回答」
        for &ix in &live {
            if self.tasks[ix].task.status().active() {
                self.tasks[ix].task.transition(Status::Interrupted);
            }
        }
        let resume: Vec<String> = live
            .into_iter()
            .map(|ix| self.tasks[ix].task.id().to_owned())
            .collect();
        let terminals: Vec<_> = self
            .tasks
            .iter()
            .flat_map(|view| [&view.terminal, &view.agent_terminal])
            .flatten()
            .map(|view| view.read(cx).terminal())
            .collect();
        // 先交还事件：结束终端产生的退出事件由旧后台服务记账，不会在窗口里弹出「失败」通知
        self.release_daemon();
        let root = self.store.root().to_path_buf();
        let events = self.daemon_events.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || -> anyhow::Result<_> {
                for terminal in terminals {
                    terminal.shutdown();
                }
                let retired = old.retire(&root);
                // 旧服务退了就拉起当前版本；没退就重新接回它，窗口不会停在不接收事件的状态
                let exe = std::env::current_exe()?;
                let (client, stale) = Client::connect_or_spawn(&root, &exe, events)?;
                client.own()?;
                Ok((client, stale.is_some(), retired.err()))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.daemon_upgrading = false;
                match result {
                    Ok((client, stale, refused)) => {
                        this.daemon = Ok(client);
                        this.daemon_stale = stale;
                        this.update_banner_hidden = false;
                        // 第一次没退出、重连时才退掉的情况，最后还是换成了当前版本，不用报错
                        if let Some(error) = refused.filter(|_| stale) {
                            this.error = Some(format!(
                                "没能切换后台服务，已在原来的后台服务里恢复会话。{error:#}"
                            ));
                        }
                        let selected = this.selected.clone();
                        for id in resume {
                            if let Some(ix) = this.tasks.iter().position(|v| v.task.id() == id) {
                                let focus = selected.as_deref() == Some(id.as_str());
                                this.start_agent(ix, Launch::Switch { focus }, window, cx);
                            }
                        }
                    }
                    Err(error) => {
                        this.daemon = Err(format!("无法连接后台服务，暂时不能运行 Agent：{error:#}"));
                        this.daemon_stale = false;
                        this.error = Some(format!(
                            "没能切换后台服务，也没能重新连上：{error:#}。退出 Fay 再打开，停掉的会话可以从会话列表里恢复。"
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 窗口重新打开时接回后台服务里的终端；窗口异常退出留下的 shell 没有人会再用，直接结束
    pub(crate) fn reattach(
        &mut self,
        terminals: Vec<TerminalInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(client) = self.daemon.clone() else {
            return;
        };
        for info in terminals {
            let ix = self.tasks.iter().position(|v| v.task.id() == info.task_id);
            match client.attach(&info) {
                Ok(terminal) if info.kind == Kind::Agent => {
                    if let Some(ix) = ix {
                        self.attach_agent(ix, terminal, info.run, window, cx);
                    }
                }
                Ok(terminal) => terminal.shutdown(),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }

    pub(crate) fn set_pending(&mut self, id: &str, pending: bool, cx: &mut Context<Self>) {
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

    /// 终端进程已退出时，再次打开会换成一个新的终端
    pub(crate) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index() else {
            return;
        };
        let alive = self.tasks[ix]
            .terminal
            .as_ref()
            .is_some_and(|view| !view.read(cx).terminal().closed());
        if alive && self.tasks[ix].shown_terminal().is_some() {
            self.hide_terminal(ix, window, cx);
            return;
        }
        if self.tasks[ix].archiving || self.tasks[ix].task.is_archived() {
            return;
        }
        if !alive && self.daemon_upgrading {
            return;
        }
        if !alive {
            let path = self.tasks[ix].task.worktree().to_path_buf();
            let id = self.tasks[ix].task.id().to_owned();
            let opened = match &self.daemon {
                Ok(client) => client.shell(
                    &id,
                    &path,
                    crate::components::terminal_view::palette(cx.theme()),
                ),
                Err(error) => Err(anyhow::anyhow!(error.clone())),
            };
            match opened {
                Ok(terminal) => {
                    let view = cx.new(|cx| TerminalView::new(terminal, window, cx).hideable());
                    let hide = cx.subscribe_in(
                        &view,
                        window,
                        move |this, _, _: &crate::components::terminal_view::Hide, window, cx| {
                            if let Some(ix) = this.tasks.iter().position(|v| v.task.id() == id) {
                                this.hide_terminal(ix, window, cx);
                            }
                        },
                    );
                    self.tasks[ix].terminal = Some(view);
                    self.tasks[ix].terminal_hide = Some(hide);
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                    return;
                }
            }
        }
        self.tasks[ix].show_terminal = true;
        if let Some(terminal) = &self.tasks[ix].terminal {
            terminal.read(cx).focus_handle().focus(window, cx);
        }
        cx.notify();
    }

    /// 隐藏的终端仍持有焦点时，快捷键会落到窗口根节点而不是工作区，所以要把焦点交还
    fn hide_terminal(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tasks[ix].show_terminal = false;
        if let Some(terminal) = &self.tasks[ix].agent_terminal
            && self.selected.as_deref() == Some(self.tasks[ix].task.id())
        {
            terminal.read(cx).focus_handle().focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    /// 退出只关窗口，Agent 留在后台服务里继续运行
    pub(crate) fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tasks.iter().any(|v| v.archiving) {
            self.error = Some("正在归档会话，请完成后再退出。".into());
            cx.notify();
            return;
        }
        if !self.tasks.iter().any(|v| v.dirty) {
            self.finish_quit(false, cx);
            return;
        }
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            dialog
                .confirm()
                .title("退出 fay？")
                .child("未保存的编辑会丢失。Agent 会在后台继续运行，下次打开 Fay 可以接着看。")
                .ok_text("退出")
                .cancel_text("继续工作")
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| this.finish_quit(false, cx));
                    true
                })
        });
    }

    pub(crate) fn request_quit_stopping_tasks(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tasks.iter().any(|v| v.archiving) {
            self.error = Some("正在归档会话，请完成后再退出。".into());
            cx.notify();
            return;
        }
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            dialog.confirm().title("停止所有任务并退出？")
                .child("正在运行的 Agent 和终端会停止，未保存的编辑会丢失。任务、会话记录和 worktree 会保留。")
                .ok_text("停止任务并退出").cancel_text("继续工作")
                .on_ok(move |_, _, cx| { let _ = view.update(cx, |this, cx| this.finish_quit(true, cx)); true })
        });
    }

    /// 先把窗口里的状态写完，再把 Agent 事件交还后台服务，两边不会同时写同一个会话
    pub(crate) fn finish_quit(&mut self, stop_agents: bool, cx: &mut Context<Self>) {
        if stop_agents {
            for ix in 0..self.tasks.len() {
                if self.tasks[ix].task.status().active() && !self.tasks[ix].task.is_external() {
                    self.tasks[ix].task.transition(Status::Interrupted);
                }
            }
        }
        let terminals: Vec<_> = self
            .tasks
            .iter()
            .flat_map(|view| {
                [
                    Some(&view.terminal),
                    stop_agents.then_some(&view.agent_terminal),
                ]
            })
            .flatten()
            .flatten()
            .map(|view| view.read(cx).terminal())
            .collect();
        cx.spawn(async move |this, cx| {
            smol::unblock(move || {
                for terminal in terminals {
                    terminal.shutdown();
                }
            })
            .await;
            let _ = this.update(cx, |this, _| this.release_daemon());
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// 在同一次更新里写完、交还、补写，中间不会有新的保存排进队列，交还之后只剩后台服务一个写入方
    fn release_daemon(&mut self) {
        for ix in 0..self.tasks.len() {
            self.save_task(ix);
        }
        let (done, wait) = mpsc::channel();
        let _ = self.persist.send(Persist::Flush(done));
        let _ = wait.recv_timeout(std::time::Duration::from_secs(3));
        let Ok(client) = &self.daemon else {
            return;
        };
        let _ = client.release();
        // 派发出来的新会话已经由后台服务写进数据库，这里只补写状态
        while let Ok(notice) = self.received.try_recv() {
            let Notice::Agent(envelope) = notice else {
                continue;
            };
            if let Some(ix) = self.event_target(&envelope) {
                agent::apply(&mut self.tasks[ix].task, envelope.event);
                let _ = self.store.save(&self.tasks[ix].task);
            } else if !self
                .tasks
                .iter()
                .any(|view| view.task.id() == envelope.task_id)
                && let Ok(Some(mut task)) = self.store.task(&envelope.task_id)
                && task.accepts_events(envelope.run)
            {
                // 还没来得及显示的子任务：窗口接管期间后台服务不写库，这里补上
                agent::apply(&mut task, envelope.event);
                let _ = self.store.save(&task);
            }
        }
    }

    pub(crate) fn request_archive(
        &mut self,
        id: &str,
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

    pub(crate) fn archive_conversation(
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

    pub(crate) fn load_archive(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(crate) fn unarchive_conversation(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.tasks.iter().position(|v| v.task.id() == id) else {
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
        if self.selected.as_deref() == Some(id) {
            self.archived = false;
        }
        self.error = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn request_rename(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.tasks.iter().position(|v| v.task.id() == id) else {
            return;
        };
        let id = self.tasks[ix].task.id().to_owned();
        let current = self.tasks[ix].task.title().to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let owner = cx.entity().downgrade();
        let submit = {
            let input = input.downgrade();
            move |cx: &mut App| {
                let Some(title) = input.upgrade().map(|input| input.read(cx).value()) else {
                    return;
                };
                let _ = owner.update(cx, |this, cx| this.rename_conversation(&id, &title, cx));
            }
        };
        let on_enter = submit.clone();
        cx.subscribe_in(
            &input,
            window,
            move |_, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    on_enter(cx);
                    window.close_dialog(cx);
                }
            },
        )
        .detach();
        window.open_alert_dialog(cx, {
            let input = input.clone();
            move |dialog, _, _| {
                let submit = submit.clone();
                dialog
                    .confirm()
                    .title("重命名会话")
                    .child(Input::new(&input).aria_label("会话名称"))
                    .ok_text("重命名")
                    .cancel_text("取消")
                    .on_ok(move |_, _, cx| {
                        submit(cx);
                        true
                    })
            }
        });
        input.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(crate) fn rename_conversation(&mut self, id: &str, title: &str, cx: &mut Context<Self>) {
        let Some(ix) = self.tasks.iter().position(|view| view.task.id() == id) else {
            return;
        };
        if self.tasks[ix].task.rename(title) {
            self.save_task(ix);
            cx.notify();
        }
    }

    pub(crate) fn resume_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
}
