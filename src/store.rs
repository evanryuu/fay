use crate::task::{Status, Task};
use anyhow::{Context, Result};
use rusqlite::{Connection, params};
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
            connection.prepare("SELECT body FROM tasks ORDER BY updated DESC, rowid DESC")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| {
            let mut task: Task =
                serde_json::from_str(&row?).context("任务数据库包含无法读取的记录")?;
            if task.status().active() {
                task.transition(Status::Interrupted);
            }
            Ok(task)
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task::AgentKind;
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
