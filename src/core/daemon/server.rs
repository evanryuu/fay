use super::{
    Call, Frame, Incoming, Kind, Phase, Progress, Request, TerminalInfo, WireLine, build_id,
    socket_path,
};
use crate::{
    agent::{self, Envelope, Event},
    integrations::slack_todos,
    session::{
        history,
        naming::{conversation_title, directory_conversation},
        search,
        task::{Status, Task},
    },
    storage::store::Store,
    terminal::{Terminal, TerminalPalette},
    vcs::worktree,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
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
    terminal: Arc<Terminal>,
    watchers: Vec<Watcher>,
    /// 后台服务经手每个事件，窗口在不在都能更新；fay_wait 靠它判断子任务停没停
    phase: Phase,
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
}

struct Daemon {
    root: PathBuf,
    store: Store,
    build: String,
    events: async_channel::Sender<Envelope>,
    state: Mutex<State>,
    /// 任何终端的 phase 变了就通知，等待子任务的请求在这上面睡
    changed: Condvar,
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
    });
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
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let daemon = daemon.clone();
        thread::spawn(move || daemon.connection(stream));
    }
    Ok(())
}

impl Daemon {
    /// 持有状态锁再转发或写库：窗口 Release 的回复一定排在之前转发给它的事件后面
    fn dispatch(&self, envelope: Envelope) {
        let mut state = self.state.lock().unwrap();
        for entry in state.terminals.values_mut() {
            if entry.kind == Kind::Agent
                && entry.task_id == envelope.task_id
                && entry.run == envelope.run
            {
                entry.phase = entry.phase.after(&envelope.event);
            }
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
            agent::apply(&mut task, envelope.event);
            self.store.save(&task)
        });
        if let Err(error) = result {
            eprintln!("无法保存会话 {} 的状态：{error}", envelope.task_id);
        }
    }

    /// 监听开着就按间隔同步；刚打开时最多等一轮检查就同步，同步完通知窗口重读
    fn watch_slack(&self) {
        let mut watcher = slack_todos::Watcher::default();
        let mut last: Option<Instant> = None;
        loop {
            let enabled = self.store.slack_watch().is_ok_and(|watch| watch.enabled);
            if !enabled {
                last = None;
            } else if last.is_none_or(|at| at.elapsed() >= slack_todos::INTERVAL) {
                last = Some(Instant::now());
                if let Err(error) = watcher.run_once(&self.store) {
                    eprintln!("Slack 同步失败：{error:#}");
                }
                let state = self.state.lock().unwrap();
                if let Some(owner) = state.owner.as_ref().and_then(Weak::upgrade) {
                    owner.send(&Incoming::SlackTodos);
                }
            }
            thread::sleep(Duration::from_secs(5));
        }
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

    fn terminal(&self, id: u64) -> Result<Arc<Terminal>> {
        self.state
            .lock()
            .unwrap()
            .terminals
            .get(&id)
            .map(|entry| entry.terminal.clone())
            .context("终端已经不存在")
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
            Request::Launch { task, palette } => {
                self.stop(task.id(), Kind::Agent);
                let terminal = agent::launch(&task, &self.root, self.events.clone(), palette)?;
                // 只有第一轮会带着指令启动，之后恢复的会话一直停在输入框上
                let phase = if task.run() == 1 && !task.prompt().trim().is_empty() {
                    Phase::Starting
                } else {
                    Phase::Idle
                };
                let mut state = self.state.lock().unwrap();
                json!(self.insert(
                    &mut state,
                    task.id(),
                    Kind::Agent,
                    task.run(),
                    terminal,
                    phase
                ))
            }
            Request::Shell {
                task_id,
                cwd,
                palette,
            } => {
                self.stop(&task_id, Kind::Shell);
                let terminal = Arc::new(Terminal::open(&cwd, palette)?);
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
            Request::Write { terminal, bytes } => {
                self.terminal(terminal)?.write(&bytes)?;
                Value::Null
            }
            Request::Paste { terminal, text } => {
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
            Request::SetPalette { terminal, palette } => {
                self.terminal(terminal)?.set_palette(palette);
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
                    entry.terminal.clone()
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
            Request::Text { terminal } => json!(self.terminal(terminal)?.screen()),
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
                std::process::exit(0);
            }
            Request::Spawn {
                parent,
                prompt,
                title,
                in_place,
            } => json!(self.spawn(&parent, &prompt, title.as_deref(), in_place)?),
            Request::Send { task, text } => {
                ensure!(!text.trim().is_empty(), "要发给子任务的内容是空的");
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
                terminal.paste(&text)?;
                terminal.write(b"\r")?;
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
    ) -> Result<Progress> {
        let parent = self.store.task(parent)?.context("找不到发起派发的会话")?;
        let mut task = child_task(&parent, prompt, title, in_place)?;
        task.set_parent(parent.id().to_owned());
        task.start();
        self.store.save(&task)?;
        let mut state = self.state.lock().unwrap();
        // 窗口打开后会换成当前主题的配色
        let palette = state
            .terminals
            .values()
            .find(|entry| entry.task_id == parent.id())
            .or_else(|| state.terminals.values().next())
            .map(|entry| entry.terminal.palette())
            .unwrap_or_else(|| TerminalPalette::new(0x18181b, 0xffffff, [0x808080; 16]));
        let terminal = match agent::launch(&task, &self.root, self.events.clone(), palette) {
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
        if let Some(owner) = state.owner.as_ref().and_then(Weak::upgrade) {
            owner.send(&Incoming::Spawned {
                task: Box::new(task.clone()),
                terminal: info(id, &state.terminals[&id]),
            });
        }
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
        terminal: Arc<Terminal>,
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
            },
        );
        let daemon = Arc::downgrade(self);
        // 每次移除终端之前都会先结束进程，所以这个线程总能等到 closed 然后退出
        thread::spawn(move || {
            loop {
                terminal.wait_for_change_blocking();
                terminal.changed();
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
            .context("发起派发的会话不在 Git 仓库里，不能派发子任务")?;
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(parent.worktree())
            .args(["rev-parse", "HEAD"])
            .output()?;
        ensure!(output.status.success(), "读不到发起派发的会话当前的提交");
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
