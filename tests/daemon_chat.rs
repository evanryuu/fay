//! 图形界面会话经过后台服务走一遍：发消息、授权、打断、重连重放、停止
#![cfg(unix)]
use fay::{
    agent::Event,
    chat::{ChatCommand, Decision},
    daemon::{Client, Notice, RemoteTerminal},
    session::task::{AgentKind, Status, Task},
    storage::store::Store,
    terminal::TerminalPalette,
    workflow::overseer::Overseer,
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn palette() -> TerminalPalette {
    TerminalPalette::new(0xffffff, 0, [0; 16])
}

fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < deadline, "等了 20 秒还没有发生");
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

/// 窗口看到的事件：重放加上后来推过来的
struct Seen {
    lines: Vec<Value>,
    receiver: async_channel::Receiver<Vec<u8>>,
}

impl Seen {
    fn new(terminal: &RemoteTerminal) -> Self {
        let (replay, receiver) = terminal.subscribe_output().unwrap();
        let mut seen = Self {
            lines: vec![],
            receiver,
        };
        seen.add(&replay);
        seen
    }

    fn add(&mut self, bytes: &[u8]) {
        for line in std::str::from_utf8(bytes).unwrap().lines() {
            self.lines.push(serde_json::from_str(line).unwrap());
        }
    }

    fn wait_for(&mut self, kind: &str, matches: impl Fn(&Value) -> bool) -> Value {
        let mut found = None;
        wait(|| {
            while let Ok(bytes) = self.receiver.try_recv() {
                self.add(&bytes);
            }
            found = self
                .lines
                .iter()
                .find(|line| line["kind"] == kind && matches(line))
                .cloned();
            found.is_some()
        });
        found.unwrap()
    }
}

fn send(terminal: &RemoteTerminal, text: &str) {
    terminal
        .chat(ChatCommand::Send {
            text: text.into(),
            images: vec![],
        })
        .unwrap();
}

struct Setup {
    root: tempfile::TempDir,
    task: Task,
}

fn setup(prompt: &str) -> Setup {
    let root = tempfile::tempdir().unwrap();
    let served = root.path().join("data");
    std::thread::spawn(move || fay::daemon::serve(&served));
    let mut task = Task::new(
        "chat".into(),
        prompt.into(),
        root.path().into(),
        AgentKind::Claude,
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude_chat.py"),
    );
    task.set_worktree(root.path().into());
    task.start();
    Setup { root, task }
}

#[test]
fn a_chat_outlives_the_window_and_a_new_window_sees_everything_said() {
    let Setup { root, task } = setup("第一句");
    let data = root.path().join("data");
    let (window, events) = connect(&data);
    let store = Store::open(&data).unwrap();
    store.save(&task).unwrap();
    window.own().unwrap();
    let terminal = window.launch_as(&task, palette(), true).unwrap();
    assert!(terminal.is_chat());
    let mut seen = Seen::new(&terminal);
    seen.wait_for("ready", |line| line["models"].as_array().is_some());
    seen.wait_for("user", |line| line["text"] == "第一句");
    seen.wait_for("text", |line| line["text"] == "收到：第一句");
    let mut statuses = vec![];
    wait(|| {
        while let Ok(Notice::Agent(envelope)) = events.try_recv() {
            assert_eq!(envelope.task_id, task.id());
            statuses.push(envelope.event);
        }
        statuses.iter().any(|e| matches!(e, Event::Completed))
    });
    assert!(
        statuses
            .iter()
            .any(|e| matches!(e, Event::Session(id) if id == task.id()))
    );

    window.release().unwrap();
    drop(terminal);
    drop(window);
    let (window, _events) = connect(&data);
    let info = window.terminals().unwrap().remove(0);
    assert!(info.chat && !info.closed);
    let terminal = window.attach(&info).unwrap();
    let mut seen = Seen::new(&terminal);
    seen.wait_for("text", |line| line["text"] == "收到：第一句");

    // 没有窗口接管时，后台服务自己记下会话停在授权上，同意后记成完成
    send(&terminal, "WRITE");
    let ask = seen.wait_for("permission", |line| line["tool"] == "Write");
    let status = || store.task(task.id()).unwrap().unwrap().status();
    wait(|| status() == Status::Waiting);
    terminal
        .chat(ChatCommand::Answer {
            request: ask["request"].as_str().unwrap().into(),
            decision: Decision::Allow,
            input: None,
            message: None,
        })
        .unwrap();
    seen.wait_for("text", |line| line["text"] == "写好了。");
    wait(|| status() == Status::Completed);
    let mut numbers: Vec<u64> = seen
        .lines
        .iter()
        .map(|line| line["seq"].as_u64().unwrap())
        .collect();
    let received = numbers.clone();
    numbers.dedup();
    assert!(
        received.is_sorted() && numbers == received,
        "重放和推送没有重复或乱序"
    );

    let pid: i32 = std::fs::read_to_string(data.join("chat.pid"))
        .unwrap()
        .parse()
        .unwrap();
    terminal.shutdown();
    assert!(terminal.closed());
    let exit = seen.wait_for("exited", |_| true);
    assert_eq!(exit["code"], Value::Null, "主动停止不算意外退出");
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
}

#[test]
fn a_stop_that_arrives_after_the_reply_does_not_mark_the_next_reply_as_stopped() {
    let Setup { root, task } = setup("");
    let data = root.path().join("data");
    let (window, _events) = connect(&data);
    Store::open(&data).unwrap().save(&task).unwrap();
    window.own().unwrap();
    let terminal = window.launch_as(&task, palette(), true).unwrap();
    let mut seen = Seen::new(&terminal);
    send(&terminal, "one");
    let first = seen.wait_for("turnEnd", |_| true)["seq"].as_u64();
    terminal.chat(ChatCommand::Interrupt).unwrap();
    send(&terminal, "two");
    let second = seen.wait_for("turnEnd", |line| line["seq"].as_u64() > first);
    assert_eq!(
        (&second["ok"], &second["interrupted"]),
        (&true.into(), &false.into())
    );
    terminal.shutdown();
}

#[test]
fn stopping_a_reply_interrupts_it_and_the_next_message_still_works() {
    let Setup { root, task } = setup("");
    let data = root.path().join("data");
    let (window, events) = connect(&data);
    Store::open(&data).unwrap().save(&task).unwrap();
    window.own().unwrap();
    let terminal = window.launch_as(&task, palette(), true).unwrap();
    let mut seen = Seen::new(&terminal);
    send(&terminal, "HOLD");
    seen.wait_for("started", |_| true);
    terminal.chat(ChatCommand::Interrupt).unwrap();
    let end = seen.wait_for("turnEnd", |_| true);
    assert_eq!(
        (&end["ok"], &end["interrupted"]),
        (&false.into(), &true.into())
    );
    wait(
        || matches!(events.try_recv(), Ok(Notice::Agent(envelope)) if matches!(envelope.event, Event::Interrupted)),
    );
    // 停在授权上也能打断，授权卡片随之作废
    send(&terminal, "WRITE");
    seen.wait_for("permission", |_| true);
    // 这一轮还没结束，上下文用量也已经更新
    let usage = seen.wait_for("usage", |line| line["used"] == 21000);
    assert_eq!(usage["window"], 367000);
    terminal.chat(ChatCommand::Interrupt).unwrap();
    seen.wait_for("permissionCancelled", |_| true);
    // 换模型后以 CLI 实际采用的为准，不能换的模式会说明原因
    terminal
        .chat(ChatCommand::Model {
            model: "haiku".into(),
        })
        .unwrap();
    seen.wait_for("model", |line| line["model"] == "claude-haiku-4-5");
    terminal
        .chat(ChatCommand::Mode {
            mode: "bypassPermissions".into(),
        })
        .unwrap();
    seen.wait_for("refused", |_| true);
    send(&terminal, "CRASH");
    let exit = seen.wait_for("exited", |_| true);
    assert_eq!(exit["code"], 3);
    assert_eq!(exit["stderr"], "boom\n");
    wait(|| terminal.closed());
    assert!(terminal.chat(ChatCommand::Interrupt).is_err());
}

#[test]
fn an_overseer_in_a_chat_is_woken_without_putting_words_in_the_users_mouth() {
    let Setup { root, task } = setup("");
    let data = root.path().join("data");
    let (window, _events) = connect(&data);
    let store = Store::open(&data).unwrap();
    store.save(&task).unwrap();
    let terminal = window.launch_as(&task, palette(), true).unwrap();
    let mut seen = Seen::new(&terminal);
    let now = fay::session::task::now_ms();
    store
        .save_overseer(&Overseer::new(task.id(), "把测试补齐", "测试全过", now))
        .unwrap();
    seen.wait_for("wake", |line| {
        line["text"].as_str().unwrap().contains("把测试补齐")
    });
    seen.wait_for("turnEnd", |_| true);
    send(&terminal, "你卡住了？");
    seen.wait_for("text", |line| line["text"] == "收到：你卡住了？");
    let said: Vec<&Value> = seen
        .lines
        .iter()
        .filter(|line| line["kind"] == "user")
        .map(|line| &line["text"])
        .collect();
    assert_eq!(said, ["你卡住了？"]);
    terminal.shutdown();
}

#[test]
fn a_chat_that_never_said_anything_starts_again_instead_of_failing_to_resume() {
    let Setup { root, mut task } = setup("");
    let data = root.path().join("data");
    task.set_session(task.id().to_owned());
    let (window, _events) = connect(&data);
    Store::open(&data).unwrap().save(&task).unwrap();
    let _terminal = window.launch_as(&task, palette(), true).unwrap();
    let mut args = String::new();
    wait(|| {
        args = std::fs::read_to_string(data.join("chat-args")).unwrap_or_default();
        !args.is_empty()
    });
    assert!(
        args.contains("--session-id") && !args.contains("--resume"),
        "{args}"
    );
    assert!(args.contains("--permission-prompt-tool"));
}
