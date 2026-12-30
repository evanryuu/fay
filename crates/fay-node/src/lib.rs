//! Electron 窗口的会话控制器：持有数据库、写库线程、后台服务连接和全部会话，规则都来自 fay::workflow
use fay::{
    agent::{self, Envelope, Event},
    chat::{self, ChatCommand},
    daemon::{Client, Kind, Notice, Phase, RemoteTerminal, TerminalInfo},
    document::Document,
    integrations::{external::ClaudeEvent, reviews},
    session::{
        history, merge_requests,
        naming::directory_conversation,
        pins::Pins,
        projects as session_projects, search,
        task::{AgentKind, Closure, Status, Task as Conversation},
    },
    storage::{self, store::Store},
    terminal::TerminalPalette,
    tracker::command::SystemRunner,
    vcs::{changes, worktree},
    workflow::{
        self, archive, create, events, idle, import, notice,
        overseer::{self, Overseer},
        persist::Persister,
        quit, switch,
    },
};
use napi::{
    Env, JsFunction, Task as NapiTask,
    bindgen_prelude::{AsyncTask, Buffer},
    threadsafe_function::{
        ErrorStrategy, ThreadSafeCallContext, ThreadsafeFunction, ThreadsafeFunctionCallMode,
    },
};
use napi_derive::napi;

mod projects;
mod todos;
mod voice;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::Duration,
};

/// 界面重新接上终端时能重放的输出上限
const OUTPUT_KEEP: usize = 2 << 20;

/// 订阅后台服务原始输出后留在本地的一段，界面重开时从这里重放
type Kept = Arc<Mutex<Output>>;

enum Output {
    /// 终端输出，只留末尾 OUTPUT_KEEP 字节
    Raw(VecDeque<u8>),
    /// 图形界面会话的事件，从头留着，截断会丢消息
    Chat(chat::log::Log),
}

impl Output {
    fn new(chat: bool, replay: &[u8]) -> Self {
        let mut output = if chat {
            Self::Chat(Default::default())
        } else {
            Self::Raw(VecDeque::new())
        };
        output.extend(replay);
        output
    }

    fn extend(&mut self, bytes: &[u8]) {
        match self {
            Self::Raw(kept) => {
                kept.extend(bytes);
                let excess = kept.len().saturating_sub(OUTPUT_KEEP);
                kept.drain(..excess);
            }
            Self::Chat(log) => log.extend(&String::from_utf8_lossy(bytes)),
        }
    }

    fn replay(&self) -> Vec<u8> {
        match self {
            Self::Raw(kept) => kept.iter().copied().collect(),
            Self::Chat(log) => log.replay(),
        }
    }
}

type Emit = ThreadsafeFunction<String, ErrorStrategy::Fatal>;
type EmitOutput = ThreadsafeFunction<(String, Vec<u8>), ErrorStrategy::Fatal>;

fn error(message: impl std::fmt::Display) -> napi::Error {
    napi::Error::from_reason(message.to_string())
}

/// 一个会话和它接着的 Agent 终端
struct View {
    task: Conversation,
    terminal: Option<Arc<RemoteTerminal>>,
    /// 当前接着的终端是第几轮；只接受这一轮的事件
    run: Option<u64>,
    archiving: bool,
    /// 订阅后台服务原始输出之后留下的一段，界面重开时从这里重放
    output: Option<Kept>,
    /// 在工作目录打开的终端，收起后进程继续运行
    shell: Option<Arc<RemoteTerminal>>,
    shell_output: Option<Kept>,
    /// 第几次打开工作目录终端；重新打开后界面要换一个新的 xterm
    shell_run: u32,
    /// 编辑器里打开的文件，保存时用它确认磁盘上的内容没被别人改过
    document: Option<Document>,
    /// 外部会话的记录文件上次检查打断标记时的字节数，没变长就不再读
    transcript_checked: u64,
    /// 用户在会话菜单里单独选过终端还是图形界面；没选过就跟着设置走
    chat: Option<bool>,
}

impl View {
    fn new(task: Conversation) -> Self {
        Self {
            task,
            terminal: None,
            run: None,
            archiving: false,
            output: None,
            shell: None,
            shell_output: None,
            shell_run: 0,
            document: None,
            transcript_checked: 0,
            chat: None,
        }
    }

    fn running(&self) -> bool {
        self.terminal
            .as_ref()
            .is_some_and(|terminal| !terminal.closed())
    }

    fn shell_open(&self) -> bool {
        self.shell
            .as_ref()
            .is_some_and(|terminal| !terminal.closed())
    }

    /// 这个会话的全部终端，停止、归档和换后台服务时一起结束
    fn take_terminals(&mut self) -> impl Iterator<Item = Arc<RemoteTerminal>> {
        self.output = None;
        self.shell_output = None;
        self.terminal.take().into_iter().chain(self.shell.take())
    }

    fn pane(&mut self, shell: bool) -> (Option<Arc<RemoteTerminal>>, &mut Option<Kept>) {
        if shell {
            (self.shell.clone(), &mut self.shell_output)
        } else {
            (self.terminal.clone(), &mut self.output)
        }
    }
}

struct State {
    store: Arc<Store>,
    persist: Persister,
    daemon: Result<Client, String>,
    daemon_events: async_channel::Sender<Notice>,
    /// 交还事件之后还没处理的通知要直接补写进数据库
    received: async_channel::Receiver<Notice>,
    /// 交还事件之后窗口不再是写入方，迟到的事件只补写状态
    released: bool,
    /// 窗口在退出；换后台服务时也会交还事件，只有这个标志表示不会再接回来
    quitting: bool,
    stale: bool,
    upgrading: bool,
    banner_hidden: bool,
    /// 侧栏里手动添加的项目，和 projects.json 保持一致
    added_projects: Vec<PathBuf>,
    views: Vec<View>,
    exe: PathBuf,
    palette: TerminalPalette,
    importing: bool,
    indexing: bool,
    creating: usize,
    pins: Pins,
    todo: todos::TodoState,
    external_enabled: bool,
    /// 正在装或拆外部 Claude Code 的 hook
    external_changing: bool,
    external_status: String,
    history: Option<String>,
    /// 上次去项目管理工具查关联的单子关没关的时间，避免每次刷新待办都查一遍
    links_checked: Option<std::time::Instant>,
}

impl State {
    fn index(&self, id: &str) -> Option<usize> {
        self.views.iter().position(|view| view.task.id() == id)
    }

    fn census(&self) -> switch::Census {
        let live = self.views.iter().filter(|view| view.running()).count();
        let busy = self
            .views
            .iter()
            .filter(|view| view.running() && view.task.status().active())
            .count();
        switch::Census {
            live,
            busy,
            shells: self.views.iter().filter(|view| view.shell_open()).count(),
        }
    }

    fn snapshot(&self) -> Value {
        let mut order: Vec<usize> = (0..self.views.len()).collect();
        order.sort_by_key(|ix| std::cmp::Reverse(self.views[*ix].task.last_activity_ms()));
        let overseers: HashMap<String, Overseer> = self
            .store
            .overseers()
            .unwrap_or_default()
            .into_iter()
            .map(|lead| (lead.task_id.clone(), lead))
            .collect();
        let excluded = self.store.overseer_excluded().unwrap_or_default();
        let membership = workflow::projects::Membership::load(&self.store);
        let mut tasks = Vec::new();
        // 总管有自己的页面，不混在普通会话里；归档之后就是一个普通的旧会话
        let mut overseer = None;
        for ix in &order {
            let view = &self.views[*ix];
            let mut value = dto(view);
            if let Some(lead) = overseers.get(view.task.id())
                && !view.task.is_archived()
            {
                value["overseer"] = json!(lead);
                overseer = Some((view.task.id(), value));
                continue;
            }
            value["project"] = json!(membership.of(&view.task));
            value["overseerExcluded"] = json!(excluded.contains(view.task.id()));
            tasks.push(value);
        }
        json!({
            "kind": "snapshot",
            "overseer": overseer.map(|(_, value)| value),
            "tasks": tasks,
            "projectInstructionsLimit": workflow::projects::INSTRUCTIONS_LIMIT,
            "projects": projects::projects_json(self, &membership),
            "pins": self.pins.ids(),
            "selected": self.pins.selected(),
            "banner": switch::banner(self.census(), self.upgrading, self.stale, self.banner_hidden),
            "switchEffects": switch::effects(self.census()),
            "history": self.history,
            "importing": self.importing,
            "indexing": self.indexing,
            "creating": self.creating > 0,
            "daemonError": self.daemon.as_ref().err(),
            "external": {
                "enabled": self.external_enabled,
                "changing": self.external_changing,
                "status": self.external_status,
                "label": workflow::external::menu_label(self.external_changing, self.external_enabled),
            },
            "agents": AgentKind::ALL.map(|kind| json!({"kind": format!("{kind:?}"), "label": kind.label()})),
        })
    }
}

fn channels_json(store: &Store) -> Value {
    json!({"kind": "channels", "channels": store.channels().unwrap_or_default()})
}

/// 更新后旧的后台服务可能还在跑，它不会叫醒总管
fn overseer_ready(state: &State) -> napi::Result<()> {
    if state.stale {
        return Err(error("后台服务还是旧版本，先切换到当前版本再用总管"));
    }
    Ok(())
}

fn dto(view: &View) -> Value {
    let task = &view.task;
    json!({
        "id": task.id(),
        "title": task.title(),
        "prompt": task.prompt(),
        "status": format!("{:?}", task.status()),
        "statusLabel": task.status().label(),
        "unread": task.is_unread(),
        "pending": task.needs_attention(),
        "attentionSinceMs": task.attention_since_ms(),
        "lastActivityMs": task.last_activity_ms(),
        "repository": task.repository(),
        "worktree": task.worktree(),
        "checkout": task.checkout(),
        "branch": task.branch(),
        "agent": format!("{:?}", task.agent()),
        "agentLabel": task.agent().label(),
        "archived": task.is_archived(),
        "finished": task.is_finished(),
        "imported": task.imported(),
        "external": task.is_external(),
        "existingDirectory": task.uses_existing_directory(),
        "parent": task.parent(),
        "preview": task.external_preview(),
        "request": task.request(),
        "running": view.running(),
        "attached": view.terminal.is_some(),
        "chat": view.terminal.as_ref().is_some_and(|terminal| terminal.is_chat()),
        "shell": view.shell_open(),
        "shellAttached": view.shell.is_some(),
        // 原会话文件没了的导入会话恢复不了 CLI，会话页改为显示保存的正文
        "launchBlocked": create::check_launch(task).is_err(),
        "worktreeExists": task.worktree().exists(),
        "shellRun": view.shell_run,
        "run": view.run,
        "archiving": view.archiving,
    })
}

fn pane_key(key: &str) -> (&str, bool) {
    match key.strip_suffix("#shell") {
        Some(id) => (id, true),
        None => (key, false),
    }
}

/// 新会话表单的内容，字段和界面的 Draft 一一对应
#[napi(object)]
pub struct DraftInput {
    pub repository: String,
    pub prompt: String,
    pub title: String,
    pub base: String,
    pub agent: String,
    pub executable: String,
}

fn draft(input: DraftInput, variant: Option<u32>) -> napi::Result<create::Draft> {
    Ok(create::Draft {
        repository: input.repository.trim().into(),
        prompt: input.prompt,
        title: input.title,
        base: input.base,
        agent: agent_kind(&input.agent)?,
        executable: input.executable.trim().into(),
        variant,
    })
}

fn confirmation_json(ask: workflow::Confirmation) -> String {
    json!({"title": ask.title, "message": ask.message, "confirm": ask.confirm, "cancel": ask.cancel}).to_string()
}

fn agent_kind(name: &str) -> napi::Result<AgentKind> {
    AgentKind::ALL
        .into_iter()
        .find(|kind| format!("{kind:?}").eq_ignore_ascii_case(name))
        .ok_or_else(|| error(format!("不认识的 Agent：{name}")))
}

fn closure(name: &str) -> Closure {
    if name.eq_ignore_ascii_case("completed") {
        Closure::Completed
    } else {
        Closure::Archived
    }
}

#[napi]
pub struct Fay {
    state: Arc<Mutex<State>>,
    emit: Emit,
    emit_output: EmitOutput,
}

impl Fay {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn send(emit: &Emit, value: Value) {
        emit.call(value.to_string(), ThreadsafeFunctionCallMode::NonBlocking);
    }

    fn changed(&self, state: &State) {
        state.pins.save(state.store.root());
        Self::send(&self.emit, state.snapshot());
    }

    fn report(&self, message: impl std::fmt::Display) {
        Self::send(
            &self.emit,
            json!({"kind": "error", "message": message.to_string()}),
        );
    }

    /// 窗口在 Fay 里启动或恢复一个会话的 CLI
    fn start(&self, state: &mut State, ix: usize, resumed_by_switch: bool) -> Result<(), String> {
        if state.upgrading || state.views[ix].task.is_archived() || state.views[ix].archiving {
            return Ok(());
        }
        if state.views[ix].running() {
            return Ok(());
        }
        create::check_launch(&state.views[ix].task)?;
        state.views[ix].run = None;
        state.views[ix].output = None;
        if resumed_by_switch {
            state.views[ix].task.restart();
        } else {
            state.views[ix].task.start();
        }
        state.persist.save(&state.views[ix].task);
        let task = state.views[ix].task.clone();
        // 更新后旧的后台服务可能还在跑，它不认识图形界面
        let chat = task.agent() == AgentKind::Claude
            && !state.stale
            && state.views[ix]
                .chat
                .unwrap_or_else(|| chat::preferred(state.store.root()));
        let launched = match &state.daemon {
            Ok(client) => client
                .launch_as(&task, state.palette, chat)
                .map_err(|e| e.to_string()),
            Err(error) => Err(error.clone()),
        };
        match launched {
            Ok(terminal) => {
                state.views[ix].terminal = Some(terminal);
                state.views[ix].run = Some(task.run());
                Ok(())
            }
            Err(error) => {
                state.views[ix].task.transition(Status::Failed);
                state.persist.save(&state.views[ix].task);
                Err(error)
            }
        }
    }

    fn handle(state_ref: &Arc<Mutex<State>>, emit: &Emit, notice: Notice) {
        let mut state = state_ref.lock().unwrap();
        if state.released {
            settle(&mut state, notice);
            return;
        }
        match notice {
            Notice::Agent(envelope) => Self::agent_event(&mut state, emit, envelope),
            Notice::Spawned { task, terminal } => {
                let Ok(client) = state.daemon.clone() else {
                    return;
                };
                let ix = match state.index(task.id()) {
                    Some(ix) if state.views[ix].terminal.is_some() => return,
                    Some(ix) => ix,
                    None => {
                        state.views.push(View::new(*task));
                        state.views.len() - 1
                    }
                };
                match client.attach(&terminal) {
                    Ok(remote) => {
                        state.views[ix].terminal = Some(remote);
                        state.views[ix].run = Some(terminal.run);
                    }
                    Err(error) => {
                        Self::send(emit, json!({"kind": "error", "message": error.to_string()}))
                    }
                }
            }
            // 后台服务同步过一次 Slack，待办和同步状态要从数据库重新读
            Notice::SlackTodos => {
                let store = state.store.clone();
                state.todo.reload_slack(&store);
                Self::send(emit, state.todo.json(&store));
            }
        }
        Self::send(emit, state.snapshot());
    }

    fn agent_event(state: &mut State, emit: &Emit, envelope: Envelope) {
        if envelope.task_id.is_empty() {
            if let Event::Failed(message) = envelope.event {
                Self::send(emit, json!({"kind": "error", "message": message}));
            }
            return;
        }
        // 关联存在数据库里，和是哪一轮发出的无关，旧一轮的通知也要刷新
        if matches!(envelope.event, Event::LinksChanged) {
            state.todo.index = fay::workflow::todos::link_index(&state.store);
            Self::send(emit, state.todo.json(&state.store));
            Self::send(emit, channels_json(&state.store));
            return;
        }
        let Some(ix) = state.views.iter().position(|view| {
            view.task.id() == envelope.task_id
                && events::accepts(&view.task, envelope.run, view.run, view.archiving)
        }) else {
            return;
        };
        let quiet =
            overseer::quiet_completion(&state.store, &state.views[ix].task, &envelope.event);
        let mut outcome = events::apply_agent_event(&mut state.views[ix].task, envelope.event);
        if quiet {
            outcome.notice = None;
            state.views[ix].task.mark_handled();
        }
        if let Some(message) = outcome.error {
            Self::send(emit, json!({"kind": "error", "message": message}));
        }
        if let Some(ticket) = outcome.notice {
            Self::send(
                emit,
                json!({"kind": "notice", "id": ticket.id, "tag": ticket.tag(), "title": ticket.title(), "body": ticket.body()}),
            );
        }
        state.persist.save(&state.views[ix].task);
        if outcome.reindex {
            state.persist.index(&state.views[ix].task);
        }
    }

    fn dismiss(&self, id: &str) {
        Self::send(
            &self.emit,
            json!({"kind": "dismiss", "tag": notice::tag(id)}),
        );
    }

    fn with_task(&self, id: &str, edit: impl FnOnce(&mut State, usize) -> bool) {
        let mut state = self.lock();
        if let Some(ix) = state.index(id)
            && edit(&mut state, ix)
        {
            let task = state.views[ix].task.clone();
            state.persist.save(&task);
            self.changed(&state);
        }
    }
}

#[napi]
impl Fay {
    /// `on_event` 收到 JSON 字符串；`on_output` 收到会话 ID 和终端原始字节
    #[napi(factory)]
    pub fn open(
        data_root: Option<String>,
        fay_exe: String,
        on_event: JsFunction,
        on_output: JsFunction,
    ) -> napi::Result<Fay> {
        let emit: Emit = on_event
            .create_threadsafe_function(0, |ctx: ThreadSafeCallContext<String>| {
                Ok(vec![ctx.env.create_string(&ctx.value)?])
            })?;
        let emit_output: EmitOutput = on_output.create_threadsafe_function(
            0,
            |ctx: ThreadSafeCallContext<(String, Vec<u8>)>| {
                let (id, bytes) = ctx.value;
                Ok(vec![
                    ctx.env.create_string(&id)?.into_unknown(),
                    ctx.env
                        .create_buffer_with_data(bytes)?
                        .into_raw()
                        .into_unknown(),
                ])
            },
        )?;
        let root = data_root
            .map(PathBuf::from)
            .unwrap_or_else(storage::default_root);
        let exe = PathBuf::from(fay_exe);
        let store = Arc::new(Store::open(&root).map_err(error)?);
        let (daemon_events, received) = async_channel::unbounded();
        let (daemon, terminals, stale) =
            match Client::connect_or_spawn(&root, &exe, daemon_events.clone()).and_then(
                |(client, stale)| {
                    client.own()?;
                    let terminals = client.terminals()?;
                    Ok((client, terminals, stale))
                },
            ) {
                Ok((client, terminals, stale)) => (Ok(client), terminals, stale.is_some()),
                Err(failure) => (
                    Err(format!("无法连接后台服务，暂时不能运行 Agent：{failure:#}")),
                    vec![],
                    false,
                ),
            };
        let alive: BTreeSet<String> = terminals
            .iter()
            .filter(|info| info.kind == Kind::Agent && !info.closed)
            .map(|info| info.task_id.clone())
            .collect();
        let tasks = store.load_except(&alive).map_err(error)?;
        let errors = daemon_events.clone();
        let persist = Persister::spawn(store.clone(), move |message| {
            let _ = errors.send_blocking(Notice::Agent(Envelope {
                task_id: String::new(),
                run: 0,
                event: Event::Failed(message),
            }));
        });
        let trackers = fay::tracker::registry::Trackers::detect(&store);
        let added_projects = session_projects::load(store.root());
        let mut state = State {
            added_projects,
            store,
            persist,
            daemon,
            daemon_events,
            received: received.clone(),
            released: false,
            quitting: false,
            stale,
            upgrading: false,
            banner_hidden: false,
            views: tasks.into_iter().map(View::new).collect(),
            exe,
            palette: TerminalPalette::new(0xececed, 0x161618, [0x808080; 16]),
            importing: false,
            indexing: false,
            creating: 0,
            pins: Pins::default(),
            todo: todos::TodoState::new(trackers),
            external_enabled: false,
            external_changing: true,
            external_status: "正在连接外部 Claude Code…".into(),
            history: None,
            links_checked: None,
        };
        reattach(&mut state, terminals);
        // 重开窗口时恢复固定的会话和上次选中的会话
        state.pins = Pins::load(state.store.root());
        let State { pins, views, .. } = &mut state;
        pins.sync(views.iter().map(|view| &view.task));
        // 侧栏的待办数和会话页的关联在打开窗口时就要有
        let store = state.store.clone();
        state.todo.reload_slack(&store);
        state.todo.index = fay::workflow::todos::link_index(&store);
        let fay = Fay {
            state: Arc::new(Mutex::new(state)),
            emit,
            emit_output,
        };
        // 单子关掉后要停止转发讨论串，不能等用户打开待办页才查
        fay.refresh(false);
        fay.watch_external();
        fay.stop_idle_agents();
        let state = fay.state.clone();
        let emit = fay.emit.clone();
        thread::spawn(move || {
            while let Ok(notice) = received.recv_blocking() {
                Fay::handle(&state, &emit, notice);
            }
        });
        Ok(fay)
    }

    /// 窗口打开后调用：Agent 都停在输入框时直接换成当前版本的后台服务
    #[napi]
    pub fn settle_daemon(&self) -> AsyncTask<SwitchJob> {
        let state = self.lock();
        let run = switch::switch_on_open(state.census(), state.stale);
        drop(state);
        self.switch_job(run)
    }

    #[napi]
    pub fn switch_daemon(&self) -> AsyncTask<SwitchJob> {
        self.switch_job(true)
    }

    fn switch_job(&self, run: bool) -> AsyncTask<SwitchJob> {
        let mut prepared = None;
        if run {
            let mut state = self.lock();
            if state.stale
                && !state.upgrading
                && state.creating == 0
                && state.views.iter().all(|view| !view.archiving)
                && let Ok(old) = state.daemon.clone()
            {
                state.upgrading = true;
                let mut resume = vec![];
                let mut terminals = vec![];
                for view in &mut state.views {
                    if view.running() {
                        switch::interrupt(&mut view.task);
                        resume.push(view.task.id().to_owned());
                    }
                    terminals.extend(view.take_terminals());
                    view.run = None;
                }
                release(&mut state);
                prepared = Some(Prepared {
                    old,
                    terminals,
                    resume,
                    root: state.store.root().to_path_buf(),
                    exe: state.exe.clone(),
                    events: state.daemon_events.clone(),
                });
                self.changed(&state);
            }
        }
        AsyncTask::new(SwitchJob {
            fay: self.handle_clone(),
            prepared,
            result: None,
        })
    }

    #[napi]
    pub fn snapshot(&self) -> String {
        self.lock().snapshot().to_string()
    }

    /// 界面的主题颜色，用来回答终端里的颜色查询
    #[napi]
    pub fn set_palette(&self, foreground: u32, background: u32, ansi: Vec<u32>) {
        let mut colors = [0x808080; 16];
        for (slot, color) in colors.iter_mut().zip(ansi) {
            *slot = color;
        }
        let palette = TerminalPalette::new(foreground, background, colors);
        let mut state = self.lock();
        state.palette = palette;
        // 正在运行和接回来的 CLI 查询终端颜色时也要拿到新颜色
        for view in &state.views {
            for terminal in view.terminal.iter().chain(&view.shell) {
                terminal.set_palette(palette);
            }
        }
    }

    #[napi]
    pub fn hide_banner(&self) {
        let mut state = self.lock();
        state.banner_hidden = true;
        self.changed(&state);
    }

    #[napi]
    pub fn discover(&self, agent: String) -> napi::Result<Option<String>> {
        Ok(agent::discover(agent_kind(&agent)?).map(|path| path.to_string_lossy().into_owned()))
    }

    /// 新会话表单；返回新会话的 ID
    #[napi]
    pub fn create(
        &self,
        input: DraftInput,
        variant: Option<u32>,
    ) -> napi::Result<AsyncTask<CreateJob>> {
        let draft = draft(input, variant)?;
        draft
            .validate()
            .map_err(|invalid| error(invalid.message()))?;
        self.begin_create()?;
        Ok(AsyncTask::new(CreateJob {
            fay: self.handle_clone(),
            intent: Some(self.lock().todo.take_intent()),
            plan: Some(CreatePlan::Worktree(draft)),
            created: None,
        }))
    }

    /// 表单不完整时返回 {field, message}；field 为 executable 时界面要展开高级设置
    #[napi]
    pub fn check_draft(&self, input: DraftInput) -> napi::Result<Option<String>> {
        let draft = draft(input, None)?;
        Ok(draft.validate().err().map(|invalid| {
            let field = match invalid {
                create::Invalid::MissingRepository => "repository",
                create::Invalid::MissingPrompt => "prompt",
                create::Invalid::MissingExecutable(_) => "executable",
            };
            json!({"field": field, "message": invalid.message()}).to_string()
        }))
    }

    /// 在项目目录里直接开 CLI，不建 worktree
    #[napi]
    pub fn start_in_directory(
        &self,
        directory: String,
        agent: String,
        executable: String,
    ) -> napi::Result<AsyncTask<CreateJob>> {
        let agent = agent_kind(&agent)?;
        let executable = PathBuf::from(executable.trim());
        create::check_directory_executable(agent, &executable).map_err(error)?;
        self.begin_create()?;
        Ok(AsyncTask::new(CreateJob {
            fay: self.handle_clone(),
            plan: Some(CreatePlan::Directory(directory.into(), agent, executable)),
            created: None,
            intent: None,
        }))
    }

    fn begin_create(&self) -> napi::Result<()> {
        let mut state = self.lock();
        if state.upgrading || state.views.iter().any(|view| view.archiving) {
            return Err(error("正在切换后台服务或归档会话，完成后再新建。"));
        }
        state.creating += 1;
        self.changed(&state);
        Ok(())
    }

    fn worktree(&self, id: &str) -> napi::Result<PathBuf> {
        let state = self.lock();
        let ix = state.index(id).ok_or_else(|| error("会话已经不存在"))?;
        Ok(state.views[ix].task.worktree().to_path_buf())
    }

    /// 收外部 Claude Code 的事件：每 500 毫秒读一次队列，写库完成后再读下一批
    fn watch_external(&self) {
        let fay = self.handle_clone();
        thread::spawn(move || {
            let (store, exe) = {
                let state = fay.lock();
                (state.store.clone(), state.exe.clone())
            };
            let started = workflow::external::start(store, &exe);
            {
                let mut state = fay.lock();
                state.external_changing = false;
                state.external_enabled = started.enabled;
                state.external_status = started.status;
                fay.changed(&state);
            }
            let Some(monitor) = started.monitor else {
                return;
            };
            loop {
                if fay.lock().quitting {
                    return;
                }
                match monitor.pending() {
                    Ok((through, events)) if through != 0 => {
                        let events = events
                            .into_iter()
                            .map(|event| {
                                let task = event.conversation();
                                (event, task)
                            })
                            .collect();
                        let written = receive_external(&mut fay.lock(), &fay.emit, through, events);
                        if let Some(written) = written {
                            let _ = written.recv_timeout(Duration::from_secs(5));
                        }
                    }
                    Ok(_) => settle_external_interrupts(&mut fay.lock(), &fay.emit),
                    Err(failure) => {
                        let mut state = fay.lock();
                        state.external_status = workflow::external::sync_failed(&failure);
                        fay.changed(&state);
                    }
                }
                thread::sleep(Duration::from_millis(500));
            }
        });
    }

    /// 每分钟看一次：关了标签又空闲太久的会话停掉后台的 CLI，规则在 workflow::idle；再打开时 open_conversation 自动接着聊
    fn stop_idle_agents(&self) {
        let fay = self.handle_clone();
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_secs(60));
                let mut state = fay.lock();
                if state.quitting {
                    return;
                }
                let now = fay::session::task::now_ms();
                let mut stopped = Vec::new();
                let State {
                    views,
                    persist,
                    store,
                    daemon,
                    pins,
                    ..
                } = &mut *state;
                for view in views.iter_mut() {
                    let Some(terminal) = view
                        .terminal
                        .as_ref()
                        .filter(|terminal| !terminal.closed() && !view.archiving)
                    else {
                        continue;
                    };
                    let id = view.task.id().to_owned();
                    let screen = terminal.screen();
                    let situation = idle::Situation {
                        kept: pins.keeps(&id),
                        left_ms: pins.left_ms(&id),
                        waiting_for_slack: store
                            .slack_follow(&id)
                            .ok()
                            .flatten()
                            .is_some_and(|follow| !follow.waits.is_empty()),
                        overseeing: store
                            .overseer(&id)
                            .ok()
                            .flatten()
                            .is_some_and(|lead| lead.active()),
                        screen: &screen,
                    };
                    if !idle::should_stop(&view.task, &situation, now) {
                        continue;
                    }
                    // 窗口里的状态可能落后：Codex 没有提交 hook，后台服务送进去的消息只改了后台服务那边的状态
                    let idle_in_daemon = daemon.as_ref().is_ok_and(|client| {
                        client.read(&id).is_ok_and(|progress| {
                            matches!(
                                progress.phase,
                                Phase::Idle | Phase::Completed | Phase::Failed
                            )
                        })
                    });
                    if idle_in_daemon {
                        view.task.mark_idle_stopped();
                        persist.save(&view.task);
                        // 不再接这一轮的事件，否则 CLI 退出会把会话标成未读的「已中断」
                        view.run = None;
                        stopped.extend(view.terminal.take());
                    }
                }
                if stopped.is_empty() {
                    continue;
                }
                fay.changed(&state);
                drop(state);
                for terminal in stopped {
                    terminal.shutdown();
                }
            }
        });
    }

    fn handle_clone(&self) -> Fay {
        Fay {
            state: self.state.clone(),
            emit: self.emit.clone(),
            emit_output: self.emit_output.clone(),
        }
    }

    /// 打开一个会话：标记已读，收掉它的通知；需要时恢复 CLI
    #[napi]
    pub fn open_conversation(&self, id: String, resume: bool) {
        let mut state = self.lock();
        let Some(ix) = state.index(&id) else {
            return;
        };
        if !state.views[ix].archiving {
            state.views[ix].task.acknowledge();
            let task = state.views[ix].task.clone();
            state.persist.save(&task);
        }
        self.dismiss(&id);
        let task = &state.views[ix].task;
        let resumable = !task.is_external() && (task.run() > 0 || task.session().is_some());
        // Fay 因为空闲停掉的 CLI，打开会话时就接着聊，不用再点「打开 CLI 会话」
        let resume = resume || task.idle_stopped();
        if resume
            && resumable
            && !state.views[ix].running()
            && let Err(message) = self.start(&mut state, ix, false)
        {
            self.report(message);
        }
        self.changed(&state);
    }

    /// 停止了的会话点「打开 CLI 会话」
    #[napi]
    pub fn resume(&self, id: String) {
        let mut state = self.lock();
        if let Some(ix) = state.index(&id)
            && let Err(message) = self.start(&mut state, ix, false)
        {
            self.report(message);
        }
        self.changed(&state);
    }

    #[napi]
    pub fn set_pending(&self, id: String, pending: bool) {
        if !pending {
            self.dismiss(&id);
        }
        self.with_task(&id, |state, ix| {
            if state.views[ix].archiving || state.views[ix].task.is_archived() {
                return false;
            }
            if pending {
                state.views[ix].task.mark_pending();
            } else {
                state.views[ix].task.mark_handled();
            }
            true
        });
    }

    #[napi]
    pub fn rename(&self, id: String, title: String) {
        self.with_task(&id, |state, ix| state.views[ix].task.rename(&title));
    }

    /// 需要确认时返回 {title, message, confirm, cancel} 的 JSON
    #[napi]
    pub fn archive_confirmation(&self, id: String, closure_name: String) -> Option<String> {
        let state = self.lock();
        let ix = state.index(&id)?;
        archive::confirmation(&state.views[ix].task, closure(&closure_name)).map(confirmation_json)
    }

    #[napi]
    pub fn archive(&self, id: String, closure_name: String) -> napi::Result<AsyncTask<ArchiveJob>> {
        let mut state = self.lock();
        let ix = state.index(&id).ok_or_else(|| error("会话已经不存在"))?;
        if state.views[ix].task.is_archived() || state.views.iter().any(|view| view.archiving) {
            return Err(error("正在归档另一个会话，完成后再试。"));
        }
        if state.importing || state.creating > 0 {
            return Err(error("请等待会话同步或创建完成后再归档。"));
        }
        state.views[ix].archiving = true;
        state.history = None;
        let view = &state.views[ix];
        let terminals: Vec<_> = view.terminal.iter().chain(&view.shell).cloned().collect();
        let job = ArchiveJob {
            fay: self.handle_clone(),
            id: id.clone(),
            closure: closure(&closure_name),
            task: Some(state.views[ix].task.clone()),
            terminals,
            peers: state.views.iter().map(|view| view.task.clone()).collect(),
            store: state.store.clone(),
            flushed: Some(state.persist.flush()),
            result: None,
        };
        self.dismiss(&id);
        self.changed(&state);
        Ok(AsyncTask::new(job))
    }

    #[napi]
    pub fn unarchive(&self, id: String) -> napi::Result<()> {
        let mut state = self.lock();
        let ix = state.index(&id).ok_or_else(|| error("会话已经不存在"))?;
        if !state.views[ix].task.is_archived() {
            return Ok(());
        }
        archive::check_reopen(&state.views[ix].task).map_err(error)?;
        state.views[ix].task.unarchive();
        let task = state.views[ix].task.clone();
        state.persist.save(&task);
        self.changed(&state);
        Ok(())
    }

    /// 接上终端：`key` 是会话 ID，或会话 ID 加 `#shell` 表示工作目录终端；返回重放内容，之后的输出带着同一个 key 从 on_output 推过来
    #[napi]
    pub fn attach(&self, key: String) -> napi::Result<Option<Buffer>> {
        let (id, shell) = pane_key(&key);
        let mut state = self.lock();
        let Some(ix) = state.index(id) else {
            return Ok(None);
        };
        let (terminal, output) = state.views[ix].pane(shell);
        let Some(terminal) = terminal else {
            return Ok(None);
        };
        if let Some(kept) = output {
            return Ok(Some(kept.lock().unwrap().replay().into()));
        }
        let (replay, receiver) = terminal.subscribe_output().map_err(error)?;
        let kept = Arc::new(Mutex::new(Output::new(terminal.is_chat(), &replay)));
        *output = Some(kept.clone());
        let emit_output = self.emit_output.clone();
        let emit = self.emit.clone();
        let state_ref = self.state.clone();
        let kept = Arc::downgrade(&kept);
        thread::spawn(move || {
            while let Ok(bytes) = receiver.recv_blocking() {
                // 会话已经重新启动过，上一轮最后的输出不能混进新的一轮
                let Some(kept) = kept.upgrade() else { continue };
                kept.lock().unwrap().extend(&bytes);
                emit_output.call(
                    (key.clone(), bytes),
                    ThreadsafeFunctionCallMode::NonBlocking,
                );
            }
            // 终端关闭时输出流结束；工作目录终端没有 Agent 事件，要靠这里刷新界面
            Fay::send(&emit, state_ref.lock().unwrap().snapshot());
        });
        Ok(Some(replay.into()))
    }

    #[napi]
    pub fn write(&self, key: String, data: Buffer) -> napi::Result<()> {
        let (id, shell) = pane_key(&key);
        let mut state = self.lock();
        let Some(ix) = state.index(id) else {
            return Ok(());
        };
        let Some(terminal) = state.views[ix].pane(shell).0 else {
            return Ok(());
        };
        // 回车直接交给 CLI；这里只更新侧栏的最近活动
        if !shell && !state.views[ix].archiving && data.contains(&b'\r') {
            state.views[ix].task.record_input();
            let task = state.views[ix].task.clone();
            state.persist.save(&task);
        }
        drop(state);
        terminal.write(&data).map_err(error)
    }

    /// 图形界面会话的操作，内容是 ChatCommand 的 JSON
    #[napi]
    pub fn chat(&self, id: String, command: String) -> napi::Result<()> {
        let command: ChatCommand = serde_json::from_str(&command).map_err(error)?;
        let mut state = self.lock();
        let Some(terminal) = state
            .index(&id)
            .and_then(|ix| state.views[ix].terminal.clone())
        else {
            return Err(error("这个会话没有在运行"));
        };
        if matches!(command, ChatCommand::Send { .. })
            && let Some(ix) = state.index(&id)
        {
            state.views[ix].task.record_input();
            let task = state.views[ix].task.clone();
            state.persist.save(&task);
        }
        drop(state);
        terminal.chat(command).map_err(error)
    }

    /// 图形界面会话这次启动之前的对话，JSON 数组；要先 attach
    #[napi]
    pub fn chat_history(&self, id: String) -> AsyncTask<HistoryJob> {
        let state = self.lock();
        let begin = state
            .index(&id)
            .and_then(|ix| state.views[ix].output.clone())
            .and_then(|kept| match &*kept.lock().unwrap() {
                Output::Chat(log) => serde_json::from_str(log.first()?).ok(),
                Output::Raw(_) => None,
            });
        AsyncTask::new(HistoryJob {
            begin: begin.unwrap_or_default(),
        })
    }

    /// 一个后台 shell 目前输出的末尾一段
    #[napi]
    pub fn chat_shell(&self, id: String, shell: String) -> AsyncTask<TextJob> {
        let state = self.lock();
        let path = state
            .index(&id)
            .and_then(|ix| state.views[ix].output.clone())
            .and_then(|kept| match &*kept.lock().unwrap() {
                Output::Chat(log) => log.shells().into_iter().find(|known| known.id == shell),
                Output::Raw(_) => None,
            })
            .and_then(|shell| shell.output);
        AsyncTask::new(TextJob {
            store: state.store.clone(),
            kind: TextKind::ShellOutput(path),
            result: None,
        })
    }

    /// 一个子 Agent 到目前为止的对话，JSON 数组；还没有记录时是空数组
    #[napi]
    pub fn chat_agent(&self, id: String, tool_use: String) -> AsyncTask<TextJob> {
        let state = self.lock();
        let task = state.index(&id).map(|ix| state.views[ix].task.clone());
        AsyncTask::new(TextJob {
            store: state.store.clone(),
            kind: TextKind::Agent(task, tool_use),
            result: None,
        })
    }

    /// 把已经打开的 Claude 会话换到终端或图形界面：停掉 CLI，再用另一种方式接着同一个会话启动
    #[napi]
    pub fn switch_view(&self, id: String, chat: bool) -> napi::Result<()> {
        let mut state = self.lock();
        let ix = state.index(&id).ok_or_else(|| error("会话已经不存在"))?;
        if state.stale {
            return Err(error("后台服务还是旧版本，先切换到当前版本再用图形界面"));
        }
        state.views[ix].chat = Some(chat);
        let current = state.views[ix].terminal.take();
        if let Some(terminal) = current {
            // 不再接这一轮的事件，否则 CLI 退出会把会话标成「已中断」
            state.views[ix].run = None;
            state.views[ix].output = None;
            let task = &mut state.views[ix].task;
            if matches!(task.status(), Status::Running | Status::Waiting) {
                task.transition(Status::Interrupted);
            }
            terminal.shutdown();
        }
        let started = self.start(&mut state, ix, true);
        self.changed(&state);
        started.map_err(error)
    }

    #[napi]
    pub fn chat_view(&self) -> bool {
        chat::preferred(self.lock().store.root())
    }

    #[napi]
    pub fn set_chat_view(&self, chat: bool) -> napi::Result<()> {
        chat::set_preferred(self.lock().store.root(), chat)
            .map_err(|failure| error(format!("会话界面的设置没有保存：{failure}")))
    }

    #[napi]
    pub fn resize(&self, key: String, cols: u32, rows: u32) -> napi::Result<()> {
        let (id, shell) = pane_key(&key);
        let terminal = {
            let mut state = self.lock();
            state.index(id).and_then(|ix| state.views[ix].pane(shell).0)
        };
        if let Some(terminal) = terminal {
            terminal.resize(rows as u16, cols as u16).map_err(error)?;
        }
        Ok(())
    }

    /// 滚轮交给后台服务里的终端：CLI 开着鼠标模式时发鼠标报告，备用屏幕里发方向键；`modifiers` 第 1 位 Shift、第 2 位 Option、第 3 位 Control
    #[napi]
    pub fn wheel(
        &self,
        key: String,
        lines: i32,
        row: u32,
        col: u32,
        modifiers: u32,
    ) -> napi::Result<()> {
        let (id, shell) = pane_key(&key);
        let terminal = {
            let mut state = self.lock();
            state.index(id).and_then(|ix| state.views[ix].pane(shell).0)
        };
        if let Some(terminal) = terminal {
            terminal
                .scroll_wheel(
                    lines,
                    row as usize,
                    col as usize,
                    modifiers & 1 != 0,
                    modifiers & 2 != 0,
                    modifiers & 4 != 0,
                )
                .map_err(error)?;
        }
        Ok(())
    }

    /// 终端里一次单击，行列从 0 开始；后台服务按程序打开的鼠标模式发报告，程序没打开鼠标模式时什么都不做
    #[napi]
    pub fn click(&self, key: String, row: u32, col: u32) -> napi::Result<()> {
        let (id, shell) = pane_key(&key);
        let terminal = {
            let mut state = self.lock();
            state.index(id).and_then(|ix| state.views[ix].pane(shell).0)
        };
        if let Some(terminal) = terminal {
            terminal.click(row as usize, col as usize).map_err(error)?;
        }
        Ok(())
    }

    /// 在会话的工作目录打开终端；已经开着就什么也不做
    #[napi]
    pub fn open_shell(&self, id: String) -> napi::Result<()> {
        let mut state = self.lock();
        let Some(ix) = state.index(&id) else {
            return Ok(());
        };
        let view = &state.views[ix];
        if view.shell_open() || view.archiving || view.task.is_archived() || state.upgrading {
            return Ok(());
        }
        let client = state.daemon.clone().map_err(error)?;
        let terminal = client
            .shell(&id, state.views[ix].task.worktree(), state.palette)
            .map_err(error)?;
        state.views[ix].shell = Some(terminal);
        state.views[ix].shell_output = None;
        state.views[ix].shell_run += 1;
        self.changed(&state);
        Ok(())
    }

    /// worktree 里的文件，相对路径，包括还没提交的新文件
    #[napi]
    pub fn files(&self, id: String) -> napi::Result<AsyncTask<Blocking>> {
        let root = self.worktree(&id)?;
        Ok(Blocking::spawn(move || {
            let files = worktree::files(&root)?;
            Ok(json!(
                files
                    .iter()
                    .map(|path| path.to_string_lossy())
                    .collect::<Vec<_>>()
            )
            .to_string())
        }))
    }

    /// 会话目录所在仓库从起点到工作区的改动文件，返回 {base, files}
    #[napi]
    pub fn changes(&self, id: String) -> napi::Result<AsyncTask<Blocking>> {
        let root = self.worktree(&id)?;
        Ok(Blocking::spawn(move || {
            Ok(serde_json::to_string(&changes::changes(&root)?)?)
        }))
    }

    /// 一个改动文件的逐行差异，返回 {binary, hunks, truncated}
    #[napi]
    pub fn file_diff(
        &self,
        id: String,
        base: String,
        path: String,
        old_path: Option<String>,
        untracked: bool,
    ) -> napi::Result<AsyncTask<Blocking>> {
        let root = self.worktree(&id)?;
        Ok(Blocking::spawn(move || {
            let diff = changes::file_diff(&root, &base, &path, old_path.as_deref(), untracked)?;
            Ok(serde_json::to_string(&diff)?)
        }))
    }

    /// 按文件名和内容搜索，返回 {names, lines: [{path, line, text}], truncated}
    #[napi]
    pub fn search_files(&self, id: String, query: String) -> napi::Result<AsyncTask<Blocking>> {
        let root = self.worktree(&id)?;
        Ok(Blocking::spawn(move || {
            let found = worktree::search(&root, query.trim())?;
            Ok(json!({
                "names": found.names.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(),
                "lines": found.lines.iter().map(|hit| json!({"path": hit.path.to_string_lossy(), "line": hit.line, "text": hit.text})).collect::<Vec<_>>(),
                "truncated": found.truncated,
            })
            .to_string())
        }))
    }

    /// 打开文件交给编辑器，返回文件内容；同一个会话只记住最后打开的那个
    #[napi]
    pub fn open_file(&self, id: String, relative: String) -> napi::Result<AsyncTask<Blocking>> {
        let root = self.worktree(&id)?;
        let state = self.state.clone();
        Ok(Blocking::spawn(move || {
            let document = Document::open(&root, std::path::Path::new(&relative))?;
            let text = document.text().to_owned();
            let mut state = state.lock().unwrap();
            if let Some(ix) = state.index(&id) {
                state.views[ix].document = Some(document);
            }
            Ok(text)
        }))
    }

    /// 保存编辑器里的内容；磁盘上的文件在打开后被改过时拒绝覆盖
    #[napi]
    pub fn save_file(&self, id: String, text: String) -> napi::Result<AsyncTask<Blocking>> {
        let mut document = {
            let state = self.lock();
            let ix = state.index(&id).ok_or_else(|| error("会话已经不存在"))?;
            if state.views[ix].archiving || state.views[ix].task.is_archived() {
                return Err(error("会话正在归档或已归档，不能保存文件。"));
            }
            state.views[ix]
                .document
                .clone()
                .ok_or_else(|| error("没有打开的文件"))?
        };
        let state = self.state.clone();
        Ok(Blocking::spawn(move || {
            document.save(&text)?;
            let mut state = state.lock().unwrap();
            if let Some(ix) = state.index(&id) {
                state.views[ix].document = Some(document);
            }
            Ok(text)
        }))
    }

    /// 已归档和外部会话显示的正文
    #[napi]
    pub fn transcript(&self, id: String) -> AsyncTask<TextJob> {
        let state = self.lock();
        let task = state.index(&id).map(|ix| state.views[ix].task.clone());
        AsyncTask::new(TextJob {
            store: state.store.clone(),
            kind: TextKind::Transcript(task),
            result: None,
        })
    }

    /// 会话里提过的 MR / PR，JSON 数组
    #[napi]
    pub fn merge_requests(&self, id: String) -> AsyncTask<TextJob> {
        let state = self.lock();
        let task = state.index(&id).map(|ix| state.views[ix].task.clone());
        AsyncTask::new(TextJob {
            store: state.store.clone(),
            kind: TextKind::MergeRequests(task),
            result: None,
        })
    }

    /// 还没合的 MR / PR，JSON 是 Reviews
    #[napi]
    pub fn reviews(&self) -> AsyncTask<Blocking> {
        let store = self.lock().store.clone();
        Blocking::spawn(move || {
            let sites = store.review_sites()?;
            Ok(json!(reviews::list(&SystemRunner::default(), &sites)).to_string())
        })
    }

    /// GitLab 地址留空就是不读；格式不对时抛出原因
    #[napi]
    pub fn set_review_sites(&self, gitlab: String, github: bool) -> napi::Result<()> {
        let sites = reviews::Sites::parse(&gitlab, github).map_err(error)?;
        self.lock().store.set_review_sites(&sites).map_err(error)
    }

    /// 一个 MR / PR 的检查项和没解决的讨论，JSON 是 ReviewDetail
    #[napi]
    pub fn review_detail(&self, url: String, mine: bool) -> AsyncTask<Blocking> {
        Blocking::spawn(move || {
            Ok(json!(reviews::detail(&SystemRunner::default(), &url, mine)?).to_string())
        })
    }

    #[napi]
    pub fn merge_review(&self, url: String, sha: String, method: String) -> AsyncTask<Blocking> {
        Blocking::spawn(move || {
            reviews::merge(&SystemRunner::default(), &url, &sha, &method).map(|()| String::new())
        })
    }

    /// 每个 MR / PR 是哪个会话提的：JSON 对象，链接对应会话编号；第一次要扫一遍全部会话记录，要十几秒
    #[napi]
    pub fn review_owners(&self) -> AsyncTask<Blocking> {
        let (store, tasks) = {
            let state = self.lock();
            let tasks: Vec<Conversation> =
                state.views.iter().map(|view| view.task.clone()).collect();
            (state.store.clone(), tasks)
        };
        Blocking::spawn(move || {
            let mut owners = serde_json::Map::new();
            for task in &tasks {
                for item in merge_requests::list(store.root(), task).unwrap_or_default() {
                    owners.entry(item.url).or_insert_with(|| json!(task.id()));
                }
            }
            Ok(Value::Object(owners).to_string())
        })
    }

    /// 待处理列表里的最新回复
    #[napi]
    pub fn preview(&self, id: String) -> AsyncTask<TextJob> {
        let state = self.lock();
        let task = state.index(&id).map(|ix| state.views[ix].task.clone());
        AsyncTask::new(TextJob {
            store: state.store.clone(),
            kind: TextKind::Preview(task),
            result: None,
        })
    }

    /// 返回 [{task, excerpt}] 的 JSON；空查询返回最近的会话
    #[napi]
    pub fn search(&self, query: String) -> AsyncTask<TextJob> {
        let state = self.lock();
        AsyncTask::new(TextJob {
            store: state.store.clone(),
            kind: TextKind::Search(query),
            result: None,
        })
    }

    #[napi]
    pub fn import_history(&self) -> AsyncTask<ImportJob> {
        let mut state = self.lock();
        let run =
            !state.importing && !state.quitting && state.views.iter().all(|view| !view.archiving);
        if run {
            state.importing = true;
            self.changed(&state);
        }
        AsyncTask::new(ImportJob {
            fay: self.handle_clone(),
            store: run.then(|| state.store.clone()),
            result: None,
        })
    }

    /// 记下当前选中的会话：重开窗口时切回它，空闲时也不停它的 CLI
    #[napi]
    pub fn select_conversation(&self, id: String) {
        let mut state = self.lock();
        if state.index(&id).is_none() {
            return;
        }
        state.pins.select(&id, fay::session::task::now_ms());
        self.changed(&state);
    }

    /// 启动总管的会话之前先问，免得启动完才发现用不了，留下一个多余的会话
    #[napi]
    pub fn check_overseer(&self) -> napi::Result<()> {
        overseer_ready(&self.lock())
    }

    /// 给总管定目标，后台服务几秒内叫醒它；第一次调用时这个会话成为总管
    #[napi]
    pub fn set_overseer(&self, id: String, goal: String, acceptance: String) -> napi::Result<()> {
        let state = self.lock();
        overseer_ready(&state)?;
        // 只有 Claude Code 接了 Fay 的 MCP 工具，其他 Agent 报告不了结论
        if state
            .index(&id)
            .is_none_or(|ix| state.views[ix].task.agent() != AgentKind::Claude)
        {
            return Err(error("只有 Claude Code 会话能当总管"));
        }
        let now = fay::session::task::now_ms();
        // Fay 只有一个总管；归档掉的旧总管让位
        for lead in state.store.overseers().map_err(error)? {
            if lead.task_id == id {
                continue;
            }
            if state
                .index(&lead.task_id)
                .is_some_and(|ix| !state.views[ix].task.is_archived())
            {
                return Err(error("已经有一个总管了"));
            }
            state.store.delete_overseer(&lead.task_id).map_err(error)?;
        }
        let assigned = state
            .store
            .update_overseer(&id, |lead| lead.assign(&goal, &acceptance, now))
            .map_err(error)?;
        if assigned.is_none() {
            state
                .store
                .save_overseer(&Overseer::new(&id, &goal, &acceptance, now))
                .map_err(error)?;
        }
        self.changed(&state);
        Ok(())
    }

    #[napi]
    pub fn pause_overseer(&self, id: String, paused: bool) -> napi::Result<()> {
        let state = self.lock();
        if !paused {
            overseer_ready(&state)?;
        }
        state
            .store
            .update_overseer(&id, |lead| {
                if paused {
                    lead.state = overseer::State::Paused;
                } else {
                    lead.resume(fay::session::task::now_ms());
                }
            })
            .map_err(error)?;
        self.changed(&state);
        Ok(())
    }

    /// 「总管别管」：总管看不到这个会话，也发不了消息
    #[napi]
    pub fn set_overseer_excluded(&self, id: String, excluded: bool) -> napi::Result<()> {
        let state = self.lock();
        state
            .store
            .set_overseer_excluded(&id, excluded)
            .map_err(error)?;
        self.changed(&state);
        Ok(())
    }

    /// 置顶到侧栏「置顶」分区，或取消置顶
    #[napi]
    pub fn set_pinned(&self, id: String, pinned: bool) {
        let mut state = self.lock();
        if pinned {
            if state.index(&id).is_none() {
                return;
            }
            state.pins.pin(&id);
        } else {
            state.pins.unpin(&id);
        }
        self.changed(&state);
    }

    /// 拖拽排序固定的会话，`to` 按挪走之后的位置算
    #[napi]
    pub fn move_pin(&self, id: String, to: u32) {
        let mut state = self.lock();
        state.pins.move_pin(&id, to as usize);
        self.changed(&state);
    }

    /// 加进侧栏的项目列表；Git 仓库里的子目录会换成仓库根目录，返回实际加进去的路径
    #[napi]
    pub fn add_project(&self, directory: String) -> napi::Result<String> {
        let path = PathBuf::from(&directory)
            .canonicalize()
            .map_err(|_| error("这个文件夹不存在"))?;
        if !path.is_dir() {
            return Err(error("请选择文件夹"));
        }
        let path = history::repository_for(&path).unwrap_or(path);
        let mut state = self.lock();
        if session_projects::add(state.store.root(), &path).map_err(error)? {
            state.added_projects.push(path.clone());
            self.changed(&state);
        }
        Ok(path.to_string_lossy().into_owned())
    }

    /// 只从手动添加的列表里去掉，文件夹和会话都不动
    #[napi]
    pub fn remove_project(&self, path: String) -> napi::Result<()> {
        let mut state = self.lock();
        let path = PathBuf::from(path);
        session_projects::remove(state.store.root(), &path).map_err(error)?;
        state.added_projects.retain(|item| item != &path);
        self.changed(&state);
        Ok(())
    }

    /// 会话之间的来往，之后的变化以 kind 为 channels 的事件推送
    #[napi]
    pub fn channels(&self) -> String {
        channels_json(&self.lock().store).to_string()
    }

    /// 设置里「外部 Claude Code」的确认文案；正在切换时返回 null
    #[napi]
    pub fn external_confirmation(&self) -> Option<String> {
        let state = self.lock();
        (!state.external_changing).then(|| {
            confirmation_json(workflow::external::confirmation(
                &state.external_status,
                state.external_enabled,
            ))
        })
    }

    /// 切到另一种状态：装上或拆掉 Claude Code 设置里的 hook
    #[napi]
    pub fn toggle_external(&self) -> napi::Result<AsyncTask<Blocking>> {
        let mut state = self.lock();
        if state.external_changing {
            return Err(error("正在切换外部 Claude Code 同步，稍后再试。"));
        }
        state.external_changing = true;
        self.changed(&state);
        let enabled = !state.external_enabled;
        let (root, exe) = (state.store.root().to_path_buf(), state.exe.clone());
        drop(state);
        let fay = self.handle_clone();
        Ok(Blocking::spawn(move || {
            let result = workflow::external::set_enabled(&root, &exe, enabled);
            let mut state = fay.lock();
            state.external_changing = false;
            if let Ok(status) = &result {
                state.external_enabled = enabled;
                state.external_status = status.clone();
            }
            fay.changed(&state);
            result.map_err(anyhow::Error::msg)
        }))
    }

    /// 退出前的确认文案；`stop_agents` 时是「停止所有任务并退出」
    #[napi]
    pub fn quit_confirmation(&self, stop_agents: bool) -> String {
        confirmation_json(if stop_agents {
            quit::confirm_stop()
        } else {
            quit::confirm_quit()
        })
    }

    /// 外观设置存在数据目录的 appearance 文件里，内容是 system、light 或 dark
    #[napi]
    pub fn appearance(&self) -> String {
        let root = self.lock().store.root().join("appearance");
        match std::fs::read_to_string(root).unwrap_or_default().trim() {
            key @ ("system" | "dark") => key.to_owned(),
            _ => "light".to_owned(),
        }
    }

    #[napi]
    pub fn set_appearance(&self, key: String) -> napi::Result<()> {
        let root = self.lock().store.root().join("appearance");
        std::fs::write(root, key).map_err(|failure| {
            error(format!(
                "外观设置没有保存，重启后会恢复原来的外观：{failure}"
            ))
        })
    }

    /// 重新读取本机 Claude Code 和 Codex 的对话正文，用于搜索；返回读不了的会话个数，已经在更新时返回 null
    #[napi]
    pub fn refresh_search_index(&self) -> AsyncTask<IndexJob> {
        let mut state = self.lock();
        let tasks =
            (!state.indexing).then(|| state.views.iter().map(|view| view.task.clone()).collect());
        if tasks.is_some() {
            state.indexing = true;
            self.changed(&state);
        }
        AsyncTask::new(IndexJob {
            fay: self.handle_clone(),
            store: state.store.clone(),
            tasks,
            failures: 0,
        })
    }

    /// 关窗口：写完状态、交还事件给后台服务；`stop_agents` 时先停掉所有 Agent
    #[napi]
    pub fn quit(&mut self, env: Env, stop_agents: bool) -> napi::Result<()> {
        // 不再收事件，也不再拖住 Node 的事件循环；Node 脚本和测试靠这一步正常退出
        self.emit.unref(&env)?;
        self.emit_output.unref(&env)?;
        let mut state = self.lock();
        if state.quitting {
            return Ok(());
        }
        state.quitting = true;
        let mut terminals = vec![];
        for view in &mut state.views {
            terminals.extend(view.shell.take());
            if stop_agents {
                quit::stop(&mut view.task);
                terminals.extend(view.terminal.take());
            }
        }
        for terminal in terminals {
            terminal.shutdown();
        }
        release(&mut state);
        Ok(())
    }
}

/// 写完、交还、补写在同一把锁里做完，交还之后只剩后台服务一个写入方
fn release(state: &mut State) {
    for view in &state.views {
        state.persist.save(&view.task);
    }
    state.persist.flush_within(Duration::from_secs(3));
    state.released = true;
    let Ok(client) = state.daemon.clone() else {
        return;
    };
    let _ = client.release();
    while let Ok(notice) = state.received.try_recv() {
        settle(state, notice);
    }
}

/// 派发出来的新会话已经由后台服务写进数据库，这里只补写状态
fn settle(state: &mut State, notice: Notice) {
    let Notice::Agent(envelope) = notice else {
        return;
    };
    let known = state.index(&envelope.task_id).is_some();
    let shown = state.views.iter_mut().find(|view| {
        view.task.id() == envelope.task_id
            && events::accepts(&view.task, envelope.run, view.run, view.archiving)
    });
    quit::settle(
        &state.store,
        envelope,
        shown.map(|view| &mut view.task),
        known,
    );
}

/// 外部会话的一批事件落到会话上；返回写库回执，要先放着时返回 None
fn receive_external(
    state: &mut State,
    emit: &Emit,
    through: i64,
    batch: Vec<(ClaudeEvent, Conversation)>,
) -> Option<std::sync::mpsc::Receiver<bool>> {
    let archiving = state.views.iter().any(|view| view.archiving);
    if workflow::external::holds(
        state.importing,
        archiving,
        state.external_enabled,
        !batch.is_empty(),
    ) {
        return None;
    }
    let mut changed = BTreeSet::new();
    for (event, source) in batch {
        let ix = match state
            .views
            .iter()
            .position(|view| event.matches(&view.task))
        {
            Some(ix) => ix,
            None => {
                state.views.push(View::new(source.clone()));
                state.views.len() - 1
            }
        };
        let running = state.views[ix].running();
        let Some(outcome) =
            events::apply_external_event(&mut state.views[ix].task, &event, &source, running)
        else {
            continue;
        };
        changed.insert(ix);
        if outcome.retry_only {
            continue;
        }
        // 事件可能在打断之后才到、把会话改回运行中，记录文件没变长也要重新看一次末尾
        state.views[ix].transcript_checked = 0;
        if let Some(ticket) = outcome.notice {
            Fay::send(
                emit,
                json!({"kind": "notice", "id": ticket.id, "tag": ticket.tag(), "title": ticket.title(), "body": ticket.body()}),
            );
        }
    }
    let tasks: Vec<_> = changed
        .iter()
        .map(|ix| state.views[*ix].task.clone())
        .collect();
    let written = state.persist.external(tasks.clone(), through);
    for task in &tasks {
        state.persist.index(task);
    }
    Fay::send(emit, state.snapshot());
    Some(written)
}

/// 外部 Claude Code 被 Esc 打断时收不到事件，只能看记录文件末尾；队列里还有事件时先处理事件
fn settle_external_interrupts(state: &mut State, emit: &Emit) {
    let mut changed = false;
    for view in state.views.iter_mut() {
        let task = &view.task;
        // 归档时写库线程会写归档后的副本，这里再存一次没归档的会把它盖掉
        if !task.is_external()
            || !task.status().active()
            || task.is_archived()
            || view.archiving
            || view.running()
        {
            continue;
        }
        let Some((transcript, from)) = task.external_transcript() else {
            continue;
        };
        let len = std::fs::metadata(transcript).map(|m| m.len()).unwrap_or(0);
        if len == view.transcript_checked {
            continue;
        }
        view.transcript_checked = len;
        if fay::integrations::external::interrupted_after(transcript, from) {
            view.task.transition(Status::Interrupted);
            state.persist.save(&view.task);
            changed = true;
        }
    }
    if changed {
        Fay::send(emit, state.snapshot());
    }
}

fn reattach(state: &mut State, terminals: Vec<TerminalInfo>) {
    let Ok(client) = state.daemon.clone() else {
        return;
    };
    for info in terminals {
        match client.attach(&info) {
            Ok(terminal) if info.kind == Kind::Agent => {
                if let Some(ix) = state.index(&info.task_id) {
                    // 和设置不一样，说明是用户单独切换过的，之后重新启动也照这个来
                    let chat = terminal.is_chat();
                    // 旧版本的总管一律用终端，那不是用户选的
                    let forced = state.stale
                        && state
                            .store
                            .overseer(&info.task_id)
                            .is_ok_and(|lead| lead.is_some());
                    state.views[ix].chat =
                        (!forced && chat != chat::preferred(state.store.root())).then_some(chat);
                    state.views[ix].terminal = Some(terminal);
                    state.views[ix].run = Some(info.run);
                }
            }
            Ok(terminal) => terminal.shutdown(),
            Err(_) => {}
        }
    }
}

enum CreatePlan {
    Worktree(create::Draft),
    Directory(PathBuf, AgentKind, PathBuf),
}

pub struct HistoryJob {
    begin: Value,
}

#[napi]
impl NapiTask for HistoryJob {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<String> {
        let (Some(path), Some(session), Some(bytes)) = (
            self.begin["transcript"].as_str(),
            self.begin["session"].as_str(),
            self.begin["bytes"].as_u64(),
        ) else {
            return Ok("[]".into());
        };
        let entries = chat::transcript::read(path.as_ref(), session, bytes).map_err(error)?;
        serde_json::to_string(&entries).map_err(error)
    }

    fn resolve(&mut self, _: Env, output: String) -> napi::Result<String> {
        Ok(output)
    }
}

pub struct CreateJob {
    fay: Fay,
    plan: Option<CreatePlan>,
    created: Option<Conversation>,
    /// 提交那一刻的待办关联；只有新建 worktree 的会话会带
    intent: Option<fay::workflow::todos::LinkIntent>,
}

impl NapiTask for CreateJob {
    type Output = ();
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<()> {
        let task = match self.plan.take().ok_or_else(|| error("重复执行"))? {
            CreatePlan::Worktree(draft) => create::create_conversation(&draft),
            CreatePlan::Directory(directory, agent, executable) => {
                directory_conversation(&directory, agent, executable)
            }
        };
        self.created = Some(task.map_err(|e| error(format!("{e:#}")))?);
        Ok(())
    }

    fn resolve(&mut self, _: Env, _: ()) -> napi::Result<String> {
        let task = self.created.take().ok_or_else(|| error("没有建出会话"))?;
        let id = task.id().to_owned();
        let mut state = self.fay.lock();
        state.creating -= 1;
        state.persist.save(&task);
        state.views.push(View::new(task));
        let ix = state.views.len() - 1;
        if let Err(message) = self.fay.start(&mut state, ix, false) {
            self.fay.report(message);
        }
        self.fay.changed(&state);
        let prompt = state.views[ix].task.prompt().to_owned();
        drop(state);
        if let Some(intent) = self.intent.take() {
            self.fay.link_new_conversation(id.clone(), prompt, intent);
        }
        Ok(id)
    }

    fn reject(&mut self, _: Env, failure: napi::Error) -> napi::Result<String> {
        let mut state = self.fay.lock();
        state.creating -= 1;
        self.fay.changed(&state);
        Err(failure)
    }
}

pub struct ArchiveJob {
    fay: Fay,
    id: String,
    closure: Closure,
    task: Option<Conversation>,
    terminals: Vec<Arc<RemoteTerminal>>,
    peers: Vec<Conversation>,
    store: Arc<Store>,
    flushed: Option<std::sync::mpsc::Receiver<()>>,
    result: Option<(anyhow::Result<archive::Closed>, Conversation)>,
}

impl NapiTask for ArchiveJob {
    type Output = ();
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<()> {
        let task = self.task.take().ok_or_else(|| error("重复执行"))?;
        let flushed = self.flushed.take().ok_or_else(|| error("重复执行"))?;
        self.result = Some(archive::close(
            task,
            self.closure,
            std::mem::take(&mut self.terminals),
            &self.peers,
            &self.store,
            flushed,
        ));
        Ok(())
    }

    fn resolve(&mut self, _: Env, _: ()) -> napi::Result<String> {
        let (result, task) = self.result.take().ok_or_else(|| error("没有归档结果"))?;
        let mut state = self.fay.lock();
        let Some(ix) = state.index(&self.id) else {
            return Ok(String::new());
        };
        state.views[ix].archiving = false;
        state.views[ix].task = task;
        let outcome = match result {
            Ok(closed) => {
                drop(state.views[ix].take_terminals());
                state.views[ix].run = None;
                state.views[ix].document = None;
                state.history = Some(closed.status().into());
                // 取消归档后是普通会话，不能又变回总管
                if let Err(failure) = state.store.delete_overseer(&self.id) {
                    self.fay.report(failure);
                }
                if let Some(warning) = &closed.warning {
                    self.fay.report(warning);
                }
                Ok(closed.status().to_owned())
            }
            Err(failure) => {
                state.views[ix].task.transition(Status::Interrupted);
                let task = state.views[ix].task.clone();
                state.persist.save(&task);
                Err(error(format!("未能归档：{failure:#}")))
            }
        };
        self.fay.changed(&state);
        outcome
    }
}

pub struct ImportJob {
    fay: Fay,
    store: Option<Arc<Store>>,
    result: Option<anyhow::Result<import::Scan>>,
}

impl NapiTask for ImportJob {
    type Output = ();
    type JsValue = Option<String>;

    fn compute(&mut self) -> napi::Result<()> {
        if let Some(store) = &self.store {
            self.result = Some(import::scan(store));
        }
        Ok(())
    }

    fn resolve(&mut self, _: Env, _: ()) -> napi::Result<Option<String>> {
        let Some(result) = self.result.take() else {
            return Ok(None);
        };
        let mut state = self.fay.lock();
        state.importing = false;
        let status = match result {
            Ok(scan) => {
                let stored = scan.stored_ids();
                state
                    .views
                    .retain(|view| import::keep(&view.task, &stored, view.running()));
                let mut known: BTreeSet<String> = state
                    .views
                    .iter()
                    .map(|view| view.task.id().to_owned())
                    .collect();
                for task in &scan.tasks {
                    if known.insert(task.id().to_owned()) {
                        state.views.push(View::new(task.clone()));
                    } else if let Some(view) = state
                        .views
                        .iter_mut()
                        .find(|view| view.task.id() == task.id())
                    {
                        let running = view.running();
                        import::merge(&mut view.task, task, running);
                    }
                }
                let State { pins, views, .. } = &mut *state;
                pins.sync(views.iter().map(|view| &view.task));
                scan.status()
            }
            Err(failure) => format!("导入失败：{failure:#}"),
        };
        state.history = Some(status.clone());
        self.fay.changed(&state);
        Ok(Some(status))
    }
}

struct Prepared {
    old: Client,
    terminals: Vec<Arc<RemoteTerminal>>,
    resume: Vec<String>,
    root: PathBuf,
    exe: PathBuf,
    events: async_channel::Sender<Notice>,
}

pub struct SwitchJob {
    fay: Fay,
    prepared: Option<Prepared>,
    result: Option<(anyhow::Result<switch::Replaced>, Vec<String>)>,
}

impl NapiTask for SwitchJob {
    type Output = ();
    type JsValue = ();

    fn compute(&mut self) -> napi::Result<()> {
        if let Some(job) = self.prepared.take() {
            let replaced = switch::replace(job.old, job.terminals, &job.root, &job.exe, job.events);
            self.result = Some((replaced, job.resume));
        }
        Ok(())
    }

    fn resolve(&mut self, _: Env, _: ()) -> napi::Result<()> {
        let Some((result, resume)) = self.result.take() else {
            return Ok(());
        };
        let fay = &self.fay;
        let mut state = fay.lock();
        state.upgrading = false;
        match result {
            Ok(replaced) => {
                if let Some(warning) = replaced.warning() {
                    fay.report(warning);
                }
                state.released = false;
                // 切换期间新后台服务发来的 Slack 同步通知被当作交还后的事件丢掉了，这里补读一次
                let store = state.store.clone();
                state.todo.reload_slack(&store);
                fay.todos_changed(&state);
                state.stale = replaced.stale;
                state.daemon = Ok(replaced.client);
                state.banner_hidden = false;
                for id in resume {
                    if let Some(ix) = state.index(&id)
                        && let Err(message) = fay.start(&mut state, ix, true)
                    {
                        fay.report(message);
                    }
                }
            }
            Err(failure) => {
                state.daemon = Err(format!("无法连接后台服务，暂时不能运行 Agent：{failure:#}"));
                state.stale = false;
                fay.report(switch::failure(&failure));
            }
        }
        fay.changed(&state);
        Ok(())
    }
}

/// 放到 Rust 线程里跑、以 Promise 返回字符串的阻塞操作
pub struct Blocking {
    run: Option<Box<dyn FnOnce() -> anyhow::Result<String> + Send>>,
    result: Option<anyhow::Result<String>>,
}

impl Blocking {
    fn spawn(run: impl FnOnce() -> anyhow::Result<String> + Send + 'static) -> AsyncTask<Self> {
        AsyncTask::new(Self {
            run: Some(Box::new(run)),
            result: None,
        })
    }
}

impl NapiTask for Blocking {
    type Output = ();
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<()> {
        self.result = self.run.take().map(|run| run());
        Ok(())
    }

    fn resolve(&mut self, _: Env, _: ()) -> napi::Result<String> {
        self.result
            .take()
            .unwrap_or_else(|| Ok(String::new()))
            .map_err(|failure| error(format!("{failure:#}")))
    }
}

pub struct IndexJob {
    fay: Fay,
    store: Arc<Store>,
    tasks: Option<Vec<Conversation>>,
    failures: u32,
}

impl NapiTask for IndexJob {
    type Output = ();
    type JsValue = Option<u32>;

    fn compute(&mut self) -> napi::Result<()> {
        for task in self.tasks.iter().flatten() {
            if search::index_task(&self.store, task).is_err() {
                self.failures += 1;
            }
        }
        Ok(())
    }

    fn resolve(&mut self, _: Env, _: ()) -> napi::Result<Option<u32>> {
        if self.tasks.is_none() {
            return Ok(None);
        }
        let mut state = self.fay.lock();
        state.indexing = false;
        self.fay.changed(&state);
        Ok(Some(self.failures))
    }
}

enum TextKind {
    ShellOutput(Option<PathBuf>),
    /// 派出子 Agent 的那次工具调用
    Agent(Option<Conversation>, String),
    Transcript(Option<Conversation>),
    Preview(Option<Conversation>),
    MergeRequests(Option<Conversation>),
    Search(String),
}

pub struct TextJob {
    store: Arc<Store>,
    kind: TextKind,
    result: Option<anyhow::Result<String>>,
}

impl NapiTask for TextJob {
    type Output = ();
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<()> {
        let store = &self.store;
        self.result = Some(match &self.kind {
            TextKind::Transcript(Some(task)) => archive::transcript(store, task),
            TextKind::Preview(Some(task)) => Ok(task
                .external_preview()
                .map(str::to_owned)
                .or_else(|| search::preview_task(store.root(), task).ok().flatten())
                .unwrap_or_default()),
            TextKind::MergeRequests(task) => task
                .as_ref()
                .map_or(Ok(vec![]), |task| merge_requests::list(store.root(), task))
                .map(|list| json!(list).to_string()),
            TextKind::ShellOutput(path) => path
                .as_deref()
                .map_or(Ok(String::new()), chat::shell_output),
            TextKind::Agent(Some(task), tool_use) => search::claude_files(store.root(), task)
                .and_then(|files| chat::transcript::read_agent(&files, tool_use))
                .map(|entries| json!(entries).to_string()),
            TextKind::Agent(None, _) => Ok("[]".into()),
            TextKind::Transcript(None) | TextKind::Preview(None) => Ok(String::new()),
            TextKind::Search(query) => store.search(query).map(|results| {
                Value::Array(
                    results
                        .iter()
                        .map(|(task, excerpt)| json!({"id": task.id(), "excerpt": excerpt, "task": dto(&View::new(task.clone()))}))
                        .collect(),
                )
                .to_string()
            }),
        });
        Ok(())
    }

    fn resolve(&mut self, _: Env, _: ()) -> napi::Result<String> {
        self.result
            .take()
            .unwrap_or_else(|| Ok(String::new()))
            .map_err(|failure| error(format!("{failure:#}")))
    }
}
