//! 总管经过真实的后台服务和终端：被叫醒、推进其他会话、不碰用户不让碰的会话
use fay::{
    daemon::{Client, Phase},
    session::task::{AgentKind, Task},
    storage::store::Store,
    terminal::TerminalPalette,
    workflow::overseer::{MomentKind, Overseer, State, Verdict},
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn wait(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn conversation(store: &Store, title: &str, directory: &Path) -> Task {
    let mut task = Task::new(
        title.into(),
        "start".into(),
        directory.to_path_buf(),
        AgentKind::Claude,
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chat.py"),
    );
    task.set_worktree(directory.to_path_buf());
    task.start();
    store.save(&task).unwrap();
    task
}

#[test]
fn an_overseer_is_woken_until_done_and_only_reaches_conversations_it_may_touch() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().canonicalize().unwrap();
    let served = data.clone();
    std::thread::spawn(move || fay::daemon::serve(&served));
    let (events, _received) = async_channel::unbounded();
    let mut client = None;
    wait("the daemon", || {
        client = Client::connect(&data, events.clone()).ok();
        client.is_some()
    });
    let client = client.unwrap();
    let store = Store::open(&data).unwrap();
    let palette = TerminalPalette::new(0, 0xffffff, [0; 16]);
    let lead = conversation(&store, "总管会话", &data);
    let worker = conversation(&store, "写测试", &data);
    let lead_terminal = client.launch(&lead, palette).unwrap();
    let worker_terminal = client.launch(&worker, palette).unwrap();
    let phase = |task: &Task| client.read(task.id()).unwrap().phase;
    wait("both to be idle", || {
        phase(&lead) == Phase::Completed && phase(&worker) == Phase::Completed
    });
    let received = |task: &Task| {
        std::fs::read_to_string(data.join(format!("received-{}", task.id()))).unwrap_or_default()
    };
    let now = fay::session::task::now_ms();

    store
        .save_overseer(&Overseer::new(lead.id(), "把测试补齐", "测试全过", now))
        .unwrap();
    wait("the first wake", || received(&lead).contains("把测试补齐"));
    wait("the wake to be counted", || {
        store.overseer(lead.id()).unwrap().unwrap().wakes == 1
    });
    wait("the quiet turn", || phase(&lead) == Phase::Completed);
    wait("the quiet turn to be saved", || {
        let task = store.task(lead.id()).unwrap().unwrap();
        task.completion_epoch() >= 2 && !task.is_unread()
    });

    let sessions = client.sessions(lead.id()).unwrap();
    assert_eq!(sessions.len(), 1, "the overseer does not see itself");
    assert_eq!(sessions[0].task_id, worker.id());
    assert!(sessions[0].running);

    client
        .send(worker.id(), "补上边界用例", Some(lead.id()))
        .unwrap();
    wait("the relayed message", || {
        let text = received(&worker);
        text.contains("【总管】补上边界用例") && text.contains("不是用户本人发的")
    });
    wait("the worker to stop", || phase(&worker) == Phase::Completed);
    // 两次叫醒至少隔一分钟，把上次叫醒的时间往前拨，不用真的等
    store
        .update_overseer(lead.id(), |lead| lead.last_wake_ms -= 61_000)
        .unwrap();
    wait("a wake naming the stopped conversation", || {
        received(&lead).contains("「写测试」")
    });

    let refused = |text: &str| {
        client
            .send(worker.id(), text, Some(lead.id()))
            .unwrap_err()
            .to_string()
    };
    store.set_overseer_excluded(worker.id(), true).unwrap();
    assert!(refused("继续").contains("总管别管"));
    assert!(client.sessions(lead.id()).unwrap().is_empty());
    store.set_overseer_excluded(worker.id(), false).unwrap();

    client.send(worker.id(), "HOLD", Some(lead.id())).unwrap();
    assert!(refused("再快点").contains("正在干活"));
    worker_terminal.paste("done").unwrap();
    worker_terminal.write(b"\r").unwrap();
    wait("the worker to finish", || {
        phase(&worker) == Phase::Completed
    });
    worker_terminal.write("没发出的草稿".as_bytes()).unwrap();
    assert!(refused("继续").contains("打了字"));

    store
        .update_overseer(lead.id(), |lead| lead.state = State::Paused)
        .unwrap();
    assert!(
        refused("继续").contains("总管已经停下"),
        "a paused overseer must not fall back to ordinary sends"
    );
    store
        .update_overseer(lead.id(), |lead| lead.state = State::Active)
        .unwrap();

    lead_terminal.write("半句草稿".as_bytes()).unwrap();
    assert!(
        client
            .tell(lead.id(), "先别管文档")
            .unwrap_err()
            .to_string()
            .contains("没发出的内容")
    );
    lead_terminal.paste("发掉").unwrap();
    lead_terminal.write(b"\r").unwrap();
    wait("the draft to be sent", || {
        received(&lead).contains("发掉") && phase(&lead) == Phase::Completed
    });
    client.tell(lead.id(), "先别管文档").unwrap();
    store
        .update_overseer(lead.id(), |lead| {
            // 假 CLI 答得比真的快得多，这里不能记成答完之后才问的
            lead.remember(MomentKind::User, "先别管文档", now)
        })
        .unwrap();
    wait("the user's words", || {
        received(&lead).contains("先别管文档")
    });
    wait("the answer", || phase(&lead) == Phase::Completed);
    wait("the answer to be kept", || {
        let lead = store.overseer(lead.id()).unwrap().unwrap();
        lead.history.last().unwrap().kind == MomentKind::Reply
    });

    let count = received(&lead).matches("====").count();
    store
        .update_overseer(lead.id(), |lead| {
            assert!(lead.report(Verdict::Done, "测试全过", now));
            lead.last_wake_ms = 0;
        })
        .unwrap();
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(received(&lead).matches("====").count(), count);
    assert_eq!(
        store.overseer(lead.id()).unwrap().unwrap().state,
        State::Done
    );

    // 恢复的会话一启动就算停在输入框，但 CLI 可能要过几秒才能收粘贴
    let mut resumed = store.task(lead.id()).unwrap().unwrap();
    resumed.start();
    store.save(&resumed).unwrap();
    unsafe { std::env::set_var("CHAT_BOOT", "4") };
    store
        .update_overseer(lead.id(), |lead| lead.resume(fay::session::task::now_ms()))
        .unwrap();
    let _resumed_terminal = client.launch(&resumed, palette).unwrap();
    wait("the wake after a slow start", || {
        received(&lead).matches("====").count() == count + 1
    });
    assert!(
        received(&lead)
            .trim_end()
            .rsplit("====\n【总管】")
            .next()
            .unwrap()
            .contains("验收标准：测试全过"),
        "the whole message arrives in one piece"
    );
    for info in client.terminals().unwrap() {
        client.attach(&info).unwrap().shutdown();
    }
}
