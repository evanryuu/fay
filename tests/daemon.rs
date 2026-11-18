use fay::{
    agent::{Envelope, Event},
    daemon::{Client, Kind, Notice, Phase, RemoteTerminal},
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
        Notice::Spawned { .. } => None,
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

fn git(directory: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["-c", "user.email=qa@example.com", "-c", "user.name=qa"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

#[test]
fn a_conversation_spawns_waits_for_and_answers_a_child_agent() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let data = root.join("data");
    let repository = root.join("repo");
    std::fs::create_dir(&repository).unwrap();
    git(&repository, &["init", "-q"]);
    git(
        &repository,
        &["commit", "-q", "--allow-empty", "-m", "init"],
    );
    // 只有这个测试会建 worktree，所以改进程环境不影响其他测试
    unsafe { std::env::set_var("FAY_WORKTREES", root.join("worktrees")) };
    let served = data.clone();
    std::thread::spawn(move || fay::daemon::serve(&served));
    let mut parent = Task::new(
        "lead".into(),
        "split the work".into(),
        repository.clone(),
        AgentKind::Claude,
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tui.py"),
    );
    parent.set_worktree(repository.clone());
    let (window, notices) = connect(&data);
    let store = Store::open(&data).unwrap();
    store.save(&parent).unwrap();
    window.own().unwrap();

    let (lead, _) = connect(&data);
    let child = lead
        .spawn(parent.id(), "write the tests", None, false)
        .unwrap();
    assert_eq!(child.phase, Phase::Starting);
    assert_eq!(child.title, "write the tests");
    let mut first = None;
    wait(|| {
        first = notices.try_recv().ok();
        first.is_some()
    });
    let Some(Notice::Spawned { task, terminal }) = first else {
        panic!("the window must learn about a new conversation before any of its events");
    };
    assert_eq!(task.id(), child.task_id);
    assert_eq!(task.parent(), Some(parent.id()));
    assert_ne!(
        task.worktree(),
        parent.worktree(),
        "the child gets its own worktree"
    );
    assert!(task.worktree().starts_with(root.join("worktrees")));
    assert_eq!(terminal.kind, Kind::Agent);

    let waited = lead
        .wait(std::slice::from_ref(&child.task_id), Duration::from_secs(8))
        .unwrap();
    assert_eq!(
        waited[0].phase,
        Phase::Waiting,
        "the fixture asks for permission"
    );
    lead.send(&child.task_id, "yes").unwrap();
    let waited = lead
        .wait(std::slice::from_ref(&child.task_id), Duration::from_secs(8))
        .unwrap();
    assert_eq!(waited[0].phase, Phase::Completed);
    assert!(task.worktree().join("fixture-result.txt").exists());
    assert_eq!(lead.read(&child.task_id).unwrap().phase, Phase::Completed);
    let children = lead.children(parent.id()).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].task_id, child.task_id);
    assert_eq!(
        store.children(parent.id()).unwrap()[0].parent(),
        Some(parent.id())
    );

    let here = lead
        .spawn(parent.id(), "look around", Some("调研"), true)
        .unwrap();
    let here = store.task(&here.task_id).unwrap().unwrap();
    assert_eq!(here.title(), "调研");
    assert_eq!(
        here.worktree(),
        repository,
        "in_place stays in the parent's directory"
    );
    for id in [child.task_id.as_str(), here.id()] {
        let info = window
            .terminals()
            .unwrap()
            .into_iter()
            .find(|info| info.task_id == id)
            .unwrap();
        window.attach(&info).unwrap().shutdown();
    }
}
