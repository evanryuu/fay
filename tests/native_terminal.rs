use fay::{
    agent::{self, Event},
    task::{AgentKind, Task},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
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
        let terminal = agent::launch(&task, root.path(), tx).unwrap();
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
    let terminal = agent::launch(&task, root.path(), tx).unwrap();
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
