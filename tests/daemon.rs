use fay::{
    agent::{Envelope, Event},
    daemon::{Client, Kind, Notice, RemoteTerminal},
    session::task::{AgentKind, Status, Task},
    storage::store::Store,
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn palette() -> fay::terminal::TerminalPalette {
    fay::terminal::TerminalPalette::new(0xe4e4e7, 0x18181b, [0x808080; 16])
}

fn wait(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(Instant::now() < deadline, "daemon fixture timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn text(terminal: &RemoteTerminal) -> String {
    terminal
        .styled_screen()
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn agent_event(notices: &async_channel::Receiver<Notice>) -> Option<Envelope> {
    match notices.try_recv().ok()? {
        Notice::Agent(envelope) => Some(envelope),
        Notice::Spawned { .. } | Notice::SlackTodos => None,
    }
}

fn connect(data: &Path) -> (Client, async_channel::Receiver<Notice>) {
    let (tx, rx) = async_channel::unbounded();
    let mut client = None;
    wait(|| {
        client = Client::connect(data, tx.clone()).ok();
        client.is_some()
    });
    (client.unwrap(), rx)
}

#[test]
fn agents_keep_running_after_the_window_disconnects_and_the_daemon_records_their_turns() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let served = data.clone();
    std::thread::spawn(move || fay::daemon::serve(&served));
    let mut task = Task::new(
        "PTY fixture".into(),
        "test".into(),
        root.path().into(),
        AgentKind::Claude,
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tui.py"),
    );
    task.set_worktree(root.path().into());
    task.start();

    let (window, events) = connect(&data);
    let store = Store::open(&data).unwrap();
    store.save(&task).unwrap();
    window.own().unwrap();
    let terminal = window.launch(&task, palette()).unwrap();
    wait(|| agent_event(&events).is_some_and(|e| matches!(e.event, Event::Waiting)));
    terminal.resize(35, 110).unwrap();
    terminal.write(b"yes\r").unwrap();
    wait(|| {
        agent_event(&events)
            .is_some_and(|e| e.task_id == task.id() && matches!(e.event, Event::Completed))
    });
    wait(|| text(&terminal).contains("TURN_DONE — 中文"));
    let pid = std::fs::read_to_string(root.path().join("fixture.pid")).unwrap();
    window.release().unwrap();
    drop(terminal);
    drop(window);

    let (window, events) = connect(&data);
    let terminals = window.terminals().unwrap();
    assert_eq!(terminals.len(), 1);
    assert_eq!(terminals[0].kind, Kind::Agent);
    assert_eq!(terminals[0].task_id, task.id());
    assert_eq!(terminals[0].run, task.run());
    assert!(!terminals[0].closed, "the CLI must outlive the window");
    let terminal = window.attach(&terminals[0]).unwrap();
    assert!(
        text(&terminal).contains("TURN_DONE — 中文"),
        "a reconnecting window sees the screen it left"
    );

    // 没有窗口接管时，后台服务自己把这一轮的结果写进数据库
    terminal.write(b"yes\r").unwrap();
    wait(|| store.task(task.id()).unwrap().unwrap().status() == Status::Completed);
    assert!(
        events.try_recv().is_err(),
        "events go to the database, not to a window that has not taken them over"
    );

    terminal.write(b"pid\r").unwrap();
    wait(|| text(&terminal).contains(&format!("SAME_PROCESS={pid}")));
    terminal.shutdown();
    assert!(terminal.exit_success().is_some());
    assert!(terminal.closed());
    assert_eq!(unsafe { libc::kill(pid.trim().parse().unwrap(), 0) }, -1);
    assert!(window.terminals().unwrap().is_empty());
}

#[test]
fn escape_that_stops_claude_ends_the_turn_but_escape_that_closes_a_menu_does_not() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let served = data.clone();
    std::thread::spawn(move || fay::daemon::serve(&served));
    let mut task = Task::new(
        "Esc fixture".into(),
        "test".into(),
        root.path().into(),
        AgentKind::Claude,
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude_status.py"),
    );
    task.set_worktree(root.path().into());
    task.start();
    let (window, events) = connect(&data);
    Store::open(&data).unwrap().save(&task).unwrap();
    window.own().unwrap();
    let terminal = window.launch(&task, palette()).unwrap();
    wait(|| agent_event(&events).is_some_and(|e| matches!(e.event, Event::Running)));
    wait(|| text(&terminal).contains("esc to interrupt"));

    terminal.write(b"m").unwrap();
    wait(|| text(&terminal).contains("MENU open"));
    terminal.write(&[0x1b]).unwrap();
    wait(|| text(&terminal).contains("esc to interrupt"));
    std::thread::sleep(Duration::from_millis(3500));
    while let Some(envelope) = agent_event(&events) {
        assert!(
            !matches!(envelope.event, Event::Interrupted),
            "closing a menu leaves Claude working"
        );
    }

    terminal.write(&[0x1b]).unwrap();
    wait(|| {
        agent_event(&events)
            .is_some_and(|e| e.task_id == task.id() && matches!(e.event, Event::Interrupted))
    });
    terminal.shutdown();
}

#[test]
fn shells_reach_the_requested_directory_and_report_their_exit() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let served = data.clone();
    std::thread::spawn(move || fay::daemon::serve(&served));
    let (window, _) = connect(&data);
    let directory = root.path().canonicalize().unwrap();
    let shell = window.shell("task", &directory, palette()).unwrap();
    shell.write(b"pwd; exit\r").unwrap();
    wait(|| shell.closed());
    assert!(
        shell
            .screen()
            .iter()
            .any(|line| line.trim_end() == directory.display().to_string()),
        "{:?}",
        shell.screen()
    );
}

#[test]
fn a_second_window_cannot_take_over_events_and_stopping_twice_keeps_the_result() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let served = data.clone();
    std::thread::spawn(move || fay::daemon::serve(&served));
    let (first, _) = connect(&data);
    first.own().unwrap();
    let (second, _) = connect(&data);
    assert!(
        second.own().is_err(),
        "two windows writing the same conversations would overwrite each other"
    );
    first.release().unwrap();
    second.own().unwrap();

    let shell = first.shell("task", root.path(), palette()).unwrap();
    shell.shutdown();
    let stopped = shell.exit_success();
    assert!(stopped.is_some());
    // 归档失败后重试会再结束一次，这时不能变成「终端尚未停止」
    shell.shutdown();
    assert_eq!(shell.exit_success(), stopped);
}

#[test]
fn a_window_that_emulates_its_own_terminal_gets_earlier_output_then_every_new_byte_in_order() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let served = data.clone();
    std::thread::spawn(move || fay::daemon::serve(&served));
    let (window, _) = connect(&data);
    let shell = window.shell("task", root.path(), palette()).unwrap();
    shell.write(b"echo before-subscribe\r").unwrap();
    wait(|| {
        shell
            .screen()
            .iter()
            .any(|line| line.trim_end() == "before-subscribe")
    });
    let (replay, output) = shell.subscribe_output().unwrap();
    assert!(
        String::from_utf8_lossy(&replay).contains("before-subscribe"),
        "the replay must contain output from before the window subscribed"
    );
    shell.write(b"echo after-subscribe; exit\r").unwrap();
    let mut live = Vec::new();
    wait(|| {
        while let Ok(bytes) = output.try_recv() {
            live.extend(bytes);
        }
        String::from_utf8_lossy(&live).contains("after-subscribe\r\n")
    });
    assert!(
        !String::from_utf8_lossy(&live).contains("before-subscribe\r\n"),
        "bytes already in the replay must not arrive twice"
    );
    // 终端退出后输出流要结束，窗口靠它知道终端已经关了
    wait(|| {
        while output.try_recv().is_ok() {}
        output.is_closed()
    });
    assert!(shell.closed());
    // 终端已经退出后才订阅：照样拿到之前的输出，输出流马上结束
    let (replay, late) = shell.subscribe_output().unwrap();
    assert!(String::from_utf8_lossy(&replay).contains("after-subscribe"));
    wait(|| late.is_closed());
}
