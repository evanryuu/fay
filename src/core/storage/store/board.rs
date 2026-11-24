//! 需求面板：每个需求的「记忆」、每个会话已经看过的记忆版本、会话之间的消息
use super::Store;
use crate::{
    session::task::now_ms,
    tracker::{ItemRef, link::Link},
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

/// 一个需求最多保留这么多条进展，更早的从记忆里移走
const KEEP_NOTES: usize = 8;

pub(super) fn create_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS requirement_memories (item TEXT PRIMARY KEY, body TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS requirement_seen (task_id TEXT PRIMARY KEY, item TEXT NOT NULL, revision INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS conversation_messages (id INTEGER PRIMARY KEY, from_task TEXT NOT NULL, to_task TEXT NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL, at_ms INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS conversation_messages_pair ON conversation_messages(from_task, to_task);",
    )?;
    Ok(())
}

/// 一个需求的记忆：用户写的底稿，加上 Agent 记下的已定事项和进展；每次改动 revision 加一
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub item: ItemRef,
    pub title: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub brief: String,
    #[serde(default)]
    pub notes: Vec<Note>,
    #[serde(default)]
    pub revision: u64,
    pub created_ms: i64,
    /// 本地主题收起后不在面板上显示；Meegle 需求跟着会话走，不会收起
    #[serde(default)]
    pub archived_ms: Option<i64>,
    /// 项目管理工具里的当前节点或状态，面板上显示用；不算记忆内容，变了不加 revision
    #[serde(default)]
    pub stage: Option<String>,
    /// 项目管理工具里流程走完的时间（Fay 发现的时间），面板默认不显示已完成的需求
    #[serde(default)]
    pub finished_ms: Option<i64>,
    /// 项目管理工具里这张单已经被删除（Fay 发现的时间）；面板不再显示，记忆也不再交给 Agent
    #[serde(default)]
    pub deleted_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub at_ms: i64,
    /// 记下这条进展的会话
    pub task_id: String,
    pub text: String,
}

/// 两个会话之间的来往：条数、最近一条和它的时间；a、b 按 ID 排序，不分方向
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Channel {
    pub a: String,
    pub b: String,
    pub count: u64,
    pub last: String,
    pub last_from: String,
    pub last_ms: i64,
}

/// 会话间消息的种类：派发子任务，或者用 fay send 发的一条消息
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    Spawn,
    Send,
}

impl MessageKind {
    fn key(self) -> &'static str {
        match self {
            Self::Spawn => "spawn",
            Self::Send => "send",
        }
    }
}

impl Memory {
    pub fn new(item: ItemRef, title: impl Into<String>, url: Option<String>) -> Self {
        Self {
            item,
            title: title.into(),
            url,
            brief: String::new(),
            notes: Vec::new(),
            revision: 0,
            created_ms: now_ms(),
            archived_ms: None,
            stage: None,
            finished_ms: None,
            deleted_ms: None,
        }
    }
}

fn read_memory(connection: &Connection, item: &str) -> Result<Option<Memory>> {
    Ok(connection
        .query_row(
            "SELECT body FROM requirement_memories WHERE item=?1",
            [item],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .and_then(|body| serde_json::from_str(&body).ok()))
}

fn write_memory(connection: &Connection, memory: &Memory) -> Result<()> {
    connection.execute(
        "INSERT INTO requirement_memories(item,body) VALUES(?1,?2) ON CONFLICT(item) DO UPDATE SET body=excluded.body",
        params![memory.item.key(), serde_json::to_string(memory)?],
    )?;
    Ok(())
}

impl Store {
    /// 读不出来的行直接跳过
    pub fn memories(&self) -> Result<Vec<Memory>> {
        let connection = self.connection.lock().unwrap();
        let mut query =
            connection.prepare("SELECT body FROM requirement_memories ORDER BY rowid")?;
        let bodies = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(bodies
            .iter()
            .filter_map(|body| serde_json::from_str(body).ok())
            .collect())
    }

    pub fn memory(&self, item: &ItemRef) -> Result<Option<Memory>> {
        read_memory(&self.connection.lock().unwrap(), &item.key())
    }

    /// 已有的记忆原样保留；没有时按给的标题和链接建一份空的
    pub fn ensure_memory(&self, memory: &Memory) -> Result<Memory> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = read_memory(&transaction, &memory.item.key())?;
        let memory = match existing {
            Some(existing) => existing,
            None => {
                write_memory(&transaction, memory)?;
                memory.clone()
            }
        };
        transaction.commit()?;
        Ok(memory)
    }

    /// 在同一个事务里读出、修改、写回，revision 加一；记忆不存在时返回错误
    pub fn update_memory(
        &self,
        item: &ItemRef,
        change: impl FnOnce(&mut Memory),
    ) -> Result<Memory> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut memory = read_memory(&transaction, &item.key())?.context("这个需求还没有记忆")?;
        change(&mut memory);
        memory
            .notes
            .drain(..memory.notes.len().saturating_sub(KEEP_NOTES));
        memory.revision += 1;
        write_memory(&transaction, &memory)?;
        transaction.commit()?;
        Ok(memory)
    }

    /// 记下项目管理工具里的阶段和是否已完成；不加 revision，会话不会因此重新收到记忆。返回是否有变化
    pub fn set_memory_status(
        &self,
        item: &ItemRef,
        stage: Option<&str>,
        finished: bool,
    ) -> Result<bool> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut memory) = read_memory(&transaction, &item.key())? else {
            return Ok(false);
        };
        let finished_ms = match (finished, memory.finished_ms) {
            (true, Some(at)) => Some(at),
            (true, None) => Some(now_ms()),
            (false, _) => None,
        };
        let stage = stage.map(str::to_owned);
        // 读得到状态就说明单子还在（比如从回收站恢复了），去掉删除标记
        if memory.stage == stage && memory.finished_ms == finished_ms && memory.deleted_ms.is_none()
        {
            return Ok(false);
        }
        memory.stage = stage;
        memory.finished_ms = finished_ms;
        memory.deleted_ms = None;
        write_memory(&transaction, &memory)?;
        transaction.commit()?;
        Ok(true)
    }

    /// 记下这张单在项目管理工具里已经被删除；不加 revision。返回是否有变化
    pub fn mark_memory_deleted(&self, item: &ItemRef) -> Result<bool> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut memory) = read_memory(&transaction, &item.key())? else {
            return Ok(false);
        };
        if memory.deleted_ms.is_some() {
            return Ok(false);
        }
        memory.deleted_ms = Some(now_ms());
        write_memory(&transaction, &memory)?;
        transaction.commit()?;
        Ok(true)
    }

    /// 把会话放进一个需求：没关联过就补一条关联，再把它设为这个会话的需求，原来的需求留作历史；None 是放回自由区
    pub fn move_conversation(&self, task_id: &str, target: Option<&Link>) -> Result<()> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction()?;
        match target {
            Some(link) => {
                transaction.execute(
                    "INSERT INTO work_item_links(task_id,item,body) VALUES(?1,?2,?3) ON CONFLICT(task_id,item) DO NOTHING",
                    params![task_id, link.item.key(), serde_json::to_string(link)?],
                )?;
                transaction.execute(
                    "INSERT INTO conversation_requirements(task_id,item) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET item=excluded.item, declined_ms=NULL",
                    params![task_id, link.item.key()],
                )?;
            }
            // 放回自由区就是「这个会话不属于任何需求」，和用户说不需要需求单是同一个状态
            None => {
                transaction.execute(
                    "INSERT INTO conversation_requirements(task_id,declined_ms) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET item=NULL, declined_ms=excluded.declined_ms",
                    params![task_id, now_ms()],
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// 每个会话现在属于哪个需求，值是工作项编号；不属于任何需求的会话不在里面
    pub fn assignments(&self) -> Result<Vec<(String, String)>> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare(
            "SELECT task_id, item FROM conversation_requirements WHERE item IS NOT NULL",
        )?;
        Ok(query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 这个会话上一次拿到的是哪个需求的第几版记忆
    pub fn seen_memory(&self, task_id: &str) -> Result<Option<(String, u64)>> {
        Ok(self
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT item, revision FROM requirement_seen WHERE task_id=?1",
                [task_id],
                |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)),
            )
            .optional()?)
    }

    pub fn mark_memory_seen(&self, task_id: &str, item: &ItemRef, revision: u64) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "INSERT INTO requirement_seen(task_id,item,revision) VALUES(?1,?2,?3) ON CONFLICT(task_id) DO UPDATE SET item=excluded.item, revision=excluded.revision",
            params![task_id, item.key(), revision as i64],
        )?;
        Ok(())
    }

    pub fn record_message(
        &self,
        from: &str,
        to: &str,
        kind: MessageKind,
        text: &str,
    ) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "INSERT INTO conversation_messages(from_task,to_task,kind,text,at_ms) VALUES(?1,?2,?3,?4,?5)",
            params![from, to, kind.key(), text, now_ms()],
        )?;
        Ok(())
    }

    /// 每一对会话的来往，按最近一条的时间从新到旧
    pub fn channels(&self) -> Result<Vec<Channel>> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare(
            "WITH pairs AS (SELECT id, MIN(from_task,to_task) AS a, MAX(from_task,to_task) AS b, from_task, text, at_ms FROM conversation_messages)
             SELECT p.a, p.b, COUNT(*),
                    (SELECT q.text FROM pairs q WHERE q.a=p.a AND q.b=p.b ORDER BY q.id DESC LIMIT 1),
                    (SELECT q.from_task FROM pairs q WHERE q.a=p.a AND q.b=p.b ORDER BY q.id DESC LIMIT 1),
                    MAX(p.at_ms)
             FROM pairs p GROUP BY p.a, p.b ORDER BY MAX(p.at_ms) DESC",
        )?;
        Ok(query
            .query_map([], |row| {
                Ok(Channel {
                    a: row.get(0)?,
                    b: row.get(1)?,
                    count: row.get::<_, i64>(2)? as u64,
                    last: row.get(3)?,
                    last_from: row.get(4)?,
                    last_ms: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::{TrackerKind, WorkItem, link::LinkSource};

    fn link(task: &str, id: &str) -> Link {
        let item = WorkItem {
            reference: ItemRef::new(TrackerKind::Local, "topic", id),
            title: format!("主题 {id}"),
            space_name: None,
            kind: None,
            stage: None,
            due: None,
            url: None,
        };
        Link::new(task, &item, LinkSource::Manual)
    }

    #[test]
    fn moving_a_conversation_replaces_its_requirement_and_keeps_the_old_one_as_history() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .move_conversation("t1", Some(&link("t1", "a")))
            .unwrap();
        store
            .move_conversation("t1", Some(&link("t1", "b")))
            .unwrap();
        assert_eq!(
            store.assignments().unwrap(),
            vec![("t1".into(), "local:topic:b".into())]
        );
        assert_eq!(store.links_for_task("t1").unwrap().links.len(), 2);
        store.move_conversation("t1", None).unwrap();
        assert!(store.assignments().unwrap().is_empty());
        assert_eq!(
            store.requirement("t1").unwrap(),
            crate::storage::store::Requirement::Declined
        );
    }

    #[test]
    fn notes_bump_the_revision_and_only_the_latest_ones_are_kept() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let item = ItemRef::new(TrackerKind::Local, "topic", "a");
        store
            .ensure_memory(&Memory::new(item.clone(), "主题", None))
            .unwrap();
        for n in 0..10 {
            store
                .update_memory(&item, |memory| {
                    memory.notes.push(Note {
                        at_ms: n,
                        task_id: "t1".into(),
                        text: format!("进展 {n}"),
                    })
                })
                .unwrap();
        }
        let memory = store.memory(&item).unwrap().unwrap();
        assert_eq!(memory.revision, 10);
        assert_eq!(memory.notes.len(), KEEP_NOTES);
        assert_eq!(memory.notes.last().unwrap().text, "进展 9");
    }

    #[test]
    fn channels_count_both_directions_and_show_the_latest_message() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .record_message("a", "b", MessageKind::Spawn, "派发：改文案")
            .unwrap();
        store
            .record_message("b", "a", MessageKind::Send, "改好了")
            .unwrap();
        let channels = store.channels().unwrap();
        assert_eq!(channels.len(), 1);
        assert_eq!(
            (
                channels[0].count,
                channels[0].last.as_str(),
                channels[0].last_from.as_str()
            ),
            (2, "改好了", "b")
        );
    }
}
