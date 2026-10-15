use fay::{
    agent::{self, Event},
    task::{AgentKind, Task},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
fn palette() -> fay::terminal::TerminalPalette {
    fay::terminal::TerminalPalette::new(0xe4e4e7, 0x18181b, [0x808080; 16])
}
fn wait(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(Instant::now() < deadline, "terminal fixture timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn task(root: &std::path::Path, kind: AgentKind) -> Task {
    let mut task = Task::new(
        "PTY fixture".into(),
        "test".into(),
        root.into(),
        kind,
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tui.py"),
    );
    task.set_worktree(root.into());
    task.start();
    task
}
#[test]
fn each_cli_is_interactive_and_completion_keeps_the_same_process_alive() {
    for kind in AgentKind::ALL {
        let root = tempfile::tempdir().unwrap();
        let task = task(root.path(), kind);
        let (tx, rx) = async_channel::unbounded();
        let terminal = agent::launch(&task, root.path(), tx, palette()).unwrap();
        wait(|| {
            rx.try_recv()
                .is_ok_and(|e| matches!(e.event, Event::Waiting))
        });
        assert!(!root.path().join("fixture-result.txt").exists());
        let pid = std::fs::read_to_string(root.path().join("fixture.pid")).unwrap();
        terminal.resize(35, 110).unwrap();
        terminal.write(b"yes\r").unwrap();
        wait(|| {
            rx.try_recv().is_ok_and(|e| {
                e.task_id == task.id() && e.run == task.run() && matches!(e.event, Event::Completed)
            })
        });
        assert!(!terminal.closed());
        assert!(root.path().join("fixture-result.txt").exists());
        wait(|| terminal.screen().join("\n").contains("TURN_DONE — 中文"));
        terminal.write(b"pid\r").unwrap();
        wait(|| {
            terminal
                .screen()
                .join("\n")
                .contains(&format!("SAME_PROCESS={pid}"))
        });
        terminal.paste("中文输入").unwrap();
        terminal.write(b"\r").unwrap();
        wait(|| terminal.screen().join("\n").contains("INPUT=中文输入"));
        let args: Vec<String> = serde_json::from_str(
            &std::fs::read_to_string(root.path().join("fixture-args.json")).unwrap(),
        )
        .unwrap();
        match kind {
            AgentKind::Claude => assert!(args.contains(&"--settings".into())),
            AgentKind::Codex => assert!(args.contains(&"--no-daemon".into())),
            AgentKind::Pi => assert!(args.contains(&"--extension".into())),
        }
        terminal.shutdown();
        wait(|| terminal.exit_success().is_some());
        assert_eq!(unsafe { libc::kill(pid.parse().unwrap(), 0) }, -1);
    }
}

#[test]
fn color_queries_use_the_initial_palette_and_update_without_restarting_the_cli() {
    use fay::terminal::{Terminal, TerminalPalette};
    let root = tempfile::tempdir().unwrap();
    let mut command = portable_pty::CommandBuilder::new("/usr/bin/env");
    command.args([
        "python3",
        "-u",
        "-c",
        r#"import os, sys, tty
from pathlib import Path
tty.setraw(sys.stdin.fileno())
Path('pid').write_text(str(os.getpid()))
for turn in range(2):
    os.write(1, b'\x1b]10;?\x07\x1b]11;?\x07\x1b]4;1;?\x07')
    reply = b''
    while reply.count(b'\x07') < 3:
        reply += os.read(0, 4096)
    Path('colors-%d.bin' % turn).write_bytes(reply)
    os.write(1, ('COLORS_READY_%d\r\n' % turn).encode())
    if turn == 0:
        os.read(0, 1)
"#,
    ]);
    command.cwd(root.path());
    let light = TerminalPalette::new(0x111111, 0xffffff, [0xcc0000; 16]);
    let dark = TerminalPalette::new(0xeeeeee, 0x181818, [0xff8888; 16]);
    let terminal = Terminal::spawn(command, light).unwrap();
    wait(|| terminal.screen().join("\n").contains("COLORS_READY_0"));
    let pid = std::fs::read_to_string(root.path().join("pid")).unwrap();
    assert_eq!(std::fs::read(root.path().join("colors-0.bin")).unwrap(),
        b"\x1b]10;rgb:1111/1111/1111\x07\x1b]11;rgb:ffff/ffff/ffff\x07\x1b]4;1;rgb:cccc/0000/0000\x07");
    let screen = terminal.screen();
    terminal.set_palette(dark);
    assert_eq!(
        terminal.screen(),
        screen,
        "changing colors preserves existing output"
    );
    assert_eq!(terminal.palette(), dark);
    assert_eq!(
        std::fs::read_to_string(root.path().join("pid")).unwrap(),
        pid
    );
    terminal.write(b"n").unwrap();
    wait(|| terminal.screen().join("\n").contains("COLORS_READY_1"));
    assert_eq!(std::fs::read(root.path().join("colors-1.bin")).unwrap(),
        b"\x1b]10;rgb:eeee/eeee/eeee\x07\x1b]11;rgb:1818/1818/1818\x07\x1b]4;1;rgb:ffff/8888/8888\x07");
    wait(|| terminal.closed());
    assert_eq!(terminal.exit_success(), Some(true));
}

#[test]
fn paste_delivers_unicode_and_multiline_text_to_the_cli() {
    for bracketed in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let text = "第一行🙂\nsecond line";
        let expected = if bracketed {
            format!("\x1b[200~{text}\x1b[201~")
        } else {
            text.replace('\n', "\r")
        };
        let mut command = portable_pty::CommandBuilder::new("/usr/bin/env");
        command.args([
            "python3",
            "-u",
            "-c",
            r#"import os, sys, tty
from pathlib import Path
tty.setraw(sys.stdin.fileno())
if sys.argv[1] == 'true':
    os.write(sys.stdout.fileno(), b'\x1b[?2004h')
os.write(sys.stdout.fileno(), b'PASTE_READY')
received = b''
length = int(sys.argv[2])
while len(received) < length:
    received += os.read(sys.stdin.fileno(), length - len(received))
Path('received.bin').write_bytes(received)
"#,
            &bracketed.to_string(),
            &expected.len().to_string(),
        ]);
        command.cwd(root.path());
        let terminal = fay::terminal::Terminal::spawn(command, palette()).unwrap();
        wait(|| terminal.screen().join("\n").contains("PASTE_READY"));
        terminal.paste(text).unwrap();
        wait(|| terminal.closed());
        wait(|| terminal.exit_success().is_some());
        assert_eq!(
            std::fs::read(root.path().join("received.bin")).unwrap(),
            expected.as_bytes(),
            "CLI must receive intact text with the negotiated paste protocol"
        );
        assert_eq!(terminal.exit_success(), Some(true));
    }
}

#[test]
fn hook_notifications_filter_subagents_and_preserve_native_session_ids() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("events.jsonl");
    std::fs::write(&file, "").unwrap();
    agent::record_notification(
        &file,
        "completed",
        r#"{"agent_id":"child","session_id":"parent"}"#,
    )
    .unwrap();
    assert!(std::fs::read_to_string(&file).unwrap().is_empty());
    agent::record_notification(
        &file,
        "session",
        r#"{"session_id":"claude-native-session"}"#,
    )
    .unwrap();
    let db = rusqlite::Connection::open(root.path().join("state_5.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE threads(id TEXT,source TEXT,cwd TEXT);")
        .unwrap();
    db.execute(
        "INSERT INTO threads VALUES('codex-native-session','cli',?1)",
        [root.path().to_str().unwrap()],
    )
    .unwrap();
    std::fs::write(
        file.with_extension("context.json"),
        serde_json::to_vec(&serde_json::json!({"codex_home":root.path(),"cwd":root.path()}))
            .unwrap(),
    )
    .unwrap();
    agent::record_notification(
        &file,
        "codex",
        r#"{"type":"agent-turn-complete","thread-id":"codex-native-session"}"#,
    )
    .unwrap();
    let lines = std::fs::read_to_string(&file).unwrap();
    let records: Vec<serde_json::Value> = lines
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(records[0]["session"], "claude-native-session");
    assert_eq!(records[1]["session"], "codex-native-session");
    assert_eq!(records[1]["event"], "completed");
}
#[test]
fn shutdown_reaps_a_terminal_child_that_ignores_hangup() {
    let root = tempfile::tempdir().unwrap();
    let task = task(root.path(), AgentKind::Pi);
    let (tx, _) = async_channel::unbounded();
    let terminal = agent::launch(&task, root.path(), tx, palette()).unwrap();
    wait(|| root.path().join("fixture.pid").exists());
    let pid: i32 = std::fs::read_to_string(root.path().join("fixture.pid"))
        .unwrap()
        .parse()
        .unwrap();
    terminal.write(b"hang\r").unwrap();
    wait(|| root.path().join("fixture-hanging").exists());
    terminal.shutdown();
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
}

#[test]
fn imported_sessions_resume_on_first_launch_without_resending_the_prompt() {
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let root = tempfile::tempdir().unwrap();
        let mut task = task(root.path(), kind);
        let native_id = uuid::Uuid::new_v4().to_string();
        task.set_session(native_id.clone());
        assert_eq!(task.run(), 1);
        let (tx, _) = async_channel::unbounded();
        let terminal = agent::launch(&task, root.path(), tx, palette()).unwrap();
        wait(|| root.path().join("fixture-args.json").exists());
        let args: Vec<String> =
            serde_json::from_slice(&std::fs::read(root.path().join("fixture-args.json")).unwrap())
                .unwrap();
        let resume = if kind == AgentKind::Claude {
            "--resume"
        } else {
            "resume"
        };
        let position = args
            .iter()
            .position(|arg| arg == resume)
            .expect("must resume existing native session");
        assert_eq!(args[position + 1], native_id);
        assert!(!args.iter().any(|arg| arg == task.prompt()));
        terminal.shutdown();
    }
}

#[test]
fn imported_default_claude_home_keeps_the_existing_login_configuration() {
    let root = tempfile::tempdir().unwrap();
    let task = task(root.path(), AgentKind::Claude);
    let mut saved = serde_json::to_value(task).unwrap();
    saved["imported"] = true.into();
    saved["agent_home"] = PathBuf::from(std::env::var_os("HOME").unwrap())
        .join(".claude")
        .to_string_lossy()
        .to_string()
        .into();
    saved["session"] = uuid::Uuid::new_v4().to_string().into();
    let task: Task = serde_json::from_value(saved).unwrap();
    let (tx, _) = async_channel::unbounded();
    let terminal = agent::launch(&task, root.path(), tx, palette()).unwrap();
    wait(|| root.path().join("fixture-config.json").exists());
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.path().join("fixture-config.json")).unwrap())
            .unwrap();
    terminal.shutdown();
    if std::env::var_os("CLAUDE_CONFIG_DIR").is_none() {
        assert!(
            config["claude_config_dir"].is_null(),
            "explicit default home moves Claude login configuration from ~/.claude.json"
        );
    }
}
