use super::{
    Call, Frame, Incoming, Kind, Phase, Progress, Request, Session, TerminalInfo, WireLine,
    build_id, socket_path,
};
use crate::{
    agent::{self, Envelope, Event, Screen},
    chat,
    integrations::slack_listen,
    session::{
        history,
        naming::{conversation_title, directory_conversation},
        search,
        task::{AgentKind, Status, Task, now_ms},
    },
    storage::store::{MessageKind, Store},
    terminal::{Terminal, TerminalPalette},
    vcs::worktree,
    workflow::{
        overseer::{self, MomentKind, Overseer},
        projects,
    },
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// 没有窗口连着、也没有活着的终端这么久之后，后台服务自己退出
const IDLE_EXIT: Duration = Duration::from_secs(10 * 60);
/// 用户打了字却这么久没发出，就当草稿已经放弃，Slack 回复可以送进去
const DRAFT_GRACE: Duration = Duration::from_secs(10 * 60);

/// 窗口转来的一次按键，按它对输入框的影响分类
enum Input {
    /// 可见字符、退格或粘贴：输入框里有了没发出的内容
    Draft,
    /// 回车：内容发出去了
    Submit,
    /// Ctrl-C：清空输入框
    Clear,
    /// Esc、方向键这类控制键，不改变草稿
    Control,
}

impl Input {
    fn of(bytes: &[u8]) -> Self {
        // Shift+Enter 换行这类组合键以 ESC 开头，不算发出
        if bytes == [0x03] {
            Self::Clear
        } else if bytes.first() == Some(&0x1b) {
            Self::Control
        } else if bytes.contains(&b'\r') {
            Self::Submit
        } else if bytes.iter().any(|&b| b >= 0x20 || b == 0x08) {
            Self::Draft
        } else {
            Self::Control
        }
    }
}

struct Connection {
    writer: Mutex<UnixStream>,
}

impl Connection {
    fn send(&self, message: &Incoming) -> bool {
        let Ok(mut line) = serde_json::to_vec(message) else {
            return false;
        };
        line.push(b'\n');
        self.writer.lock().unwrap().write_all(&line).is_ok()
    }
}

struct Entry {
    task_id: String,
    kind: Kind,
    run: u64,
    terminal: Screen,
    watchers: Vec<Watcher>,
    /// 后台服务经手每个事件，窗口在不在都能更新；fay_wait 靠它判断子任务停没停
    phase: Phase,
    /// 用户在窗口里往输入框打过字、还没按回车：可能有没发出的草稿
    typed: Option<Instant>,
    /// 这一轮 CLI 报过事件，说明启动时的信任、恢复这类菜单已经过去
    ready: bool,
    agent: AgentKind,
}

/// 通知过一次之后，等这个连接来取过一帧才再通知；隐藏的终端不取帧，也就只收到一次
struct Watcher {
    connection: Weak<Connection>,
    notified: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    terminals: BTreeMap<u64, Entry>,
    next: u64,
    owner: Option<Weak<Connection>>,
    connections: usize,
    /// 会话最近一次停下来的时间和状态，又跑起来就去掉；总管靠它知道上次叫醒之后谁停了
    stopped: BTreeMap<String, (i64, Phase)>,
}

struct Daemon {
    root: PathBuf,
    store: Store,
    build: String,
    events: async_channel::Sender<Envelope>,
    state: Mutex<State>,
    /// 任何终端的 phase 变了就通知，等待子任务的请求在这上面睡
    changed: Condvar,
    /// 粘贴加回车期间拿着，见 submit
    typing: Mutex<()>,
}

/// 在前台一直运行，直到空闲退出或收到 Exit；同一个数据目录只允许一个实例
pub fn serve(root: &Path) -> Result<()> {
    fs::create_dir_all(root)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("fayd.lock"))?;
    ensure!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "这个数据目录已经有一个后台服务在运行"
    );
    // 先把会失败的准备做完再接受连接，否则客户端会连上一个马上退出的后台服务
    let (events, received) = async_channel::unbounded();
    let daemon = Arc::new(Daemon {
        root: root.to_path_buf(),
        store: Store::open(root)?,
        build: build_id(&std::env::current_exe()?),
        events,
        state: Mutex::default(),
        changed: Condvar::new(),
        typing: Mutex::default(),
    });
    if let Err(error) = daemon.store.move_late_notes() {
        eprintln!("旧会话记的进展没有搬进项目：{error:#}");
    }
    let path = socket_path(root);
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).context("无法创建后台服务的 socket")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let dispatcher = daemon.clone();
    thread::spawn(move || {
        while let Ok(envelope) = received.recv_blocking() {
            dispatcher.dispatch(envelope);
        }
    });
    let sweeper = daemon.clone();
    thread::spawn(move || sweeper.exit_when_idle(&path, lock));
    let watcher = daemon.clone();
    thread::spawn(move || watcher.watch_slack());
    let overseer = daemon.clone();
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_secs(2));
            if let Err(error) = overseer.wake_overseers(now_ms()) {
                eprintln!("无法叫醒总管：{error:#}");
            }
        }
    });
    // 第一次读 shell 的 PATH 要等 shell 启动完，提前读好，开第一个会话时就不用等
    thread::spawn(crate::shell_env::path);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let daemon = daemon.clone();
        thread::spawn(move || daemon.connection(stream));
    }
    Ok(())
}

impl Daemon {
    /// 总管页列出它联系过的会话要用；记不下来不影响消息本身，窗口靠 LinksChanged 重读
    fn record_message(&self, from: &str, to: &str, kind: MessageKind, text: &str) {
        let line = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        let preview: String = line.chars().take(200).collect();
        if let Err(error) = self.store.record_message(from, to, kind, &preview) {
            eprintln!("无法记录会话之间的消息：{error}");
            return;
        }
        self.dispatch(Envelope {
            task_id: to.to_owned(),
            run: 0,
            event: Event::LinksChanged,
        });
    }

    /// 持有状态锁再转发或写库：窗口 Release 的回复一定排在之前转发给它的事件后面
    fn dispatch(&self, envelope: Envelope) {
        let mut state = self.state.lock().unwrap();
        let mut moved = None;
        for entry in state.terminals.values_mut() {
            if entry.kind == Kind::Agent
                && entry.task_id == envelope.task_id
                && entry.run == envelope.run
            {
                entry.ready |= !matches!(
                    envelope.event,
                    Event::LinksChanged | Event::History(_) | Event::Exited(_)
                );
                let before = entry.phase;
                entry.phase = before.after(&envelope.event);
                if entry.phase != before {
                    moved = Some(entry.phase);
                }
            }
        }
        match moved {
            // 用户自己按 Esc 打断的不算停下来，总管不该马上又把它推起来
            Some(Phase::Starting | Phase::Running | Phase::Idle) => {
                state.stopped.remove(&envelope.task_id);
            }
            Some(phase) => {
                state
                    .stopped
                    .insert(envelope.task_id.clone(), (now_ms(), phase));
            }
            None => {}
        }
        self.changed.notify_all();
        if let Some(owner) = state.owner.as_ref().and_then(Weak::upgrade)
            && owner.send(&Incoming::Agent(envelope.clone()))
        {
            return;
        }
        if envelope.task_id.is_empty() || matches!(envelope.event, Event::LinksChanged) {
            return;
        }
        let result = self.store.task(&envelope.task_id).and_then(|task| {
            let Some(mut task) = task.filter(|task| task.accepts_events(envelope.run)) else {
                return Ok(());
            };
            let quiet = overseer::quiet_completion(&self.store, &task, &envelope.event);
            agent::apply(&mut task, envelope.event);
            if quiet {
                task.mark_handled();
            }
            self.store.save(&task)
        });
        if let Err(error) = result {
            eprintln!("无法保存会话 {} 的状态：{error}", envelope.task_id);
        }
    }

    /// 实时接收或定时搜索 Slack；待办或连接状态变了就通知窗口重读，会话在等的回复在它停在输入框时送进去
    fn watch_slack(&self) {
        slack_listen::watch(
            &self.store,
            || {
                let state = self.state.lock().unwrap();
                if let Some(owner) = state.owner.as_ref().and_then(Weak::upgrade) {
                    owner.send(&Incoming::SlackTodos);
                }
            },
            |task, text| self.deliver(task, text),
            |task| {
                self.store
                    .task(task)
                    .is_ok_and(|task| task.is_none_or(|task| task.is_archived()))
            },
        );
    }

    /// 和 Send 一样粘贴再回车，但只在会话停在输入框、用户最近没打字时送：干活时会打断它，等授权时的回车会被当成「同意」，草稿会被一起发出去
    fn deliver(&self, task: &str, text: &str) -> bool {
        self.try_deliver(task, text).is_ok()
    }

    /// 送不进去时错误里说明原因
    fn try_deliver(&self, task: &str, text: &str) -> Result<()> {
        let (terminal, before) = {
            let mut state = self.state.lock().unwrap();
            let entry = latest_agent(&mut state, task)
                .filter(|entry| !entry.terminal.closed())
                .context("这个会话没有在运行，要请用户在 Fay 里打开它")?;
            match entry.phase {
                Phase::Idle | Phase::Completed | Phase::Failed => {}
                Phase::Waiting => bail!("这个会话在等授权或等选择，只能由用户在 Fay 里处理"),
                _ => bail!("这个会话正在干活，等它停下来再发"),
            }
            ensure!(
                entry.typed.is_none_or(|at| at.elapsed() >= DRAFT_GRACE),
                "用户刚在这个会话的输入框里打了字还没发出，先不打扰"
            );
            let before = entry.phase;
            entry.phase = Phase::Running;
            (entry.terminal.clone(), before)
        };
        let written = self.submit(&terminal, text);
        if written.is_err()
            && let Some(entry) = latest_agent(&mut self.state.lock().unwrap(), task)
        {
            entry.phase = before;
        }
        written
    }

    /// 总管相关的消息有很多行，会话也可能刚被恢复，所以要等 CLI 真正能收粘贴
    fn ensure_ready(&self, task: &str) -> Result<()> {
        ensure!(
            latest_agent(&mut self.state.lock().unwrap(), task).is_none_or(|entry| entry
                .terminal
                .closed()
                || entry
                    .terminal
                    .accepts_messages(entry.ready || entry.agent != AgentKind::Claude)),
            "这个会话还在启动，等一会儿再发"
        );
        Ok(())
    }

    fn deliver_when_ready(&self, task: &str, text: &str) -> Result<()> {
        self.ensure_ready(task)?;
        self.try_deliver(task, text)
    }

    /// 用户本人在界面上发的，所以对方在干活时也送
    fn tell(&self, task: &str, text: &str) -> Result<()> {
        ensure!(!text.trim().is_empty(), "消息是空的");
        self.ensure_ready(task)?;
        let terminal = {
            let mut state = self.state.lock().unwrap();
            let entry = latest_agent(&mut state, task)
                .filter(|entry| !entry.terminal.closed())
                .context("总管没有在运行")?;
            ensure!(
                entry.phase != Phase::Waiting,
                "总管在等你授权或选择，先到终端里处理"
            );
            ensure!(
                entry.typed.is_none_or(|at| at.elapsed() >= DRAFT_GRACE),
                "终端的输入框里还有没发出的内容，先到终端里发出或清掉"
            );
            entry.phase = Phase::Running;
            entry.terminal.clone()
        };
        self.submit(&terminal, text)
    }

    /// 粘贴和回车之间不能插进另一条消息，否则两条会并成一条发出去
    fn submit(&self, terminal: &Screen, text: &str) -> Result<()> {
        let _turn = self.typing.lock().unwrap();
        terminal.submit(text)
    }

    /// 总管答完用户的话，把回答记进动态；返回还在等这一轮收尾的总管，先别叫醒它们，否则下一轮的话会盖掉回答
    fn keep_replies(&self, all: &[Overseer], now_ms: i64) -> Result<BTreeSet<String>> {
        /// 排在后面的消息会让它马上又跑起来，停满这么久才算真的答完
        const SETTLED_MS: i64 = 2_000;
        let mut settling = BTreeSet::new();
        for lead in all {
            let Some(asked) = lead.unanswered() else {
                continue;
            };
            let (phase, stopped) = {
                let mut state = self.state.lock().unwrap();
                let phase = latest_agent(&mut state, &lead.task_id).map(|entry| entry.phase);
                (phase, state.stopped.get(&lead.task_id).map(|(at, _)| *at))
            };
            let reply = match phase {
                Some(Phase::Completed) => {
                    if stopped.is_none_or(|at| at < asked || at + SETTLED_MS > now_ms) {
                        settling.insert(lead.task_id.clone());
                        continue;
                    }
                    self.store
                        .task(&lead.task_id)?
                        .and_then(|task| search::last_reply(&self.root, &task).ok().flatten())
                        .unwrap_or_else(|| "（没有读到回答，可以在终端里看）".into())
                }
                Some(Phase::Idle | Phase::Failed) => "（这一轮被打断或出错了，没有回答）".into(),
                _ => continue,
            };
            self.store.update_overseer(&lead.task_id, |lead| {
                // 读会话记录的时候用户可能又说了一句
                if lead.unanswered() == Some(asked) {
                    lead.remember(MomentKind::Reply, &reply, now_ms);
                }
            })?;
            self.dispatch(Envelope {
                task_id: lead.task_id.clone(),
                run: 0,
                event: Event::LinksChanged,
            });
        }
        Ok(settling)
    }

    /// 目标没完成的总管，在有会话停下来或到了定时检查的时候叫醒；它忙着或没在运行时下次再试
    fn wake_overseers(&self, now_ms: i64) -> Result<()> {
        let all = self.store.overseers()?;
        let settling = self.keep_replies(&all, now_ms)?;
        if !all.iter().any(|lead| lead.active()) {
            return Ok(());
        }
        let excluded = self.store.overseer_excluded()?;
        for lead in all.iter().filter(|lead| lead.active()) {
            if self
                .store
                .task(&lead.task_id)?
                .is_none_or(|task| task.is_archived())
            {
                self.store.delete_overseer(&lead.task_id)?;
                continue;
            }
            if settling.contains(&lead.task_id) {
                continue;
            }
            // 新目标和「继续推进」后的第一次叫醒要看全部会话，不列之前停下来的
            let stopped: Vec<(String, Phase)> = if lead.last_wake_ms == 0 {
                Vec::new()
            } else {
                let mut state = self.state.lock().unwrap();
                let candidates: Vec<(String, Phase)> = state
                    .stopped
                    .iter()
                    .filter(|(id, (at, _))| {
                        *at > lead.last_wake_ms
                            && !excluded.contains(*id)
                            && !all
                                .iter()
                                .any(|other| other.active() && other.task_id == **id)
                    })
                    .map(|(id, (_, phase))| (id.clone(), *phase))
                    .collect();
                // 送消息时直接改成运行中、不经过事件，所以还要看它现在是不是又跑起来了
                candidates
                    .into_iter()
                    .filter(|(id, _)| {
                        latest_agent(&mut state, id).is_none_or(|entry| entry.phase.settled())
                    })
                    .collect()
            };
            let mut named = Vec::new();
            for (id, phase) in stopped {
                if let Some(task) = self.store.task(&id)?.filter(|task| !task.is_archived()) {
                    named.push((id, task.title().to_owned(), phase));
                }
            }
            let Some(wake) = lead.due(now_ms, !named.is_empty()) else {
                continue;
            };
            if self
                .deliver_when_ready(&lead.task_id, &overseer::wake_text(lead, &wake, &named))
                .is_ok()
            {
                self.store
                    .update_overseer(&lead.task_id, |lead| lead.woken(&wake, now_ms))?;
                self.dispatch(Envelope {
                    task_id: lead.task_id.clone(),
                    run: 0,
                    event: Event::LinksChanged,
                });
            }
        }
        Ok(())
    }

    /// 总管发的消息：只在对方停在输入框时送，用户设成「总管别管」的和其他总管不送
    fn relay(&self, from: &str, to: &str, text: &str) -> Result<()> {
        ensure!(from != to, "不能给自己发消息");
        ensure!(
            !self.store.overseer_excluded()?.contains(to),
            "用户把这个会话设成了「总管别管」，不要动它"
        );
        ensure!(
            !self.is_overseer(to)?,
            "这个会话也是总管，两个总管不能互相推进"
        );
        self.deliver_when_ready(to, &overseer::relay_text(text))
    }

    fn is_overseer(&self, task: &str) -> Result<bool> {
        Ok(self.store.overseer(task)?.is_some_and(|lead| lead.active()))
    }

    fn sessions(&self, from: &str) -> Result<Vec<Session>> {
        /// 没在运行的会话只列最近一周有动静的，导入的历史会话有几百个
        const RECENT_MS: i64 = 7 * 24 * 60 * 60 * 1000;
        const REPLY_CHARS: usize = 200;
        let mut hidden: BTreeSet<String> = self.store.overseer_excluded()?;
        hidden.insert(from.to_owned());
        hidden.extend(
            self.store
                .overseers()?
                .into_iter()
                .filter(|lead| lead.active())
                .map(|lead| lead.task_id),
        );
        let membership = projects::Membership::load(&self.store);
        let since = now_ms() - RECENT_MS;
        let mut found = Vec::new();
        for task in self.store.load_snapshot()? {
            if task.is_archived() || hidden.contains(task.id()) {
                continue;
            }
            let live = latest_agent(&mut self.state.lock().unwrap(), task.id())
                .filter(|entry| !entry.terminal.closed())
                .map(|entry| entry.phase);
            if live.is_none() && task.last_activity_ms() < since {
                continue;
            }
            // 会话记录可能有几十 MB，读它的时候不能拿着状态锁
            let reply = live
                .and_then(|_| search::last_reply(&self.root, &task).ok().flatten())
                .map(|reply| reply.chars().take(REPLY_CHARS).collect());
            found.push(Session {
                task_id: task.id().to_owned(),
                title: task.title().to_owned(),
                phase: live.unwrap_or(Phase::Exited),
                running: live.is_some(),
                directory: task.worktree().to_path_buf(),
                last_activity_ms: task.last_activity_ms(),
                parent: task.parent().map(str::to_owned),
                project: membership.of(&task),
                reply,
            });
        }
        found.sort_by_key(|session| {
            (
                !session.running,
                std::cmp::Reverse(session.last_activity_ms),
            )
        });
        Ok(found)
    }

    fn note_input(&self, terminal: u64, input: Input) {
        let mut state = self.state.lock().unwrap();
        let Some(entry) = state.terminals.get_mut(&terminal) else {
            return;
        };
        if entry.kind != Kind::Agent {
            return;
        }
        match input {
            // 等授权时按的数字是在选选项，不是草稿
            Input::Draft if entry.phase == Phase::Waiting => {}
            Input::Draft => entry.typed = Some(Instant::now()),
            Input::Clear => entry.typed = None,
            Input::Submit => {
                entry.typed = None;
                // 和窗口里 Task::record_input 的规则一致：Codex 按回车就算开始一轮，等 notify 报完成
                if entry.agent == AgentKind::Codex
                    && entry.phase.settled()
                    && entry.phase != Phase::Waiting
                {
                    entry.phase = Phase::Running;
                }
            }
            Input::Control => {}
        }
    }

    /// Claude 被打断时不发 Stop 钩子，会一直显示运行中；按键后几秒内底部的「esc to interrupt」消失了才算打断，关菜单的 Esc 不会让它消失
    fn confirm_interrupt(self: &Arc<Self>, terminal: u64) {
        let target = {
            let state = self.state.lock().unwrap();
            state
                .terminals
                .get(&terminal)
                .filter(|entry| {
                    entry.kind == Kind::Agent
                        && entry.agent == AgentKind::Claude
                        && entry.phase == Phase::Running
                })
                .and_then(|entry| {
                    let terminal = entry.terminal.terminal()?.clone();
                    Some((entry.task_id.clone(), entry.run, terminal))
                })
        };
        let Some((task_id, run, screen)) = target else {
            return;
        };
        let daemon = Arc::downgrade(self);
        thread::spawn(move || {
            for _ in 0..6 {
                thread::sleep(Duration::from_millis(500));
                let Some(daemon) = daemon.upgrade() else {
                    return;
                };
                let running = daemon
                    .state
                    .lock()
                    .unwrap()
                    .terminals
                    .get(&terminal)
                    .is_some_and(|entry| entry.phase == Phase::Running);
                if !running || screen.closed() {
                    return;
                }
                if !agent::claude_working(&screen.screen()) {
                    daemon.dispatch(Envelope {
                        task_id,
                        run,
                        event: Event::Interrupted,
                    });
                    return;
                }
            }
        });
    }

    fn exit_when_idle(&self, path: &Path, _lock: fs::File) {
        let mut idle_since = Instant::now();
        loop {
            thread::sleep(Duration::from_secs(30));
            // 开着 Slack 监听时一直驻留，关掉窗口也能继续收消息
            let watching = self.store.slack_watch().is_ok_and(|watch| watch.enabled);
            let state = self.state.lock().unwrap();
            // 窗口异常退出留下的 shell 不算忙，否则后台服务永远不会退出
            let busy = watching
                || state.connections > 0
                || state
                    .terminals
                    .values()
                    .any(|entry| entry.kind == Kind::Agent && !entry.terminal.closed());
            if busy {
                idle_since = Instant::now();
            } else if idle_since.elapsed() >= IDLE_EXIT {
                let _ = fs::remove_file(path);
                slack_listen::stop();
                std::process::exit(0);
            }
        }
    }

    fn connection(self: Arc<Self>, stream: UnixStream) {
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        let connection = Arc::new(Connection {
            writer: Mutex::new(writer),
        });
        self.state.lock().unwrap().connections += 1;
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            let Ok(call) = serde_json::from_str::<Call>(&line) else {
                eprintln!("无法解析请求：{line}");
                continue;
            };
            let result = self
                .handle(&connection, call.request)
                .map_err(|error| error.to_string());
            if !connection.send(&Incoming::Reply {
                id: call.id,
                result,
            }) {
                break;
            }
        }
        let mut state = self.state.lock().unwrap();
        state.connections -= 1;
        if state
            .owner
            .as_ref()
            .is_some_and(|owner| owner.as_ptr() == Arc::as_ptr(&connection))
        {
            state.owner = None;
        }
    }

    fn screen(&self, id: u64) -> Result<Screen> {
        self.state
            .lock()
            .unwrap()
            .terminals
            .get(&id)
            .map(|entry| entry.terminal.clone())
            .context("终端已经不存在")
    }

    fn terminal(&self, id: u64) -> Result<Arc<Terminal>> {
        self.screen(id)?
            .terminal()
            .cloned()
            .context("这个会话开着图形界面，没有终端")
    }

    /// 总管和子任务也按这个启动；图形界面只支持 Claude，其他 Agent 一律开终端
    fn launch(&self, task: &Task, palette: TerminalPalette, chat: bool) -> Result<Screen> {
        let events = self.events.clone();
        Ok(if chat && task.agent() == AgentKind::Claude {
            Screen::Chat(agent::launch_chat(task, &self.root, events, palette)?)
        } else {
            Screen::Terminal(agent::launch(task, &self.root, events, palette)?)
        })
    }

    fn handle(self: &Arc<Self>, connection: &Arc<Connection>, request: Request) -> Result<Value> {
        Ok(match request {
            Request::Hello { .. } => json!(self.build),
            Request::Terminals => {
                let state = self.state.lock().unwrap();
                json!(
                    state
                        .terminals
                        .iter()
                        .map(|(id, entry)| info(*id, entry))
                        .collect::<Vec<_>>()
                )
            }
            Request::Launch {
                task,
                palette,
                chat,
            } => {
                self.stop(task.id(), Kind::Agent);
                let terminal = self.launch(&task, palette, chat)?;
                // 只有第一轮会带着指令启动，之后恢复的会话一直停在输入框上
                let phase = if task.run() == 1 && !task.prompt().trim().is_empty() {
                    Phase::Starting
                } else {
                    Phase::Idle
                };
                let mut state = self.state.lock().unwrap();
                let id = self.insert(
                    &mut state,
                    task.id(),
                    Kind::Agent,
                    task.run(),
                    terminal,
                    phase,
                );
                if let Some(entry) = state.terminals.get_mut(&id) {
                    entry.agent = task.agent();
                }
                json!(id)
            }
            Request::Chat { terminal, command } => {
                self.screen(terminal)?
                    .chat()
                    .context("这个会话开着终端，不是图形界面")?
                    .run(command)?;
                Value::Null
            }
            Request::Shell {
                task_id,
                cwd,
                palette,
            } => {
                self.stop(&task_id, Kind::Shell);
                let terminal = Screen::Terminal(Arc::new(Terminal::open(&cwd, palette)?));
                let mut state = self.state.lock().unwrap();
                json!(self.insert(&mut state, &task_id, Kind::Shell, 0, terminal, Phase::Idle))
            }
            Request::Own => {
                let mut state = self.state.lock().unwrap();
                // 两个窗口都写同一批会话会互相覆盖，所以只认第一个
                if state.owner.as_ref().is_some_and(|owner| {
                    owner.strong_count() > 0 && owner.as_ptr() != Arc::as_ptr(connection)
                }) {
                    bail!("另一个 Fay 窗口正在使用后台服务");
                }
                state.owner = Some(Arc::downgrade(connection));
                Value::Null
            }
            Request::Release => {
                let mut state = self.state.lock().unwrap();
                if state
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.as_ptr() == Arc::as_ptr(connection))
                {
                    state.owner = None;
                }
                Value::Null
            }
            Request::Watch { terminal } => {
                let mut state = self.state.lock().unwrap();
                let entry = state
                    .terminals
                    .get_mut(&terminal)
                    .context("终端已经不存在")?;
                entry.watchers.push(Watcher {
                    connection: Arc::downgrade(connection),
                    notified: Arc::default(),
                });
                json!(entry.terminal.closed())
            }
            Request::Subscribe { terminal } => {
                use base64::{Engine, engine::general_purpose::STANDARD};
                let (replay, output) = self.screen(terminal)?.subscribe();
                let connection = Arc::downgrade(connection);
                // 回复发出之前就可能有输出推过去，客户端先登记接收再发请求，所以顺序不会乱
                thread::spawn(move || {
                    for bytes in output {
                        let Some(connection) = connection.upgrade() else {
                            return;
                        };
                        let data = STANDARD.encode(bytes);
                        if !connection.send(&Incoming::Output { id: terminal, data }) {
                            return;
                        }
                    }
                    // 和输出走同一个线程，所以一定排在最后一条输出之后；「终端已关闭」由另一个线程发，可能先到
                    if let Some(connection) = connection.upgrade() {
                        connection.send(&Incoming::OutputEnd(terminal));
                    }
                });
                json!(STANDARD.encode(replay))
            }
            Request::Write { terminal, bytes } => {
                self.note_input(terminal, Input::of(&bytes));
                self.terminal(terminal)?.write(&bytes)?;
                if matches!(bytes.as_slice(), [0x1b] | [0x03]) {
                    self.confirm_interrupt(terminal);
                }
                Value::Null
            }
            Request::Paste { terminal, text } => {
                self.note_input(terminal, Input::Draft);
                self.terminal(terminal)?.paste(&text)?;
                Value::Null
            }
            Request::Resize {
                terminal,
                rows,
                cols,
            } => {
                self.terminal(terminal)?.resize(rows, cols)?;
                Value::Null
            }
            Request::Scroll { terminal, lines } => {
                self.terminal(terminal)?.scroll(lines);
                Value::Null
            }
            Request::ScrollWheel {
                terminal,
                lines,
                row,
                col,
                shift,
                alt,
                control,
            } => {
                self.terminal(terminal)?
                    .scroll_wheel(lines, row, col, shift, alt, control)?;
                Value::Null
            }
            Request::Click { terminal, row, col } => {
                self.terminal(terminal)?.click(row, col)?;
                Value::Null
            }
            Request::SetPalette { terminal, palette } => {
                self.screen(terminal)?.set_palette(palette);
                Value::Null
            }
            Request::StartSelection {
                terminal,
                row,
                col,
                right_half,
                kind,
            } => {
                self.terminal(terminal)?
                    .start_selection(row, col, right_half, kind.into());
                Value::Null
            }
            Request::UpdateSelection {
                terminal,
                row,
                col,
                right_half,
            } => json!(
                self.terminal(terminal)?
                    .update_selection(row, col, right_half)
            ),
            Request::SelectAll { terminal } => {
                self.terminal(terminal)?.select_all();
                Value::Null
            }
            Request::ClearSelection { terminal } => {
                self.terminal(terminal)?.clear_selection();
                Value::Null
            }
            Request::SelectionText { terminal } => json!(self.terminal(terminal)?.selection_text()),
            Request::LinkAt { terminal, row, col } => {
                json!(self.terminal(terminal)?.link_at(row, col))
            }
            Request::Frame { terminal } => {
                let terminal = {
                    let state = self.state.lock().unwrap();
                    let entry = state.terminals.get(&terminal).context("终端已经不存在")?;
                    // 先清标记再取画面：取画面之后的变化一定会再通知一次
                    for watcher in &entry.watchers {
                        if watcher.connection.as_ptr() == Arc::as_ptr(connection) {
                            watcher.notified.store(false, Ordering::Release);
                        }
                    }
                    entry
                        .terminal
                        .terminal()
                        .cloned()
                        .context("这个会话开着图形界面，没有终端")?
                };
                json!(Frame {
                    lines: terminal
                        .styled_screen()
                        .iter()
                        .map(WireLine::encode)
                        .collect(),
                    cursor: terminal.cursor(),
                    application_cursor: terminal.application_cursor(),
                })
            }
            Request::Text { terminal } => json!(self.screen(terminal)?.screen()),
            Request::Shutdown { terminal } => {
                let entry = self.state.lock().unwrap().terminals.remove(&terminal);
                // 正在等这个会话的请求要醒过来，改按「已经退出」回答
                self.changed.notify_all();
                let Some(entry) = entry else {
                    return Ok(Value::Null);
                };
                entry.terminal.shutdown();
                json!(entry.terminal.exit_success())
            }
            Request::Exit => {
                let terminals: Vec<_> = {
                    let mut state = self.state.lock().unwrap();
                    if state
                        .terminals
                        .values()
                        .any(|entry| entry.kind == Kind::Agent && !entry.terminal.closed())
                    {
                        bail!("还有 Agent 在运行，后台服务不能退出");
                    }
                    std::mem::take(&mut state.terminals).into_values().collect()
                };
                for entry in terminals {
                    entry.terminal.shutdown();
                }
                let _ = fs::remove_file(socket_path(&self.root));
                slack_listen::stop();
                std::process::exit(0);
            }
            Request::Spawn {
                parent,
                prompt,
                title,
                in_place,
                directory,
            } => json!(self.spawn(
                &parent,
                &prompt,
                title.as_deref(),
                in_place,
                directory.as_deref()
            )?),
            Request::Tell { task, text } => {
                self.tell(&task, &text)?;
                Value::Null
            }
            Request::Send { task, text, from } => {
                ensure!(!text.trim().is_empty(), "要发给子任务的内容是空的");
                if let Some(from) = &from
                    && let Some(lead) = self.store.overseer(from)?
                    && lead.state != overseer::State::Done
                {
                    ensure!(
                        lead.active(),
                        "总管已经停下，不能再推进其他会话。用户要求继续时，先调用 fay_oversee 重新开始"
                    );
                    self.relay(from, &task, &text)?;
                    self.record_message(from, &task, MessageKind::Send, &text);
                    return Ok(Value::Null);
                }
                let terminal = {
                    let mut state = self.state.lock().unwrap();
                    let entry = latest_agent(&mut state, &task)
                        .filter(|entry| !entry.terminal.closed())
                        .context("这个会话没有在运行，先在 Fay 里打开它")?;
                    // 授权菜单会把紧跟的回车当成「同意」，所以等授权时只能由用户在 Fay 里处理
                    ensure!(
                        entry.phase != Phase::Waiting,
                        "这个子任务正在等授权或等选择，fay_send 不能替用户回答；请让用户在 Fay 里打开它处理"
                    );
                    // 新的一轮已经开始，之后的等待不能拿到上一轮的「完成」
                    entry.phase = Phase::Running;
                    entry.terminal.clone()
                };
                terminal.submit(&text)?;
                if let Some(from) = from {
                    self.record_message(&from, &task, MessageKind::Send, &text);
                }
                Value::Null
            }
            Request::Wait { tasks, timeout_ms } => {
                ensure!(!tasks.is_empty(), "没有指定要等的子任务");
                let deadline = Instant::now() + Duration::from_millis(timeout_ms);
                let mut state = self.state.lock().unwrap();
                loop {
                    let progress = tasks
                        .iter()
                        .map(|id| self.progress(&mut state, id).map(|(progress, _)| progress))
                        .collect::<Result<Vec<_>>>()?;
                    let now = Instant::now();
                    if progress.iter().any(|item| item.phase.settled()) || now >= deadline {
                        break json!(progress);
                    }
                    state = self.changed.wait_timeout(state, deadline - now).unwrap().0;
                }
            }
            Request::Read { task } => {
                let (mut progress, task) = self.progress(&mut self.state.lock().unwrap(), &task)?;
                // 会话记录可能有几十 MB，读它的时候不能挡住其他终端
                progress.reply = search::last_reply(&self.root, &task).ok().flatten();
                json!(progress)
            }
            Request::Sessions { from } => json!(self.sessions(&from)?),
            Request::Children { parent } => {
                let children = self.store.children(&parent)?;
                let mut state = self.state.lock().unwrap();
                json!(
                    children
                        .iter()
                        .map(|task| self
                            .progress(&mut state, task.id())
                            .map(|(progress, _)| progress))
                        .collect::<Result<Vec<_>>>()?
                )
            }
        })
    }

    /// 新会话的行先写进数据库，再在状态锁里启动并通知窗口：窗口一定先收到新会话，后收到它的事件
    fn spawn(
        self: &Arc<Self>,
        parent: &str,
        prompt: &str,
        title: Option<&str>,
        in_place: bool,
        directory: Option<&Path>,
    ) -> Result<Progress> {
        let parent = self.store.task(parent)?.context("找不到发起派发的会话")?;
        let mut task = match directory {
            Some(directory) => {
                let mut place = directory_conversation(
                    directory,
                    parent.agent(),
                    parent.executable().to_path_buf(),
                )?;
                place.agent_home = parent.agent_home.clone();
                child_task(&place, prompt, title, in_place)?
            }
            None => child_task(&parent, prompt, title, in_place)?,
        };
        task.set_parent(parent.id().to_owned());
        task.start();
        self.store.save(&task)?;
        if directory.is_none() {
            projects::inherit(&self.store, parent.id(), task.id())?;
        }
        let mut state = self.state.lock().unwrap();
        // 窗口打开后会换成当前主题的配色
        let palette = state
            .terminals
            .values()
            .find(|entry| entry.task_id == parent.id())
            .or_else(|| state.terminals.values().next())
            .map(|entry| entry.terminal.palette())
            .unwrap_or_else(|| TerminalPalette::new(0x18181b, 0xffffff, [0x808080; 16]));
        let terminal = match self.launch(&task, palette, chat::preferred(&self.root)) {
            Ok(terminal) => terminal,
            Err(error) => {
                task.transition(Status::Failed);
                let _ = self.store.save(&task);
                return Err(error);
            }
        };
        let id = self.insert(
            &mut state,
            task.id(),
            Kind::Agent,
            task.run(),
            terminal,
            Phase::Starting,
        );
        if let Some(entry) = state.terminals.get_mut(&id) {
            entry.agent = task.agent();
        }
        if let Some(owner) = state.owner.as_ref().and_then(Weak::upgrade) {
            owner.send(&Incoming::Spawned {
                task: Box::new(task.clone()),
                terminal: info(id, &state.terminals[&id]),
            });
        }
        // 记录时会再拿状态锁去通知窗口，先放掉
        drop(state);
        self.record_message(parent.id(), task.id(), MessageKind::Spawn, prompt);
        Ok(Progress {
            task_id: task.id().to_owned(),
            title: task.title().to_owned(),
            phase: Phase::Starting,
            reply: None,
        })
    }

    /// 后台服务里还有它的终端就用终端的进度；没有就说明进程已经不在了，数据库里的「运行中」只是还没来得及改
    fn progress(&self, state: &mut State, id: &str) -> Result<(Progress, Task)> {
        let task = self
            .store
            .task(id)?
            .with_context(|| format!("找不到会话 {id}"))?;
        let phase = latest_agent(state, id).map_or(
            match task.status() {
                Status::Completed => Phase::Completed,
                Status::Failed => Phase::Failed,
                _ => Phase::Exited,
            },
            |entry| entry.phase,
        );
        let progress = Progress {
            task_id: id.to_owned(),
            title: task.title().to_owned(),
            phase,
            reply: None,
        };
        Ok((progress, task))
    }

    /// 同一个会话再次启动时，先停掉旧的终端，避免两个进程写同一个会话
    fn stop(&self, task_id: &str, kind: Kind) {
        let removed: Vec<_> = {
            let mut state = self.state.lock().unwrap();
            let ids: Vec<_> = state
                .terminals
                .iter()
                .filter(|(_, entry)| entry.task_id == task_id && entry.kind == kind)
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter()
                .filter_map(|id| state.terminals.remove(&id))
                .collect()
        };
        self.changed.notify_all();
        for entry in removed {
            entry.terminal.shutdown();
        }
    }

    fn insert(
        self: &Arc<Self>,
        state: &mut MutexGuard<State>,
        task_id: &str,
        kind: Kind,
        run: u64,
        terminal: Screen,
        phase: Phase,
    ) -> u64 {
        state.next += 1;
        let id = state.next;
        state.terminals.insert(
            id,
            Entry {
                task_id: task_id.to_owned(),
                kind,
                run,
                terminal: terminal.clone(),
                watchers: Vec::new(),
                phase,
                typed: None,
                ready: false,
                agent: AgentKind::default(),
            },
        );
        let daemon = Arc::downgrade(self);
        // 每次移除终端之前都会先结束进程，所以这个线程总能等到 closed 然后退出
        thread::spawn(move || {
            loop {
                terminal.wait_for_change_blocking();
                let closed = terminal.closed();
                let Some(daemon) = daemon.upgrade() else {
                    break;
                };
                let watchers: Vec<_> = {
                    let mut state = daemon.state.lock().unwrap();
                    let Some(entry) = state.terminals.get_mut(&id) else {
                        break;
                    };
                    entry
                        .watchers
                        .retain(|watcher| watcher.connection.strong_count() > 0);
                    entry
                        .watchers
                        .iter()
                        .filter(|watcher| closed || !watcher.notified.swap(true, Ordering::AcqRel))
                        .filter_map(|watcher| watcher.connection.upgrade())
                        .collect()
                };
                let notice = if closed {
                    Incoming::Closed(id)
                } else {
                    Incoming::Changed(id)
                };
                for watcher in watchers {
                    watcher.send(&notice);
                }
                if closed {
                    break;
                }
            }
        });
        id
    }
}

fn info(id: u64, entry: &Entry) -> TerminalInfo {
    TerminalInfo {
        id,
        task_id: entry.task_id.clone(),
        kind: entry.kind,
        run: entry.run,
        closed: entry.terminal.closed(),
        palette: entry.terminal.palette(),
        chat: entry.terminal.chat().is_some(),
    }
}

/// 同一个会话可能先后启动过几次，最新的那个终端才代表现在
fn latest_agent<'a>(state: &'a mut State, task_id: &str) -> Option<&'a mut Entry> {
    state
        .terminals
        .values_mut()
        .rev()
        .find(|entry| entry.kind == Kind::Agent && entry.task_id == task_id)
}

/// 子任务沿用父会话的 Agent、可执行文件和配置目录
fn child_task(parent: &Task, prompt: &str, title: Option<&str>, in_place: bool) -> Result<Task> {
    let title = conversation_title(title.unwrap_or_default(), prompt);
    let mut task = if in_place {
        let mut task = directory_conversation(
            parent.worktree(),
            parent.agent(),
            parent.executable().to_path_buf(),
        )?;
        task.rename(&title);
        task.prompt = prompt.to_owned();
        task
    } else {
        let repository = parent
            .repository()
            .context("这个目录不在 Git 仓库里，不能新建 worktree；用 directory 指定项目目录，或者传 in_place")?;
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(parent.worktree())
            .args(["rev-parse", "HEAD"])
            .output()?;
        ensure!(
            output.status.success(),
            "发起派发的会话不在有提交的 Git 仓库里，不能新建 worktree；可以改用 --here 在同一目录派发"
        );
        let base = String::from_utf8(output.stdout)?.trim().to_owned();
        let mut task = Task::new(
            title,
            prompt.to_owned(),
            repository.to_path_buf(),
            parent.agent(),
            parent.executable().to_path_buf(),
        );
        let path = worktree::create(repository, &base, task.branch(), &worktree::default_root())?;
        task.set_worktree(path);
        history::resolve_locations(std::slice::from_mut(&mut task));
        task
    };
    task.agent_home = parent.agent_home.clone();
    Ok(task)
}

#[cfg(test)]
mod tests {
    use super::Input;

    #[test]
    fn keystrokes_are_sorted_into_draft_submit_and_control() {
        let kind = |bytes: &[u8]| match Input::of(bytes) {
            Input::Draft => "draft",
            Input::Submit => "submit",
            Input::Clear => "clear",
            Input::Control => "control",
        };
        assert_eq!(kind("看下".as_bytes()), "draft");
        assert_eq!(kind(b"a"), "draft");
        assert_eq!(kind(&[0x7f]), "draft");
        assert_eq!(kind(b"\r"), "submit");
        assert_eq!(kind(b"\x1b\r"), "control");
        assert_eq!(kind(b"\x1b[A"), "control");
        assert_eq!(kind(&[0x1b]), "control");
        assert_eq!(kind(&[0x03]), "clear");
    }
}
