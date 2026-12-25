//! 项目的说明、资料和记忆，会话手动移动过的归属，以及每个会话已经拿到第几版
use super::Store;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub(super) fn create_tables(connection: &mut Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS projects (path TEXT PRIMARY KEY, body TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS project_members (task_id TEXT PRIMARY KEY, path TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS project_seen (task_id TEXT PRIMARY KEY, path TEXT NOT NULL, revision INTEGER NOT NULL);",
    )?;
    migrate(connection)
}

/// 一个文件夹对应一个项目；没有写过说明、资料和记忆的项目在表里没有行
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub path: PathBuf,
    /// 留空就用文件夹名
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub instructions: String,
    /// 只记路径，不复制文件
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// 旧的在前
    #[serde(default)]
    pub memories: Vec<ProjectMemory>,
    #[serde(default)]
    pub archived_ms: Option<i64>,
    /// 说明、资料或记忆每变一次加一；改名和归档不算
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    last_memory: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMemory {
    pub id: u64,
    pub at_ms: i64,
    /// 记下这条的会话；用户自己写的为空
    #[serde(default)]
    pub task_id: Option<String>,
    pub text: String,
}

impl Project {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            ..Self::default()
        }
    }

    pub fn label(&self) -> String {
        if self.name.is_empty() {
            self.path
                .file_name()
                .unwrap_or(self.path.as_os_str())
                .to_string_lossy()
                .into_owned()
        } else {
            self.name.clone()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.instructions.is_empty() && self.files.is_empty() && self.memories.is_empty()
    }

    pub fn push_memory(&mut self, text: String, task_id: Option<&str>, at_ms: i64) -> u64 {
        self.last_memory += 1;
        self.memories.push(ProjectMemory {
            id: self.last_memory,
            at_ms,
            task_id: task_id.map(str::to_owned),
            text,
        });
        self.last_memory
    }
}

fn read(connection: &Connection, path: &str) -> Result<Option<Project>> {
    let body: Option<String> = connection
        .query_row("SELECT body FROM projects WHERE path=?1", [path], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(body.map(|body| serde_json::from_str(&body)).transpose()?)
}

fn write(connection: &Connection, project: &Project) -> Result<()> {
    connection.execute(
        "INSERT INTO projects(path,body) VALUES(?1,?2) ON CONFLICT(path) DO UPDATE SET body=excluded.body",
        params![project.path.to_string_lossy(), serde_json::to_string(project)?],
    )?;
    Ok(())
}

impl Store {
    /// 读不出来的行直接跳过
    pub fn projects(&self) -> Result<Vec<Project>> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare("SELECT body FROM projects ORDER BY rowid")?;
        let bodies = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(bodies
            .iter()
            .filter_map(|body| serde_json::from_str(body).ok())
            .collect())
    }

    pub fn project(&self, path: &Path) -> Result<Project> {
        let connection = self.connection.lock().unwrap();
        Ok(read(&connection, &path.to_string_lossy())?.unwrap_or_else(|| Project::new(path)))
    }

    /// 在同一个事务里读出、修改、写回；`change` 返回错误时什么都不写
    pub fn update_project<T>(
        &self,
        path: &Path,
        change: impl FnOnce(&mut Project) -> Result<T>,
    ) -> Result<(Project, T)> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before =
            read(&transaction, &path.to_string_lossy())?.unwrap_or_else(|| Project::new(path));
        let mut project = before.clone();
        let value = change(&mut project)?;
        if (&before.instructions, &before.files, &before.memories)
            != (&project.instructions, &project.files, &project.memories)
        {
            project.revision += 1;
        }
        write(&transaction, &project)?;
        transaction.commit()?;
        Ok((project, value))
    }

    /// 手动移动过的会话和它现在的项目；空路径是移出了所有项目
    pub fn project_moves(&self) -> Result<HashMap<String, PathBuf>> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare("SELECT task_id, path FROM project_members")?;
        Ok(query
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?.into())))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// None 是回到会话所在文件夹的项目
    pub fn set_project_move(&self, task_id: &str, path: Option<&Path>) -> Result<()> {
        let connection = self.connection.lock().unwrap();
        match path {
            Some(path) => connection.execute(
                "INSERT INTO project_members(task_id,path) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET path=excluded.path",
                params![task_id, path.to_string_lossy()],
            )?,
            None => connection.execute("DELETE FROM project_members WHERE task_id=?1", [task_id])?,
        };
        Ok(())
    }

    /// 会话上一次拿到的是哪个项目的第几版
    pub fn project_seen(&self, task_id: &str) -> Result<Option<(PathBuf, u64)>> {
        Ok(self
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT path, revision FROM project_seen WHERE task_id=?1",
                [task_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?.into(),
                        row.get::<_, i64>(1)? as u64,
                    ))
                },
            )
            .optional()?)
    }

    pub fn set_project_seen(&self, task_id: &str, seen: Option<(&Path, u64)>) -> Result<()> {
        let connection = self.connection.lock().unwrap();
        match seen {
            Some((path, revision)) => connection.execute(
                "INSERT INTO project_seen(task_id,path,revision) VALUES(?1,?2,?3) ON CONFLICT(task_id) DO UPDATE SET path=excluded.path, revision=excluded.revision",
                params![task_id, path.to_string_lossy(), revision as i64],
            )?,
            None => connection.execute("DELETE FROM project_seen WHERE task_id=?1", [task_id])?,
        };
        Ok(())
    }
}

impl Store {
    /// 更新后还没重启的旧会话会继续往旧表里记进展，后台服务每次启动时把这些补搬进项目
    pub fn move_late_notes(&self) -> Result<()> {
        let mut connection = self.connection.lock().unwrap();
        let old: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='moved_requirement_notes')",
            [],
            |row| row.get(0),
        )?;
        if !old {
            return Ok(());
        }
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let until =
            transaction.query_row("SELECT until_ms FROM moved_requirement_notes", [], |row| {
                row.get(0)
            })?;
        if let Some(latest) = move_notes(&transaction, Some(until))? {
            transaction.execute("UPDATE moved_requirement_notes SET until_ms=?1", [latest])?;
        }
        transaction.commit()?;
        Ok(())
    }
}

/// 只做一次：需求面板去掉后，需求记忆转进会话所在的项目，本地主题的归属去掉；原来的内容留在旧表里
fn migrate(connection: &mut Connection) -> Result<()> {
    const DONE: i64 = 1;
    let version = |connection: &Connection| -> Result<i64> {
        Ok(connection.query_row("PRAGMA user_version", [], |row| row.get(0))?)
    };
    if version(connection)? >= DONE {
        return Ok(());
    }
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if version(&transaction)? < DONE {
        let old: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='requirement_memories')",
            [],
            |row| row.get(0),
        )?;
        if old {
            move_closed(&transaction)?;
            move_notes(&transaction, None)?;
            retire_topics(&transaction)?;
            transaction.execute_batch(
                "CREATE TABLE moved_requirement_notes(until_ms INTEGER NOT NULL);
                 INSERT INTO moved_requirement_notes SELECT COALESCE(MAX(json_extract(note.value,'$.at_ms')),0)
                     FROM requirement_memories, json_each(body,'$.notes') AS note;",
            )?;
        }
        transaction.pragma_update(None, "user_version", DONE)?;
    }
    transaction.commit()?;
    Ok(())
}

/// 每个需求的编号、内容，和它的会话最多的那个项目：写进展的会话已经不在了时放进那里
fn requirements(transaction: &Transaction) -> Result<Vec<(String, Value, Option<String>)>> {
    let rows = transaction
        .prepare("SELECT item, body FROM requirement_memories ORDER BY rowid")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    let mut found = Vec::new();
    for (item, body) in rows {
        let Ok(memory) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        let main = transaction
            .query_row(
                "SELECT json_extract(t.body,'$.repository') AS path FROM conversation_requirements r JOIN tasks t ON t.id=r.task_id
                 WHERE r.item=?1 AND path IS NOT NULL GROUP BY path ORDER BY COUNT(*) DESC LIMIT 1",
                [&item],
                |row| row.get(0),
            )
            .optional()?;
        found.push((item, memory, main));
    }
    Ok(found)
}

/// 把 `since` 之后记的进展搬进写它的会话所在的项目，返回最新一条的时间；`since` 为空时连本地主题的底稿一起搬
fn move_notes(transaction: &Transaction, since: Option<i64>) -> Result<Option<i64>> {
    let repository = |task_id: &str| -> Result<Option<String>> {
        Ok(transaction
            .query_row(
                "SELECT json_extract(body,'$.repository') FROM tasks WHERE id=?1",
                [task_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    };
    let mut found: Vec<(String, i64, Option<String>, String)> = Vec::new();
    for (item, memory, main) in requirements(transaction)? {
        let title = memory["title"].as_str().unwrap_or_default();
        // Meegle 需求的底稿是从单子描述截来的，要看随时能查；本地主题的底稿是用户自己写的
        let brief = memory["brief"].as_str().unwrap_or_default().trim();
        if since.is_none()
            && item.starts_with("local:")
            && !brief.is_empty()
            && let Some(path) = &main
        {
            let at = memory["created_ms"].as_i64().unwrap_or_default();
            found.push((path.clone(), at, None, format!("「{title}」{brief}")));
        }
        for note in memory["notes"].as_array().into_iter().flatten() {
            let at = note["at_ms"].as_i64().unwrap_or_default();
            if since.is_some_and(|since| at <= since) {
                continue;
            }
            let task = note["task_id"].as_str().unwrap_or_default();
            let (Some(path), Some(text)) = (
                repository(task)?.or_else(|| main.clone()),
                note["text"].as_str(),
            ) else {
                continue;
            };
            found.push((path, at, Some(task.into()), format!("「{title}」{text}")));
        }
    }
    found.sort_by_key(|(_, at, ..)| *at);
    let latest = found.last().map(|(_, at, ..)| *at);
    for (path, at, task, text) in found {
        let mut project =
            read(transaction, &path)?.unwrap_or_else(|| Project::new(Path::new(&path)));
        project.push_memory(text, task.as_deref(), at);
        project.revision += 1;
        write(transaction, &project)?;
    }
    Ok(latest)
}

fn move_closed(transaction: &Transaction) -> Result<()> {
    for (item, memory, _) in requirements(transaction)? {
        let closed = |field: &str| memory[field].as_i64();
        if let Some(at) = closed("deleted_ms").or(closed("finished_ms")) {
            transaction.execute(
                "INSERT OR IGNORE INTO closed_work_items(item,deleted,at_ms) VALUES(?1,?2,?3)",
                params![item, closed("deleted_ms").is_some(), at],
            )?;
        }
    }
    Ok(())
}

/// 要在进展搬完之后做：搬进展时还要靠归属找项目
fn retire_topics(transaction: &Transaction) -> Result<()> {
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS retired_topic_links AS SELECT * FROM work_item_links WHERE item LIKE 'local:%';
         DELETE FROM work_item_links WHERE item LIKE 'local:%';
         DELETE FROM conversation_requirements WHERE item LIKE 'local:%';
         INSERT OR IGNORE INTO conversation_requirements(task_id,item)
             SELECT task_id, item FROM work_item_links WHERE rowid IN (SELECT MIN(rowid) FROM work_item_links GROUP BY task_id);",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::task::{AgentKind, Task};

    #[test]
    fn only_content_changes_bump_the_revision_and_a_failed_change_writes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let path = Path::new("/work/site");
        let update = |change: &dyn Fn(&mut Project)| {
            let change = |project: &mut Project| {
                change(project);
                Ok(())
            };
            store.update_project(path, change).unwrap().0.revision
        };
        assert_eq!(update(&|project| project.name = "官网".into()), 0);
        assert_eq!(update(&|project| project.instructions = "用中文".into()), 1);
        assert_eq!(update(&|project| project.archived_ms = Some(1)), 1);
        assert!(
            store
                .update_project(path, |project| -> Result<()> {
                    project.instructions.clear();
                    anyhow::bail!("不行")
                })
                .is_err()
        );
        assert_eq!(store.project(path).unwrap().instructions, "用中文");
    }

    #[test]
    fn requirement_memories_move_into_the_projects_of_their_conversations_once() {
        let root = tempfile::tempdir().unwrap();
        let task = |path: &str| {
            Task::new(
                "会话".into(),
                String::new(),
                path.into(),
                AgentKind::Claude,
                "claude".into(),
            )
        };
        let (site, api) = (task("/work/site"), task("/work/api"));
        {
            let store = Store::open(root.path()).unwrap();
            store.save(&site).unwrap();
            store.save(&api).unwrap();
            let connection = store.connection.lock().unwrap();
            connection
                .execute_batch(
                    "PRAGMA user_version=0; CREATE TABLE requirement_memories (item TEXT PRIMARY KEY, body TEXT NOT NULL);",
                )
                .unwrap();
            let memory = |item: &str, body: Value| {
                connection
                    .execute(
                        "INSERT INTO requirement_memories VALUES(?1,?2)",
                        params![item, body.to_string()],
                    )
                    .unwrap();
            };
            memory(
                "local:topic:a",
                serde_json::json!({"title":"发布","brief":"先发 canary","created_ms":1,"notes":[
                    {"at_ms":3,"task_id":api.id(),"text":"接口已上线"},
                    {"at_ms":2,"task_id":"没了的会话","text":"文案已定"}]}),
            );
            memory(
                "meegle:p:1",
                serde_json::json!({"title":"改版","brief":"单子描述","created_ms":1,"finished_ms":9,"notes":[]}),
            );
            for (task, item) in [(site.id(), "local:topic:a"), (site.id(), "meegle:p:1")] {
                connection
                    .execute(
                        "INSERT INTO work_item_links VALUES(?1,?2,'{}')",
                        params![task, item],
                    )
                    .unwrap();
                connection
                    .execute(
                        "INSERT OR IGNORE INTO conversation_requirements(task_id,item) VALUES(?1,?2)",
                        params![task, item],
                    )
                    .unwrap();
            }
        }
        for _ in 0..2 {
            let store = Store::open(root.path()).unwrap();
            let texts = |path: &str| -> Vec<String> {
                let project = store.project(Path::new(path)).unwrap();
                project.memories.into_iter().map(|m| m.text).collect()
            };
            assert_eq!(
                texts("/work/site"),
                ["「发布」先发 canary", "「发布」文案已定"]
            );
            assert_eq!(texts("/work/api"), ["「发布」接口已上线"]);
            assert_eq!(
                store.assignments().unwrap(),
                [(site.id().to_owned(), "meegle:p:1".to_owned())]
            );
            assert!(!store.closed_items().unwrap()["meegle:p:1"].deleted);
        }
        let store = Store::open(root.path()).unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE requirement_memories SET body=json_insert(body,'$.notes[#]',json(?1)) WHERE item='meegle:p:1'",
                [serde_json::json!({"at_ms":20,"task_id":site.id(),"text":"更新后才记的"}).to_string()],
            )
            .unwrap();
        store.move_late_notes().unwrap();
        store.move_late_notes().unwrap();
        let memories = store.project(Path::new("/work/site")).unwrap().memories;
        assert_eq!(memories.len(), 3);
        assert_eq!(memories[2].text, "「改版」更新后才记的");
    }
}
