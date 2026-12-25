//! 总管的目标和进度，以及用户设成「总管别管」的会话；界面、MCP 进程和后台服务都会改
use super::Store;
use crate::workflow::overseer::Overseer;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::collections::BTreeSet;

pub(super) fn create_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS overseers (task_id TEXT PRIMARY KEY, body TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS overseer_excluded (task_id TEXT PRIMARY KEY);
         -- 旧版把用户的普通会话标成总管，那时还没有 history；现在总管是单独的角色，把那些会话还给用户
         DELETE FROM overseers WHERE json_extract(body, '$.history') IS NULL;",
    )?;
    Ok(())
}

impl Store {
    pub fn overseers(&self) -> Result<Vec<Overseer>> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare("SELECT body FROM overseers")?;
        let bodies = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(bodies
            .iter()
            .filter_map(|body| serde_json::from_str(body).ok())
            .collect())
    }

    pub fn overseer(&self, task_id: &str) -> Result<Option<Overseer>> {
        read(&self.connection.lock().unwrap(), task_id)
    }

    pub fn save_overseer(&self, overseer: &Overseer) -> Result<()> {
        write(&self.connection.lock().unwrap(), overseer)
    }

    /// 在一个先拿写锁的事务里读、改、写，返回改完的样子；已经不是总管时什么都不做
    pub fn update_overseer(
        &self,
        task_id: &str,
        change: impl FnOnce(&mut Overseer),
    ) -> Result<Option<Overseer>> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut overseer = read(&transaction, task_id)?;
        if let Some(overseer) = &mut overseer {
            change(overseer);
            write(&transaction, overseer)?;
        }
        transaction.commit()?;
        Ok(overseer)
    }

    pub fn delete_overseer(&self, task_id: &str) -> Result<()> {
        self.connection
            .lock()
            .unwrap()
            .execute("DELETE FROM overseers WHERE task_id=?1", [task_id])?;
        Ok(())
    }

    pub fn overseer_excluded(&self) -> Result<BTreeSet<String>> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare("SELECT task_id FROM overseer_excluded")?;
        Ok(query
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_overseer_excluded(&self, task_id: &str, excluded: bool) -> Result<()> {
        self.connection.lock().unwrap().execute(
            if excluded {
                "INSERT OR IGNORE INTO overseer_excluded(task_id) VALUES(?1)"
            } else {
                "DELETE FROM overseer_excluded WHERE task_id=?1"
            },
            [task_id],
        )?;
        Ok(())
    }
}

fn read(connection: &Connection, task_id: &str) -> Result<Option<Overseer>> {
    let body = connection
        .query_row(
            "SELECT body FROM overseers WHERE task_id=?1",
            [task_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(body.and_then(|body| serde_json::from_str(&body).ok()))
}

fn write(connection: &Connection, overseer: &Overseer) -> Result<()> {
    connection.execute(
        "INSERT INTO overseers(task_id,body) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET body=excluded.body",
        params![overseer.task_id, serde_json::to_string(overseer)?],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_marked_by_the_old_version_is_given_back_to_the_user() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .save_overseer(&Overseer::new("new", "目标", "标准", 1))
            .unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                r#"INSERT INTO overseers VALUES('old','{"task_id":"old","goal":"旧","acceptance":"旧","state":"done"}')"#,
                [],
            )
            .unwrap();
        drop(store);
        let left = Store::open(root.path()).unwrap().overseers().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].task_id, "new");
    }
}
