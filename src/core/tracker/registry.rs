//! All configured trackers as one source of todos and links.
use super::{ItemRef, Tracker, TrackerKind, WorkItem, link, meegle::Meegle};
use crate::storage::store::Store;
use anyhow::Error;
use std::sync::Arc;

/// Todos from every tracker; one tracker failing (signed out, offline) must not hide the others.
pub struct Todos {
    pub items: Vec<WorkItem>,
    pub failures: Vec<(TrackerKind, Error)>,
}

#[derive(Clone, Default)]
pub struct Trackers {
    trackers: Vec<Arc<dyn Tracker>>,
}

impl Trackers {
    pub fn new(trackers: Vec<Arc<dyn Tracker>>) -> Self {
        Self { trackers }
    }

    /// Trackers the user has set a site for and whose CLI is installed on this machine.
    pub fn detect(store: &Store) -> Self {
        let mut trackers: Vec<Arc<dyn Tracker>> = Vec::new();
        if let Some(meegle) = store
            .tracker_site(TrackerKind::Meegle)
            .ok()
            .flatten()
            .and_then(|site| Meegle::detect(&site))
        {
            trackers.push(Arc::new(meegle));
        }
        Self::new(trackers)
    }

    pub fn is_empty(&self) -> bool {
        self.trackers.is_empty()
    }

    pub fn kinds(&self) -> Vec<TrackerKind> {
        self.trackers.iter().map(|tracker| tracker.kind()).collect()
    }

    pub fn get(&self, kind: TrackerKind) -> Option<&Arc<dyn Tracker>> {
        self.trackers.iter().find(|tracker| tracker.kind() == kind)
    }

    pub fn todos(&self) -> Todos {
        let mut todos = Todos {
            items: Vec::new(),
            failures: Vec::new(),
        };
        for tracker in &self.trackers {
            match tracker.my_todos() {
                Ok(items) => todos.items.extend(items),
                Err(error) => todos.failures.push((tracker.kind(), error)),
            }
        }
        todos
    }

    /// Work items referenced by URLs in `text`. Unrecognized URLs are ignored. A recognized URL that
    /// cannot be resolved is reported in `failures` rather than dropped, and does not block the others.
    pub fn detect_refs(&self, text: &str) -> DetectedRefs {
        let mut detected = DetectedRefs::default();
        for url in link::urls(text) {
            for tracker in &self.trackers {
                match tracker.resolve_url(&url) {
                    Ok(None) => continue,
                    Ok(Some(reference)) => {
                        if !detected.refs.contains(&reference) {
                            detected.refs.push(reference);
                        }
                    }
                    Err(error) => detected.failures.push((url.clone(), error)),
                }
                break;
            }
        }
        detected
    }
}

#[derive(Default)]
pub struct DetectedRefs {
    pub refs: Vec<ItemRef>,
    /// URLs a tracker recognized but could not resolve, e.g. a space the user cannot access.
    pub failures: Vec<(String, Error)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::{Created, ItemDetail, WriteMode, WriteOutcome, meegle::parse_url};
    use anyhow::{Result, anyhow, bail};

    struct Fake {
        todos: Result<Vec<WorkItem>, String>,
    }

    impl Tracker for Fake {
        fn kind(&self) -> TrackerKind {
            TrackerKind::Meegle
        }
        fn my_todos(&self) -> Result<Vec<WorkItem>> {
            self.todos.clone().map_err(|e| anyhow!(e))
        }
        fn item(&self, _: &ItemRef) -> Result<ItemDetail> {
            bail!("unused")
        }
        /// Mirrors production: refs carry the canonical space key, and an inaccessible space errors.
        fn resolve_url(&self, url: &str) -> Result<Option<ItemRef>> {
            match parse_url(url) {
                Some(p) if p.simple_name == "secret" => bail!("没有访问权限"),
                Some(p) => Ok(Some(ItemRef::new(TrackerKind::Meegle, "p_demo", p.id))),
                None => Ok(None),
            }
        }
        fn comment(&self, _: &ItemRef, _: &str, _: WriteMode) -> Result<WriteOutcome> {
            bail!("unused")
        }
        fn create_from_template(
            &self,
            _: &ItemRef,
            _: &str,
            _: &str,
            _: &[String],
            _: WriteMode,
        ) -> Result<Created> {
            bail!("unused")
        }
    }

    fn todo(id: &str) -> WorkItem {
        WorkItem {
            reference: ItemRef::new(TrackerKind::Meegle, "p", id),
            title: id.into(),
            space_name: None,
            kind: None,
            stage: None,
            due: None,
            url: None,
        }
    }

    #[test]
    fn todos_keep_successes_and_report_failures() {
        let trackers = Trackers::new(vec![
            Arc::new(Fake {
                todos: Ok(vec![todo("1")]),
            }),
            Arc::new(Fake {
                todos: Err("未登录".into()),
            }),
        ]);
        let todos = trackers.todos();
        assert_eq!(todos.items.len(), 1);
        assert_eq!(todos.failures.len(), 1);
        assert_eq!(todos.failures[0].1.to_string(), "未登录");
    }

    #[test]
    fn detect_refs_dedupes_and_ignores_unknown_urls() {
        let trackers = Trackers::new(vec![Arc::new(Fake { todos: Ok(vec![]) })]);
        let detected = trackers.detect_refs(
            "见 https://meegle.example.com/secret/story/detail/1 和 \
             https://meegle.example.com/demo/story/detail/7 和 \
             https://example.com 以及 https://meegle.example.com/demo/story/detail/7?x=1",
        );
        assert_eq!(
            detected.refs,
            vec![ItemRef::new(TrackerKind::Meegle, "p_demo", "7")],
            "an inaccessible link does not block the others"
        );
        assert_eq!(detected.failures.len(), 1);
        assert!(detected.failures[0].0.contains("/secret/"));
    }
}
