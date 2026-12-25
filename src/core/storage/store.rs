use crate::session::task::{AgentKind, Status, Task};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

mod history_files;
mod messages;
mod overseers;
mod projects;
mod slack_follows;
mod slack_todos;
mod work_items;
pub use messages::{Channel, MessageKind};
pub use projects::{Project, ProjectMemory};
pub use work_items::Closed;

pub struct Store {
    connection: Mutex<Connection>,
    root: PathBuf,
}

fn missing_empty_history(task: &Task, has_cached_body: bool) -> bool {
    // External hooks may legitimately arrive before their transcript is written.
    task.imported()
        && task.agent() == AgentKind::Claude
        && !task.is_external()
        && task.prompt().trim().is_empty()
        && !has_cached_body
        && task
            .transcript()
            .is_some_and(|path| path.try_exists().is_ok_and(|exists| !exists))
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        let mut connection = Connection::open(root.join("tasks.sqlite3"))?;
        connection.busy_timeout(std::time::Duration::from_millis(500))?;
        connection.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY, body TEXT NOT NULL, updated INTEGER NOT NULL DEFAULT 0);")?;
        connection.execute_batch("CREATE TABLE IF NOT EXISTS conversations (task_id TEXT PRIMARY KEY, text TEXT NOT NULL);")?;
        connection.execute_batch("CREATE TABLE IF NOT EXISTS transcript_index (task_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL);")?;
        connection.execute_batch("CREATE TABLE IF NOT EXISTS external_events (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);")?;
        work_items::create_tables(&connection)?;
        messages::create_tables(&connection)?;
        history_files::create_tables(&connection)?;
        slack_todos::create_tables(&connection)?;
        slack_follows::create_tables(&connection)?;
        overseers::create_tables(&connection)?;
        projects::create_tables(&mut connection)?;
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
        self.load_except(&BTreeSet::new())
    }

    /// 后台服务里终端还活着的会话不算中断
    pub fn load_except(&self, alive: &BTreeSet<String>) -> Result<Vec<Task>> {
        self.read_tasks(Some(alive))
    }

    /// History synchronization must not recover processes that are still running.
    pub fn load_snapshot(&self) -> Result<Vec<Task>> {
        self.read_tasks(None)
    }

    pub fn children(&self, parent: &str) -> Result<Vec<Task>> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection.prepare(
            "SELECT body FROM tasks WHERE json_extract(body,'$.parent')=?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map([parent], |row| row.get::<_, String>(0))?;
        rows.map(|body| Ok(serde_json::from_str(&body?)?)).collect()
    }

    pub fn task(&self, id: &str) -> Result<Option<Task>> {
        let body: Option<String> = self
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT body FROM tasks WHERE id=?1", [id], |row| row.get(0))
            .optional()?;
        body.map(|body| serde_json::from_str(&body).context("任务数据库包含无法读取的记录"))
            .transpose()
    }

    fn read_tasks(&self, recover: Option<&BTreeSet<String>>) -> Result<Vec<Task>> {
        let connection = self.connection.lock().unwrap();
        // SQLite reads byte lengths from record metadata without loading full cached replies.
        let mut statement = connection.prepare(
            "SELECT tasks.body,tasks.updated,COALESCE(OCTET_LENGTH(conversations.text),0)>0 FROM tasks LEFT JOIN conversations ON tasks.id=conversations.task_id ORDER BY COALESCE(NULLIF(json_extract(tasks.body,'$.last_activity_ms'),0),tasks.updated*1000) DESC,tasks.rowid DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })?;
        let mut tasks = Vec::new();
        for row in rows {
            let (body, updated, has_cached_body) = row?;
            let mut task: Task =
                serde_json::from_str(&body).context("任务数据库包含无法读取的记录")?;
            // Keep the saved record, but do not offer an empty, unresumable native session.
            if missing_empty_history(&task, has_cached_body) {
                continue;
            }
            if task.last_activity_ms == 0 {
                task.last_activity_ms = updated.saturating_mul(1000);
                task.activity_inferred = true;
            }
            let previous = serde_json::to_string(&task)?;
            task.restore_attention_time();
            if recover.is_some_and(|alive| !alive.contains(task.id()))
                && task.status().active()
                && !task.is_external()
            {
                let read = task.read;
                task.transition(Status::Interrupted);
                // Startup recovery is not a new agent event; keep the saved read state.
                task.read = read;
            }
            let restored = serde_json::to_string(&task)?;
            if restored != previous {
                connection.execute(
                    "UPDATE tasks SET body=?2 WHERE id=?1",
                    params![task.id(), restored],
                )?;
            }
            tasks.push(task);
        }
        Ok(tasks)
    }

    pub fn index_conversation(&self, id: &str, text: &str) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "INSERT INTO conversations(task_id,text) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET text=excluded.text WHERE text!=excluded.text",
            params![id, text],
        )?;
        Ok(())
    }

    pub fn enqueue_external(&self, body: &str) -> Result<()> {
        self.connection
            .lock()
            .unwrap()
            .execute("INSERT INTO external_events(body) VALUES(?1)", [body])?;
        Ok(())
    }

    pub fn external_events(&self) -> Result<Vec<(i64, String)>> {
        let connection = self.connection.lock().unwrap();
        let mut query =
            connection.prepare("SELECT id,body FROM external_events ORDER BY id LIMIT 64")?;
        Ok(query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Task changes and event consumption commit together, including unread acknowledgements.
    pub fn save_external(&self, tasks: &[Task], through: i64) -> Result<()> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction()?;
        for task in tasks {
            transaction.execute("INSERT INTO tasks(id,body,updated) VALUES(?1,?2,unixepoch()) ON CONFLICT(id) DO UPDATE SET body=excluded.body,updated=excluded.updated", params![task.id(),serde_json::to_string(task)?])?;
        }
        transaction.execute("DELETE FROM external_events WHERE id<=?1", [through])?;
        transaction.commit()?;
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
                let before = (
                    task.last_activity_ms,
                    task.activity_inferred,
                    task.title.clone(),
                );
                task.sync_history_activity(&session);
                let changed = before
                    != (
                        task.last_activity_ms,
                        task.activity_inferred,
                        task.title.clone(),
                    );
                if task.imported() {
                    // A missing native directory cannot disprove its saved Git identity.
                    // Existing plain directories, however, must lose stale project grouping.
                    if session.repository.is_none()
                        && session.worktree.try_exists().is_ok_and(|exists| !exists)
                        && (session.worktree == task.worktree
                            || session.worktree.starts_with(task.checkout()))
                    {
                        if task.checkout.is_none() {
                            crate::session::history::resolve_locations(std::slice::from_mut(task));
                        }
                        session.repository = task.repository.clone();
                        session.checkout = task.checkout.clone();
                    }
                    task.refresh_history_metadata(&session);
                    transaction.execute(
                        "UPDATE tasks SET body=?2,updated=MAX(updated,?3) WHERE id=?1",
                        params![task.id(), serde_json::to_string(task)?, updated],
                    )?;
                } else if changed {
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

    fn recent_conversations(&self) -> Result<Vec<(Task, String)>> {
        let connection = self.connection.lock().unwrap();
        // Read cached reply lengths, not reply contents, for this metadata-only list.
        let mut statement = connection.prepare(
            "SELECT tasks.body,tasks.updated,COALESCE(OCTET_LENGTH(conversations.text),0)>0 FROM tasks LEFT JOIN conversations ON tasks.id=conversations.task_id ORDER BY COALESCE(NULLIF(json_extract(tasks.body,'$.last_activity_ms'),0),tasks.updated*1000) DESC,tasks.rowid DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })?;
        let mut results = Vec::new();
        for row in rows {
            let (json, updated, has_cached_body) = row?;
            let mut task: Task = serde_json::from_str(&json)?;
            if missing_empty_history(&task, has_cached_body) {
                continue;
            }
            if task.last_activity_ms == 0 {
                task.last_activity_ms = updated.saturating_mul(1000);
                task.activity_inferred = true;
            }
            results.push((task, String::new()));
            if results.len() == 20 {
                break;
            }
        }
        Ok(results)
    }

    /// Empty queries show the 20 most recent conversations; keywords search all saved history.
    pub fn search(&self, query: &str) -> Result<Vec<(Task, String)>> {
        let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return self.recent_conversations();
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
            if missing_empty_history(&task, !body.is_empty()) {
                continue;
            }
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
        older.archive(crate::session::task::Closure::Archived);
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
    use crate::session::task::{AgentKind, Closure};

    #[test]
    fn old_pending_records_keep_their_original_clock_across_restarts_and_sync() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let mut task = Task::new(
            "legacy".into(),
            "prompt".into(),
            "/project".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.transition(Status::Waiting);
        task.last_activity_ms = 1000;
        let mut value = serde_json::to_value(&task).unwrap();
        value.as_object_mut().unwrap().remove("attention_since_ms");
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO tasks(id,body,updated) VALUES(?1,?2,1)",
                params![task.id(), value.to_string()],
            )
            .unwrap();
        let mut restored = store.load().unwrap().remove(0);
        assert_eq!(restored.status(), Status::Interrupted);
        assert_eq!(restored.attention_since_ms(), Some(1000));
        assert_eq!(store.load().unwrap()[0].attention_since_ms(), Some(1000));
        restored.record_activity(9000);
        store.save(&restored).unwrap();
        drop(store);
        let reopened = Store::open(directory.path())
            .unwrap()
            .load()
            .unwrap()
            .remove(0);
        assert_eq!(reopened.last_activity_ms(), 9000);
        assert_eq!(reopened.attention_since_ms(), Some(1000));
    }

    #[test]
    fn recovery_starts_an_interrupted_clock_once() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let mut task = Task::new(
            "running".into(),
            "prompt".into(),
            "/project".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.start();
        task.transition(Status::Running);
        store.save(&task).unwrap();
        let recovered = store.load().unwrap().remove(0);
        let since = recovered.attention_since_ms().unwrap();
        let body = store
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT body FROM tasks WHERE id=?1", [task.id()], |row| {
                row.get::<_, String>(0)
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Task>(&body)
                .unwrap()
                .attention_since_ms(),
            Some(since)
        );
        assert_eq!(store.load().unwrap()[0].attention_since_ms(), Some(since));
    }

    #[test]
    fn history_snapshot_preserves_live_running_and_waiting_states() {
        for status in [Status::Running, Status::Waiting] {
            let directory = tempfile::tempdir().unwrap();
            let store = Store::open(directory.path()).unwrap();
            let mut task = Task::new(
                "live".into(),
                "prompt".into(),
                "/project".into(),
                AgentKind::Claude,
                "claude".into(),
            );
            task.start();
            task.transition(status);
            let since = task.attention_since_ms();
            store.save(&task).unwrap();
            let snapshot = store.load_snapshot().unwrap().remove(0);
            assert_eq!(snapshot.status(), status);
            assert_eq!(snapshot.attention_since_ms(), since);
            assert_eq!(snapshot.needs_attention(), status == Status::Waiting);
            let body = store
                .connection
                .lock()
                .unwrap()
                .query_row("SELECT body FROM tasks WHERE id=?1", [task.id()], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap();
            assert_eq!(
                serde_json::from_str::<Task>(&body).unwrap().status(),
                status
            );
            assert_eq!(store.load().unwrap()[0].status(), Status::Interrupted);
        }
    }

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
    fn loading_hides_missing_empty_claude_history_without_deleting_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut task = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
        task.agent = AgentKind::Claude;
        task.prompt.clear();
        store.save(&task).unwrap();
        assert!(store.load_snapshot().unwrap().is_empty());
        assert!(store.load().unwrap().is_empty());
        let saved: String = store
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT body FROM tasks WHERE id=?1", [task.id()], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(saved, serde_json::to_string(&task).unwrap());

        // A delayed native transcript makes the original persisted identity visible again.
        fs::write(task.transcript().unwrap(), "native transcript arrives").unwrap();
        assert_eq!(store.load_snapshot().unwrap()[0].id(), task.id());
    }

    #[test]
    fn search_omits_missing_empty_history_but_keeps_saved_reply_content() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut missing = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
        missing.agent = AgentKind::Claude;
        missing.title = "empty lost session".into();
        missing.prompt.clear();
        store.save(&missing).unwrap();
        assert!(store.search("empty lost session").unwrap().is_empty());

        let mut cached = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
        cached.agent = AgentKind::Claude;
        cached.title = "saved reply session".into();
        cached.prompt.clear();
        store.save(&cached).unwrap();
        store
            .index_conversation(cached.id(), "retained assistant reply")
            .unwrap();
        assert_eq!(
            store.search("saved reply session").unwrap()[0].0.id(),
            cached.id()
        );
        assert_eq!(
            store.search("retained assistant reply").unwrap()[0].0.id(),
            cached.id()
        );
        let count: i64 = store
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
        let recent = store.search("").unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].0.id(), cached.id());
    }

    #[test]
    fn loading_preserves_history_content_and_external_events_before_transcripts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut ids = vec![];
        for kind in [
            "prompt",
            "cache",
            "transcript",
            "external",
            "native",
            "codex",
        ] {
            let mut task = imported_task(dir.path(), &uuid::Uuid::new_v4().to_string());
            task.agent = AgentKind::Claude;
            task.prompt.clear();
            match kind {
                "prompt" => task.prompt = "known history".into(),
                "cache" => store.index_conversation(task.id(), "saved reply").unwrap(),
                "transcript" => fs::write(task.transcript().unwrap(), "history").unwrap(),
                "external" => {
                    task.sync_external(Status::Completed, "", 1, 1_000);
                }
                "native" => task.imported = false,
                "codex" => task.agent = AgentKind::Codex,
                _ => unreachable!(),
            }
            ids.push(task.id().to_owned());
            store.save(&task).unwrap();
        }
        for loaded in [store.load_snapshot().unwrap(), store.load().unwrap()] {
            assert_eq!(loaded.len(), ids.len());
            assert!(
                ids.iter()
                    .all(|id| loaded.iter().any(|task| task.id() == id))
            );
        }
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
        assert_eq!(store.search("   ").unwrap()[0].0.id(), task.id());
    }
    #[test]
    fn empty_search_lists_recent_history_and_keywords_find_older_conversations() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(store.search("").unwrap().is_empty());
        let mut ids = Vec::new();
        for index in 1..=25 {
            let mut task = Task::new(
                format!("conversation {index}"),
                "prompt".into(),
                ".".into(),
                AgentKind::Claude,
                "claude".into(),
            );
            task.last_activity_ms = index * 1000;
            if index == 25 {
                task.archive(crate::session::task::Closure::Archived);
            }
            store.save(&task).unwrap();
            ids.push(task.id().to_owned());
        }
        store
            .index_conversation(&ids[0], "unique older reply")
            .unwrap();
        let recent = store.search("").unwrap();
        assert_eq!(recent.len(), 20);
        assert_eq!(
            recent.iter().map(|(task, _)| task.id()).collect::<Vec<_>>(),
            ids[5..]
                .iter()
                .rev()
                .map(String::as_str)
                .collect::<Vec<_>>()
        );
        assert!(recent.iter().all(|(_, excerpt)| excerpt.is_empty()));
        assert_eq!(
            store.search("unique older reply").unwrap()[0].0.id(),
            ids[0]
        );
        assert_eq!(store.search("  ").unwrap()[0].0.id(), ids[24]);
        // Showing search results must not change the task lifecycle or saved records.
        assert_eq!(store.load_snapshot().unwrap().len(), 25);
        assert!(
            recent
                .iter()
                .all(|(task, _)| task.status() == Status::Ready)
        );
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
        task.transition(Status::Running);
        store.save(&task).unwrap();
        let mut restored = store.load().unwrap();
        assert_eq!(restored[0].status(), Status::Interrupted);
        assert!(restored[0].needs_attention());
        restored[0].start();
        assert_eq!(restored[0].status(), Status::Interrupted);
        assert!(restored[0].needs_attention());
    }
}
