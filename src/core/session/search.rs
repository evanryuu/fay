//! Index user and assistant text from native conversations, verifying session identity.
use crate::{
    session::task::{AgentKind, Task},
    storage::store::Store,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    time::Duration,
};

/// Recover a first-turn Codex identity after its process stops but before archiving.
pub fn capture_session(root: &Path, task: &mut Task) -> Result<()> {
    if task.agent() != AgentKind::Codex
        || task.imported()
        || task.session().is_some()
        || task.uses_existing_directory()
    {
        return Ok(());
    }
    let Some(connection) = codex_database(root, task)? else {
        return Ok(());
    };
    let mut schema = connection.prepare("PRAGMA table_info(threads)")?;
    let columns: BTreeSet<String> = schema
        .query_map([], |row| row.get(1))?
        .collect::<rusqlite::Result<_>>()?;
    let thread_source = if columns.contains("thread_source") {
        "COALESCE(thread_source,'')"
    } else {
        "''"
    };
    let mut statement = connection.prepare(&format!(
        "SELECT id,cwd FROM threads WHERE source='cli' AND {thread_source} IN ('','user')"
    ))?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut candidates = BTreeSet::new();
    for row in rows {
        let (id, cwd) = row?;
        if uuid::Uuid::parse_str(&id).is_ok() && same_directory(Path::new(&cwd), task.worktree()) {
            candidates.insert(id);
        }
    }
    anyhow::ensure!(
        candidates.len() <= 1,
        "同一工作目录存在多个 Codex 主会话，无法确定当前任务的会话 ID"
    );
    if let Some(session) = candidates.into_iter().next() {
        task.set_session(session);
    }
    Ok(())
}

pub fn index_task(store: &Store, task: &Task) -> Result<()> {
    let fingerprint = task.transcript().and_then(|path| {
        let metadata = fs::metadata(path).ok()?;
        Some(format!(
            "{}:{}:{}",
            path.display(),
            metadata.len(),
            metadata
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos()
        ))
    });
    if let Some(fingerprint) = &fingerprint
        && store.transcript_is_current(task.id(), fingerprint)?
    {
        return Ok(());
    }
    if let Some(body) = conversation(store.root(), task, true)? {
        store.index_conversation(task.id(), &body.text)?;
        if let Some(fingerprint) = fingerprint {
            store.mark_transcript_current(task.id(), &fingerprint)?;
        }
    }
    Ok(())
}

/// A local excerpt, not a generated claim about what the agent accomplished.
pub fn brief(text: &str) -> String {
    let mut text = text
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches(['#', '>', '-', '*', '`'])
                .trim()
        })
        .filter(|line| !line.is_empty())
        .flat_map(str::split_whitespace)
        .enumerate()
        .flat_map(|(index, word)| {
            std::iter::once(' ')
                .take(usize::from(index > 0))
                .chain(word.chars())
        })
        .take(121)
        .collect::<String>();
    if text.chars().count() > 120 {
        text.pop();
        text.push('…');
    }
    text
}

pub fn preview_task(root: &Path, task: &Task) -> Result<Option<String>> {
    Ok(conversation(root, task, false)?.and_then(|body| body.preview))
}

/// 最近一条助手回复的全文；preview_task 只给截断后的摘要
pub fn last_reply(root: &Path, task: &Task) -> Result<Option<String>> {
    Ok(conversation(root, task, false)?.and_then(|body| body.reply))
}

#[derive(Default)]
struct Conversation {
    text: String,
    preview: Option<String>,
    reply: Option<String>,
}

fn home(variable: &str, default: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(default)
        })
}

fn same_directory(a: &Path, b: &Path) -> bool {
    a.canonicalize().unwrap_or_else(|_| a.to_path_buf())
        == b.canonicalize().unwrap_or_else(|_| b.to_path_buf())
}

fn codex_database(root: &Path, task: &Task) -> Result<Option<Connection>> {
    let context = root
        .join("sessions")
        .join(task.id())
        .join(format!("events-{}.context.json", task.run()));
    let context: Value = fs::read(context)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let home = context["codex_home"]
        .as_str()
        .map(PathBuf::from)
        .or_else(|| task.agent_home().map(Path::to_path_buf))
        .unwrap_or_else(|| home("CODEX_HOME", ".codex"));
    if !home.exists() {
        return Ok(None);
    }
    let database = fs::read_dir(home)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let version: u32 = name
                .to_str()?
                .strip_prefix("state_")?
                .strip_suffix(".sqlite")?
                .parse()
                .ok()?;
            Some((version, entry.path()))
        })
        .max_by_key(|(version, _)| *version);
    let Some((_, database)) = database else {
        return Ok(None);
    };
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    connection.busy_timeout(Duration::from_millis(200))?;
    Ok(Some(connection))
}

/// 一个 Claude 会话的全部记录文件；用过 /clear 的会话有好几份
fn claude_transcripts(root: &Path, task: &Task) -> Result<Vec<PathBuf>> {
    let id = task.session().unwrap_or(task.id());
    uuid::Uuid::parse_str(id).context("Claude 会话 ID 无效")?;
    let mut sessions = BTreeSet::from([id.to_owned(), task.id().to_owned()]);
    if let Ok(entries) = fs::read_dir(root.join("sessions").join(task.id())) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("events-") || !name.ends_with(".jsonl") {
                continue;
            }
            let file = fs::File::open(entry.path())?;
            for line in BufReader::new(file).lines() {
                let value: Value = serde_json::from_str(&line?).unwrap_or(Value::Null);
                if let Some(session) = value["session"].as_str()
                    && uuid::Uuid::parse_str(session).is_ok()
                {
                    sessions.insert(session.to_owned());
                }
            }
        }
    }
    let projects = task
        .agent_home()
        .map_or_else(|| home("CLAUDE_CONFIG_DIR", ".claude"), Path::to_path_buf)
        .join("projects");
    if !projects.exists() {
        return Ok(vec![]);
    }
    let mut paths = vec![];
    for entry in fs::read_dir(projects)? {
        let directory = entry?.path();
        for session in &sessions {
            let path = directory.join(format!("{session}.jsonl"));
            if path.is_file() {
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

/// Claude 会话的记录文件，包括导入会话自己指明的那一份；其他 Agent 返回空
pub fn claude_files(root: &Path, task: &Task) -> Result<Vec<PathBuf>> {
    match (task.agent(), task.transcript()) {
        (AgentKind::Claude, Some(path)) => Ok(vec![path.to_path_buf()]),
        (AgentKind::Claude, None) => claude_transcripts(root, task),
        _ => Ok(vec![]),
    }
}

fn conversation(root: &Path, task: &Task, include_text: bool) -> Result<Option<Conversation>> {
    // Multiple native threads can share an existing directory. Wait for this task's ID.
    if task.agent() == AgentKind::Codex
        && task.uses_existing_directory()
        && task.session().is_none()
    {
        return Ok(None);
    }
    if let Some(path) = task.transcript() {
        if !path.is_file() {
            anyhow::bail!("原始会话记录缺失");
        }
        return read_transcript(
            path,
            task.agent(),
            // Imported native sessions can resume in a new directory. Their explicit
            // transcript and native ID identify them independently of the original cwd.
            (!(task.imported()
                && task.session().is_some()
                && matches!(task.agent(), AgentKind::Claude | AgentKind::Codex)))
            .then_some(task.worktree()),
            task.session().unwrap_or(task.id()),
            include_text,
        );
    }
    let paths = match task.agent() {
        AgentKind::Claude => claude_transcripts(root, task)?,
        AgentKind::Codex => {
            let Some(connection) = codex_database(root, task)? else {
                return Ok(None);
            };
            let mut statement = connection.prepare(
                "SELECT cwd,rollout_path FROM threads WHERE source='cli' AND (?1 IS NULL OR id=?1)",
            )?;
            let rows = statement.query_map([task.session()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut paths = vec![];
            for row in rows {
                let (cwd, path) = row?;
                if same_directory(Path::new(&cwd), task.worktree()) {
                    paths.push(PathBuf::from(path));
                }
            }
            paths
        }
        AgentKind::Pi => vec![
            root.join("sessions")
                .join(task.id())
                .join("pi-session.jsonl"),
        ],
    };
    let paths = if include_text {
        paths
    } else {
        // Follow the current native session when one is known. Otherwise use the
        // most recently written file, rather than filesystem enumeration order.
        let current = task.session().and_then(|session| {
            paths
                .iter()
                .find(|path| path.file_stem().and_then(|name| name.to_str()) == Some(session))
        });
        current
            .cloned()
            .or_else(|| {
                paths.into_iter().max_by_key(|path| {
                    fs::metadata(path)
                        .and_then(|metadata| metadata.modified())
                        .ok()
                })
            })
            .into_iter()
            .collect()
    };
    let mut result = Conversation::default();
    let mut found = false;
    for path in paths {
        if !path.exists() {
            continue;
        }
        if let Some(body) = read_transcript(
            &path,
            task.agent(),
            Some(task.worktree()),
            if task.agent() == AgentKind::Claude {
                path.file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("")
            } else {
                task.session().unwrap_or(task.id())
            },
            include_text,
        )? {
            if include_text {
                result.text.push_str(&body.text);
                result.text.push('\n');
            }
            if body.preview.is_some() {
                result.preview = body.preview;
                result.reply = body.reply;
            }
            found = true;
        }
    }
    // Keep the saved index if a CLI file is absent or was rotated away.
    Ok(found.then_some(result))
}

fn read_transcript(
    path: &Path,
    kind: AgentKind,
    cwd: Option<&Path>,
    session: &str,
    include_text: bool,
) -> Result<Option<Conversation>> {
    let file = fs::File::open(path)?;
    let mut matched = false;
    let mut result = Conversation::default();
    for line in BufReader::new(file).lines() {
        let line = line?;
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let identity = match kind {
            AgentKind::Claude => value["sessionId"] == session && value["isSidechain"] != true,
            AgentKind::Codex => {
                value["type"] == "session_meta"
                    && value["payload"]["id"].as_str() == Some(session)
                    && value["payload"]["source"]
                        .as_str()
                        .is_some_and(crate::session::history::primary_codex_source)
            }
            AgentKind::Pi => value["type"] == "session",
        };
        let directory = if kind == AgentKind::Codex {
            &value["payload"]["cwd"]
        } else {
            &value["cwd"]
        };
        if identity
            && cwd.is_none_or(|cwd| {
                directory
                    .as_str()
                    .is_some_and(|directory| same_directory(Path::new(directory), cwd))
            })
        {
            matched = true;
        }
        // Keep message boundaries for the preview, while retaining the existing
        // search text format. Preview-only reads never accumulate the full log.
        let mut text = String::new();
        match kind {
            AgentKind::Claude if value["sessionId"] == session && value["isSidechain"] != true => {
                if matches!(value["type"].as_str(), Some("user" | "assistant"))
                    && value["isMeta"] != true
                {
                    append_message(&mut text, &value["message"]);
                }
            }
            AgentKind::Pi if value["type"] == "message" => {
                append_message(&mut text, &value["message"])
            }
            AgentKind::Codex if value["type"] == "event_msg" => {
                let payload = &value["payload"];
                match payload["type"].as_str() {
                    Some("user_message" | "agent_message") => {
                        if let Some(message) = payload["message"].as_str() {
                            text.push_str(message);
                            text.push('\n');
                        }
                    }
                    Some("item_completed") => {
                        let item = &payload["item"];
                        if matches!(item["type"].as_str(), Some("UserMessage" | "AgentMessage")) {
                            append_content(&mut text, &item["content"]);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        let preview = brief(&text);
        let assistant = match kind {
            AgentKind::Claude => value["type"] == "assistant",
            AgentKind::Pi => value["message"]["role"] == "assistant",
            AgentKind::Codex => {
                value["payload"]["type"] == "agent_message"
                    || (value["payload"]["type"] == "item_completed"
                        && value["payload"]["item"]["type"] == "AgentMessage")
            }
        };
        if assistant && !preview.is_empty() {
            result.preview = Some(preview);
            result.reply = Some(text.trim().to_owned());
        }
        if include_text {
            result.text.push_str(&text);
        }
    }
    Ok(matched.then_some(result))
}

fn append_message(text: &mut String, message: &Value) {
    if matches!(message["role"].as_str(), Some("user" | "assistant")) {
        append_content(text, &message["content"]);
    }
}
fn append_content(text: &mut String, content: &Value) {
    if let Some(value) = content.as_str() {
        text.push_str(value);
        text.push('\n');
    }
    if let Some(parts) = content.as_array() {
        for part in parts {
            if matches!(part["type"].as_str(), Some("text" | "Text"))
                && let Some(value) = part["text"].as_str()
            {
                text.push_str(value);
                text.push('\n');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pending_codex_task(root: &Path) -> (Task, Connection) {
        let worktree = root.join("worktree");
        let codex_home = root.join("codex");
        fs::create_dir_all(&worktree).unwrap();
        fs::create_dir_all(&codex_home).unwrap();
        let mut task = Task::new(
            "首次 Codex 任务".into(),
            "继续处理需求".into(),
            worktree.clone(),
            AgentKind::Codex,
            "codex".into(),
        );
        task.set_worktree(worktree);
        task.start();
        let run_root = root.join("sessions").join(task.id());
        fs::create_dir_all(&run_root).unwrap();
        fs::write(
            run_root.join(format!("events-{}.context.json", task.run())),
            json!({"codex_home":codex_home}).to_string(),
        )
        .unwrap();
        let db = Connection::open(codex_home.join("state_5.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY,source TEXT,cwd TEXT,rollout_path TEXT,thread_source TEXT);").unwrap();
        (task, db)
    }

    fn add_codex_session(
        db: &Connection,
        task: &Task,
        source: &str,
        thread_source: &str,
    ) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let path = task.worktree().join(format!("{id}.jsonl"));
        fs::write(
            &path,
            format!(
                "{}\n{}\n",
                json!({"type":"session_meta","payload":{"id":id,"source":source,"cwd":task.worktree()}}),
                json!({"type":"event_msg","payload":{"type":"agent_message","message":"尚未完成首轮的独有正文"}}),
            ),
        )
        .unwrap();
        db.execute(
            "INSERT INTO threads VALUES(?1,?2,?3,?4,?5)",
            rusqlite::params![
                id,
                source,
                task.worktree().to_str().unwrap(),
                path.to_str().unwrap(),
                thread_source
            ],
        )
        .unwrap();
        id
    }

    #[test]
    fn existing_directory_codex_does_not_claim_old_sessions_before_identity() {
        for count in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path()).unwrap();
            let (task, db) = pending_codex_task(dir.path());
            let mut value = serde_json::to_value(task).unwrap();
            value["existing_directory"] = json!(true);
            let mut task: Task = serde_json::from_value(value).unwrap();
            for _ in 0..count {
                add_codex_session(&db, &task, "cli", "user");
            }
            capture_session(dir.path(), &mut task).unwrap();
            assert!(
                task.session().is_none(),
                "must not claim any of {count} old threads"
            );
            index_task(&store, &task).unwrap();
            assert!(store.conversation_text(task.id()).unwrap().is_none());
            assert!(preview_task(dir.path(), &task).unwrap().is_none());
        }
    }

    #[test]
    fn existing_directory_codex_without_identity_does_not_scan_shared_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (task, db) = pending_codex_task(dir.path());
        let mut value = serde_json::to_value(task).unwrap();
        value["existing_directory"] = json!(true);
        let task: Task = serde_json::from_value(value).unwrap();
        // No identity means the shared history must not be queried at all.
        db.execute_batch("DROP TABLE threads").unwrap();
        index_task(&store, &task).unwrap();
        assert!(store.conversation_text(task.id()).unwrap().is_none());
        assert!(preview_task(dir.path(), &task).unwrap().is_none());
    }

    #[test]
    fn existing_directory_codex_indexes_only_its_explicit_native_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (task, db) = pending_codex_task(dir.path());
        let mut value = serde_json::to_value(task).unwrap();
        value["existing_directory"] = json!(true);
        let mut task: Task = serde_json::from_value(value).unwrap();
        let old = add_codex_session(&db, &task, "cli", "user");
        let current = add_codex_session(&db, &task, "cli", "user");
        for (id, body) in [
            (&old, "other conversation only"),
            (&current, "this conversation only"),
        ] {
            fs::write(task.worktree().join(format!("{id}.jsonl")), format!("{}\n{}\n",
                json!({"type":"session_meta","payload":{"id":id,"source":"cli","cwd":task.worktree()}}),
                json!({"type":"event_msg","payload":{"type":"agent_message","message":body}}))).unwrap();
        }
        task.set_session(current.clone());
        capture_session(dir.path(), &mut task).unwrap();
        assert_eq!(task.session(), Some(current.as_str()));
        index_task(&store, &task).unwrap();
        assert_eq!(
            store.conversation_text(task.id()).unwrap().as_deref(),
            Some("this conversation only\n\n")
        );
        assert_eq!(
            preview_task(dir.path(), &task).unwrap().as_deref(),
            Some("this conversation only")
        );
    }

    #[test]
    fn first_codex_turn_keeps_its_native_identity_and_body_before_completion() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (mut task, db) = pending_codex_task(dir.path());
        let native_id = add_codex_session(&db, &task, "cli", "user");
        assert!(task.session().is_none());
        capture_session(dir.path(), &mut task).unwrap();
        assert_eq!(task.session(), Some(native_id.as_str()));
        store.save(&task).unwrap();
        index_task(&store, &task).unwrap();
        assert_eq!(
            store.conversation_text(task.id()).unwrap().as_deref(),
            Some("尚未完成首轮的独有正文\n\n")
        );

        // Native discovery must recognize the same session after Fay stores its identity.
        let mut imported = task.clone();
        imported.id = uuid::Uuid::new_v4().to_string();
        imported.imported = true;
        imported.agent_home = Some(dir.path().join("codex"));
        assert_eq!(store.import_conversations(&[(imported, 100)]).unwrap(), 0);
        let saved = store.load().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].id(), task.id());
        assert_eq!(saved[0].session(), Some(native_id.as_str()));
        assert_eq!(store.search("独有正文").unwrap().len(), 1);
    }

    #[test]
    fn capture_ignores_auxiliary_and_other_worktree_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let (mut task, db) = pending_codex_task(dir.path());
        for (source, thread_source) in [
            ("cli", "title_generation"),
            ("cli", "subagent"),
            ("cli", "guardian_review"),
            ("cli", "memory_consolidation"),
            ("subagent", "user"),
            ("vscode", "user"),
            ("exec", "user"),
        ] {
            add_codex_session(&db, &task, source, thread_source);
        }
        let mut other = task.clone();
        other.set_worktree(dir.path().join("other-worktree"));
        fs::create_dir_all(other.worktree()).unwrap();
        add_codex_session(&db, &other, "cli", "user");
        capture_session(dir.path(), &mut task).unwrap();
        assert!(task.session().is_none(), "no main session has been created");

        let native_id = add_codex_session(&db, &task, "cli", "user");
        capture_session(dir.path(), &mut task).unwrap();
        assert_eq!(task.session(), Some(native_id.as_str()));
    }

    #[test]
    fn capture_rejects_multiple_main_sessions_without_choosing_one() {
        let dir = tempfile::tempdir().unwrap();
        let (mut task, db) = pending_codex_task(dir.path());
        capture_session(dir.path(), &mut task).unwrap();
        assert!(task.session().is_none());
        add_codex_session(&db, &task, "cli", "user");
        add_codex_session(&db, &task, "cli", "user");
        let error = capture_session(dir.path(), &mut task).unwrap_err();
        assert!(error.to_string().contains("多个 Codex 主会话"));
        assert!(task.session().is_none());
    }

    #[test]
    fn capture_preserves_known_and_imported_identities() {
        let dir = tempfile::tempdir().unwrap();
        let (task, db) = pending_codex_task(dir.path());
        add_codex_session(&db, &task, "cli", "user");
        let known_id = uuid::Uuid::new_v4().to_string();
        let mut known = task.clone();
        known.set_session(known_id.clone());
        capture_session(dir.path(), &mut known).unwrap();
        assert_eq!(known.session(), Some(known_id.as_str()));

        let mut imported = task.clone();
        imported.imported = true;
        capture_session(dir.path(), &mut imported).unwrap();
        assert!(imported.session().is_none());

        let mut claude = task;
        claude.agent = AgentKind::Claude;
        capture_session(dir.path(), &mut claude).unwrap();
        assert!(claude.session().is_none());
    }

    #[test]
    fn capture_and_index_use_agent_home_when_the_current_run_has_no_context() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (mut task, db) = pending_codex_task(dir.path());
        let native_id = add_codex_session(&db, &task, "cli", "user");
        let codex_home = dir.path().join("codex");
        // An unreadable older state database must not shadow the newest one.
        fs::write(codex_home.join("state_4.sqlite"), "old database").unwrap();
        task.agent_home = Some(codex_home);
        task.start();
        capture_session(dir.path(), &mut task).unwrap();
        assert_eq!(task.session(), Some(native_id.as_str()));
        index_task(&store, &task).unwrap();
        assert!(store.conversation_text(task.id()).unwrap().is_some());
    }

    fn imported_task(directory: &Path, kind: AgentKind, body: &str) -> Task {
        let mut task = Task::new(
            "历史会话".into(),
            "导入历史".into(),
            directory.to_path_buf(),
            kind,
            kind.executable().into(),
        );
        let session = uuid::Uuid::new_v4().to_string();
        let path = directory.join(format!("{session}.jsonl"));
        let records = match kind {
            AgentKind::Claude => vec![
                json!({"type":"user","sessionId":session,"cwd":directory,"message":{"role":"user","content":body}}),
            ],
            AgentKind::Codex => vec![
                json!({"type":"session_meta","payload":{"id":session,"source":"vscode","cwd":directory}}),
                json!({"type":"event_msg","payload":{"type":"agent_message","message":body}}),
            ],
            AgentKind::Pi => unreachable!("Only Claude Code and Codex history is imported"),
        };
        fs::write(
            &path,
            records
                .iter()
                .map(|record| format!("{record}\n"))
                .collect::<String>(),
        )
        .unwrap();
        task.set_session(session);
        task.set_worktree(directory.to_path_buf());
        task.imported = true;
        task.transcript = Some(path);
        task
    }

    #[test]
    fn imported_search_returns_only_the_session_owning_the_matching_body() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for kind in [AgentKind::Claude, AgentKind::Codex] {
            let first_body = format!("{} 第一段独有正文", kind.label());
            let second_body = format!("{} 第二段独有正文", kind.label());
            let first = imported_task(dir.path(), kind, &first_body);
            let second = imported_task(dir.path(), kind, &second_body);
            store
                .import_conversations(&[(first.clone(), 100), (second.clone(), 200)])
                .unwrap();
            index_task(&store, &first).unwrap();
            index_task(&store, &second).unwrap();
            for (query, task) in [(first_body, &first), (second_body, &second)] {
                let found = store.search(&query).unwrap();
                assert_eq!(found.len(), 1, "{kind:?}");
                assert_eq!(found[0].0.id(), task.id());
            }
            let mut wrong_source = first.clone();
            wrong_source.transcript = second.transcript.clone();
            index_task(&store, &wrong_source).unwrap();
            let found = store
                .search(&format!("{} 第二段独有正文", kind.label()))
                .unwrap();
            assert_eq!(
                found.len(),
                1,
                "wrong native ID must not replace the first body"
            );
            assert_eq!(found[0].0.id(), second.id());
        }
    }

    #[test]
    fn imported_transcripts_remain_searchable_after_the_session_directory_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for kind in [AgentKind::Claude, AgentKind::Codex] {
            let body = format!("{} 迁移目录之前的正文", kind.label());
            let mut task = imported_task(dir.path(), kind, &body);
            task.set_worktree(dir.path().join("moved-repository"));
            store.save(&task).unwrap();
            index_task(&store, &task).unwrap();
            let found = store.search(&body).unwrap();
            assert_eq!(found.len(), 1, "{kind:?}");
            assert_eq!(found[0].0.id(), task.id());
        }
    }

    #[test]
    fn moved_imported_transcripts_still_require_the_exact_native_session_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for kind in [AgentKind::Claude, AgentKind::Codex] {
            let body = format!("{} 其他会话的正文", kind.label());
            let mut task = imported_task(dir.path(), kind, &body);
            task.set_worktree(dir.path().join("moved-repository"));
            task.set_session(uuid::Uuid::new_v4().to_string());
            store.save(&task).unwrap();
            index_task(&store, &task).unwrap();
            assert!(store.search(&body).unwrap().is_empty(), "{kind:?}");
        }
    }

    #[test]
    fn fay_created_tasks_still_require_the_transcript_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for kind in [AgentKind::Claude, AgentKind::Codex] {
            let body = format!("{} 其他目录的正文", kind.label());
            let mut task = imported_task(dir.path(), kind, &body);
            task.imported = false;
            task.set_worktree(dir.path().join("another-worktree"));
            store.save(&task).unwrap();
            index_task(&store, &task).unwrap();
            assert!(store.search(&body).unwrap().is_empty(), "{kind:?}");
        }
    }

    #[test]
    fn missing_native_file_keeps_the_last_saved_body_searchable_after_reopening() {
        let dir = tempfile::tempdir().unwrap();
        for kind in [AgentKind::Claude, AgentKind::Codex] {
            let store = Store::open(dir.path()).unwrap();
            let body = format!("{} 归档后仍可检索的正文", kind.label());
            let task = imported_task(dir.path(), kind, &body);
            store.import_conversations(&[(task.clone(), 100)]).unwrap();
            index_task(&store, &task).unwrap();
            // This is a temporary fixture owned by the test, not a native user transcript.
            fs::remove_file(task.transcript().unwrap()).unwrap();
            assert!(index_task(&store, &task).is_err());
            drop(store);
            let reopened = Store::open(dir.path()).unwrap();
            let found = reopened.search(&body).unwrap();
            assert_eq!(found.len(), 1, "{kind:?}");
            assert_eq!(found[0].0.id(), task.id());
        }
    }

    #[test]
    fn native_formats_index_visible_messages_and_exclude_tools_and_other_worktrees() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.jsonl");
        let session = uuid::Uuid::new_v4().to_string();
        for kind in AgentKind::ALL {
            let records = match kind {
                AgentKind::Claude => vec![
                    json!({"type":"user","sessionId":session,"cwd":dir.path(),"message":{"role":"user","content":"查找中文"}}),
                    json!({"type":"assistant","sessionId":session,"message":{"role":"assistant","content":[{"type":"text","text":"完成答案"},{"type":"tool_use","text":"SECRET_TOOL"}]}}),
                    json!({"type":"assistant","sessionId":session,"isSidechain":true,"message":{"role":"assistant","content":"SECRET_CHILD"}}),
                ],
                AgentKind::Codex => vec![
                    json!({"type":"session_meta","payload":{"id":session,"source":"cli","cwd":dir.path()}}),
                    json!({"type":"response_item","payload":{"role":"user","content":[{"type":"input_text","text":"SECRET_INSTRUCTIONS"}]}}),
                    json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"查找中文"}]}}}),
                    json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","content":[{"type":"Text","text":"完成答案"}]}}}),
                ],
                AgentKind::Pi => vec![
                    json!({"type":"session","cwd":dir.path()}),
                    json!({"type":"message","message":{"role":"user","content":"查找中文"}}),
                    json!({"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"完成答案"}]}}),
                    json!({"type":"message","message":{"role":"toolResult","content":[{"type":"text","text":"SECRET_TOOL"}]}}),
                ],
            };
            fs::write(
                &path,
                records
                    .iter()
                    .map(|v| v.to_string() + "\n")
                    .collect::<String>()
                    + "{partial",
            )
            .unwrap();
            let body = read_transcript(&path, kind, Some(dir.path()), &session, true)
                .unwrap()
                .unwrap();
            let text = body.text;
            assert!(
                text.contains("查找中文") && text.contains("完成答案"),
                "{kind:?}"
            );
            assert!(!text.contains("SECRET"), "{text}");
            let preview = read_transcript(&path, kind, Some(dir.path()), &session, false)
                .unwrap()
                .unwrap();
            assert_eq!(preview.preview.as_deref(), Some("完成答案"), "{kind:?}");
            assert!(preview.text.is_empty());
            assert!(
                read_transcript(
                    &path,
                    kind,
                    Some(Path::new("/other-worktree")),
                    &session,
                    true
                )
                .unwrap()
                .is_none()
            );
        }
    }

    #[test]
    fn latest_reply_ignores_later_user_messages_without_losing_search_text() {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path();
        let session = uuid::Uuid::new_v4().to_string();
        for kind in AgentKind::ALL {
            let (header, reply, user) = match kind {
                AgentKind::Claude => (
                    json!({"type":"user","sessionId":session,"cwd":cwd,"message":{"role":"user","content":"开始任务"}}),
                    json!({"type":"assistant","sessionId":session,"message":{"role":"assistant","content":"已完成测试，等待你检查。"}}),
                    json!({"type":"user","sessionId":session,"message":{"role":"user","content":"用户的新问题"}}),
                ),
                AgentKind::Codex => (
                    json!({"type":"session_meta","payload":{"id":session,"cwd":cwd,"source":"cli"}}),
                    json!({"type":"event_msg","payload":{"type":"agent_message","message":"已完成测试，等待你检查。"}}),
                    json!({"type":"event_msg","payload":{"type":"user_message","message":"用户的新问题"}}),
                ),
                AgentKind::Pi => (
                    json!({"type":"session","cwd":cwd}),
                    json!({"type":"message","message":{"role":"assistant","content":"已完成测试，等待你检查。"}}),
                    json!({"type":"message","message":{"role":"user","content":"用户的新问题"}}),
                ),
            };
            let path = cwd.join(format!("{kind:?}.jsonl"));
            fs::write(&path, format!("{header}\n{reply}\n{user}\n")).unwrap();
            let body = read_transcript(&path, kind, Some(cwd), &session, true)
                .unwrap()
                .unwrap();
            assert_eq!(
                body.preview.as_deref(),
                Some("已完成测试，等待你检查。"),
                "{kind:?}"
            );
            assert!(body.text.contains("用户的新问题"));
            fs::write(&path, format!("{header}\n{user}\n")).unwrap();
            assert!(
                read_transcript(&path, kind, Some(cwd), &session, false)
                    .unwrap()
                    .unwrap()
                    .preview
                    .is_none()
            );
        }
    }

    #[test]
    fn brief_compacts_visible_text_without_breaking_chinese() {
        assert_eq!(
            brief("## 已修复登录\n\n- 沿用本机配置。"),
            "已修复登录 沿用本机配置。"
        );
        assert_eq!(brief(" \n\t"), "");
        assert_eq!(brief(&"中".repeat(120)), "中".repeat(120));
        assert_eq!(brief(&"🐶".repeat(150)), format!("{}…", "🐶".repeat(120)));
    }

    #[test]
    fn preview_changes_when_the_native_conversation_receives_a_new_message() {
        let dir = tempfile::tempdir().unwrap();
        let task = imported_task(dir.path(), AgentKind::Claude, "旧回复");
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(task.transcript().unwrap())
            .unwrap();
        let previous = json!({"type":"assistant","sessionId":task.session(),"message":{"role":"assistant","content":"旧回复"}});
        writeln!(file, "{previous}").unwrap();
        assert_eq!(
            preview_task(dir.path(), &task).unwrap().as_deref(),
            Some("旧回复")
        );
        let record = json!({"type":"assistant","sessionId":task.session(),"message":{"role":"assistant","content":"请确认是否保留未提交的文件。"}});
        writeln!(file, "{record}").unwrap();
        assert_eq!(
            preview_task(dir.path(), &task).unwrap().as_deref(),
            Some("请确认是否保留未提交的文件。")
        );
    }

    #[test]
    fn claude_preview_follows_the_current_session_instead_of_an_older_session() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("worktree");
        fs::create_dir(&worktree).unwrap();
        let mut task = Task::new(
            "任务名称".into(),
            "原任务描述".into(),
            worktree.clone(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.set_worktree(worktree.clone());
        let current = uuid::Uuid::new_v4().to_string();
        task.set_session(current.clone());
        // Use explicit transcripts for the two sessions to keep the test independent
        // of the machine's Claude configuration and history.
        let path = dir.path().join("history.jsonl");
        let records = [
            json!({"type":"assistant","sessionId":current,"cwd":worktree,"message":{"role":"assistant","content":"最新回复：配置已复用。"}}),
            json!({"type":"assistant","sessionId":task.id(),"cwd":worktree,"message":{"role":"assistant","content":"旧会话：请登录。"}}),
            json!({"type":"assistant","sessionId":current,"isSidechain":true,"message":{"role":"assistant","content":"SECRET_CHILD"}}),
        ];
        fs::write(
            &path,
            records
                .iter()
                .map(|v| v.to_string() + "\n")
                .collect::<String>(),
        )
        .unwrap();
        task.transcript = Some(path);
        assert_eq!(
            preview_task(dir.path(), &task).unwrap().as_deref(),
            Some("最新回复：配置已复用。")
        );
    }
}
