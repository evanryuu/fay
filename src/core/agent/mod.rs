//! Launch installed interactive CLIs in a PTY. Hooks only report lifecycle events.
use crate::{
    session::task::{AgentKind, Status, Task},
    terminal::{Terminal, TerminalPalette},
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
    let mut dirs: Vec<PathBuf> =
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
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
    // GUI launches have a smaller PATH than login shells. Include the selected CLI's directory,
    // and Fay's own so agents can run `fay spawn` and the other orchestration commands.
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
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    paths.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
    ]);
    command.env("PATH", std::env::join_paths(paths)?);
    match task.agent() {
        AgentKind::Claude => {
            let default_home =
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude");
            // Setting even the default directory moves Claude's login file from ~/.claude.json.
            if let Some(home) = task.agent_home()
                && (home != default_home || std::env::var_os("CLAUDE_CONFIG_DIR").is_some())
            {
                command.env("CLAUDE_CONFIG_DIR", home);
            }
            let hook = |event: &str| json!([{ "hooks": [{"type":"command", "command": format!("{} --agent-event {} {}", quote(&helper), quote(&event_file), event), "timeout": 5}] }]);
            let settings = run_root.join("claude-hooks.json");
            let mut hooks = json!({"SessionStart":hook("session"), "UserPromptSubmit":hook("prompt"), "Stop":hook("completed"), "StopFailure":hook("failed"), "PermissionRequest":hook("waiting"), "PostToolUse":hook("running"), "PostToolUseFailure":hook("running")});
            hooks["UserPromptSubmit"][0]["hooks"]
                .as_array_mut()
                .expect("hook() builds a hooks array")
                .push(json!({"type":"command", "command": format!("{} --prompt-hint {} {}", quote(&helper), quote(data_root), quote(Path::new(task.id()))), "timeout": 5}));
            hooks["Notification"] = json!([{ "matcher":"permission_prompt|elicitation_dialog", "hooks":[{"type":"command", "command":format!("{} --agent-event {} waiting",quote(&helper),quote(&event_file)), "timeout":5}]}]);
            fs::write(
                &settings,
                serde_json::to_vec_pretty(&json!({"hooks":hooks}))?,
            )?;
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
            if let Some(session) = task.session() {
                command.args(["--resume", session]);
            } else {
                command.args(["--session-id", task.id()]);
                if !task.prompt().is_empty() {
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
            if task.run() == 1 && !task.prompt().is_empty() {
                command.arg("--");
                command.arg(task.prompt());
            }
        }
    }
    let terminal = Arc::new(Terminal::spawn(command, palette)?);
    let weak = Arc::downgrade(&terminal);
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
            let Some(terminal) = weak.upgrade() else {
                break;
            };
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
                                Some("running" | "prompt") => send(Event::Running),
                                Some("waiting") => send(Event::Waiting),
                                Some("completed") => send(Event::Completed),
                                Some("links") => send(Event::LinksChanged),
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
            if terminal.take_bell() {
                send(Event::Waiting);
            }
            if let Some(success) = terminal.exit_success() {
                send(Event::Exited(success));
                break;
            }
            drop(terminal);
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    Ok(terminal)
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
    let line =
        serde_json::to_string(&json!({"event":event,"session":session,"transcript":transcript}))?
            + "\n";
    OpenOptions::new()
        .append(true)
        .open(path)
        .context("无法写入任务通知")?
        .write_all(line.as_bytes())?;
    Ok(())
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
}
