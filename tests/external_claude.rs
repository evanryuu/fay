use fay::{
    integrations::external::{self, ClaudeEvent, Monitor},
    session::task::{Closure, Status},
    storage::store::Store,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    cwd: PathBuf,
    id: String,
    transcript: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Fay data");
        let home = temp.path().join("Claude's home");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let transcript = home.join("projects/test").join(format!("{id}.jsonl"));
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        Self {
            _temp: temp,
            root,
            home,
            cwd,
            id,
            transcript,
        }
    }
    fn payload(&self, name: &str) -> Value {
        json!({"session_id":self.id,"cwd":self.cwd,"transcript_path":self.transcript,"hook_event_name":name,"tool_name":"Bash","last_assistant_message":"任务完成，测试已通过。"})
    }
    /// 对话框真的显示出来时 Claude Code 发的通知
    fn waiting_payload(&self) -> Value {
        let mut payload = self.payload("Notification");
        payload["notification_type"] = json!("permission_prompt");
        payload["message"] = json!("Claude needs your permission to use Bash");
        payload
    }
    fn event(&self, name: &str) -> ClaudeEvent {
        ClaudeEvent::parse(&self.home, &self.payload(name).to_string())
            .unwrap()
            .unwrap()
    }
    fn write_history(&self) {
        fs::write(&self.transcript, json!({"type":"user","sessionId":self.id,"cwd":self.cwd,"message":{"content":"为登录页添加测试"}}).to_string()+"\n").unwrap();
    }
}

#[test]
fn external_waiting_and_completion_preserve_read_state_until_a_new_phase() {
    let f = Fixture::new();
    f.write_history();
    let waiting = ClaudeEvent::parse(&f.home, &f.waiting_payload().to_string())
        .unwrap()
        .unwrap();
    assert_eq!(waiting.status, Status::Waiting);
    let mut task = waiting.conversation();
    assert_eq!(task.title(), "为登录页添加测试");
    assert_eq!(task.worktree(), f.cwd);
    assert!(waiting.matches(&task));
    assert!(task.sync_external(waiting.status, &waiting.preview, 1, waiting.at_ms));
    assert!(task.needs_attention() && task.is_unread() && task.is_external());
    task.acknowledge();
    assert!(task.needs_attention());
    assert!(!task.is_unread());
    assert!(!task.sync_external(waiting.status, &waiting.preview, 2, waiting.at_ms));
    assert!(!task.is_unread());
    task.sync_external(Status::Running, "", 3, 1_000);
    assert!(!task.needs_attention());
    assert!(task.sync_external(Status::Completed, "done", 4, 1_000));
    assert!(task.is_unread());
    task.acknowledge();
    assert!(task.needs_attention());
    assert!(!task.is_unread());
    assert!(!task.sync_external(Status::Completed, "done", 5, 1_000));
    assert!(!task.is_unread());
    task.sync_external(Status::Running, "", 6, 1_000);
    task.sync_external(Status::Completed, "next turn", 7, 1_000);
    assert!(task.is_unread());
    task.archive(Closure::Archived);
    assert!(!task.sync_external(Status::Waiting, "permission", 8, 1_000));
    assert!(!task.is_unread());
    assert!(task.is_archived());
}

#[test]
fn queue_and_state_commit_together_and_waiting_survives_restart() {
    let f = Fixture::new();
    let store = Store::open(&f.root).unwrap();
    external::record(&f.root, &f.home, &f.waiting_payload().to_string()).unwrap();
    let pending = store.external_events().unwrap();
    assert_eq!(pending.len(), 1);
    let event: ClaudeEvent = serde_json::from_str(&pending[0].1).unwrap();
    let mut task = event.conversation();
    task.sync_external(event.status, &event.preview, 9, event.at_ms);
    store.save_external(&[task.clone()], pending[0].0).unwrap();
    assert!(store.external_events().unwrap().is_empty());
    task.acknowledge();
    store.save(&task).unwrap();
    drop(store);
    let store = Store::open(&f.root).unwrap();
    let tasks = store.load().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].status(), Status::Waiting);
    assert!(tasks[0].needs_attention());
    assert!(!tasks[0].is_unread());
    external::record(&f.root, &f.home, &f.payload("Stop").to_string()).unwrap();
    assert_eq!(store.external_events().unwrap().len(), 1);
}

#[test]
fn a_permission_request_alone_is_not_a_wait_because_another_hook_may_approve_it() {
    let f = Fixture::new();
    assert!(
        ClaudeEvent::parse(&f.home, &f.payload("PermissionRequest").to_string())
            .unwrap()
            .is_none()
    );
}

#[test]
fn replaying_an_older_batch_cannot_reopen_a_read_completion() {
    let f = Fixture::new();
    let mut task = f.event("Stop").conversation();
    task.sync_external(Status::Running, "", 10, 1_000);
    task.sync_external(Status::Completed, "finished", 11, 1_000);
    task.acknowledge();
    assert!(!task.sync_external(Status::Running, "", 10, 1_000));
    assert!(!task.sync_external(Status::Completed, "old text", 11, 1_000));
    assert!(!task.is_unread());
    assert_eq!(task.status(), Status::Completed);
    assert_eq!(task.external_preview(), Some("finished"));
}

#[test]
fn a_failed_transaction_keeps_the_event_available_for_retry() {
    let f = Fixture::new();
    let store = Arc::new(Store::open(&f.root).unwrap());
    external::record(&f.root, &f.home, &f.payload("Stop").to_string()).unwrap();
    let monitor = Monitor::new(store.clone()).unwrap();
    let (through, events) = monitor.pending().unwrap();
    let event = &events[0];
    let mut task = event.conversation();
    task.sync_external(event.status, &event.preview, event.sequence, event.at_ms);
    let db = rusqlite::Connection::open(f.root.join("tasks.sqlite3")).unwrap();
    db.execute_batch("CREATE TRIGGER qa_fail BEFORE INSERT ON tasks BEGIN SELECT RAISE(FAIL, 'temporary failure'); END;").unwrap();
    assert!(store.save_external(&[task.clone()], through).is_err());
    assert_eq!(store.external_events().unwrap().len(), 1);
    assert!(store.load().unwrap().is_empty());
    db.execute_batch("DROP TRIGGER qa_fail;").unwrap();
    store.save_external(&[task], through).unwrap();
    assert!(store.external_events().unwrap().is_empty());
    let restored = store.load().unwrap().remove(0);
    assert!(restored.is_unread());
    assert_eq!(restored.status(), Status::Completed);
}

#[test]
fn event_metadata_keeps_custom_titles_ahead_of_generated_titles() {
    let f = Fixture::new();
    fs::write(
        &f.transcript,
        format!(
            "{}\n{}\n",
            json!({"sessionId":f.id,"customTitle":"我的任务名称"}),
            json!({"sessionId":f.id,"aiTitle":"自动生成名称"})
        ),
    )
    .unwrap();
    assert_eq!(f.event("Stop").conversation().title(), "我的任务名称");
}

#[test]
fn installation_keeps_existing_empty_hook_groups() {
    let f = Fixture::new();
    let original = json!({"hooks":{"Stop":[{"matcher":"future","hooks":[]}]}});
    fs::write(f.home.join("settings.json"), original.to_string()).unwrap();
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).unwrap();
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), false).unwrap();
    assert_eq!(
        read_settings(&f.home)["hooks"]["Stop"],
        original["hooks"]["Stop"]
    );
}

#[test]
fn reconfiguring_removes_the_retired_permission_request_hook_but_keeps_other_apps() {
    let f = Fixture::new();
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).unwrap();
    let mut settings = read_settings(&f.home);
    let owned = settings["hooks"]["Stop"][0]["hooks"][0]["command"].clone();
    assert!(settings["hooks"].get("PermissionRequest").is_none());
    settings["hooks"]["PermissionRequest"] = json!([
        {"hooks":[{"type":"command","command":owned}]},
        {"matcher":"Bash","hooks":[{"type":"command","command":"other-app"}]}
    ]);
    fs::write(f.home.join("settings.json"), settings.to_string()).unwrap();
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).unwrap();
    assert_eq!(
        read_settings(&f.home)["hooks"]["PermissionRequest"],
        json!([{"matcher":"Bash","hooks":[{"type":"command","command":"other-app"}]}])
    );
    let mut settings = read_settings(&f.home);
    settings["hooks"]["PermissionRequest"] =
        json!([{"hooks":[{"type":"command","command":owned}]}]);
    fs::write(f.home.join("settings.json"), settings.to_string()).unwrap();
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), false).unwrap();
    assert!(
        read_settings(&f.home)["hooks"]
            .get("PermissionRequest")
            .is_none()
    );
}

#[test]
fn archived_external_sessions_remain_archived_after_history_refresh() {
    let f = Fixture::new();
    f.write_history();
    let event = f.event("Stop");
    let mut task = event.conversation();
    task.sync_external(event.status, &event.preview, 10, event.at_ms);
    task.archive(Closure::Archived);
    let store = Store::open(&f.root).unwrap();
    store.save(&task).unwrap();
    store
        .import_conversations(&[(event.conversation(), 123)])
        .unwrap();
    let found = store.load().unwrap().remove(0);
    assert!(found.is_archived());
    assert!(!found.is_unread());
    assert!(found.is_external());
}

#[test]
fn hook_filtering_rejects_auxiliary_and_unrelated_notifications() {
    let f = Fixture::new();
    for (field, value) in [
        ("agent_id", json!("child-agent")),
        ("isSidechain", json!(true)),
        ("stop_hook_active", json!(true)),
    ] {
        let mut payload = f.payload("Stop");
        payload[field] = value;
        assert!(
            ClaudeEvent::parse(&f.home, &payload.to_string())
                .unwrap()
                .is_none()
        );
    }
    let mut payload = f.payload("Notification");
    payload["notification_type"] = "auth_success".into();
    assert!(
        ClaudeEvent::parse(&f.home, &payload.to_string())
            .unwrap()
            .is_none()
    );
    payload["notification_type"] = "permission_prompt".into();
    assert_eq!(
        ClaudeEvent::parse(&f.home, &payload.to_string())
            .unwrap()
            .unwrap()
            .status,
        Status::Waiting
    );
    let mut payload = f.payload("Stop");
    payload["transcript_path"] = "/tmp/other.jsonl".into();
    assert!(ClaudeEvent::parse(&f.home, &payload.to_string()).is_err());
    let mut payload = f.payload("Stop");
    payload["session_id"] = "invalid".into();
    assert!(ClaudeEvent::parse(&f.home, &payload.to_string()).is_err());
}

#[test]
fn identity_includes_the_config_home_and_does_not_merge_other_sessions() {
    let f = Fixture::new();
    let event = f.event("Stop");
    let task = event.conversation();
    let other = f.home.with_file_name("other-claude");
    let mut payload = f.payload("Stop");
    payload["transcript_path"] = json!(other.join("projects/test").join(format!("{}.jsonl", f.id)));
    let different = ClaudeEvent::parse(&other, &payload.to_string())
        .unwrap()
        .unwrap();
    assert!(!different.matches(&task));
    let mut different = event.clone();
    different.session = uuid::Uuid::new_v4().to_string();
    assert!(!different.matches(&task));
}

#[test]
fn a_missing_transcript_does_not_lose_the_event_and_later_metadata_can_be_read() {
    let f = Fixture::new();
    let event = f.event("Stop");
    let mut task = event.conversation();
    assert!(task.session().is_some());
    task.sync_external(event.status, &event.preview, 11, event.at_ms);
    assert!(task.is_unread());
    f.write_history();
    task.refresh_history_metadata(&event.conversation());
    assert_eq!(task.title(), "为登录页添加测试");
    assert!(task.is_unread());
}

#[test]
fn only_one_desktop_consumes_the_external_queue() {
    let f = Fixture::new();
    let store = Arc::new(Store::open(&f.root).unwrap());
    let monitor = Monitor::new(store.clone()).unwrap();
    assert!(Monitor::new(store.clone()).is_err());
    drop(monitor);
    assert!(Monitor::new(store).is_ok());
}

fn read_settings(home: &Path) -> Value {
    serde_json::from_slice(&fs::read(home.join("settings.json")).unwrap()).unwrap()
}

#[test]
fn resume_uses_the_last_primary_conversation_directory_not_startup_metadata() {
    let f = Fixture::new();
    let initial = f.cwd.parent().unwrap();
    let rows = [
        json!({"type":"attachment","sessionId":f.id,"cwd":initial}),
        json!({"type":"user","sessionId":f.id,"cwd":initial,"message":{"content":"initial task"}}),
        json!({"type":"assistant","sessionId":f.id,"cwd":f.cwd,"message":{"content":"project task"}}),
        json!({"type":"assistant","sessionId":f.id,"cwd":"/ignored-child","isSidechain":true}),
        json!({"type":"assistant","sessionId":"another-session","cwd":"/ignored-other"}),
        json!({"type":"system","sessionId":f.id,"cwd":initial}),
        json!({"type":"attachment","sessionId":f.id,"cwd":initial}),
    ];
    fs::write(
        &f.transcript,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let tasks = fay::session::history::discover_in(&f.home, &initial.join("empty-codex")).unwrap();
    assert_eq!(tasks.sessions()[0].0.worktree(), f.cwd);
    let mut stale = tasks.sessions()[0].0.clone();
    stale.set_worktree(initial.to_path_buf());
    stale.refresh_history_metadata(&tasks.sessions()[0].0);
    assert_eq!(
        stale.worktree(),
        f.cwd,
        "existing imported TaskViews also refresh the resume directory"
    );
    // A real subsequent message in an ordinary directory must remain authoritative.
    let mut text = fs::read_to_string(&f.transcript).unwrap();
    text.push_str(&format!(
        "\n{}",
        json!({"type":"user","sessionId":f.id,"cwd":initial,"message":{"content":"work here now"}})
    ));
    fs::write(&f.transcript, text).unwrap();
    let tasks = fay::session::history::discover_in(&f.home, &initial.join("empty-codex")).unwrap();
    assert_eq!(tasks.sessions()[0].0.worktree(), initial);
}

#[test]
fn installing_and_disabling_hooks_preserves_existing_settings_and_backups() {
    let f = Fixture::new();
    let original = json!({"model":"existing-model","future":{"keep":true},"hooks":{"Stop":[{"hooks":[{"type":"command","command":"existing-stop"}]}],"PermissionRequest":[{"matcher":"Bash","hooks":[{"type":"command","command":"existing-permission"}]}]}});
    let bytes = serde_json::to_vec(&original).unwrap();
    fs::write(f.home.join("settings.json"), &bytes).unwrap();
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).unwrap();
    let installed = read_settings(&f.home);
    assert_eq!(installed["model"], original["model"]);
    assert_eq!(installed["future"], original["future"]);
    assert_eq!(installed["hooks"]["Stop"][0], original["hooks"]["Stop"][0]);
    assert_eq!(installed["hooks"]["Stop"].as_array().unwrap().len(), 2);
    assert!(external::enabled(&f.root));
    let backups: Vec<_> = fs::read_dir(&f.home)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("fay-backup"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(backups[0].path()).unwrap(), bytes);
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).unwrap();
    assert_eq!(read_settings(&f.home), installed);
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), false).unwrap();
    let disabled = read_settings(&f.home);
    assert_eq!(disabled["hooks"]["Stop"], original["hooks"]["Stop"]);
    assert_eq!(
        disabled["hooks"]["PermissionRequest"],
        original["hooks"]["PermissionRequest"]
    );
    assert!(!external::enabled(&f.root));
    assert!(!disabled.to_string().contains("--external-claude-event"));
}

#[test]
fn disabling_also_ignores_cached_hooks_and_pending_events() {
    let f = Fixture::new();
    let store = Arc::new(Store::open(&f.root).unwrap());
    external::record(&f.root, &f.home, &f.payload("Stop").to_string()).unwrap();
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), false).unwrap();
    external::record(&f.root, &f.home, &f.waiting_payload().to_string()).unwrap();
    let monitor = Monitor::new(store.clone()).unwrap();
    let (through, events) = monitor.pending().unwrap();
    assert!(through > 0);
    assert!(events.is_empty());
    assert_eq!(store.external_events().unwrap().len(), 1);
    store.save_external(&[], through).unwrap();
    assert!(store.external_events().unwrap().is_empty());
}

#[test]
fn invalid_or_disabled_settings_are_not_rewritten() {
    let f = Fixture::new();
    let path = f.home.join("settings.json");
    for bytes in [
        b"{invalid".as_slice(),
        br#"{"disableAllHooks":true}"#,
        br#"{"hooks":{"Stop":{}}}"#,
    ] {
        fs::write(&path, bytes).unwrap();
        assert!(external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn hook_writers_enqueue_concurrently_without_losing_events() {
    let f = Fixture::new();
    let store = Store::open(&f.root).unwrap();
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let root = f.root.clone();
            let home = f.home.clone();
            let payload = f.payload("Stop").to_string();
            std::thread::spawn(move || external::record(&root, &home, &payload).unwrap())
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    let rows = store.external_events().unwrap();
    assert_eq!(rows.len(), 8);
    assert!(rows.windows(2).all(|w| w[0].0 < w[1].0));
}

#[test]
fn installing_removes_hooks_left_by_deleted_fay_data_directories() {
    let f = Fixture::new();
    let live = f.root.parent().unwrap().join("other fay/bin/fay-hook");
    fs::create_dir_all(live.parent().unwrap()).unwrap();
    fs::write(&live, "").unwrap();
    let hook = |helper: &str| json!({"hooks":[{"type":"command","command":format!("'{helper}' --external-claude-event '/x' '/y'")}]});
    fs::create_dir_all(&f.home).unwrap();
    fs::write(
        f.home.join("settings.json"),
        serde_json::to_vec(&json!({"hooks":{"Stop":[
            hook("/tmp/deleted fay/bin/fay-hook"),
            hook(live.to_str().unwrap()),
            {"hooks":[{"type":"command","command":"echo unrelated"}]}
        ]}}))
        .unwrap(),
    )
    .unwrap();
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).unwrap();
    let commands: Vec<String> = read_settings(&f.home)["hooks"]["Stop"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|entry| entry["hooks"].as_array().unwrap().clone())
        .map(|hook| hook["command"].as_str().unwrap().to_string())
        .collect();
    assert!(
        !commands.iter().any(|c| c.contains("deleted fay")),
        "{commands:?}"
    );
    assert!(
        commands.iter().any(|c| c.contains("other fay")),
        "another live Fay keeps its hook"
    );
    assert!(commands.iter().any(|c| c == "echo unrelated"));
    assert!(
        commands.iter().any(|c| c.contains("Fay data")),
        "this Fay's own hook is installed"
    );
}

#[test]
fn only_the_default_data_directory_installs_hooks_without_being_asked() {
    let f = Fixture::new();
    assert!(!external::enabled_on_launch(&f.root));
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).unwrap();
    assert!(
        external::enabled_on_launch(&f.root),
        "an explicit choice is kept"
    );
}

#[test]
fn relaunching_keeps_an_identical_hook_helper_and_replaces_a_changed_one() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new();
    let helper = f.root.join("bin/fay-hook");
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).unwrap();
    let first = fs::metadata(&helper).unwrap().ino();
    external::configure(&f.root, &f.home, Path::new("/usr/bin/true"), true).unwrap();
    assert_eq!(fs::metadata(&helper).unwrap().ino(), first);
    external::configure(&f.root, &f.home, Path::new("/usr/bin/false"), true).unwrap();
    assert_eq!(
        fs::read(&helper).unwrap(),
        fs::read("/usr/bin/false").unwrap()
    );
    let settings = read_settings(&f.home);
    assert_eq!(
        settings["hooks"]["UserPromptSubmit"][0]["hooks"][0]["timeout"],
        10
    );
}

#[test]
fn an_esc_interrupt_after_the_last_hook_ends_the_turn_but_an_older_one_does_not() {
    let f = Fixture::new();
    f.write_history();
    let append = |line: Value| {
        let mut text = fs::read_to_string(&f.transcript).unwrap();
        text.push_str(&(line.to_string() + "\n"));
        fs::write(&f.transcript, text).unwrap();
    };
    let marker = |text: &str| json!({"type":"user","sessionId":f.id,"message":{"role":"user","content":[{"type":"text","text":text}]}});

    let running = f.event("PostToolUse");
    assert!(!external::interrupted_after(
        &f.transcript,
        running.transcript_len
    ));
    append(marker("[Request interrupted by user]"));
    append(json!({"type":"file-history-snapshot"}));
    assert!(
        external::interrupted_after(&f.transcript, running.transcript_len),
        "Esc after the last hook leaves only the marker behind"
    );

    let next_prompt = f.event("UserPromptSubmit");
    assert!(
        !external::interrupted_after(&f.transcript, next_prompt.transcript_len),
        "a new prompt whose hook fires before Claude writes it is still running"
    );
    append(json!({"type":"user","sessionId":f.id,"message":{"content":"继续"}}));
    append(marker("[Request interrupted by user for tool use]"));
    assert!(external::interrupted_after(
        &f.transcript,
        next_prompt.transcript_len
    ));
}
