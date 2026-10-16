use crate::task::{Status, Task};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub struct Store {
    connection: Mutex<Connection>,
    root: PathBuf,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        let connection = Connection::open(root.join("tasks.sqlite3"))?;
        connection.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY, body TEXT NOT NULL, updated INTEGER NOT NULL DEFAULT 0);")?;
        connection.execute_batch("CREATE TABLE IF NOT EXISTS conversations (task_id TEXT PRIMARY KEY, text TEXT NOT NULL);")?;
        connection.execute_batch("CREATE TABLE IF NOT EXISTS transcript_index (task_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL);")?;
        Ok(Self {
            connection: Mutex::new(connection),
            root: root.to_path_buf(),
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn save(&self, task: &Task) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "INSERT INTO tasks(id,body,updated) VALUES(?1,?2,unixepoch()) ON CONFLICT(id) DO UPDATE SET body=excluded.body,updated=excluded.updated",
            params![task.id(), serde_json::to_string(task)?],
        )?;
        Ok(())
    }
    pub fn load(&self) -> Result<Vec<Task>> {
        let connection = self.connection.lock().unwrap();
        let mut statement =
            connection.prepare("SELECT body,updated FROM tasks ORDER BY COALESCE(NULLIF(json_extract(body,'$.last_activity_ms'),0),updated*1000) DESC, rowid DESC")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        rows.map(|row| {
            let (body, updated) = row?;
            let mut task: Task =
                serde_json::from_str(&body).context("任务数据库包含无法读取的记录")?;
            if task.last_activity_ms == 0 {
                task.last_activity_ms = updated.saturating_mul(1000);
                task.activity_inferred = true;
            }
            if task.status().active() {
                let read = task.read;
                task.transition(Status::Interrupted);
                // Startup recovery is not a new agent event; keep the saved read state.
                task.read = read;
            }
            Ok(task)
        })
        .collect()
    }

    pub fn index_conversation(&self, id: &str, text: &str) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "INSERT INTO conversations(task_id,text) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET text=excluded.text WHERE text!=excluded.text",
            params![id, text],
        )?;
        Ok(())
    }

    pub fn conversation_text(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT text FROM conversations WHERE task_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Keep native identity stable and preserve live Fay state during repeated imports.
    pub fn import_conversations(&self, sessions: &[(Task, i64)]) -> Result<usize> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction()?;
        let mut existing: Vec<Task> = {
            let mut query = transaction.prepare("SELECT body FROM tasks")?;
            query
                .query_map([], |row| row.get::<_, String>(0))?
                .map(|row| Ok(serde_json::from_str(&row?)?))
                .collect::<Result<_>>()?
        };
        let mut inserted = 0;
        for (session, updated) in sessions {
            let mut session = session.clone();
            session.last_activity_ms = updated.saturating_mul(1000);
            if let Some(task) = existing.iter_mut().find(|task| {
                task.agent() == session.agent()
                    && task.session() == session.session()
                    && (!task.imported() || task.agent_home() == session.agent_home())
            }) {
                let before_activity = (task.last_activity_ms, task.activity_inferred);
                task.sync_history_activity(&session);
                let activity_changed =
                    before_activity != (task.last_activity_ms, task.activity_inferred);
                if task.imported() {
                    // A missing native directory cannot disprove its saved Git identity.
                    // Existing plain directories, however, must lose stale project grouping.
                    if session.repository.is_none()
                        && session.worktree.try_exists().is_ok_and(|exists| !exists)
                        && (session.worktree == task.worktree
                            || session.worktree.starts_with(task.checkout()))
                    {
                        if task.checkout.is_none() {
                            crate::history::resolve_locations(std::slice::from_mut(task));
                        }
                        session.repository = task.repository.clone();
                        session.checkout = task.checkout.clone();
                    }
                    task.refresh_history_metadata(&session);
                    transaction.execute(
                        "UPDATE tasks SET body=?2,updated=MAX(updated,?3) WHERE id=?1",
                        params![task.id(), serde_json::to_string(task)?, updated],
                    )?;
                } else if activity_changed {
                    transaction.execute(
                        "UPDATE tasks SET body=?2 WHERE id=?1",
                        params![task.id(), serde_json::to_string(task)?],
                    )?;
                }
            } else {
                transaction.execute(
                    "INSERT INTO tasks(id,body,updated) VALUES(?1,?2,?3)",
                    params![session.id(), serde_json::to_string(&session)?, updated],
                )?;
                existing.push(session);
                inserted += 1;
            }
        }
        transaction.commit()?;
        Ok(inserted)
    }

    pub fn transcript_is_current(&self, id: &str, fingerprint: &str) -> Result<bool> {
        Ok(self.connection.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM transcript_index WHERE task_id=?1 AND fingerprint=?2)",
            params![id, fingerprint],
            |row| row.get(0),
        )?)
    }

    pub fn mark_transcript_current(&self, id: &str, fingerprint: &str) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "INSERT INTO transcript_index VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET fingerprint=excluded.fingerprint",
            params![id, fingerprint])?;
        Ok(())
    }

    /// Literal, case-insensitive search across all saved Fay tasks, including stopped sessions.
    pub fn search(&self, query: &str) -> Result<Vec<(Task, String)>> {
        let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Ok(vec![]);
        }
        let connection = self.connection.lock().unwrap();
        let mut statement = connection.prepare(
            "SELECT tasks.body,COALESCE(conversations.text,'') FROM tasks LEFT JOIN conversations ON tasks.id=conversations.task_id ORDER BY COALESCE(NULLIF(json_extract(tasks.body,'$.last_activity_ms'),0),tasks.updated*1000) DESC,tasks.rowid DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut results = Vec::new();
        for row in rows {
            let (json, body) = row?;
            let task: Task = serde_json::from_str(&json)?;
            let content = format!("{}\n{}\n{}", task.title(), task.prompt(), body);
            let lowercase = content.to_lowercase();
            if words.iter().all(|word| lowercase.contains(word)) {
                let excerpt = content
                    .lines()
                    .find(|line| words.iter().any(|word| line.to_lowercase().contains(word)))
                    .unwrap_or(task.prompt());
                // Character indexing keeps snippets valid for Chinese and emoji.
                let chars: Vec<_> = excerpt.chars().collect();
                let lower = excerpt.to_lowercase();
                let byte = words
                    .iter()
                    .filter_map(|word| lower.find(word))
                    .min()
                    .unwrap_or(0);
                let at = lower[..byte].chars().count().min(chars.len());
                let start = at.saturating_sub(40);
                let end = (start + 180).min(chars.len());
                let excerpt = format!(
                    "{}{}{}",
                    if start > 0 { "…" } else { "" },
                    chars[start..end].iter().collect::<String>(),
                    if end < chars.len() { "…" } else { "" }
                );
                results.push((task, excerpt));
                if results.len() == 100 {
                    break;
                }
            }
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_and_archiving_do_not_promote_an_older_conversation() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let mut older = Task::new(
            "older".into(),
            "task".into(),
            "/older".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        let mut newer = Task::new(
            "newer".into(),
            "task".into(),
            "/newer".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        older.last_activity_ms = 1000;
        newer.last_activity_ms = 2000;
        store.save(&older).unwrap();
        store.save(&newer).unwrap();
        older.acknowledge();
        older.archive(crate::task::Closure::Archived);
        store.save(&older).unwrap();
        assert_eq!(store.load().unwrap()[0].id(), newer.id());
        assert_eq!(store.search("task").unwrap()[0].0.id(), newer.id());
        older.unarchive();
        older.record_activity(3000);
        store.save(&older).unwrap();
        assert_eq!(store.load().unwrap()[0].id(), older.id());
    }

    #[test]
    fn legacy_records_keep_their_cwd_and_can_load_without_grouping_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let mut task = Task::new(
            "legacy".into(),
            "task".into(),
            "/project".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.set_worktree("/project/frontend".into());
        let mut value = serde_json::to_value(&task).unwrap();
        value.as_object_mut().unwrap().remove("checkout");
        value.as_object_mut().unwrap().remove("last_activity_ms");
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO tasks(id,body,updated) VALUES(?1,?2,100)",
                params![task.id(), value.to_string()],
            )
            .unwrap();
        let loaded = store.load().unwrap().remove(0);
        assert_eq!(loaded.worktree(), std::path::Path::new("/project/frontend"));
        assert_eq!(loaded.checkout(), loaded.worktree());
        assert_eq!(loaded.last_activity_ms(), 100_000);
        let mut loaded = loaded;
        loaded.acknowledge();
        store.save(&loaded).unwrap();
        assert_eq!(store.load().unwrap()[0].last_activity_ms(), 100_000);
    }
    use crate::task::{AgentKind, Closure};

    fn imported_task(directory: &Path, session: &str) -> Task {
        let mut task = Task::new(
            "导入会话".into(),
            "历史需求".into(),
            directory.to_path_buf(),
            AgentKind::Codex,
            "codex".into(),
        );
        task.set_session(session.to_owned());
        task.set_worktree(directory.to_path_buf());
        task.imported = true;
        task.agent_home = Some(directory.join("codex-home"));
        task.transcript = Some(directory.join(format!("{session}.jsonl")));
        task
    }

    #[test]
    fn repeated_import_updates_metadata_without_duplicating_a_native_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let session = uuid::Uuid::new_v4().to_string();
        let first = imported_task(dir.path(), &session);
        assert_eq!(
            store.import_conversations(&[(first.clone(), 100)]).unwrap(),
            1
        );
        let mut refreshed = imported_task(dir.path(), &session);
        assert_ne!(first.id(), refreshed.id());
        refreshed.title = "用户改过的新标题".into();
        refreshed.prompt = "更新后的历史需求".into();
        refreshed.transcript = Some(dir.path().join("archived-session.jsonl"));
        // A plain cwd used to be incorrectly saved as a Git project.
        refreshed.repository = None;
        assert_eq!(
            store
                .import_conversations(&[(refreshed.clone(), 200)])
                .unwrap(),
            0
        );
        let tasks = store.load().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id(), first.id());
        assert_eq!(tasks[0].title(), refreshed.title());
        assert_eq!(tasks[0].prompt(), refreshed.prompt());
        assert_eq!(tasks[0].transcript(), refreshed.transcript());
        assert_eq!(tasks[0].repository(), None);
        assert_eq!(tasks[0].worktree(), first.worktree());
        assert_eq!(
            store.search("更新后的历史需求").unwrap()[0].0.id(),
            first.id()
        );
    }

    #[test]
    fn a_missing_worktree_keeps_its_known_project_during_native_import() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let checkout = dir.path().join("linked");
        fs::create_dir_all(&main).unwrap();
        for args in [
            vec!["init"],
            vec![
                "-c",
                "user.name=QA",
                "-c",
                "user.email=qa@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "fixture",
            ],
            vec![
                "worktree",
                "add",
                "--detach",
                checkout.to_str().unwrap(),
                "HEAD",
            ],
        ] {
            assert!(
                std::process::Command::new("git")
                    .arg("-C")
                    .arg(&main)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        let store = Store::open(&dir.path().join("data")).unwrap();
        let mut known = imported_task(&checkout, &uuid::Uuid::new_v4().to_string());
        known.repository = Some(main.canonicalize().unwrap());
        // An old record has the repository but no cached checkout identity yet.
        known.checkout = None;
        store.save(&known).unwrap();
        let canonical_checkout = checkout.canonicalize().unwrap();
        fs::rename(&checkout, dir.path().join("moved")).unwrap();
        let mut source = known.clone();
        source.repository = None;
        source.checkout = None;
        store.import_conversations(&[(source, 100)]).unwrap();
        let loaded = store.load().unwrap().remove(0);
        assert_eq!(loaded.repository(), known.repository());
        assert_eq!(loaded.checkout(), canonical_checkout);
        assert_eq!(loaded.worktree(), checkout);
    }

    #[test]
    fn an_existing_plain_directory_drops_stale_worktree_grouping() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("data")).unwrap();
        let mut known = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
        known.checkout = Some(dir.path().to_path_buf());
        store.save(&known).unwrap();
        let mut source = known.clone();
        source.repository = None;
        source.checkout = None;
        store.import_conversations(&[(source, 100)]).unwrap();
        assert_eq!(store.load().unwrap()[0].repository(), None);
    }

    #[test]
    fn native_activity_corrects_a_legacy_timestamp_even_after_reading_and_saving() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let source = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
        let mut json = serde_json::to_value(&source).unwrap();
        json.as_object_mut().unwrap().remove("last_activity_ms");
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO tasks VALUES(?1,?2,900)",
                params![source.id(), json.to_string()],
            )
            .unwrap();
        let mut loaded = store.load().unwrap().remove(0);
        loaded.acknowledge();
        store.save(&loaded).unwrap();
        store.import_conversations(&[(source, 100)]).unwrap();
        assert_eq!(store.load().unwrap()[0].last_activity_ms(), 100_000);
    }

    #[test]
    fn different_native_sessions_in_the_same_directory_remain_separate() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let first = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
        let second = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
        assert_eq!(
            store
                .import_conversations(&[(first.clone(), 100), (second.clone(), 200)])
                .unwrap(),
            2
        );
        assert_eq!(
            store
                .import_conversations(&[(second.clone(), 200), (first.clone(), 100)])
                .unwrap(),
            0
        );
        let tasks = store.load().unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].id(), second.id());
        assert_eq!(tasks[1].id(), first.id());
        assert_eq!(tasks[0].worktree(), tasks[1].worktree());
        assert_ne!(tasks[0].session(), tasks[1].session());
    }

    #[test]
    fn importing_a_fay_created_session_keeps_its_task_and_user_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let session = uuid::Uuid::new_v4().to_string();
        let mut task = Task::new(
            "用户在 Fay 填写的名称".into(),
            "用户在 Fay 填写的需求".into(),
            dir.path().to_path_buf(),
            AgentKind::Codex,
            "codex".into(),
        );
        task.set_session(session.clone());
        task.set_worktree(dir.path().join("fay-worktree"));
        task.start();
        task.complete();
        store.save(&task).unwrap();
        store
            .index_conversation(task.id(), "先前已保存的正文")
            .unwrap();
        let native = imported_task(task.worktree(), &session);
        assert_eq!(store.import_conversations(&[(native, 200)]).unwrap(), 0);
        let tasks = store.load().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id(), task.id());
        assert_eq!(tasks[0].title(), task.title());
        assert_eq!(tasks[0].prompt(), task.prompt());
        assert_eq!(tasks[0].worktree(), task.worktree());
        assert!(!tasks[0].imported());
        assert_eq!(tasks[0].status(), Status::Completed);
        assert!(tasks[0].needs_attention());
        assert_eq!(
            store.search("先前已保存的正文").unwrap()[0].0.id(),
            task.id()
        );
    }

    #[test]
    fn synchronization_preserves_running_waiting_and_unread_completion_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for (index, status) in [Status::Running, Status::Waiting, Status::Completed]
            .into_iter()
            .enumerate()
        {
            let session = uuid::Uuid::new_v4().to_string();
            let mut task = imported_task(dir.path(), &session);
            task.start();
            task.start();
            task.transition(status);
            store.save(&task).unwrap();
            let mut native = imported_task(dir.path(), &session);
            native.title = format!("同步标题{index}");
            store.import_conversations(&[(native, 200)]).unwrap();
            // Search returns saved state without the startup-only process recovery in load().
            let result = store.search(&format!("同步标题{index}")).unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].0.id(), task.id());
            assert_eq!(result[0].0.status(), status);
            assert_eq!(result[0].0.run(), 2);
            assert_eq!(result[0].0.needs_attention(), task.needs_attention());
        }
    }

    #[test]
    fn reopening_preserves_read_and_unread_attention() {
        for status in [Status::Waiting, Status::Completed, Status::Interrupted] {
            for read in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let store = Store::open(dir.path()).unwrap();
                let mut task = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
                task.start();
                task.transition(status);
                if read {
                    task.acknowledge();
                }
                store.save(&task).unwrap();
                drop(store);
                let reopened = Store::open(dir.path()).unwrap();
                let loaded = reopened.load().unwrap();
                assert_eq!(loaded.len(), 1);
                assert_eq!(loaded[0].is_unread(), !read, "{status:?}");
                assert_eq!(loaded[0].needs_attention(), task.needs_attention());
                if status == Status::Waiting {
                    assert_eq!(loaded[0].status(), Status::Interrupted);
                }
            }
        }
    }

    #[test]
    fn synchronization_does_not_make_read_attention_unread_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for status in [Status::Waiting, Status::Completed] {
            let session = uuid::Uuid::new_v4().to_string();
            let mut task = imported_task(dir.path(), &session);
            task.start();
            task.transition(status);
            task.acknowledge();
            store.save(&task).unwrap();
            let mut native = imported_task(dir.path(), &session);
            native.title = format!("已读会话同步{status:?}");
            native.transition(Status::Waiting);
            assert!(native.is_unread());
            assert_eq!(store.import_conversations(&[(native, 200)]).unwrap(), 0);
            let found = store.search(&format!("已读会话同步{status:?}")).unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].0.status(), status);
            assert_eq!(found[0].0.needs_attention(), task.needs_attention());
            assert!(!found[0].0.is_unread());
        }
        drop(store);
        let reopened = Store::open(dir.path()).unwrap();
        assert!(
            reopened
                .load()
                .unwrap()
                .iter()
                .all(|task| !task.is_unread())
        );
    }

    #[test]
    fn archived_history_keeps_closure_and_body_after_sync_and_reopening() {
        for closure in [Closure::Archived, Closure::Completed] {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path()).unwrap();
            let session = uuid::Uuid::new_v4().to_string();
            let mut task = imported_task(dir.path(), &session);
            task.start();
            task.transition(Status::Waiting);
            task.archive(closure);
            store.save(&task).unwrap();
            let body = "归档之前的完整正文\n第二行中文和 emoji 🔔";
            store.index_conversation(task.id(), body).unwrap();
            let mut native = imported_task(dir.path(), &session);
            native.title = "原生会话更新后的标题".into();
            assert_eq!(store.import_conversations(&[(native, 200)]).unwrap(), 0);
            drop(store);

            let reopened = Store::open(dir.path()).unwrap();
            let tasks = reopened.load().unwrap();
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].id(), task.id());
            assert_eq!(tasks[0].title(), "原生会话更新后的标题");
            assert_eq!(tasks[0].closure(), Some(closure));
            assert!(tasks[0].is_archived());
            assert_eq!(tasks[0].is_finished(), closure == Closure::Completed);
            assert_eq!(tasks[0].run(), task.run());
            assert_eq!(tasks[0].status(), Status::Interrupted);
            assert!(!tasks[0].needs_attention());
            assert_eq!(
                reopened.conversation_text(task.id()).unwrap().as_deref(),
                Some(body)
            );
            let found = reopened.search("第二行中文").unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].0.id(), task.id());
            assert_eq!(found[0].0.closure(), Some(closure));
        }
    }

    #[test]
    fn conversation_text_distinguishes_a_missing_index_from_an_empty_body() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let task = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
        store.save(&task).unwrap();
        assert_eq!(store.conversation_text(task.id()).unwrap(), None);
        store.index_conversation(task.id(), "").unwrap();
        assert_eq!(
            store.conversation_text(task.id()).unwrap(),
            Some(String::new())
        );
    }

    #[test]
    fn search_includes_name_prompt_and_saved_body_after_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let task = Task::new(
            "登录页面".into(),
            "修复 Unicode 布局".into(),
            ".".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        store.save(&task).unwrap();
        store
            .index_conversation(task.id(), "助手：后台已经完成，搜索词 100%_literal 🔔")
            .unwrap();
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        for term in ["登录", "unicode", "后台", "100%_literal", "登录 后台"] {
            let found = store.search(term).unwrap();
            assert_eq!(found.len(), 1, "{term}");
            assert_eq!(found[0].0.id(), task.id());
        }
        assert!(store.search("不存在").unwrap().is_empty());
        assert!(store.search("   ").unwrap().is_empty());
    }
    #[test]
    fn reopening_does_not_claim_a_dead_process_is_running() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut task = Task::new(
            "test".into(),
            "prompt".into(),
            ".".into(),
            AgentKind::Pi,
            "pi".into(),
        );
        task.start();
        store.save(&task).unwrap();
        let restored = store.load().unwrap();
        assert_eq!(restored[0].status(), Status::Interrupted);
        assert!(restored[0].needs_attention());
    }
}
