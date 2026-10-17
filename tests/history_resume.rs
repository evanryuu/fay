use serde_json::{Value, json};
use std::fs;

#[test]
fn resume_uses_the_last_primary_conversation_directory_not_startup_metadata() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let home = root.join("Claude home");
    let cwd = root.join("project/frontend");
    fs::create_dir_all(&cwd).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let transcript = home.join("projects/test").join(format!("{id}.jsonl"));
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let rows = [
        json!({"type":"attachment","sessionId":id,"cwd":root}),
        json!({"type":"user","sessionId":id,"cwd":root,"message":{"content":"initial task"}}),
        json!({"type":"assistant","sessionId":id,"cwd":cwd,"message":{"content":"project task"}}),
        json!({"type":"assistant","sessionId":id,"cwd":"/ignored-child","isSidechain":true}),
        json!({"type":"assistant","sessionId":"another-session","cwd":"/ignored-other"}),
        json!({"type":"system","sessionId":id,"cwd":root}),
        json!({"type":"attachment","sessionId":id,"cwd":root}),
    ];
    fs::write(
        &transcript,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let discovery = fay::session::history::discover_in(&home, &root.join("empty-codex")).unwrap();
    let task = &discovery.sessions()[0].0;
    assert_eq!(task.worktree(), cwd);
    let mut stale = task.clone();
    stale.set_worktree(root.to_path_buf());
    stale.refresh_history_metadata(task);
    assert_eq!(stale.worktree(), cwd);

    // A later real user message can intentionally switch back to an ordinary directory.
    let mut text = fs::read_to_string(&transcript).unwrap();
    text.push_str(&format!(
        "\n{}",
        json!({"type":"user","sessionId":id,"cwd":root,"message":{"content":"work here now"}})
    ));
    fs::write(&transcript, text).unwrap();
    let discovery = fay::session::history::discover_in(&home, &root.join("empty-codex")).unwrap();
    assert_eq!(discovery.sessions()[0].0.worktree(), root);
}
