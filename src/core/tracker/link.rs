//! Links between fay conversations and external work items.
use super::{ItemRef, WorkItem};
use serde::{Deserialize, Serialize};

/// How a link came to exist, so automatic links can be told apart from deliberate ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkSource {
    /// The conversation was started from this todo.
    Todo,
    /// A tracker URL appeared in the task text.
    Url,
    /// The user linked it by hand.
    Manual,
    /// The item was created from fay for this conversation.
    Created,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub task_id: String,
    pub item: ItemRef,
    /// Title and URL as of linking time, for display before the tracker answers.
    pub title: String,
    #[serde(default)]
    pub url: Option<String>,
    pub source: LinkSource,
    pub linked_ms: i64,
    /// The Slack thread the item was written from, when the agent filed it from one.
    #[serde(default)]
    pub slack_url: Option<String>,
}

impl Link {
    pub fn new(task_id: impl Into<String>, item: &WorkItem, source: LinkSource) -> Self {
        Self {
            task_id: task_id.into(),
            item: item.reference.clone(),
            title: item.title.clone(),
            url: item.url.clone(),
            source,
            linked_ms: crate::session::task::now_ms(),
            slack_url: None,
        }
    }
}

/// Every http(s) URL in free text, in order, without duplicates. Trailing punctuation is trimmed.
pub fn urls(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(start) = [rest.find("http://"), rest.find("https://")]
        .into_iter()
        .flatten()
        .min()
    {
        let candidate = &rest[start..];
        let end = candidate
            // Pasted Chinese text puts full-width punctuation right after links, so stop at any non-ASCII char.
            .find(|c: char| {
                !c.is_ascii_graphic() || matches!(c, '<' | '>' | '"' | '\'' | '`' | '|')
            })
            .unwrap_or(candidate.len());
        let url = candidate[..end]
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}'])
            .to_string();
        if !url.is_empty() && !found.contains(&url) {
            found.push(url);
        }
        rest = &candidate[end..];
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_urls_from_markdown_and_chat_text() {
        let text = "看下 https://meegle.example.com/demo/story/detail/1，\
            还有 [PRD](https://docs.example.com/wiki/abc) 和 <https://a.com/x|label>. \
            重复 https://meegle.example.com/demo/story/detail/1";
        assert_eq!(
            urls(text),
            vec![
                "https://meegle.example.com/demo/story/detail/1",
                "https://docs.example.com/wiki/abc",
                "https://a.com/x",
            ]
        );
        assert!(urls("没有链接").is_empty());
        assert_eq!(
            urls("先 https://a.com/1 再 http://b.com/2"),
            vec!["https://a.com/1", "http://b.com/2"],
            "an https link before an http link is not skipped"
        );
    }
}
