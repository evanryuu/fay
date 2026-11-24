//! 会话在等的 Slack 回复；MCP 工具登记，后台服务排队和送出
use super::Store;
use crate::integrations::slack_follow::Follow;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub(super) fn create_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS slack_follows (task_id TEXT PRIMARY KEY, body TEXT NOT NULL);",
    )?;
    Ok(())
}

impl Store {
    /// 读不出来的行直接跳过
    pub fn slack_follows(&self) -> Result<Vec<Follow>> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare("SELECT body FROM slack_follows")?;
        let bodies = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(bodies
            .iter()
            .filter_map(|body| serde_json::from_str(body).ok())
            .collect())
    }

    pub fn slack_follow(&self, task_id: &str) -> Result<Option<Follow>> {
        let body = self
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT body FROM slack_follows WHERE task_id=?1",
                [task_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(body.and_then(|body| serde_json::from_str(&body).ok()))
    }

    /// 在一个先拿写锁的事务里读、改、写一个会话的记录：MCP 进程登记和后台服务排队可能同时发生，不能互相覆盖；改完既不再等也没有要送的回复时删掉这一行
    pub fn update_slack_follow<T>(
        &self,
        task_id: &str,
        change: impl FnOnce(&mut Follow) -> T,
    ) -> Result<T> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let body = transaction
            .query_row(
                "SELECT body FROM slack_follows WHERE task_id=?1",
                [task_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let mut follow: Follow = body
            .and_then(|body| serde_json::from_str(&body).ok())
            .unwrap_or_else(|| Follow {
                task_id: task_id.to_string(),
                ..Follow::default()
            });
        let before = follow.clone();
        let result = change(&mut follow);
        if follow != before {
            if follow.waits.is_empty() && follow.queue.is_empty() && follow.muted.is_empty() {
                transaction.execute("DELETE FROM slack_follows WHERE task_id=?1", [task_id])?;
            } else {
                transaction.execute(
                    "INSERT INTO slack_follows(task_id,body) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET body=excluded.body",
                    params![task_id, serde_json::to_string(&follow)?],
                )?;
            }
        }
        transaction.commit()?;
        Ok(result)
    }
}
