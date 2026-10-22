//! Persistence for tracker links and todo snapshots. Snapshots are a display cache, never the truth.
use super::Store;
use crate::tracker::{ItemRef, TrackerKind, WorkItem, link::Link};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn create_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS work_item_links (task_id TEXT NOT NULL, item TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(task_id,item));
         CREATE INDEX IF NOT EXISTS work_item_links_item ON work_item_links(item);
         CREATE TABLE IF NOT EXISTS todo_snapshots (tracker TEXT PRIMARY KEY, body TEXT NOT NULL, fetched_ms INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS tracker_templates (tracker TEXT PRIMARY KEY, url TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS tracker_sites (tracker TEXT PRIMARY KEY, url TEXT NOT NULL);",
    )?;
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Links {
    pub links: Vec<Link>,
    /// Rows that could not be decoded and were skipped, so callers can say the list is incomplete.
    pub unreadable: usize,
}

/// The last todo list fetched from one tracker, so the UI has something to show before refreshing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoSnapshot {
    pub items: Vec<WorkItem>,
    pub fetched_ms: i64,
}

impl Store {
    /// URL of the work item new items are copied from, as the user pasted it. None until chosen.
    pub fn tracker_template(&self, tracker: TrackerKind) -> Result<Option<String>> {
        Ok(self
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT url FROM tracker_templates WHERE tracker=?1",
                [tracker.key()],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_tracker_template(&self, tracker: TrackerKind, url: &str) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "INSERT INTO tracker_templates(tracker,url) VALUES(?1,?2) ON CONFLICT(tracker) DO UPDATE SET url=excluded.url",
            params![tracker.key(), url],
        )?;
        Ok(())
    }

    /// The team's own site for a tracker, e.g. `https://project.example.com`. None until the user sets it.
    pub fn tracker_site(&self, tracker: TrackerKind) -> Result<Option<String>> {
        Ok(self
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT url FROM tracker_sites WHERE tracker=?1",
                [tracker.key()],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// `None` removes the site. A different site also drops that tracker's cached todos and template,
    /// which belong to the old team.
    pub fn set_tracker_site(&self, tracker: TrackerKind, url: Option<&str>) -> Result<()> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction()?;
        let old: Option<String> = transaction
            .query_row(
                "SELECT url FROM tracker_sites WHERE tracker=?1",
                [tracker.key()],
                |row| row.get(0),
            )
            .optional()?;
        if old.as_deref() != url {
            transaction.execute(
                "DELETE FROM todo_snapshots WHERE tracker=?1",
                [tracker.key()],
            )?;
            transaction.execute(
                "DELETE FROM tracker_templates WHERE tracker=?1",
                [tracker.key()],
            )?;
        }
        match url {
            Some(url) => transaction.execute(
                "INSERT INTO tracker_sites(tracker,url) VALUES(?1,?2) ON CONFLICT(tracker) DO UPDATE SET url=excluded.url",
                params![tracker.key(), url],
            )?,
            None => transaction.execute("DELETE FROM tracker_sites WHERE tracker=?1", [tracker.key()])?,
        };
        transaction.commit()?;
        Ok(())
    }

    /// Linking the same item twice keeps the first link's source and time.
    pub fn link_work_item(&self, link: &Link) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "INSERT INTO work_item_links(task_id,item,body) VALUES(?1,?2,?3) ON CONFLICT(task_id,item) DO NOTHING",
            params![link.task_id, link.item.key(), serde_json::to_string(link)?],
        )?;
        Ok(())
    }

    pub fn unlink_work_item(&self, task_id: &str, item: &ItemRef) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "DELETE FROM work_item_links WHERE task_id=?1 AND item=?2",
            params![task_id, item.key()],
        )?;
        Ok(())
    }

    pub fn links_for_task(&self, task_id: &str) -> Result<Links> {
        self.read_links(
            "SELECT body FROM work_item_links WHERE task_id=?1 ORDER BY rowid",
            task_id,
        )
    }

    pub fn links_for_item(&self, item: &ItemRef) -> Result<Links> {
        self.read_links(
            "SELECT body FROM work_item_links WHERE item=?1 ORDER BY rowid",
            &item.key(),
        )
    }

    /// Every link, for building a board in one query instead of one per task.
    pub fn all_links(&self) -> Result<Links> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare("SELECT body FROM work_item_links ORDER BY rowid")?;
        let bodies = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(decode_links(bodies))
    }

    fn read_links(&self, sql: &str, key: &str) -> Result<Links> {
        let connection = self.connection.lock().unwrap();
        let mut query = connection.prepare(sql)?;
        let bodies = query
            .query_map([key], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(decode_links(bodies))
    }

    pub fn save_todo_snapshot(
        &self,
        tracker: TrackerKind,
        items: &[WorkItem],
        fetched_ms: i64,
    ) -> Result<()> {
        self.connection.lock().unwrap().execute(
            "INSERT INTO todo_snapshots(tracker,body,fetched_ms) VALUES(?1,?2,?3) ON CONFLICT(tracker) DO UPDATE SET body=excluded.body,fetched_ms=excluded.fetched_ms",
            params![tracker.key(), serde_json::to_string(items)?, fetched_ms],
        )?;
        Ok(())
    }

    pub fn todo_snapshot(&self, tracker: TrackerKind) -> Result<Option<TodoSnapshot>> {
        let row = self
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT body,fetched_ms FROM todo_snapshots WHERE tracker=?1",
                [tracker.key()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        row.map(|(body, fetched_ms)| {
            Ok(TodoSnapshot {
                items: serde_json::from_str(&body).context("待办缓存无法读取")?,
                fetched_ms,
            })
        })
        .transpose()
    }
}

/// One unreadable row (e.g. written by a newer fay) must not hide every other link on the board.
fn decode_links(bodies: Vec<String>) -> Links {
    let mut links = Links::default();
    for body in bodies {
        match serde_json::from_str(&body) {
            Ok(link) => links.links.push(link),
            Err(_) => links.unreadable += 1,
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use crate::{
        storage::store::Store,
        tracker::{
            ItemRef, TrackerKind, WorkItem,
            link::{Link, LinkSource},
        },
    };

    fn item(id: &str) -> WorkItem {
        WorkItem {
            reference: ItemRef::new(TrackerKind::Meegle, "p_demo", id),
            title: format!("item {id}"),
            space_name: None,
            kind: Some("story".into()),
            stage: None,
            due: None,
            url: Some(format!("https://meegle.example.com/demo/story/detail/{id}")),
        }
    }

    #[test]
    fn links_are_idempotent_and_queryable_both_ways() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let first = Link::new("task-a", &item("1"), LinkSource::Todo);
        store.link_work_item(&first).unwrap();
        store
            .link_work_item(&Link::new("task-a", &item("1"), LinkSource::Manual))
            .unwrap();
        store
            .link_work_item(&Link::new("task-b", &item("1"), LinkSource::Url))
            .unwrap();
        store
            .link_work_item(&Link::new("task-a", &item("2"), LinkSource::Url))
            .unwrap();

        let for_a = store.links_for_task("task-a").unwrap().links;
        assert_eq!(for_a.len(), 2);
        assert_eq!(for_a[0], first, "the first link keeps its source");
        let for_item = store.links_for_item(&item("1").reference).unwrap().links;
        assert_eq!(
            for_item
                .iter()
                .map(|l| l.task_id.as_str())
                .collect::<Vec<_>>(),
            ["task-a", "task-b"]
        );
        assert_eq!(store.all_links().unwrap().links.len(), 3);

        store
            .unlink_work_item("task-a", &item("1").reference)
            .unwrap();
        assert_eq!(store.links_for_task("task-a").unwrap().links.len(), 1);
    }

    #[test]
    fn an_unreadable_link_is_skipped_and_counted() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        store
            .link_work_item(&Link::new("task-a", &item("1"), LinkSource::Todo))
            .unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO work_item_links(task_id,item,body) VALUES('task-b','meegle:p_demo:2','{broken')",
                [],
            )
            .unwrap();
        let all = store.all_links().unwrap();
        assert_eq!(all.links.len(), 1);
        assert_eq!(all.unreadable, 1);
    }

    #[test]
    fn the_template_choice_is_remembered_and_replaceable() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        assert_eq!(store.tracker_template(TrackerKind::Meegle).unwrap(), None);
        store
            .set_tracker_template(TrackerKind::Meegle, "https://a/1")
            .unwrap();
        store
            .set_tracker_template(TrackerKind::Meegle, "https://a/2")
            .unwrap();
        assert_eq!(
            store
                .tracker_template(TrackerKind::Meegle)
                .unwrap()
                .as_deref(),
            Some("https://a/2")
        );
    }

    #[test]
    fn the_tracker_site_is_unset_until_the_user_saves_one() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        assert_eq!(store.tracker_site(TrackerKind::Meegle).unwrap(), None);
        let site = Some("https://meegle.example.com");
        store.set_tracker_site(TrackerKind::Meegle, site).unwrap();
        assert_eq!(
            store.tracker_site(TrackerKind::Meegle).unwrap().as_deref(),
            site
        );
        store
            .save_todo_snapshot(TrackerKind::Meegle, &[item("1")], 10)
            .unwrap();
        store
            .set_tracker_template(
                TrackerKind::Meegle,
                "https://meegle.example.com/demo/story/detail/1",
            )
            .unwrap();

        // Saving the same site again keeps the old team's data.
        store.set_tracker_site(TrackerKind::Meegle, site).unwrap();
        assert!(store.todo_snapshot(TrackerKind::Meegle).unwrap().is_some());

        // A different team's site drops the cached todos and template that came from the old one.
        store
            .set_tracker_site(TrackerKind::Meegle, Some("https://other.example.com"))
            .unwrap();
        assert_eq!(store.todo_snapshot(TrackerKind::Meegle).unwrap(), None);
        assert_eq!(store.tracker_template(TrackerKind::Meegle).unwrap(), None);

        store.set_tracker_site(TrackerKind::Meegle, None).unwrap();
        assert_eq!(store.tracker_site(TrackerKind::Meegle).unwrap(), None);
    }

    #[test]
    fn todo_snapshots_survive_reopening() {
        let directory = tempfile::tempdir().unwrap();
        {
            let store = Store::open(directory.path()).unwrap();
            assert_eq!(store.todo_snapshot(TrackerKind::Meegle).unwrap(), None);
            store
                .save_todo_snapshot(TrackerKind::Meegle, &[item("1")], 10)
                .unwrap();
            store
                .save_todo_snapshot(TrackerKind::Meegle, &[item("1"), item("2")], 20)
                .unwrap();
        }
        let store = Store::open(directory.path()).unwrap();
        let snapshot = store.todo_snapshot(TrackerKind::Meegle).unwrap().unwrap();
        assert_eq!(snapshot.fetched_ms, 20);
        assert_eq!(snapshot.items.len(), 2);
    }
}
