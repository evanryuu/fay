//! Slack 待办和监听开关；后台服务写入，窗口读取并标记处理
use super::Store;
use crate::integrations::slack_todos::{SlackTodo, SlackWatch, later};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

/// 处理完的待办留这么久再删，期间同一讨论串再来消息还能接上
const KEEP_HANDLED_MS: i64 = 14 * 24 * 60 * 60 * 1000;

pub(super) fn create_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS slack_todos (key TEXT PRIMARY KEY, body TEXT NOT NULL, updated_ms INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS slack_watch (id INTEGER PRIMARY KEY CHECK (id = 1), enabled INTEGER NOT NULL DEFAULT 0, floor TEXT, synced_ms INTEGER, error TEXT);
         INSERT OR IGNORE INTO slack_watch(id) VALUES(1);
         CREATE TABLE IF NOT EXISTS slack_live (id INTEGER PRIMARY KEY CHECK (id = 1), connected INTEGER NOT NULL DEFAULT 0, error TEXT);
         INSERT OR IGNORE INTO slack_live(id) VALUES(1);",
    )?;
    Ok(())
}

/// 读不出来的行直接跳过，它们下次同步会被新数据覆盖
fn load(connection: &Connection) -> Result<Vec<SlackTodo>> {
    let mut query = connection.prepare("SELECT body FROM slack_todos")?;
    let bodies = query
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(bodies
        .iter()
        .filter_map(|body| serde_json::from_str(body).ok())
        .collect())
}

impl Store {
    pub fn slack_watch(&self) -> Result<SlackWatch> {
        let watch = self
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT w.enabled,w.floor,w.synced_ms,w.error,l.connected,l.error FROM slack_watch w, slack_live l WHERE w.id=1 AND l.id=1",
                [],
                |row| {
                    Ok(SlackWatch {
                        enabled: row.get(0)?,
                        floor: row.get(1)?,
                        synced_ms: row.get(2)?,
                        error: row.get(3)?,
                        live: row.get(4)?,
                        live_error: row.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(watch.unwrap_or_default())
    }

    /// 从关到开时清掉起点和上次同步时间，关着期间的消息不补收，界面也不会显示几天前的检查时间
    pub fn set_slack_watch(&self, enabled: bool) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "UPDATE slack_watch SET floor=CASE WHEN ?1 AND NOT enabled THEN NULL ELSE floor END, synced_ms=CASE WHEN ?1 AND NOT enabled THEN NULL ELSE synced_ms END, error=NULL, enabled=?1 WHERE id=1",
            [enabled],
        )?;
        Ok(())
    }

    /// 后台服务报告实时连接的状态；只有它写，界面只读
    pub fn set_slack_live(&self, connected: bool, error: Option<&str>) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "UPDATE slack_live SET connected=?1, error=?2 WHERE id=1",
            params![connected, error],
        )?;
        Ok(())
    }

    pub fn set_slack_floor(&self, floor: &str) -> Result<()> {
        self.connection
            .lock()
            .unwrap()
            .execute("UPDATE slack_watch SET floor=?1 WHERE id=1", [floor])?;
        Ok(())
    }

    /// 成功时记下时间并清掉错误；失败时只记错误，保留上一次成功的时间
    pub fn record_slack_sync(&self, at_ms: i64, error: Option<&str>) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "UPDATE slack_watch SET synced_ms=CASE WHEN ?2 IS NULL THEN ?1 ELSE synced_ms END, error=?2 WHERE id=1",
            params![at_ms, error],
        )?;
        Ok(())
    }

    pub fn slack_todos(&self) -> Result<Vec<SlackTodo>> {
        load(&self.connection.lock().unwrap())
    }

    /// 写入有变化的待办，顺带删掉处理完很久的；处理进度取库里和传入的较新者，同步不会冲掉刚点的「忽略」
    pub fn save_slack_todos(&self, todos: &[SlackTodo], now_ms: i64) -> Result<()> {
        let mut connection = self.connection.lock().unwrap();
        // 先拿写锁再读：延迟事务读完再升级写锁时，另一个进程刚写过就会直接报 BUSY，不等待
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        save(&transaction, todos, now_ms)?;
        transaction.commit()?;
        Ok(())
    }

    /// `through` 及以前的消息算处理过；之后再来的消息会让这条待办重新出现
    pub fn handle_slack_todo(&self, key: &str, through: &str, now_ms: i64) -> Result<()> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mut todo) = load(&transaction)?.into_iter().find(|t| t.key == key) {
            todo.handled = Some(through.to_string());
            save(&transaction, &[todo], now_ms)?;
        }
        transaction.commit()?;
        Ok(())
    }
}

fn save(transaction: &Transaction, todos: &[SlackTodo], now_ms: i64) -> Result<()> {
    let saved = load(transaction)?;
    for todo in todos {
        let mut todo = todo.clone();
        if let Some(handled) = saved
            .iter()
            .find(|old| old.key == todo.key)
            .and_then(|old| old.handled.clone())
            && todo
                .handled
                .as_deref()
                .is_none_or(|ours| later(&handled, ours))
        {
            todo.handled = Some(handled);
        }
        transaction.execute(
            "INSERT INTO slack_todos(key,body,updated_ms) VALUES(?1,?2,?3) ON CONFLICT(key) DO UPDATE SET body=excluded.body,updated_ms=excluded.updated_ms",
            params![todo.key, serde_json::to_string(&todo)?, now_ms],
        )?;
    }
    for old in saved {
        if !todos.iter().any(|todo| todo.key == old.key)
            && !old.open()
            && old.latest_ms() < now_ms - KEEP_HANDLED_MS
        {
            transaction.execute("DELETE FROM slack_todos WHERE key=?1", [old.key])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::slack_todos::SlackMessage;

    fn todo(key: &str, ts: &str) -> SlackTodo {
        SlackTodo {
            key: key.into(),
            place: "私信".into(),
            source: Default::default(),
            thread: None,
            messages: vec![SlackMessage {
                ts: ts.into(),
                author: "a".into(),
                text: "t".into(),
                permalink: "https://x.slack.com/archives/D1/p1".into(),
            }],
            handled: None,
        }
    }

    #[test]
    fn turning_the_watch_back_on_starts_from_a_new_floor() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        assert!(!store.slack_watch().unwrap().enabled);
        store.set_slack_watch(true).unwrap();
        store.set_slack_floor("5.000000").unwrap();
        store.set_slack_watch(true).unwrap();
        assert_eq!(
            store.slack_watch().unwrap().floor.as_deref(),
            Some("5.000000")
        );
        store.record_slack_sync(100, None).unwrap();
        store.set_slack_watch(false).unwrap();
        store.set_slack_watch(true).unwrap();
        let watch = store.slack_watch().unwrap();
        assert_eq!((watch.floor, watch.synced_ms), (None, None));
    }

    #[test]
    fn a_failed_sync_keeps_the_last_success_time() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        store.record_slack_sync(100, None).unwrap();
        store.record_slack_sync(200, Some("没有登录")).unwrap();
        let watch = store.slack_watch().unwrap();
        assert_eq!(
            (watch.synced_ms, watch.error.as_deref()),
            (Some(100), Some("没有登录"))
        );
        store.record_slack_sync(300, None).unwrap();
        assert_eq!(store.slack_watch().unwrap().error, None);
    }

    #[test]
    fn a_sync_that_read_before_the_user_ignored_does_not_reopen_the_todo() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        store
            .save_slack_todos(&[todo("D1", "1.000000")], 0)
            .unwrap();
        let read_by_sync = store.slack_todos().unwrap();
        store.handle_slack_todo("D1", "1.000000", 0).unwrap();
        store.save_slack_todos(&read_by_sync, 0).unwrap();
        assert!(!store.slack_todos().unwrap()[0].open());
    }

    #[test]
    fn handled_todos_are_removed_after_two_weeks_but_open_ones_stay() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        store
            .save_slack_todos(&[todo("D1", "1.000000"), todo("D2", "1.000000")], 0)
            .unwrap();
        store.handle_slack_todo("D1", "1.000000", 0).unwrap();
        assert!(
            !store
                .slack_todos()
                .unwrap()
                .iter()
                .find(|t| t.key == "D1")
                .unwrap()
                .open()
        );
        store
            .save_slack_todos(&[], KEEP_HANDLED_MS + 10_000)
            .unwrap();
        let keys: Vec<_> = store
            .slack_todos()
            .unwrap()
            .into_iter()
            .map(|t| t.key)
            .collect();
        assert_eq!(keys, ["D2"]);
    }
}
