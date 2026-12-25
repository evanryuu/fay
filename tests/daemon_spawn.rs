//! 派发子任务要改进程的 FAY_WORKTREES，单独一个测试进程，避免和其他测试同时读写环境变量
use fay::{
    daemon::{Client, Kind, Notice, Phase},
    session::task::{AgentKind, Task},
    storage::store::Store,
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn wait(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(Instant::now() < deadline, "daemon fixture timed out");
        std::thread::sleep(Duration::from_millis(20));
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
        .spawn(parent.id(), "write the tests", None, false, None)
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
    // 需求面板靠这条记录在父子会话之间画连线
    let channels = store.channels().unwrap();
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0].last_from, parent.id());
    assert_eq!(channels[0].last, "write the tests");

    let waited = lead
        .wait(std::slice::from_ref(&child.task_id), Duration::from_secs(8))
        .unwrap();
    assert_eq!(
        waited[0].phase,
        Phase::Waiting,
        "the fixture asks for permission"
    );
    // 授权菜单会把发过去的回车当成「同意」，所以只能由用户在 Fay 里回答
    let refused = lead
        .send(&child.task_id, "yes", Some(parent.id()))
        .unwrap_err();
    assert!(refused.to_string().contains("等授权"), "{refused}");
    window.attach(&terminal).unwrap().write(b"yes\r").unwrap();
    wait(|| {
        lead.wait(std::slice::from_ref(&child.task_id), Duration::from_secs(1))
            .unwrap()[0]
            .phase
            == Phase::Completed
    });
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
        .spawn(parent.id(), "look around", Some("调研"), true, None)
        .unwrap();
    let here = store.task(&here.task_id).unwrap().unwrap();
    assert_eq!(here.title(), "调研");
    assert_eq!(
        here.worktree(),
        repository,
        "in_place stays in the parent's directory"
    );

    // 总管不在任何仓库里，要能指定项目目录派发
    let outside = root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    let mut roaming = Task::new(
        "总管".into(),
        String::new(),
        outside.clone(),
        AgentKind::Claude,
        parent.executable().to_path_buf(),
    );
    roaming.set_worktree(outside);
    store.save(&roaming).unwrap();
    let placed = lead
        .spawn(roaming.id(), "fix it", None, false, Some(&repository))
        .unwrap();
    let placed = store.task(&placed.task_id).unwrap().unwrap();
    assert_eq!(placed.repository(), Some(repository.as_path()));
    assert!(placed.worktree().starts_with(root.join("worktrees")));
    assert_eq!(placed.parent(), Some(roaming.id()));
    for id in [child.task_id.as_str(), here.id(), placed.id()] {
        let info = window
            .terminals()
            .unwrap()
            .into_iter()
            .find(|info| info.task_id == id)
            .unwrap();
        window.attach(&info).unwrap().shutdown();
    }
}
