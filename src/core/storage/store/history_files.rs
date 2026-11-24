//! 本机 Claude Code 历史文件读出来的内容，按文件大小和修改时间缓存；启动时不必把几个 GB 的历史重新解析一遍
use super::Store;
use crate::session::history::HistoryCache;
use anyhow::Result;
use rusqlite::{Connection, params};

pub(super) fn create_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS history_files (path TEXT PRIMARY KEY, body TEXT NOT NULL);",
    )?;
    Ok(())
}

impl Store {
    /// 读不出来的行直接丢掉，那个文件下次重新解析
    pub fn history_cache(&self) -> Result<HistoryCache> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare("SELECT path, body FROM history_files")?;
        let rows = query
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(path, body)| Some((path, serde_json::from_str(&body).ok()?)))
            .collect())
    }

    /// 整个换成这次扫描见到的文件，已经删掉的历史文件一起去掉
    pub fn save_history_cache(&self, cache: &HistoryCache) -> Result<()> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM history_files", [])?;
        for (path, file) in cache {
            transaction.execute(
                "INSERT INTO history_files(path, body) VALUES(?1, ?2)",
                params![path, serde_json::to_string(file)?],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }
}
