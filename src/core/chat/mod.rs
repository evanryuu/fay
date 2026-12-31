//! Claude Code 的图形界面会话：以 stream-json 无界面模式启动 claude，输出解析成事件记进日志，窗口随时可以接上重放
pub mod log;
pub mod transcript;

#[cfg(test)]
mod tests;

use crate::{terminal::TerminalPalette, workflow::overseer};
use anyhow::{Context, Result};
use log::Log;
use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// 工具结果只留开头这么多字，够界面折叠展示；完整内容在 Claude 自己的会话记录里
const RESULT_KEEP: usize = 4000;
/// 子 Agent 的步骤说明和结论最多这么多字
const BRIEF_KEEP: usize = 200;
/// 后台 shell 的输出只看末尾这么多字节
const OUTPUT_KEEP: u64 = 16_000;
/// 进程异常退出时给用户看的 stderr 末尾字节数
const STDERR_KEEP: usize = 4000;
/// 关闭会话时先等 claude 自己收尾，超过这么久再强制结束
const EXIT_GRACE: Duration = Duration::from_secs(3);
/// 不加 `--permission-prompt-tool stdio` 的话，默认设置下要授权的操作会被直接拒绝，不会问宿主（CLI 2.1.332 实测）
pub const ARGS: [&str; 9] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--permission-prompt-tool",
    "stdio",
];

/// 会话用终端还是图形界面，存在数据目录的 conversation-view 文件里；后台服务派发子任务时也读它
pub fn preferred(root: &Path) -> bool {
    fs::read_to_string(root.join("conversation-view")).is_ok_and(|view| view.trim() == "chat")
}

pub fn set_preferred(root: &Path, chat: bool) -> Result<()> {
    fs::write(
        root.join("conversation-view"),
        if chat { "chat" } else { "terminal" },
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    pub media_type: String,
    /// base64
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatEvent {
    /// 日志的第一条；之前的对话在 transcript 文件的前 bytes 个字节里，后面的都会作为事件出现在日志里
    Begin {
        session: Option<String>,
        transcript: Option<PathBuf>,
        bytes: u64,
    },
    /// CLI 启动完成，带着可用的斜杠命令和模型
    Ready {
        commands: Value,
        models: Value,
        mode: String,
    },
    User {
        text: String,
        images: Vec<Image>,
    },
    /// Fay 自动叫醒总管的消息
    Wake {
        text: String,
    },
    Started {
        session: String,
        model: String,
        mode: String,
    },
    Model {
        model: String,
        effort: Option<String>,
    },
    Mode {
        mode: String,
    },
    /// 正在生成的文字片段；同一段文字生成完后还会收到一条完整的 `Text`
    TextDelta {
        text: String,
    },
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        error: bool,
        text: String,
        /// 改文件的工具带回来的逐行改动
        patch: Value,
    },
    Permission {
        request: String,
        /// 要授权的那次工具调用
        tool_use: String,
        tool: String,
        description: String,
        input: Value,
        /// CLI 给了「这次会话里同类操作都允许」的建议时为真
        can_remember: bool,
    },
    Answered {
        request: String,
        decision: Decision,
        /// 拒绝时用户对 Claude 说的话
        message: Option<String>,
    },
    /// CLI 撤回了还没回答的授权请求：用户自己的 hook 或授权规则已经替他做了决定
    PermissionCancelled {
        request: String,
    },
    Compacting,
    Compacted,
    /// 后台任务跑完或停下了，内容是 CLI 给的一行摘要
    Task {
        text: String,
    },
    /// 子 Agent 的进展，id 是派它的那次工具调用
    Agent {
        id: String,
        /// CLI 给的任务编号，单独停掉它时用
        task: String,
        state: AgentState,
        started_ms: u64,
        ms: u64,
        tools: u64,
        tokens: u64,
        /// 结束时它最后说的那句话的开头
        result: String,
    },
    /// 子 Agent 开始了一步，agent 是派它的那次工具调用
    AgentStep {
        agent: String,
        id: String,
        name: String,
        input: Value,
    },
    AgentStepEnd {
        agent: String,
        id: String,
        error: bool,
    },
    /// 此刻在后台运行的全部 shell，有变化就整份重发
    Shells {
        running: Vec<Shell>,
    },
    /// 用户执行了 /clear
    Reset,
    TurnEnd {
        ok: bool,
        interrupted: bool,
        message: Option<String>,
    },
    /// 上下文用了多少 token；开着自动压缩时 window 是触发压缩的那条线，不是模型的上限
    Usage {
        used: u64,
        window: u64,
        auto_compact: bool,
    },
    /// 换模型、换权限模式这类请求被 CLI 拒绝
    Refused {
        message: String,
    },
    Exited {
        code: Option<i32>,
        stderr: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shell {
    pub id: String,
    /// 启动它的那次工具调用
    pub tool_use: String,
    pub description: String,
    pub started_ms: u64,
    /// CLI 把输出写在这个文件里
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentState {
    Running,
    Completed,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Allow,
    /// 允许这一次，并接受 CLI 建议的会话级授权（比如这次会话里改文件都不再问）
    AllowForSession,
    Deny,
}

/// 窗口对图形界面会话的操作
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatCommand {
    Send {
        text: String,
        #[serde(default)]
        images: Vec<Image>,
    },
    Answer {
        request: String,
        decision: Decision,
        /// 替换工具参数，回答提问时用它带上答案
        #[serde(default)]
        input: Option<Value>,
        /// 拒绝时告诉 Claude 的话
        #[serde(default)]
        message: Option<String>,
    },
    Interrupt,
    /// 停掉一个后台 shell 或子 Agent
    StopShell {
        id: String,
    },
    Model {
        model: String,
    },
    Effort {
        effort: String,
    },
    Mode {
        mode: String,
    },
}

/// 等界面回答的授权请求：回答时要原样带回参数和 CLI 的建议
#[derive(Debug, Clone)]
struct Pending {
    input: Value,
    suggestions: Value,
}

#[derive(Default)]
struct Shared {
    log: Log,
    subscribers: Vec<mpsc::Sender<Vec<u8>>>,
    pending: HashMap<String, Pending>,
    /// 还在后台跑的命令数；停掉空闲会话前要看它
    background: usize,
    tasks: BackgroundTasks,
    agents: Agents,
    shells: Shells,
    /// 这一轮还没结束；结束之后才到的「停止」不能算到下一轮头上
    busy: bool,
    interrupting: bool,
    /// 问过 CLI 上下文用量、还没收到回答
    asking_context: bool,
    exit: Option<bool>,
    /// 是 Fay 要它停的，退出码不算出错
    stopping: bool,
    /// 最后一条事件已经记下，不会再有新的
    ended: bool,
}

type Listener = dyn Fn(&ChatEvent, usize) + Send + Sync;

/// 一个 claude 进程和它从启动到现在的事件日志
pub struct ChatSession {
    stdin: Mutex<Option<ChildStdin>>,
    shared: Mutex<Shared>,
    closed: Condvar,
    pid: u32,
    next: Mutex<u64>,
    palette: Mutex<TerminalPalette>,
    listener: Box<Listener>,
}

impl ChatSession {
    /// listener 收到每个事件和此刻还没回答的授权请求数
    pub fn start(
        command: CommandBuilder,
        begin: ChatEvent,
        palette: TerminalPalette,
        listener: impl Fn(&ChatEvent, usize) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        let argv = command.get_argv();
        let program = argv.first().context("没有指定 CLI")?;
        let mut process = Command::new(program);
        process.args(&argv[1..]);
        if let Some(cwd) = command.get_cwd() {
            process.current_dir(cwd);
        }
        let mut child = process
            .env_clear()
            .envs(command.iter_full_env_as_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // 自己一个进程组，关闭时连同 claude 启动的 MCP 服务和命令一起结束
            .process_group(0)
            .spawn()
            .with_context(|| format!("无法启动 {}", Path::new(program).display()))?;
        let stdin = child.stdin.take().context("拿不到 claude 的输入")?;
        let stdout = child.stdout.take().context("拿不到 claude 的输出")?;
        let mut stderr = child.stderr.take().context("拿不到 claude 的错误输出")?;
        let session = Arc::new(Self {
            stdin: Mutex::new(Some(stdin)),
            shared: Mutex::default(),
            closed: Condvar::new(),
            pid: child.id(),
            next: Mutex::new(0),
            palette: Mutex::new(palette),
            listener: Box::new(listener),
        });
        session.emit(begin);
        let (errors, stderr_read) = mpsc::channel();
        thread::spawn(move || {
            let mut kept = vec![];
            let mut chunk = [0; STDERR_KEEP];
            while let Ok(count @ 1..) = stderr.read(&mut chunk) {
                kept.extend_from_slice(&chunk[..count]);
                kept.drain(..kept.len().saturating_sub(STDERR_KEEP));
            }
            let _ = errors.send(String::from_utf8_lossy(&kept).into_owned());
        });
        let reader = session.clone();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Ok(value) = serde_json::from_str::<Value>(&line) {
                    reader.receive(&value);
                }
            }
            let code = child.wait().ok().and_then(|status| status.code());
            // claude 已经回收，进程号可能分给别的进程，之后不能再发信号
            reader.shared.lock().unwrap().exit = Some(code == Some(0));
            reader.stdin.lock().unwrap().take();
            reader.closed.notify_all();
            // claude 留下的后台进程可能还占着 stderr，不能一直等
            let stderr = stderr_read
                .recv_timeout(Duration::from_secs(1))
                .unwrap_or_default();
            let stopping = reader.shared.lock().unwrap().stopping;
            let code = code.filter(|_| !stopping);
            reader.emit(ChatEvent::Exited { code, stderr });
            let mut shared = reader.shared.lock().unwrap();
            shared.ended = true;
            shared.subscribers.clear();
        });
        session.control("init", json!({ "subtype": "initialize" }))?;
        session.control("settings", json!({ "subtype": "get_settings" }))?;
        Ok(session)
    }

    fn receive(&self, value: &Value) {
        let (agents, shells, notice) = {
            let mut shared = self.shared.lock().unwrap();
            if let Some((request, entry)) = pending_request(value) {
                shared.pending.insert(request, entry);
            }
            match value["type"].as_str() {
                Some("control_cancel_request") => {
                    if let Some(request) = value["request_id"].as_str() {
                        shared.pending.remove(request);
                    }
                }
                // 这一轮结束了，没回答的授权请求 CLI 也不会再等
                Some("result") => {
                    shared.pending.clear();
                    shared.busy = false;
                }
                Some("system") if value["subtype"] == "init" => shared.busy = true,
                Some("system") if value["subtype"] == "background_tasks_changed" => {
                    shared.background = value["tasks"].as_array().map_or(0, Vec::len);
                }
                _ => {}
            }
            (
                shared.agents.observe(value),
                shared.shells.changed(value),
                shared.tasks.notice(value),
            )
        };
        for event in agents.into_iter().chain(shells).chain(notice) {
            self.emit(event);
        }
        if value["response"]["request_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("fay-context"))
        {
            self.shared.lock().unwrap().asking_context = false;
        }
        for mut event in events(value) {
            if let ChatEvent::TurnEnd {
                ok,
                interrupted,
                message,
            } = &mut event
                && std::mem::take(&mut self.shared.lock().unwrap().interrupting)
            {
                (*ok, *interrupted, *message) = (false, true, None);
            }
            self.emit(event);
        }
        if changes_context(value) {
            // 一条回复会分成好几行输出，上一次还没答完就不重复问；压缩完和一轮结束时一定再问一次
            let mut shared = self.shared.lock().unwrap();
            let skip = shared.asking_context && value["type"] == "assistant";
            shared.asking_context = true;
            drop(shared);
            if !skip {
                let _ = self.control("context", json!({ "subtype": "get_context_usage" }));
            }
        }
        // 换了模型或思考强度之后重新问一次，以 CLI 实际采用的为准
        if value["type"] == "control_response"
            && value["response"]["subtype"] == "success"
            && value["response"]["request_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("fay-model") || id.starts_with("fay-effort"))
        {
            let _ = self.control("settings", json!({ "subtype": "get_settings" }));
        }
    }

    /// 记日志和推给订阅方在同一把锁里做，重放和之后的推送才不会重复或漏掉
    fn emit(&self, event: ChatEvent) {
        let waiting = {
            let mut shared = self.shared.lock().unwrap();
            let line = shared.log.push(&event);
            shared
                .subscribers
                .retain(|subscriber| subscriber.send(line.clone().into_bytes()).is_ok());
            shared.pending.len()
        };
        (self.listener)(&event, waiting);
    }

    /// 到现在为止的日志，一行一条 JSON；之后的每条从 Receiver 出来，进程退出后结束
    pub fn subscribe(&self) -> (Vec<u8>, mpsc::Receiver<Vec<u8>>) {
        let (sender, receiver) = mpsc::channel();
        let mut shared = self.shared.lock().unwrap();
        if !shared.ended {
            shared.subscribers.push(sender);
        }
        (shared.log.replay(), receiver)
    }

    pub fn run(&self, command: ChatCommand) -> Result<()> {
        match command {
            ChatCommand::Send { text, images } => self.send(&text, images),
            ChatCommand::Answer {
                request,
                decision,
                input,
                message,
            } => self.answer(&request, decision, input, message.as_deref()),
            ChatCommand::Interrupt => {
                let mut shared = self.shared.lock().unwrap();
                shared.interrupting = shared.busy;
                drop(shared);
                self.control("interrupt", json!({ "subtype": "interrupt" }))
            }
            ChatCommand::StopShell { id } => {
                self.control("stop", json!({ "subtype": "stop_task", "task_id": id }))
            }
            ChatCommand::Model { model } => {
                self.control("model", json!({ "subtype": "set_model", "model": model }))
            }
            ChatCommand::Effort { effort } => self.control(
                "effort",
                json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": effort } }),
            ),
            ChatCommand::Mode { mode } => self.control(
                "mode",
                json!({ "subtype": "set_permission_mode", "mode": mode }),
            ),
        }
    }

    pub fn send(&self, text: &str, images: Vec<Image>) -> Result<()> {
        anyhow::ensure!(!self.closed(), "这个会话已经关闭了");
        let message = user_message(text, &images);
        self.shared.lock().unwrap().busy = true;
        // 先记日志再写，这条消息一定排在 Claude 的回复前面
        let text = text.to_owned();
        self.emit(if text.starts_with(overseer::WAKE) {
            ChatEvent::Wake { text }
        } else {
            ChatEvent::User { text, images }
        });
        self.write(&message)
    }

    fn answer(
        &self,
        request: &str,
        decision: Decision,
        input: Option<Value>,
        message: Option<&str>,
    ) -> Result<()> {
        let mut pending = self
            .shared
            .lock()
            .unwrap()
            .pending
            .remove(request)
            .context("这个授权请求已经结束了")?;
        if let Some(input) = input {
            pending.input = input;
        }
        self.write(&answer_message(request, decision, &pending, message))?;
        self.emit(ChatEvent::Answered {
            request: request.to_owned(),
            decision,
            message: message.map(str::to_owned),
        });
        Ok(())
    }

    fn control(&self, name: &str, request: Value) -> Result<()> {
        let id = {
            let mut next = self.next.lock().unwrap();
            *next += 1;
            format!("fay-{name}-{next}")
        };
        self.write(&json!({ "type": "control_request", "request_id": id, "request": request }))
    }

    fn write(&self, message: &Value) -> Result<()> {
        let mut stdin = self.stdin.lock().unwrap();
        let stdin = stdin.as_mut().context("这个会话已经关闭了")?;
        writeln!(stdin, "{message}")?;
        stdin.flush()?;
        Ok(())
    }

    pub fn closed(&self) -> bool {
        self.shared.lock().unwrap().exit.is_some()
    }

    pub fn exit_success(&self) -> Option<bool> {
        self.shared.lock().unwrap().exit
    }

    pub fn wait_closed(&self) {
        let shared = self.shared.lock().unwrap();
        drop(
            self.closed
                .wait_while(shared, |shared| shared.exit.is_none())
                .unwrap(),
        );
    }

    /// 和终端底部状态栏同样的写法，`workflow::idle` 靠它判断有没有后台命令
    pub fn status_line(&self) -> Vec<String> {
        match self.shared.lock().unwrap().background {
            0 => vec![],
            count => vec![format!("{count} shells")],
        }
    }

    pub fn palette(&self) -> TerminalPalette {
        *self.palette.lock().unwrap()
    }

    pub fn set_palette(&self, palette: TerminalPalette) {
        *self.palette.lock().unwrap() = palette;
    }

    /// 和终端的 shutdown 一样，返回时进程已经结束，同一个会话可以马上再启动
    pub fn shutdown(&self) {
        self.shared.lock().unwrap().stopping = true;
        self.signal(libc::SIGTERM);
        let shared = self.shared.lock().unwrap();
        let (shared, timeout) = self
            .closed
            .wait_timeout_while(shared, EXIT_GRACE, |shared| shared.exit.is_none())
            .unwrap();
        drop(shared);
        if timeout.timed_out() {
            self.signal(libc::SIGKILL);
            self.wait_closed();
        }
    }

    fn signal(&self, signal: libc::c_int) {
        let shared = self.shared.lock().unwrap();
        if shared.exit.is_none() {
            // SAFETY: killpg only sends a signal; the leader has not been reaped yet, so this id still names the group this session created.
            unsafe {
                libc::killpg(self.pid as libc::pid_t, signal);
            }
        }
    }
}

fn user_message(text: &str, images: &[Image]) -> Value {
    if images.is_empty() {
        return json!({ "type": "user", "message": { "role": "user", "content": text } });
    }
    let mut content: Vec<Value> = images
        .iter()
        .map(|image| {
            json!({ "type": "image", "source": { "type": "base64", "media_type": image.media_type, "data": image.data } })
        })
        .collect();
    if !text.is_empty() {
        content.push(json!({ "type": "text", "text": text }));
    }
    json!({ "type": "user", "message": { "role": "user", "content": content } })
}

fn answer_message(
    request: &str,
    decision: Decision,
    pending: &Pending,
    message: Option<&str>,
) -> Value {
    let response = match decision {
        Decision::Allow => json!({ "behavior": "allow", "updatedInput": pending.input }),
        Decision::AllowForSession => json!({
            "behavior": "allow",
            "updatedInput": pending.input,
            "updatedPermissions": session_only(&pending.suggestions),
        }),
        Decision::Deny => {
            json!({ "behavior": "deny", "message": message.unwrap_or("用户拒绝了这次操作") })
        }
    };
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request, "response": response },
    })
}

/// CLI 对命令和目录的建议默认写进文件夹里的 `.claude/settings.local.json`，永久生效；按钮说的是「这次对话里」，所以一律改成只在这次会话里生效
fn session_only(suggestions: &Value) -> Value {
    blocks(suggestions)
        .map(|suggestion| {
            let mut suggestion = suggestion.clone();
            if let Some(fields) = suggestion.as_object_mut() {
                fields.insert("destination".into(), json!("session"));
            }
            suggestion
        })
        .collect()
}

fn pending_request(value: &Value) -> Option<(String, Pending)> {
    let request = &value["request"];
    if value["type"] != "control_request" || request["subtype"] != "can_use_tool" {
        return None;
    }
    let pending = Pending {
        input: request["input"].clone(),
        suggestions: request["permission_suggestions"].clone(),
    };
    Some((value["request_id"].as_str()?.to_owned(), pending))
}

/// 主对话派出的后台任务，编号对应描述和是不是子 Agent；前台命令和子 Agent 里的命令也会发完成通知，靠它区分
#[derive(Default)]
struct BackgroundTasks(HashMap<String, (String, bool)>);

impl BackgroundTasks {
    fn notice(&mut self, value: &Value) -> Option<ChatEvent> {
        match value["subtype"].as_str()? {
            "background_tasks_changed" => {
                for task in value["tasks"].as_array()? {
                    if task["parent_task_id"].is_null() {
                        let agent = task["task_type"] == "local_agent";
                        self.0
                            .insert(text(&task["task_id"]), (text(&task["description"]), agent));
                    }
                }
                None
            }
            "task_notification" => {
                let (description, agent) = self.0.remove(value["task_id"].as_str()?)?;
                let ending = match value["status"].as_str() {
                    Some("completed") => "finished",
                    Some("failed") => "failed",
                    _ => "was stopped",
                };
                // 子 Agent 的 summary 是整篇报告或 CLI 内部说明，被停止的命令只给一句描述，都换成和历史记录里一样的说法
                let text = if agent {
                    format!("Agent \"{description}\" {ending}")
                } else if value["summary"] == description.as_str() {
                    format!("Background command \"{description}\" {ending}")
                } else {
                    text(&value["summary"])
                };
                (!text.is_empty()).then_some(ChatEvent::Task { text })
            }
            _ => None,
        }
    }
}

/// 正在跑的子 Agent；命令也发同样的任务事件，靠它区分
#[derive(Default)]
struct Agents {
    /// 任务编号对应启动时间
    running: HashMap<String, u64>,
    /// 派它的工具调用编号对应它最近说的一句话，结束时当作结论
    said: HashMap<String, String>,
}

impl Agents {
    fn observe(&mut self, value: &Value) -> Vec<ChatEvent> {
        match value["parent_tool_use_id"].as_str() {
            Some(agent) => self.steps(agent, value),
            None => self.progress(value).into_iter().collect(),
        }
    }

    /// 子 Agent 自己的消息：每次工具调用算一步
    fn steps(&mut self, agent: &str, value: &Value) -> Vec<ChatEvent> {
        let mut events = vec![];
        for block in blocks(&value["message"]["content"]) {
            match (value["type"].as_str(), block["type"].as_str()) {
                (Some("assistant"), Some("text")) => self.say(agent, &block["text"]),
                // 后台子 Agent 用这个工具交最终报告
                (Some("assistant"), Some("tool_use")) if block["name"] == "SubagentHandback" => {
                    self.say(agent, &block["input"]["message"])
                }
                (Some("assistant"), Some("tool_use")) => events.push(ChatEvent::AgentStep {
                    agent: agent.to_owned(),
                    id: text(&block["id"]),
                    name: text(&block["name"]),
                    input: brief(&block["input"]),
                }),
                (Some("user"), Some("tool_result")) => events.push(ChatEvent::AgentStepEnd {
                    agent: agent.to_owned(),
                    id: text(&block["tool_use_id"]),
                    error: block["is_error"] == true,
                }),
                _ => {}
            }
        }
        events
    }

    fn say(&mut self, agent: &str, message: &Value) {
        let line = message
            .as_str()
            .unwrap_or_default()
            .lines()
            .map(|line| {
                line.trim_start_matches(['#', '-', '>', ' '])
                    .replace(['*', '`'], "")
            })
            .map(|line| line.trim().to_owned())
            // 以冒号结尾的只是引出下文，不是结论
            .find(|line| !line.is_empty() && !line.ends_with([':', '：']));
        if let Some(line) = line {
            self.said.insert(agent.to_owned(), clip(&line, BRIEF_KEEP));
        }
    }

    fn progress(&mut self, value: &Value) -> Option<ChatEvent> {
        let task = value["task_id"].as_str()?;
        let id = text(&value["tool_use_id"]);
        let (state, started_ms) = match value["subtype"].as_str()? {
            "task_started" if value["task_type"] == "local_agent" => {
                let now = now_ms();
                self.running.insert(task.to_owned(), now);
                (AgentState::Running, now)
            }
            "task_progress" => (AgentState::Running, *self.running.get(task)?),
            "task_notification" => {
                let started = self.running.remove(task)?;
                let state = match value["status"].as_str() {
                    Some("completed") => AgentState::Completed,
                    Some("failed") => AgentState::Failed,
                    _ => AgentState::Stopped,
                };
                (state, started)
            }
            _ => return None,
        };
        let result = match state {
            AgentState::Running => String::new(),
            _ => self.said.remove(&id).unwrap_or_default(),
        };
        let usage = &value["usage"];
        Some(ChatEvent::Agent {
            id,
            task: task.to_owned(),
            state,
            started_ms,
            // 被停止时 CLI 不带用量
            ms: usage["duration_ms"]
                .as_u64()
                .unwrap_or_else(|| now_ms().saturating_sub(started_ms)),
            tools: usage["tool_uses"].as_u64().unwrap_or_default(),
            tokens: usage["total_tokens"].as_u64().unwrap_or_default(),
            result,
        })
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

/// 步骤说明只用得上几个短参数，整份写入内容这类长文字不必推给窗口
fn brief(input: &Value) -> Value {
    let fields = input.as_object().into_iter().flatten();
    fields
        .filter_map(|(key, value)| Some((key.clone(), clip(value.as_str()?, BRIEF_KEEP).into())))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// 正在后台运行的 shell，包括子 Agent 启动的；子 Agent 本身有卡片，不算在内
#[derive(Default)]
struct Shells(Vec<Shell>);

impl Shells {
    fn changed(&mut self, value: &Value) -> Option<ChatEvent> {
        let before = self.0.clone();
        let started = value["subtype"] == "task_started";
        if value["subtype"] == "background_tasks_changed" {
            self.0 = blocks(&value["tasks"])
                .filter(|task| task["task_type"] != "local_agent")
                .map(|task| {
                    let id = text(&task["task_id"]);
                    let known = before.iter().find(|shell| shell.id == id);
                    known.cloned().unwrap_or_else(|| Shell {
                        id,
                        description: text(&task["description"]),
                        started_ms: task["start_time"].as_u64().unwrap_or_default(),
                        ..Shell::default()
                    })
                })
                .collect();
        } else if let Some(id) = value["task_id"].as_str().filter(|_| started)
            && let Some(shell) = self.0.iter_mut().find(|shell| shell.id == id)
        {
            shell.tool_use = text(&value["tool_use_id"]);
        } else if let Some(id) = value["tool_use_result"]["backgroundTaskId"].as_str()
            && let Some(shell) = self.0.iter_mut().find(|shell| shell.id == id)
        {
            let path = value["tool_use_result"]["backgroundOutputPath"].as_str();
            shell.output = path.map(PathBuf::from);
        }
        (self.0 != before).then(|| ChatEvent::Shells {
            running: self.0.clone(),
        })
    }
}

/// 后台 shell 目前输出的末尾一段；还没有输出时是空的
pub fn shell_output(path: &Path) -> Result<String> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error.into()),
    };
    let skipped = file.metadata()?.len().saturating_sub(OUTPUT_KEEP);
    file.seek(SeekFrom::Start(skipped))?;
    let mut bytes = vec![];
    file.take(OUTPUT_KEEP).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // 从中间截开的那一行不完整，去掉
    Ok(match text.split_once('\n') {
        Some((_, rest)) if skipped > 0 => rest.to_owned(),
        _ => text,
    })
}

/// 一行 stream-json 输出对应的界面事件；子 Agent 内部的消息不在这里，展开它时从它自己的记录里读
fn events(value: &Value) -> Vec<ChatEvent> {
    if !value["parent_tool_use_id"].is_null() {
        return vec![];
    }
    match value["type"].as_str() {
        Some("system") if value["subtype"] == "init" => vec![ChatEvent::Started {
            session: text(&value["session_id"]),
            model: text(&value["model"]),
            mode: text(&value["permissionMode"]),
        }],
        Some("system") if value["subtype"] == "compact_boundary" => vec![ChatEvent::Compacted],
        Some("system") if value["subtype"] == "status" => {
            if value["status"] == "compacting" {
                vec![ChatEvent::Compacting]
            } else if let Some(mode) = value["permissionMode"].as_str() {
                vec![ChatEvent::Mode { mode: mode.into() }]
            } else {
                vec![]
            }
        }
        Some("conversation_reset") => vec![ChatEvent::Reset],
        Some("control_response") => reply(&value["response"]).into_iter().collect(),
        Some("stream_event") => {
            let delta = &value["event"]["delta"];
            if value["event"]["type"] == "content_block_delta" && delta["type"] == "text_delta" {
                vec![ChatEvent::TextDelta {
                    text: text(&delta["text"]),
                }]
            } else {
                vec![]
            }
        }
        Some("assistant") => blocks(&value["message"]["content"])
            .filter_map(|block| match block["type"].as_str() {
                Some("text") => Some(ChatEvent::Text {
                    text: text(&block["text"]),
                }),
                // 多数模型只给空的思考块，不展示
                Some("thinking") if block["thinking"].as_str().is_some_and(|t| !t.is_empty()) => {
                    Some(ChatEvent::Thinking {
                        text: text(&block["thinking"]),
                    })
                }
                Some("tool_use") => Some(ChatEvent::ToolUse {
                    id: text(&block["id"]),
                    name: text(&block["name"]),
                    input: block["input"].clone(),
                }),
                _ => None,
            })
            .collect(),
        Some("user") => blocks(&value["message"]["content"])
            .filter(|block| block["type"] == "tool_result")
            .map(|block| ChatEvent::ToolResult {
                id: text(&block["tool_use_id"]),
                error: block["is_error"] == true,
                text: result_text(&block["content"]),
                patch: value["tool_use_result"]["structuredPatch"].clone(),
            })
            .collect(),
        Some("control_request") if value["request"]["subtype"] == "can_use_tool" => {
            let request = &value["request"];
            vec![ChatEvent::Permission {
                request: text(&value["request_id"]),
                tool_use: text(&request["tool_use_id"]),
                tool: text(&request["tool_name"]),
                description: text(&request["description"]),
                input: request["input"].clone(),
                can_remember: request["permission_suggestions"]
                    .as_array()
                    .is_some_and(|suggestions| !suggestions.is_empty()),
            }]
        }
        Some("control_cancel_request") => vec![ChatEvent::PermissionCancelled {
            request: text(&value["request_id"]),
        }],
        Some("result") => {
            let ok = value["is_error"] != true;
            let interrupted = value["terminal_reason"]
                .as_str()
                .is_some_and(|reason| reason.starts_with("aborted"));
            let message = (!ok && !interrupted).then(|| failure(value));
            vec![ChatEvent::TurnEnd {
                ok,
                interrupted,
                message,
            }]
        }
        _ => vec![],
    }
}

/// CLI 对 Fay 发出的控制请求的回复；请求编号里带着是哪一种
fn reply(response: &Value) -> Option<ChatEvent> {
    let id = response["request_id"].as_str()?.strip_prefix("fay-")?;
    let (kind, _) = id.rsplit_once('-')?;
    let body = &response["response"];
    if response["subtype"] == "error" {
        return (!matches!(kind, "interrupt" | "context")).then(|| ChatEvent::Refused {
            message: text(&response["error"]),
        });
    }
    match kind {
        "init" => Some(ChatEvent::Ready {
            commands: body["commands"].clone(),
            models: body["models"].clone(),
            mode: text(&body["current_permission_mode"]),
        }),
        "settings" => Some(ChatEvent::Model {
            model: text(&body["applied"]["model"]),
            effort: body["applied"]["effort"].as_str().map(str::to_owned),
        }),
        "mode" => Some(ChatEvent::Mode {
            mode: text(&body["mode"]),
        }),
        "context" => {
            let threshold = body["autoCompactThreshold"]
                .as_u64()
                .filter(|_| body["isAutoCompactEnabled"] == true);
            Some(ChatEvent::Usage {
                used: body["totalTokens"].as_u64()?,
                window: threshold.or_else(|| body["rawMaxTokens"].as_u64())?,
                auto_compact: threshold.is_some(),
            })
        }
        _ => None,
    }
}

/// 这条输出之后，对话占用的上下文会不会变
fn changes_context(value: &Value) -> bool {
    match value["type"].as_str() {
        Some("assistant") => value["parent_tool_use_id"].is_null(),
        Some("system") => value["subtype"] == "compact_boundary",
        Some("result") => true,
        _ => false,
    }
}

fn failure(result: &Value) -> String {
    if let Some(text) = result["result"].as_str().filter(|text| !text.is_empty()) {
        return text.to_owned();
    }
    let errors: Vec<&str> = blocks(&result["errors"])
        .filter_map(Value::as_str)
        .collect();
    if errors.is_empty() {
        text(&result["subtype"])
    } else {
        errors.join("\n")
    }
}

fn blocks(content: &Value) -> impl Iterator<Item = &Value> {
    content.as_array().into_iter().flatten()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// 工具结果可能是一段字符串，也可能是文字和图片的数组；只留文字，截到 `RESULT_KEEP` 个字
pub(crate) fn result_text(content: &Value) -> String {
    let full = match content.as_str() {
        Some(text) => text.to_owned(),
        None => blocks(content)
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    };
    clip(&full, RESULT_KEEP)
}

fn clip(text: &str, keep: usize) -> String {
    match text.char_indices().nth(keep) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}
