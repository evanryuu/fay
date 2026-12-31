//! Launch installed interactive CLIs in a PTY. Hooks only report lifecycle events.
mod screen;

pub use screen::Screen;

use crate::{
    chat::{ChatEvent, ChatSession},
    session::task::{AgentKind, Status, Task},
    terminal::{Terminal, TerminalPalette},
    workflow::projects,
};
use anyhow::{Context, Result, bail};
use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    Running,
    Waiting,
    Completed,
    Session(String),
    /// 原生会话记录里读出的最新标题和首条消息，只有 Claude 会发
    History(Box<Task>),
    Failed(String),
    Exited(bool),
    /// 用户按 Esc 或 Ctrl-C 打断了 Claude 这一轮；Claude 被打断时不发 Stop 钩子，由后台服务看屏幕确认后补发
    Interrupted,
    /// fay MCP 改了这个会话关联的工作项
    LinksChanged,
    /// Claude 想做、需要授权的事，例如「运行命令：npm test」；它本身不代表在等，自动批准的 hook 可能直接放行
    Request(String),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Envelope {
    pub task_id: String,
    pub run: u64,
    pub event: Event,
}

/// 一个事件对会话状态造成的、调用方需要跟进的结果
#[derive(Default)]
pub struct Applied {
    pub completed: bool,
    pub waiting_started: bool,
    pub error: Option<String>,
}

/// 窗口开着时由窗口调用，窗口关着时由后台服务调用，两边推进状态的规则只有这一份
pub fn apply(task: &mut Task, event: Event) -> Applied {
    let before = task.status();
    let running = matches!(event, Event::Running);
    let mut applied = Applied::default();
    match event {
        Event::Running => task.transition(Status::Running),
        Event::Waiting => {
            if task.status() != Status::Completed {
                task.transition(Status::Waiting);
            }
        }
        Event::LinksChanged => {}
        // 已经在等时又来一个请求，说明同时弹了两个框；保留先出现、屏幕上正显示的那个
        Event::Request(text) if task.status() != Status::Waiting => task.set_request(text),
        Event::Request(_) => {}
        Event::Session(id) => task.set_session(id),
        Event::History(source) => task.sync_history_activity(&source),
        Event::Completed => applied.completed = task.complete(),
        Event::Failed(error) => {
            task.transition(Status::Failed);
            applied.error = Some(error);
        }
        Event::Interrupted => {
            if task.status() == Status::Running {
                task.transition(Status::Interrupted);
            }
        }
        Event::Exited(success) => {
            if !matches!(task.status(), Status::Completed | Status::Interrupted) {
                task.transition(if success {
                    Status::Interrupted
                } else {
                    Status::Failed
                });
            }
        }
    }
    if running || task.status() != before {
        task.record_activity_now();
    }
    applied.waiting_started =
        !applied.completed && task.status() == Status::Waiting && before != Status::Waiting;
    applied
}

/// Claude 干活时底部状态栏带着「esc to interrupt」，停在输入框时没有；2.1.280 的转圈那一行已经不带这句了
pub fn claude_working(screen: &[String]) -> bool {
    screen.iter().any(|line| line.contains("esc to interrupt"))
}

pub fn discover(kind: AgentKind) -> Option<PathBuf> {
    let name = kind.executable();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&crate::shell_env::path()).collect();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.extend([
            home.join(".local/bin"),
            home.join(".bun/bin"),
            home.join(".npm-global/bin"),
        ]);
    }
    dirs.extend([
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS".into(),
        "/Applications/Codex.app/Contents/Resources".into(),
    ]);
    dirs.into_iter()
        .map(|d| d.join(name))
        .find(|p| executable(p))
}

pub fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn quote(value: &Path) -> String {
    format!("'{}'", value.to_string_lossy().replace('\'', "'\"'\"'"))
}

pub fn launch(
    task: &Task,
    data_root: &Path,
    events: async_channel::Sender<Envelope>,
    palette: TerminalPalette,
) -> Result<Arc<Terminal>> {
    let (command, event_file) = prepare(task, data_root, false)?;
    let terminal = Arc::new(Terminal::spawn(command, palette)?);
    let follow = Screen::Terminal(terminal.clone());
    follow_events(task, &event_file, events, &follow)?;
    Ok(terminal)
}

/// 用图形界面打开的 Claude 会话；状态从 stream-json 推出来，hook 只用来拿会话 ID 和标题
pub fn launch_chat(
    task: &Task,
    data_root: &Path,
    events: async_channel::Sender<Envelope>,
    palette: TerminalPalette,
) -> Result<Arc<ChatSession>> {
    anyhow::ensure!(
        task.agent() == AgentKind::Claude,
        "图形界面只支持 Claude Code"
    );
    let transcript = task.session().and_then(|session| {
        crate::session::search::claude_files(data_root, task)
            .ok()?
            .into_iter()
            .find(|path| path.file_stem().is_some_and(|stem| stem == session))
    });
    let begin = ChatEvent::Begin {
        session: task.session().map(str::to_owned),
        bytes: transcript
            .as_ref()
            .and_then(|path| fs::metadata(path).ok())
            .map_or(0, |metadata| metadata.len()),
        transcript,
    };
    let (command, event_file) = prepare(task, data_root, true)?;
    let (id, run, sender) = (task.id().to_owned(), task.run(), events.clone());
    let cwd = task.worktree().to_path_buf();
    let session = ChatSession::start(command, begin, palette, move |event, waiting| {
        for event in chat_status(event, waiting, &cwd) {
            let _ = sender.send_blocking(Envelope {
                task_id: id.clone(),
                run,
                event,
            });
        }
    })?;
    follow_events(task, &event_file, events, &Screen::Chat(session.clone()))?;
    if task.session().is_none() && !task.prompt().trim().is_empty() {
        session.send(task.prompt(), vec![])?;
    }
    Ok(session)
}

/// 图形界面会话里发生的事对应的会话状态；waiting 是还没回答的授权请求数
fn chat_status(event: &ChatEvent, waiting: usize, cwd: &Path) -> Vec<Event> {
    match event {
        ChatEvent::User { .. } | ChatEvent::Wake { .. } => vec![Event::Running],
        ChatEvent::Started { session, .. } => vec![Event::Session(session.clone()), Event::Running],
        ChatEvent::Permission { tool, input, .. } => vec![
            Event::Request(describe_request(
                &json!({ "tool_name": tool, "tool_input": input, "cwd": cwd }),
            )),
            Event::Waiting,
        ],
        // 同时来了几个授权请求时，全部回答完才算又跑起来
        ChatEvent::Answered { .. } | ChatEvent::PermissionCancelled { .. } if waiting == 0 => {
            vec![Event::Running]
        }
        // 停在授权上时被打断，要先回到运行中，「已中断」才会生效
        ChatEvent::TurnEnd {
            interrupted: true, ..
        } => vec![Event::Running, Event::Interrupted],
        ChatEvent::TurnEnd { ok: true, .. } => vec![Event::Completed],
        ChatEvent::TurnEnd { message, .. } => vec![Event::Failed(
            message.clone().unwrap_or_else(|| "这一轮出错了".into()),
        )],
        _ => vec![],
    }
}

/// 用户在 Claude Code 里有没有设默认开启 Chrome；`-p` 模式不看这项设置，要 Fay 自己带 `--chrome`
fn chrome_by_default(config: &Path) -> bool {
    fs::read(config)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|config| config["claudeInChromeDefaultEnabled"] == true)
}

/// 组装启动 CLI 的命令，返回命令和 hook 写事件的文件
fn prepare(task: &Task, data_root: &Path, chat: bool) -> Result<(CommandBuilder, PathBuf)> {
    if !executable(task.executable()) {
        bail!(
            "找不到 {}：{}",
            task.agent().label(),
            task.executable().display()
        );
    }
    anyhow::ensure!(
        task.worktree().is_dir(),
        "原会话目录不存在，无法恢复：{}",
        task.worktree().display()
    );
    if task.agent() == AgentKind::Codex
        && task.uses_existing_directory()
        && task.run() > 1
        && task.session().is_none()
    {
        bail!("尚未取得原会话 ID，无法安全恢复");
    }
    let run_root = data_root.join("sessions").join(task.id());
    fs::create_dir_all(&run_root)?;
    let event_file = run_root.join(format!("events-{}.jsonl", task.run()));
    fs::write(&event_file, "")?;
    let helper = std::env::current_exe()?;
    let mut command = CommandBuilder::new(task.executable());
    command.cwd(task.worktree());
    command.env("FAY_EVENT_FILE", &event_file);
    // fay spawn / send / wait 这些命令靠这两个变量找到后台服务和父会话
    command.env("FAY_DATA", data_root);
    command.env("FAY_TASK_ID", task.id());
    command.env(crate::shell_env::INHERITED_PATH, crate::shell_env::path());
    // 用户 shell 里的 PATH 之外，再加上所选 CLI 的目录和 fay 自己的目录，Agent 才能执行 fay spawn 这些编排命令
    let mut paths = vec![
        helper
            .parent()
            .unwrap_or(Path::new("/usr/bin"))
            .to_path_buf(),
        task.executable()
            .parent()
            .unwrap_or(Path::new("/usr/bin"))
            .to_path_buf(),
    ];
    paths.extend(std::env::split_paths(&crate::shell_env::path()));
    paths.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
    ]);
    command.env("PATH", std::env::join_paths(paths)?);
    // 数据库一时读不到也照常启动，只是这次不带项目内容
    let project = crate::storage::store::Store::open(data_root)
        .ok()
        .and_then(|store| projects::launch_text(&store, task));
    match task.agent() {
        AgentKind::Claude => {
            let default_home =
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude");
            let mut config = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(
                || default_home.with_extension("json"),
                |home| Path::new(&home).join(".claude.json"),
            );
            // Setting even the default directory moves Claude's login file from ~/.claude.json.
            if let Some(home) = task.agent_home()
                && (home != default_home || std::env::var_os("CLAUDE_CONFIG_DIR").is_some())
            {
                command.env("CLAUDE_CONFIG_DIR", home);
                config = home.join(".claude.json");
            }
            let hook = |event: &str| json!([{ "hooks": [{"type":"command", "command": format!("{} --agent-event {} {}", quote(&helper), quote(&event_file), event), "timeout": 5}] }]);
            let settings = run_root.join("claude-hooks.json");
            let mut hooks = json!({"SessionStart":hook("session"), "UserPromptSubmit":hook("prompt"), "Stop":hook("completed"), "StopFailure":hook("failed"), "PermissionRequest":hook("request"), "PostToolUse":hook("running"), "PostToolUseFailure":hook("running")});
            let project_hook = json!({"type":"command", "command": format!("{} --prompt-hint {} {}", quote(&helper), quote(data_root), quote(Path::new(task.id()))), "timeout": 5});
            for event in ["SessionStart", "UserPromptSubmit"] {
                hooks[event][0]["hooks"]
                    .as_array_mut()
                    .expect("hook() builds a hooks array")
                    .push(project_hook.clone());
            }
            // 资料在会话运行期间也会增减，所以每次读的时候现查，不写成启动时固定的权限规则
            hooks["PreToolUse"] = json!([{ "matcher":"Read|Grep", "hooks":[project_hook] }]);
            hooks["Notification"] = json!([{ "matcher":"permission_prompt|elicitation_dialog|elicitation_url_dialog", "hooks":[{"type":"command", "command":format!("{} --agent-event {} waiting",quote(&helper),quote(&event_file)), "timeout":5}]}]);
            // 用户全局固定的 light 或 dark 主题可能和 Fay 当前的底色相反（dark 主题在白底上用纯白画提问标题），auto 让 Claude 向终端查询背景色，由 Fay 按当前外观回答
            fs::write(
                &settings,
                serde_json::to_vec_pretty(&json!({"hooks":hooks, "theme":"auto"}))?,
            )?;
            if chat {
                command.args(crate::chat::ARGS);
                if chrome_by_default(&config) {
                    command.arg("--chrome");
                }
            }
            command.arg("--settings");
            command.arg(settings);
            // 不加 --strict-mcp-config：用户自己配的 MCP 照常加载，这里只是多一个 fay
            let mcp = run_root.join("claude-mcp.json");
            fs::write(
                &mcp,
                serde_json::to_vec_pretty(&json!({"mcpServers":{"fay":{
                    "command": helper,
                    "args": ["--mcp", data_root, task.id()],
                    "env": {"FAY_EVENT_FILE": event_file},
                }}}))?,
            )?;
            command.arg("--mcp-config");
            command.arg(mcp);
            // 打开后一句话都没说过的会话没有记录文件，--resume 会报找不到会话
            let unsaved = task.session() == Some(task.id())
                && crate::session::search::claude_files(data_root, task)
                    .is_ok_and(|files| files.is_empty());
            if let Some(session) = task.session().filter(|_| !unsaved) {
                command.args(["--resume", session]);
            } else {
                command.args(["--session-id", task.id()]);
                // 图形界面的第一条消息启动后从标准输入发
                if !chat && !unsaved && !task.prompt().is_empty() {
                    command.args(["--", task.prompt()]);
                }
            }
        }
        AgentKind::Codex => {
            let codex_home = task
                .agent_home()
                .map(Path::to_path_buf)
                .or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from))
                .unwrap_or_else(|| {
                    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".codex")
                });
            command.env("CODEX_HOME", &codex_home);
            fs::write(
                event_file.with_extension("context.json"),
                serde_json::to_vec(
                    &json!({"codex_home":codex_home,"cwd":task.worktree().canonicalize()?,"session":task.session()}),
                )?,
            )?;
            let notify = json!([
                helper.to_string_lossy(),
                "--agent-event",
                event_file.to_string_lossy(),
                "codex"
            ]);
            command.args([
                "--no-alt-screen",
                "--no-daemon",
                "-c",
                &format!("notify={notify}"),
                "-c",
                "tui.notification_method=\"bel\"",
                "-c",
                "tui.notification_condition=\"always\"",
            ]);
            if let Some(text) = &project {
                command.args(["-c", &format!("developer_instructions={}", json!(text))]);
            }
            if task.session().is_some() || task.run() > 1 {
                command.arg("resume");
                if let Some(session) = task.session() {
                    command.arg(session);
                } else {
                    command.arg("--last");
                }
            } else if !task.prompt().is_empty() {
                command.arg("--");
                command.arg(task.prompt());
            }
        }
        AgentKind::Pi => {
            let extension = run_root.join("notify.ts");
            fs::write(
                &extension,
                r#"import { appendFileSync } from 'node:fs';
export default function (pi: any) {
  const emit = (event: string) => { try { appendFileSync(process.env.FAY_EVENT_FILE!, JSON.stringify({event}) + '\n'); } catch {} };
  pi.on('agent_start', () => emit('running'));
  pi.on('agent_settled', () => emit('completed'));
}
"#,
            )?;
            command.arg("--extension");
            command.arg(extension);
            command.arg("--session");
            command.arg(run_root.join("pi-session.jsonl"));
            if let Some(text) = &project {
                command.args(["--append-system-prompt", text]);
            }
            if task.run() == 1 && !task.prompt().is_empty() {
                command.arg("--");
                command.arg(task.prompt());
            }
        }
    }
    Ok((command, event_file))
}

/// 后台线程读 hook 写下的事件，直到进程退出
fn follow_events(
    task: &Task,
    event_file: &Path,
    events: async_channel::Sender<Envelope>,
    screen: &Screen,
) -> Result<()> {
    let weak = screen.downgrade();
    let chat = screen.chat().is_some();
    let id = task.id().to_owned();
    let run = task.run();
    let claude_home = task
        .agent_home()
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::integrations::external::claude_home);
    let cwd = task.worktree().to_path_buf();
    let mut reader = BufReader::new(std::fs::File::open(event_file)?);
    std::thread::spawn(move || {
        let send = |event| {
            let _ = events.send_blocking(Envelope {
                task_id: id.clone(),
                run,
                event,
            });
        };
        let mut pending = String::new();
        loop {
            let Some(screen) = weak.upgrade() else {
                break;
            };
            // 先看退没退出再读文件，退出前写下的事件不会漏
            let exit = screen.exit_success();
            loop {
                match reader.read_line(&mut pending) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if pending.ends_with('\n') => {
                        if let Ok(value) = serde_json::from_str::<Value>(&pending) {
                            if let Some(session) = value["session"].as_str() {
                                send(Event::Session(session.to_owned()));
                            }
                            let event = value["event"].as_str();
                            match event {
                                Some("links") => send(Event::LinksChanged),
                                _ if chat => {}
                                Some("running" | "prompt") => send(Event::Running),
                                Some("waiting") => send(Event::Waiting),
                                Some("completed") => send(Event::Completed),
                                Some("request") => {
                                    if let Some(text) = value["request"].as_str() {
                                        send(Event::Request(text.to_owned()));
                                    }
                                }
                                Some("failed") => {
                                    send(Event::Failed("CLI 报告本轮失败，请查看终端".into()))
                                }
                                _ => {}
                            }
                            // 工具调用的 running 很频繁，只在启动、发出消息和一轮结束时读一次会话记录；启动这次能补上之前 /rename 后没再发消息的名字
                            if matches!(event, Some("session" | "prompt" | "completed"))
                                && let (Some(session), Some(transcript)) =
                                    (value["session"].as_str(), value["transcript"].as_str())
                            {
                                send(Event::History(Box::new(
                                    crate::session::history::claude_event_task(
                                        &claude_home,
                                        session,
                                        Path::new(transcript),
                                        &cwd,
                                    ),
                                )));
                            }
                        }
                        pending.clear();
                    }
                    _ => break,
                }
            }
            if screen
                .terminal()
                .is_some_and(|terminal| terminal.take_bell())
            {
                send(Event::Waiting);
            }
            if let Some(success) = exit {
                send(Event::Exited(success));
                break;
            }
            drop(screen);
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    Ok(())
}

/// A CLI hook invokes this executable briefly; it never starts the desktop UI.
pub fn record_notification(path: &Path, kind: &str, payload: &str) -> Result<()> {
    let value: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    // Subagent hooks must not mark the owning top-level task complete.
    if value.get("agent_id").is_some_and(|v| !v.is_null()) {
        return Ok(());
    }
    let event = if kind == "codex" {
        if value["type"] != "agent-turn-complete" || !codex_cli_notification(path, &value)? {
            return Ok(());
        }
        "completed"
    } else {
        kind
    };
    let session = value.get("session_id").or_else(|| value.get("thread-id"));
    let transcript = value.get("transcript_path");
    let request = (event == "request").then(|| describe_request(&value));
    let line = serde_json::to_string(
        &json!({"event":event,"session":session,"transcript":transcript,"request":request}),
    )? + "\n";
    OpenOptions::new()
        .append(true)
        .open(path)
        .context("无法写入任务通知")?
        .write_all(line.as_bytes())?;
    Ok(())
}

/// 一行字说清 Claude 想做什么：命令、文件路径或网址，太长的截断
pub fn describe_request(value: &Value) -> String {
    let tool = value["tool_name"].as_str().unwrap_or("工具");
    let input = &value["tool_input"];
    let cwd = value["cwd"].as_str().unwrap_or_default();
    let field = |key: &str| input[key].as_str().filter(|text| !text.trim().is_empty());
    let path = |key: &str| {
        field(key).map(|path| {
            Path::new(path)
                .strip_prefix(cwd)
                .ok()
                .filter(|_| !cwd.is_empty())
                .map(|relative| relative.display().to_string())
                .unwrap_or_else(|| path.to_owned())
        })
    };
    let text = match tool {
        "Bash" => field("command").map(|command| format!("运行命令：{command}")),
        "Edit" | "MultiEdit" => path("file_path").map(|path| format!("修改文件：{path}")),
        "Write" => path("file_path").map(|path| format!("写入文件：{path}")),
        "NotebookEdit" => path("notebook_path").map(|path| format!("修改笔记本：{path}")),
        "Read" => path("file_path").map(|path| format!("读取文件：{path}")),
        "WebFetch" => field("url").map(|url| format!("打开网页：{url}")),
        "WebSearch" => field("query").map(|query| format!("搜索：{query}")),
        "AskUserQuestion" => Some(
            input["questions"][0]["question"]
                .as_str()
                .map(|question| format!("向你提问：{question}"))
                .unwrap_or_else(|| "向你提问".into()),
        ),
        "ExitPlanMode" => Some("请你确认计划".into()),
        _ => None,
    }
    .unwrap_or_else(|| format!("使用 {tool}"));
    let line = text.lines().next().unwrap_or_default();
    let mut short: String = line.chars().take(160).collect();
    if short.chars().count() < text.chars().count() {
        short.push('…');
    }
    short
}

// Legacy Codex notify also fires for ephemeral title generation (upstream #43384).
// Check persisted CLI metadata rather than guessing from response text or event order.
fn codex_cli_notification(events: &Path, notification: &Value) -> Result<bool> {
    use rusqlite::{OpenFlags, OptionalExtension};
    let context: Value = serde_json::from_slice(&fs::read(events.with_extension("context.json"))?)?;
    let home = Path::new(
        context["codex_home"]
            .as_str()
            .context("缺少 Codex 数据目录")?,
    );
    let cwd = Path::new(context["cwd"].as_str().context("缺少 worktree 路径")?).canonicalize()?;
    let Some(session) = notification["thread-id"].as_str() else {
        return Ok(false);
    };
    if context["session"]
        .as_str()
        .is_some_and(|expected| expected != session)
    {
        return Ok(false);
    }
    let database = fs::read_dir(home)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let name = name.to_str()?;
            let version: u32 = name
                .strip_prefix("state_")?
                .strip_suffix(".sqlite")?
                .parse()
                .ok()?;
            Some((version, entry.path()))
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, path)| path)
        .context("当前 Codex 没有可验证的会话数据库，无法识别完成通知")?;
    let connection =
        rusqlite::Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    connection.busy_timeout(Duration::from_millis(200))?;
    let metadata: Option<(String, String)> = connection
        .query_row(
            "SELECT source,cwd FROM threads WHERE id=?1",
            [session],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(metadata.is_some_and(|(source, directory)| {
        crate::session::history::primary_codex_source(&source)
            && Path::new(&directory)
                .canonicalize()
                .is_ok_and(|path| path == cwd)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_request_reads_as_one_short_line() {
        let ask = |tool: &str, input: Value| {
            describe_request(&json!({"tool_name": tool, "tool_input": input, "cwd": "/repo"}))
        };
        assert_eq!(
            ask("Bash", json!({"command": "git push origin main"})),
            "运行命令：git push origin main"
        );
        assert_eq!(
            ask("Edit", json!({"file_path": "/repo/src/a.ts"})),
            "修改文件：src/a.ts"
        );
        assert_eq!(
            ask("Write", json!({"file_path": "/elsewhere/b.md"})),
            "写入文件：/elsewhere/b.md"
        );
        assert_eq!(ask("mcp__slack__send", json!({})), "使用 mcp__slack__send");
        assert_eq!(
            ask(
                "AskUserQuestion",
                json!({"questions": [{"question": "用哪个方案？"}]})
            ),
            "向你提问：用哪个方案？"
        );
        assert_eq!(ask("ExitPlanMode", json!({"plan": "..."})), "请你确认计划");
        assert_eq!(
            ask("Bash", json!({"command": "echo one\necho two"})),
            "运行命令：echo one…"
        );
        assert_eq!(
            ask("Bash", json!({"command": "x".repeat(300)}))
                .chars()
                .count(),
            161
        );
    }

    #[test]
    fn the_permission_request_hook_records_the_request_without_marking_a_wait() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("events.jsonl");
        std::fs::write(&file, "").unwrap();
        let payload = json!({"hook_event_name": "PermissionRequest", "session_id": "s", "tool_name": "Bash", "tool_input": {"command": "npm test"}});
        record_notification(&file, "request", &payload.to_string()).unwrap();
        let line: Value =
            serde_json::from_str(std::fs::read_to_string(&file).unwrap().trim()).unwrap();
        assert_eq!(line["event"], "request");
        assert_eq!(line["request"], "运行命令：npm test");
    }

    #[test]
    fn claude_counts_as_working_only_while_its_status_bar_offers_esc_to_interrupt() {
        let screen = |bar: &str| {
            vec![
                "✻ Stewing… (1m 6s · ↓ 5.5k tokens)".to_owned(),
                "❯".to_owned(),
                bar.to_owned(),
            ]
        };
        assert!(claude_working(&screen(
            "  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt · ← for agents"
        )));
        assert!(!claude_working(&screen(
            "  ⏵⏵ auto mode on (shift+tab to cycle) · ← for agents"
        )));
    }

    #[test]
    fn an_interrupt_only_ends_a_running_turn() {
        let mut task = Task::new(
            "发布".into(),
            "任务".into(),
            "/worktree".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.start();
        task.transition(Status::Running);
        apply(&mut task, Event::Interrupted);
        assert_eq!(task.status(), Status::Interrupted);
        task.transition(Status::Running);
        apply(&mut task, Event::Completed);
        apply(&mut task, Event::Interrupted);
        assert_eq!(task.status(), Status::Completed);
    }
    #[test]
    fn codex_auxiliary_notifications_cannot_complete_or_replace_the_cli_session() {
        let dir = tempfile::tempdir().unwrap();
        let events = dir.path().join("events.jsonl");
        fs::write(&events, "").unwrap();
        let db = rusqlite::Connection::open(dir.path().join("state_5.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY,source TEXT,cwd TEXT);")
            .unwrap();
        db.execute(
            "INSERT INTO threads VALUES ('cli-session','cli',?1)",
            [dir.path().to_str().unwrap()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO threads VALUES ('child-session','subagent',?1)",
            [dir.path().to_str().unwrap()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO threads VALUES ('other-worktree','cli','/different/worktree')",
            [],
        )
        .unwrap();
        fs::write(
            events.with_extension("context.json"),
            serde_json::to_vec(&json!({"codex_home":dir.path(),"cwd":dir.path()})).unwrap(),
        )
        .unwrap();
        // The internal title request can arrive before or after the visible CLI response.
        for id in ["ephemeral-title", "child-session", "other-worktree"] {
            record_notification(
                &events,
                "codex",
                &json!({"type":"agent-turn-complete","thread-id":id}).to_string(),
            )
            .unwrap();
        }
        assert!(
            fs::read_to_string(&events).unwrap().is_empty(),
            "unrelated completion entered the task inbox"
        );
        record_notification(
            &events,
            "codex",
            r#"{"type":"agent-turn-complete","thread-id":"cli-session"}"#,
        )
        .unwrap();
        record_notification(
            &events,
            "codex",
            r#"{"type":"agent-turn-complete","thread-id":"ephemeral-title"}"#,
        )
        .unwrap();
        let text = fs::read_to_string(&events).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert_eq!(
            serde_json::from_str::<Value>(text.trim()).unwrap()["session"],
            "cli-session"
        );
    }

    #[test]
    fn claude_hooks_pass_the_transcript_so_a_new_conversation_can_take_its_title() {
        let dir = tempfile::tempdir().unwrap();
        let events = dir.path().join("events.jsonl");
        fs::write(&events, "").unwrap();
        record_notification(
            &events,
            "prompt",
            r#"{"session_id":"abc","transcript_path":"/tmp/abc.jsonl","prompt":"hi"}"#,
        )
        .unwrap();
        let line: Value =
            serde_json::from_str(fs::read_to_string(&events).unwrap().trim()).unwrap();
        assert_eq!(line["event"], "prompt");
        assert_eq!(line["session"], "abc");
        assert_eq!(line["transcript"], "/tmp/abc.jsonl");
    }

    #[test]
    fn a_chat_gets_the_browser_only_when_claude_code_enables_it_by_default() {
        for (config, chat, expected) in [
            (Some(r#"{"claudeInChromeDefaultEnabled":true}"#), true, true),
            (
                Some(r#"{"claudeInChromeDefaultEnabled":false}"#),
                true,
                false,
            ),
            (None, true, false),
            // 终端里的 claude 自己会看这项设置
            (
                Some(r#"{"claudeInChromeDefaultEnabled":true}"#),
                false,
                false,
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            if let Some(config) = config {
                fs::write(root.path().join(".claude.json"), config).unwrap();
            }
            let mut task = Task::new(
                "chat".into(),
                "".into(),
                root.path().into(),
                AgentKind::Claude,
                "/bin/sh".into(),
            );
            task.set_worktree(root.path().into());
            task.agent_home = Some(root.path().into());
            let (command, _) = prepare(&task, &root.path().join("data"), chat).unwrap();
            assert_eq!(
                command.get_argv().iter().any(|arg| arg == "--chrome"),
                expected
            );
        }
    }
}
