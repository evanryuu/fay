use super::{
    Call, Frame, Incoming, Kind, Notice, Progress, Request, Session, TerminalInfo, WireLine,
    build_id, socket_path,
};
use crate::{
    agent::{Envelope, Event},
    chat::ChatCommand,
    session::task::Task,
    terminal::{ScreenLine, TerminalPalette},
};
use alacritty_terminal::selection::SelectionType;
use anyhow::{Context, Result, anyhow, bail};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::OpenOptions,
    io::{BufRead, BufReader, Write},
    os::unix::{net::UnixStream, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

type Reply = Result<Value, String>;

struct Inner {
    writer: Mutex<UnixStream>,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, mpsc::Sender<Reply>>>,
    terminals: Mutex<HashMap<u64, Weak<Shared>>>,
}

impl Inner {
    fn call<T: DeserializeOwned>(&self, request: Request) -> Result<T> {
        self.call_within(request, Duration::from_secs(10))
    }

    fn call_within<T: DeserializeOwned>(&self, request: Request, limit: Duration) -> Result<T> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (reply, wait) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, reply);
        let mut line = serde_json::to_vec(&Call { id, request })?;
        line.push(b'\n');
        if let Err(error) = self.writer.lock().unwrap().write_all(&line) {
            self.pending.lock().unwrap().remove(&id);
            return Err(anyhow!("后台服务已断开：{error}"));
        }
        let Ok(reply) = wait.recv_timeout(limit) else {
            self.pending.lock().unwrap().remove(&id);
            return Err(anyhow!("后台服务没有响应"));
        };
        let value = reply.map_err(|error| anyhow!(error))?;
        Ok(serde_json::from_value(value)?)
    }
}

/// 读线程持有同一个 socket 的另一份句柄，不主动关掉的话后台服务看不到这个连接结束
impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self
            .writer
            .get_mut()
            .unwrap()
            .shutdown(std::net::Shutdown::Both);
    }
}

struct Shared {
    task_id: String,
    kind: Kind,
    run: u64,
    dirty: AtomicBool,
    closed: AtomicBool,
    signal: async_channel::Sender<()>,
    changes: async_channel::Receiver<()>,
    output: Mutex<Option<async_channel::Sender<Vec<u8>>>>,
}

impl Shared {
    fn mark(&self, closed: bool) {
        if closed {
            self.closed.store(true, Ordering::Release);
        }
        self.dirty.store(true, Ordering::Release);
        let _ = self.signal.try_send(());
    }
}

/// 窗口这一侧的后台服务连接；转给窗口的消息按到达顺序送进构造时给的 channel
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl Client {
    pub fn connect(root: &Path, events: async_channel::Sender<Notice>) -> Result<Self> {
        let stream = UnixStream::connect(socket_path(root))?;
        let reader = BufReader::new(stream.try_clone()?);
        let inner = Arc::new(Inner {
            writer: Mutex::new(stream),
            next: AtomicU64::new(1),
            pending: Mutex::default(),
            terminals: Mutex::default(),
        });
        let weak = Arc::downgrade(&inner);
        thread::spawn(move || read(reader, weak, events));
        Ok(Self { inner })
    }

    /// 连不上就用同一个可执行文件拉起后台服务；返回 Some 时连上的是旧版本的后台服务，值是里面还在运行的 Agent 数
    pub fn connect_or_spawn(
        root: &Path,
        exe: &Path,
        events: async_channel::Sender<Notice>,
    ) -> Result<(Self, Option<usize>)> {
        let build = build_id(exe);
        let mut restarted = false;
        loop {
            let client = match Self::connect(root, events.clone()) {
                Ok(client) => client,
                Err(_) => {
                    spawn(root, exe)?;
                    wait_for(|| Self::connect(root, events.clone()).ok())
                        .context("后台服务没有启动，详情见 fayd.log")?
                }
            };
            let theirs: String = client.inner.call(Request::Hello {
                build: build.clone(),
            })?;
            if theirs == build {
                return Ok((client, None));
            }
            let running = client
                .terminals()?
                .iter()
                .filter(|info| info.kind == Kind::Agent && !info.closed)
                .count();
            if running > 0 || restarted {
                return Ok((client, Some(running)));
            }
            client.retire(root)?;
            restarted = true;
        }
    }

    /// 后台服务和当前这个可执行文件是不是同一次构建；更新后旧的后台服务可能还在跑
    pub fn same_build(&self) -> Result<bool> {
        let build = build_id(&std::env::current_exe()?);
        let theirs: String = self.inner.call(Request::Hello {
            build: build.clone(),
        })?;
        Ok(theirs == build)
    }

    /// 让后台服务退出并等它的 socket 消失；里面还有 Agent 在运行时它会拒绝，要先逐个结束终端
    pub fn retire(self, root: &Path) -> Result<()> {
        // 后台服务直接退出进程、不回复，这次调用总是以连接断开收场，以 socket 是否消失为准
        let reply = self.inner.call::<Value>(Request::Exit);
        drop(self);
        if wait_for(|| UnixStream::connect(socket_path(root)).err()).is_none() {
            bail!(
                "旧的后台服务没有退出：{}",
                reply
                    .err()
                    .map_or_else(|| "没有说明原因".into(), |e| format!("{e:#}"))
            );
        }
        Ok(())
    }

    pub fn terminals(&self) -> Result<Vec<TerminalInfo>> {
        self.inner.call(Request::Terminals)
    }

    /// 接管 Agent 事件；之后后台服务不再自己写任务状态
    pub fn own(&self) -> Result<()> {
        self.inner.call::<Value>(Request::Own).map(drop)
    }

    /// 回复到达时，之前转发给窗口的事件都已经进了 channel
    pub fn release(&self) -> Result<()> {
        self.inner.call::<Value>(Request::Release).map(drop)
    }

    pub fn launch(&self, task: &Task, palette: TerminalPalette) -> Result<Arc<RemoteTerminal>> {
        self.launch_as(task, palette, false)
    }

    /// chat 为真时用图形界面打开；调用方要保证是 Claude，而且后台服务是当前版本
    pub fn launch_as(
        &self,
        task: &Task,
        palette: TerminalPalette,
        chat: bool,
    ) -> Result<Arc<RemoteTerminal>> {
        let id = self.inner.call(Request::Launch {
            task: Box::new(task.clone()),
            palette,
            chat,
        })?;
        self.watch(id, task.id(), Kind::Agent, task.run(), palette, chat)
    }

    pub fn shell(
        &self,
        task_id: &str,
        cwd: &Path,
        palette: TerminalPalette,
    ) -> Result<Arc<RemoteTerminal>> {
        let id = self.inner.call(Request::Shell {
            task_id: task_id.to_owned(),
            cwd: cwd.to_path_buf(),
            palette,
        })?;
        self.watch(id, task_id, Kind::Shell, 0, palette, false)
    }

    pub fn attach(&self, info: &TerminalInfo) -> Result<Arc<RemoteTerminal>> {
        self.watch(
            info.id,
            &info.task_id,
            info.kind,
            info.run,
            info.palette,
            info.chat,
        )
    }

    /// 建 worktree 可能要一会儿，所以比普通请求等得久
    pub fn spawn(
        &self,
        parent: &str,
        prompt: &str,
        title: Option<&str>,
        in_place: bool,
        directory: Option<&Path>,
    ) -> Result<Progress> {
        self.inner.call_within(
            Request::Spawn {
                parent: parent.to_owned(),
                prompt: prompt.to_owned(),
                title: title.map(str::to_owned),
                in_place,
                directory: directory.map(Path::to_path_buf),
            },
            Duration::from_secs(120),
        )
    }

    /// `from` 是发消息的会话，用户在终端外手动调用时没有
    pub fn send(&self, task: &str, text: &str, from: Option<&str>) -> Result<()> {
        self.inner
            .call::<Value>(Request::Send {
                task: task.to_owned(),
                text: text.to_owned(),
                from: from.map(str::to_owned),
            })
            .map(drop)
    }

    pub fn tell(&self, task: &str, text: &str) -> Result<()> {
        self.inner
            .call::<Value>(Request::Tell {
                task: task.to_owned(),
                text: text.to_owned(),
            })
            .map(drop)
    }

    /// 最多等一小时，超大的超时值不会溢出
    pub fn wait(&self, tasks: &[String], timeout: Duration) -> Result<Vec<Progress>> {
        let timeout = timeout.min(Duration::from_secs(3600));
        self.inner.call_within(
            Request::Wait {
                tasks: tasks.to_vec(),
                timeout_ms: timeout.as_millis() as u64,
            },
            timeout + Duration::from_secs(10),
        )
    }

    pub fn read(&self, task: &str) -> Result<Progress> {
        self.inner.call(Request::Read {
            task: task.to_owned(),
        })
    }

    /// 要读每个在运行的会话的记录文件，所以比普通请求等得久
    pub fn sessions(&self, from: &str) -> Result<Vec<Session>> {
        self.inner.call_within(
            Request::Sessions {
                from: from.to_owned(),
            },
            Duration::from_secs(60),
        )
    }

    pub fn children(&self, parent: &str) -> Result<Vec<Progress>> {
        self.inner.call(Request::Children {
            parent: parent.to_owned(),
        })
    }

    fn watch(
        &self,
        id: u64,
        task_id: &str,
        kind: Kind,
        run: u64,
        palette: TerminalPalette,
        chat: bool,
    ) -> Result<Arc<RemoteTerminal>> {
        let (signal, changes) = async_channel::bounded(1);
        let shared = Arc::new(Shared {
            task_id: task_id.to_owned(),
            kind,
            run,
            dirty: AtomicBool::new(true),
            closed: AtomicBool::new(false),
            signal,
            changes,
            output: Mutex::new(None),
        });
        // 先登记再订阅，订阅回复之前到达的变化通知不会丢
        self.inner
            .terminals
            .lock()
            .unwrap()
            .insert(id, Arc::downgrade(&shared));
        let closed: bool = self.inner.call(Request::Watch { terminal: id })?;
        if closed {
            shared.mark(true);
        }
        Ok(Arc::new(RemoteTerminal {
            client: self.inner.clone(),
            id,
            chat,
            shared,
            palette: Mutex::new(palette),
            size: Mutex::new(None),
            frame: Mutex::default(),
            exit: Mutex::new(None),
        }))
    }
}

fn read(reader: BufReader<UnixStream>, inner: Weak<Inner>, events: async_channel::Sender<Notice>) {
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let Some(inner) = inner.upgrade() else { return };
        let Ok(message) = serde_json::from_str::<Incoming>(&line) else {
            continue;
        };
        match message {
            Incoming::Reply { id, result } => {
                if let Some(reply) = inner.pending.lock().unwrap().remove(&id) {
                    let _ = reply.send(result);
                }
            }
            Incoming::Changed(id) | Incoming::Closed(id) => {
                if let Some(shared) = inner
                    .terminals
                    .lock()
                    .unwrap()
                    .get(&id)
                    .and_then(Weak::upgrade)
                {
                    shared.mark(matches!(message, Incoming::Closed(_)));
                }
            }
            Incoming::Output { id, data } => {
                use base64::{Engine, engine::general_purpose::STANDARD};
                let shared = inner
                    .terminals
                    .lock()
                    .unwrap()
                    .get(&id)
                    .and_then(Weak::upgrade);
                if let (Some(shared), Ok(bytes)) = (shared, STANDARD.decode(data))
                    && let Some(output) = shared.output.lock().unwrap().as_ref()
                {
                    let _ = output.try_send(bytes);
                }
            }
            // 原始输出全部到齐后才结束订阅方的接收端，界面靠它知道终端已退出
            Incoming::OutputEnd(id) => {
                if let Some(shared) = inner
                    .terminals
                    .lock()
                    .unwrap()
                    .get(&id)
                    .and_then(Weak::upgrade)
                {
                    shared.output.lock().unwrap().take();
                }
            }
            Incoming::Agent(envelope) => {
                let _ = events.send_blocking(Notice::Agent(envelope));
            }
            Incoming::Spawned { task, terminal } => {
                let _ = events.send_blocking(Notice::Spawned { task, terminal });
            }
            Incoming::SlackTodos => {
                let _ = events.send_blocking(Notice::SlackTodos);
            }
        }
    }
    let Some(inner) = inner.upgrade() else { return };
    // 后台服务没了，它持有的进程也都没了；按进程退出处理，会话会变成可恢复的中断状态
    inner.pending.lock().unwrap().clear();
    for shared in inner
        .terminals
        .lock()
        .unwrap()
        .values()
        .filter_map(Weak::upgrade)
    {
        if shared.kind == Kind::Agent && !shared.closed.load(Ordering::Acquire) {
            let _ = events.send_blocking(Notice::Agent(Envelope {
                task_id: shared.task_id.clone(),
                run: shared.run,
                event: Event::Exited(true),
            }));
        }
        shared.output.lock().unwrap().take();
        shared.mark(true);
    }
}

fn spawn(root: &Path, exe: &Path) -> Result<()> {
    std::fs::create_dir_all(root)?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("fayd.log"))?;
    let mut command = Command::new(exe);
    command
        .arg("--daemon")
        .arg(root)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // 新会话让它脱离窗口进程，窗口退出时不会被一起结束
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command.spawn().context("无法启动后台服务")?;
    thread::spawn(move || child.wait());
    Ok(())
}

fn wait_for<T>(mut probe: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = probe() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// 后台服务里一个终端在窗口这一侧的句柄；释放它不会结束进程，结束要调用 shutdown
pub struct RemoteTerminal {
    client: Arc<Inner>,
    id: u64,
    chat: bool,
    shared: Arc<Shared>,
    palette: Mutex<TerminalPalette>,
    size: Mutex<Option<(u16, u16)>>,
    frame: Mutex<(Vec<ScreenLine>, (usize, usize), bool)>,
    exit: Mutex<Option<bool>>,
}

impl RemoteTerminal {
    fn send(&self, request: Request) -> Result<()> {
        self.client.call::<Value>(request).map(drop)
    }
    /// 原始输出：先返回重放内容，之后的输出按顺序从 channel 出来；给自己做终端模拟的窗口用
    pub fn subscribe_output(&self) -> Result<(Vec<u8>, async_channel::Receiver<Vec<u8>>)> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let (sender, receiver) = async_channel::unbounded();
        // 先登记再订阅：回复之前推过来的输出排在 channel 里，调用方先写重放再读 channel
        *self.shared.output.lock().unwrap() = Some(sender);
        let replay: String = self.client.call(Request::Subscribe { terminal: self.id })?;
        Ok((STANDARD.decode(replay)?, receiver))
    }
    /// 是图形界面会话；订阅到的是一行一条 JSON 的事件，不是终端输出
    pub fn is_chat(&self) -> bool {
        self.chat
    }
    pub fn chat(&self, command: ChatCommand) -> Result<()> {
        self.send(Request::Chat {
            terminal: self.id,
            command,
        })
    }
    pub fn palette(&self) -> TerminalPalette {
        *self.palette.lock().unwrap()
    }
    pub fn set_palette(&self, palette: TerminalPalette) {
        let mut current = self.palette.lock().unwrap();
        if *current != palette {
            *current = palette;
            let _ = self.send(Request::SetPalette {
                terminal: self.id,
                palette,
            });
        }
    }
    pub fn exit_success(&self) -> Option<bool> {
        *self.exit.lock().unwrap()
    }
    pub fn shutdown(&self) {
        let exit = self
            .client
            .call::<Option<bool>>(Request::Shutdown { terminal: self.id });
        let mut saved = self.exit.lock().unwrap();
        // 再次结束时后台服务已经没有这个终端了，沿用第一次的结果；后台服务断开时进程也已经不在了
        *saved = exit.ok().flatten().or(*saved).or(Some(false));
        self.shared.mark(true);
    }
    /// 取自上一帧，最多晚一帧
    pub fn cursor(&self) -> (usize, usize) {
        self.frame.lock().unwrap().1
    }
    pub fn application_cursor(&self) -> bool {
        self.frame.lock().unwrap().2
    }
    pub fn write(&self, bytes: &[u8]) -> Result<()> {
        self.send(Request::Write {
            terminal: self.id,
            bytes: bytes.to_vec(),
        })
    }
    pub fn paste(&self, text: &str) -> Result<()> {
        self.send(Request::Paste {
            terminal: self.id,
            text: text.to_owned(),
        })
    }
    pub fn changed(&self) -> bool {
        self.shared.dirty.swap(false, Ordering::AcqRel)
    }
    pub async fn wait_for_change(&self) {
        loop {
            while self.shared.changes.try_recv().is_ok() {}
            if self.shared.dirty.load(Ordering::Acquire) {
                return;
            }
            let _ = self.shared.changes.recv().await;
        }
    }
    pub fn closed(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
    }
    /// 界面每次绘制都会调用，尺寸没变就不发请求
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let mut size = self.size.lock().unwrap();
        if *size == Some((rows, cols)) {
            return Ok(());
        }
        // 先记下尺寸：失败时不在之后每次绘制里重试，否则后台服务卡住时窗口每一帧都要等
        *size = Some((rows, cols));
        self.send(Request::Resize {
            terminal: self.id,
            rows,
            cols,
        })
    }
    pub fn scroll(&self, lines: i32) {
        let _ = self.send(Request::Scroll {
            terminal: self.id,
            lines,
        });
    }
    pub fn scroll_wheel(
        &self,
        lines: i32,
        row: usize,
        col: usize,
        shift: bool,
        alt: bool,
        control: bool,
    ) -> Result<()> {
        if lines == 0 {
            return Ok(());
        }
        self.send(Request::ScrollWheel {
            terminal: self.id,
            lines,
            row,
            col,
            shift,
            alt,
            control,
        })
    }
    pub fn click(&self, row: usize, col: usize) -> Result<()> {
        self.send(Request::Click {
            terminal: self.id,
            row,
            col,
        })
    }
    pub fn screen(&self) -> Vec<String> {
        self.client
            .call(Request::Text { terminal: self.id })
            .unwrap_or_default()
    }
    pub fn start_selection(&self, row: usize, col: usize, right_half: bool, kind: SelectionType) {
        let _ = self.send(Request::StartSelection {
            terminal: self.id,
            row,
            col,
            right_half,
            kind: kind.into(),
        });
    }
    pub fn update_selection(&self, row: usize, col: usize, right_half: bool) -> bool {
        self.client
            .call(Request::UpdateSelection {
                terminal: self.id,
                row,
                col,
                right_half,
            })
            .unwrap_or(false)
    }
    pub fn select_all(&self) {
        let _ = self.send(Request::SelectAll { terminal: self.id });
    }
    pub fn clear_selection(&self) {
        let _ = self.send(Request::ClearSelection { terminal: self.id });
    }
    pub fn selection_text(&self) -> Option<String> {
        self.client
            .call(Request::SelectionText { terminal: self.id })
            .ok()
            .flatten()
    }
    pub fn link_at(&self, row: usize, col: usize) -> Option<String> {
        self.client
            .call(Request::LinkAt {
                terminal: self.id,
                row,
                col,
            })
            .ok()
            .flatten()
    }
    /// 后台服务断开后保留最后一帧，界面不会突然变空
    pub fn styled_screen(&self) -> Vec<ScreenLine> {
        if let Ok(frame) = self
            .client
            .call::<Frame>(Request::Frame { terminal: self.id })
        {
            let lines = frame.lines.into_iter().map(WireLine::decode).collect();
            *self.frame.lock().unwrap() = (lines, frame.cursor, frame.application_cursor);
        }
        self.frame.lock().unwrap().0.clone()
    }
}
