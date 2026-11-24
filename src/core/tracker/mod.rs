//! External project trackers behind one interface. Trackers own the truth; fay only links and caches.
pub mod command;
pub mod link;
pub mod meegle;
pub mod registry;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Serialized with the same lowercase names as `key()`, so stored JSON and storage keys never disagree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackerKind {
    Meegle,
    /// 只存在本机的主题：需求面板里用户自己建的需求，没有对应的项目管理工具
    Local,
}

impl TrackerKind {
    pub const ALL: [Self; 2] = [Self::Meegle, Self::Local];
    pub fn label(self) -> &'static str {
        match self {
            Self::Meegle => "Meegle",
            Self::Local => "本地主题",
        }
    }
    /// Stable storage key; renaming a variant must not orphan saved links.
    pub fn key(self) -> &'static str {
        match self {
            Self::Meegle => "meegle",
            Self::Local => "local",
        }
    }
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }
}

/// Identity of one external work item. `space` is the tracker's canonical space id, never a display name.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ItemRef {
    pub tracker: TrackerKind,
    pub space: String,
    pub id: String,
}

impl ItemRef {
    pub fn new(tracker: TrackerKind, space: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            tracker,
            space: space.into(),
            id: id.into(),
        }
    }
    /// `meegle:<space>:<id>`, used as the primary key in storage.
    pub fn key(&self) -> String {
        format!("{}:{}:{}", self.tracker.key(), self.space, self.id)
    }
    pub fn parse_key(key: &str) -> Option<Self> {
        let mut parts = key.splitn(3, ':');
        let tracker = TrackerKind::from_key(parts.next()?)?;
        let space = parts.next().filter(|part| !part.is_empty())?;
        let id = parts.next().filter(|part| !part.is_empty())?;
        Some(Self::new(tracker, space, id))
    }
}

/// A work item as listed in a todo view. Fields other than `reference` and `title` are best effort.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItem {
    pub reference: ItemRef,
    pub title: String,
    #[serde(default)]
    pub space_name: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    /// Current node or state, in the tracker's own words.
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub due: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub role: String,
    pub name: String,
    #[serde(default)]
    pub email: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDetail {
    pub item: WorkItem,
    pub description: String,
    pub people: Vec<Person>,
    /// 流程已经走完；Meegle 里是状态 key 为 end 的工作项
    #[serde(default)]
    pub finished: bool,
}

impl ItemDetail {
    /// Task text handed to an agent when a conversation starts from this item.
    pub fn brief(&self) -> String {
        let mut text = format!("# {}\n", self.item.title);
        if let Some(url) = &self.item.url {
            text.push_str(&format!(
                "\n{}：{url}\n",
                self.item.reference.tracker.label()
            ));
        }
        if !self.people.is_empty() {
            text.push('\n');
            for person in &self.people {
                text.push_str(&format!("- {}：{}\n", person.role, person.name));
            }
        }
        if !self.description.trim().is_empty() {
            text.push('\n');
            text.push_str(self.description.trim());
            text.push('\n');
        }
        text
    }
}

/// 工作项在项目管理工具里已经不存在（被删除）；和断网、没登录这类暂时读不到的情况分开
#[derive(Debug)]
pub struct ItemNotFound;

impl std::fmt::Display for ItemNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("工作项已经被删除")
    }
}

impl std::error::Error for ItemNotFound {}

/// 读工作项失败是因为它已经被删除
pub fn is_not_found(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<ItemNotFound>())
}

/// Writes reach shared team data, so every write states whether it really executes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteMode {
    DryRun,
    Execute,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WriteOutcome {
    pub executed: bool,
    /// The tracker's response, or the rendered request for a dry run.
    pub response: Value,
}

/// Result of creating a work item. The item exists once `item` is Some, even if `warnings`
/// reports follow-up steps (such as role assignment) that failed.
#[derive(Clone, Debug, PartialEq)]
pub struct Created {
    /// None for a dry run.
    pub item: Option<WorkItem>,
    pub warnings: Vec<String>,
    /// The tracker's create response, or the rendered request for a dry run.
    pub response: Value,
}

pub trait Tracker: Send + Sync {
    fn kind(&self) -> TrackerKind;
    /// Open work assigned to the signed-in user, across all spaces.
    fn my_todos(&self) -> Result<Vec<WorkItem>>;
    fn item(&self, reference: &ItemRef) -> Result<ItemDetail>;
    /// `Ok(None)` when the URL does not belong to this tracker. May query the tracker to canonicalize the space.
    fn resolve_url(&self, url: &str) -> Result<Option<ItemRef>>;
    fn comment(&self, reference: &ItemRef, markdown: &str, mode: WriteMode)
    -> Result<WriteOutcome>;
    /// Creates an item in the template's space by copying the template's choice fields (options,
    /// tags, priority) and replacing title and description. Free-text fields are not copied.
    /// The creator takes exactly `roles` (names or keys of the template's roles), never the
    /// template's own staffing; an unknown role fails before anything is written.
    fn create_from_template(
        &self,
        template: &ItemRef,
        title: &str,
        description: &str,
        roles: &[String],
        mode: WriteMode,
    ) -> Result<Created>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_keys_round_trip() {
        let reference = ItemRef::new(TrackerKind::Meegle, "p_demo", "1002");
        assert_eq!(reference.key(), "meegle:p_demo:1002");
        assert_eq!(ItemRef::parse_key(&reference.key()), Some(reference));
        assert_eq!(ItemRef::parse_key("meegle::1"), None);
        assert_eq!(ItemRef::parse_key("jira:a:1"), None);
        let json = serde_json::to_string(&TrackerKind::Meegle).unwrap();
        assert_eq!(json, format!("\"{}\"", TrackerKind::Meegle.key()));
    }

    #[test]
    fn brief_includes_people_and_description() {
        let detail = ItemDetail {
            item: WorkItem {
                reference: ItemRef::new(TrackerKind::Meegle, "p", "1"),
                title: "上传失败提示".into(),
                space_name: None,
                kind: None,
                stage: None,
                due: None,
                url: Some("https://meegle.example.com/demo/story/detail/1".into()),
            },
            description: "## 背景\n没有提示".into(),
            people: vec![Person {
                role: "Product Manager".into(),
                name: "Alice".into(),
                email: None,
            }],
            finished: false,
        };
        let brief = detail.brief();
        assert!(brief.starts_with("# 上传失败提示\n"));
        assert!(brief.contains("Meegle：https://meegle.example.com/demo/story/detail/1"));
        assert!(brief.contains("- Product Manager：Alice"));
        assert!(brief.ends_with("没有提示\n"));
    }
}
