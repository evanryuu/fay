//! 会话之间的消息：派发子任务和 fay send
use super::Store;
use crate::session::task::now_ms;
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;

pub(super) fn create_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS conversation_messages (id INTEGER PRIMARY KEY, from_task TEXT NOT NULL, to_task TEXT NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL, at_ms INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS conversation_messages_pair ON conversation_messages(from_task, to_task);",
    )?;
    Ok(())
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

impl Store {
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
