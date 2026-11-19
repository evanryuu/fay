//! Reads a Slack thread through the signed-in `slackctl` CLI, for turning a discussion into a requirement.
use crate::tracker::command::{Runner, find_executable};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf, sync::Arc};

#[derive(Debug, PartialEq, Eq)]
pub struct ThreadRef {
    /// `https://<team>.slack.com`; slackctl otherwise reads from its default workspace.
    pub workspace: String,
    pub channel: String,
    /// Timestamp of the thread's first message, e.g. `1792580000.280199`.
    pub root: String,
}

/// `https://<team>.slack.com/archives/<channel>/p<16 digits>[?thread_ts=<root>]`. A reply link carries
/// the root in `thread_ts`; a top-level link's own timestamp is the root.
pub fn parse_permalink(url: &str) -> Option<ThreadRef> {
    let (origin, rest) = url.split_once("/archives/")?;
    let workspace = origin.trim_end_matches('/').to_string();
    if !workspace.starts_with("https://") {
        return None;
    }
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut parts = path.trim_end_matches('/').split('/');
    let channel = parts.next().filter(|c| !c.is_empty())?.to_string();
    let message = parts.next()?.strip_prefix('p')?;
    if message.len() < 7 || !message.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let own_ts = format!(
        "{}.{}",
        &message[..message.len() - 6],
        &message[message.len() - 6..]
    );
    let root = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("thread_ts="))
        .filter(|ts| !ts.is_empty())
        .map(str::to_string)
        .unwrap_or(own_ts);
    Some(ThreadRef {
        workspace,
        channel,
        root,
    })
}

/// 链接指向的那条消息自己的时间戳；`parse_permalink` 只给讨论串起点
pub fn message_ts(url: &str) -> Option<String> {
    let path = url.split_once("/archives/")?.1.split('?').next()?;
    let digits = path
        .trim_end_matches('/')
        .split('/')
        .nth(1)?
        .strip_prefix('p')?;
    (digits.len() >= 7 && digits.bytes().all(|b| b.is_ascii_digit())).then(|| {
        format!(
            "{}.{}",
            &digits[..digits.len() - 6],
            &digits[digits.len() - 6..]
        )
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlackIdentity {
    pub id: String,
    /// `https://<team>.slack.com/`，拼消息链接用
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlackUser {
    pub name: String,
    /// 机器人和应用，例如审批、日历、工单通知
    pub bot: bool,
}

pub struct Slack {
    program: PathBuf,
    runner: Arc<dyn Runner>,
}

impl Slack {
    pub fn new(program: PathBuf, runner: Arc<dyn Runner>) -> Self {
        Self { program, runner }
    }

    pub fn detect() -> Option<Self> {
        find_executable("slackctl").map(|program| {
            Self::new(
                program,
                Arc::new(crate::tracker::command::SystemRunner::default()),
            )
        })
    }

    fn call(&self, args: &[&str]) -> Result<Value> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let out = self.runner.run(&self.program, &args)?;
        serde_json::from_str(&out).context("slackctl 返回的不是 JSON")
    }

    /// 默认工作区里当前登录的是谁、工作区地址是什么
    pub fn identity(&self) -> Result<SlackIdentity> {
        let user = self.call(&["auth", "test"])?;
        match (user["user_id"].as_str(), user["url"].as_str()) {
            (Some(id), Some(url)) if !id.is_empty() && !url.is_empty() => Ok(SlackIdentity {
                id: id.to_string(),
                url: format!("{}/", url.trim_end_matches('/')),
            }),
            _ => bail!("slackctl 没有登录 Slack，先运行 slackctl auth import-desktop"),
        }
    }

    /// 你加入的频道和群私信的名字，按 ID 查；群私信的名字以 `mpdm-` 开头
    pub fn channel_names(&self) -> Result<HashMap<String, String>> {
        let list = self.call(&[
            "channel",
            "list",
            "--types",
            "public_channel,private_channel,mpim",
            "--limit",
            "1000",
        ])?;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                Some((
                    c["id"].as_str()?.to_string(),
                    c["name"].as_str()?.to_string(),
                ))
            })
            .collect())
    }

    /// 默认工作区里的用户；查不到时返回 None
    pub fn user(&self, id: &str) -> Option<SlackUser> {
        let found = self.call(&["user", "get", id]).ok()?;
        let name = ["real_name", "display_name", "name"]
            .iter()
            .find_map(|key| found[*key].as_str().filter(|s| !s.is_empty()))?;
        Some(SlackUser {
            name: name.to_string(),
            bot: found["is_bot"].as_bool().unwrap_or(false),
        })
    }

    /// 默认工作区里的一条消息：正文、发送人和时间戳
    pub fn message(&self, channel: &str, ts: &str) -> Result<Value> {
        self.call(&["message", "get", channel, ts])
    }

    /// 频道最近的顶层消息，或者 `thread` 这个讨论串里的回复
    pub fn history(&self, channel: &str, thread: Option<&str>, limit: usize) -> Result<Vec<Value>> {
        let limit = limit.to_string();
        let mut args = vec!["message", "list", channel, "--limit", &limit];
        if let Some(thread) = thread {
            args.extend(["--thread-ts", thread]);
        }
        Ok(self.call(&args)?.as_array().cloned().unwrap_or_default())
    }

    /// 默认工作区里的消息搜索结果，最新的在前
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Value>> {
        let found = self.call(&["search", "messages", query, "--limit", &limit.to_string()])?;
        Ok(found["messages"].as_array().cloned().unwrap_or_default())
    }

    /// The thread as plain lines `姓名：内容`, oldest first, with attached file names.
    pub fn read_thread(&self, url: &str) -> Result<String> {
        let Some(thread) = parse_permalink(url) else {
            bail!("不是 Slack 消息链接：{url}");
        };
        let messages = self.call(&[
            "message",
            "list",
            &thread.channel,
            "--thread-ts",
            &thread.root,
            "--limit",
            "200",
            "--workspace",
            &thread.workspace,
        ])?;
        let messages = messages.as_array().cloned().unwrap_or_default();
        if messages.is_empty() {
            bail!("读不到这个线程，可能你不在这个频道里：{url}");
        }
        let mut names: HashMap<String, String> = HashMap::new();
        let mut lines = Vec::new();
        for message in &messages {
            let user = message["user"].as_str().unwrap_or_default().to_string();
            if !user.is_empty() && !names.contains_key(&user) {
                let name = self
                    .call(&["user", "get", &user, "--workspace", &thread.workspace])
                    .ok()
                    .and_then(|u| {
                        ["real_name", "display_name", "name"]
                            .iter()
                            .find_map(|key| {
                                u[*key]
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                            })
                    })
                    .unwrap_or_else(|| user.clone());
                names.insert(user.clone(), name);
            }
            let author = names.get(&user).cloned().unwrap_or_else(|| "未知".into());
            let files: Vec<&str> = message["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f["name"].as_str())
                .collect();
            let mut line = format!("{author}：{}", message["text"].as_str().unwrap_or_default());
            if !files.is_empty() {
                line.push_str(&format!(" [附件：{}]", files.join("、")));
            }
            lines.push(line);
        }
        Ok(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::command::fake::ScriptedRunner;

    #[test]
    fn permalinks_resolve_to_the_thread_root() {
        assert_eq!(
            parse_permalink("https://x.slack.com/archives/C0123456789/p1792580000280199"),
            Some(ThreadRef {
                workspace: "https://x.slack.com".into(),
                channel: "C0123456789".into(),
                root: "1792580000.280199".into()
            })
        );
        assert_eq!(
            parse_permalink(
                "https://x.slack.com/archives/C0C/p1792580081709529?thread_ts=1792580000.280199&cid=C0C"
            )
            .unwrap()
            .root,
            "1792580000.280199"
        );
        assert_eq!(parse_permalink("https://x.slack.com/archives/C0C"), None);
        assert_eq!(
            message_ts(
                "https://x.slack.com/archives/C0C/p1792580081709529?thread_ts=1792580000.280199&cid=C0C"
            )
            .as_deref(),
            Some("1792580081.709529")
        );
        assert_eq!(parse_permalink("https://example.com/a/p1"), None);
    }

    #[test]
    fn threads_render_names_and_files_and_cache_user_lookups() {
        let runner = Arc::new(
            ScriptedRunner::default()
                .on(
                    &["message", "list", "--thread-ts", "1.000002"],
                    r#"[{"user":"U1","text":"上传失败没提示","files":[{"name":"shot.png"}]},{"user":"U1","text":"先建单"}]"#,
                )
                .on(&["user", "get", "U1"], r#"{"real_name":"Alice"}"#),
        );
        let slack = Slack::new("/bin/slackctl".into(), runner.clone());
        let text = slack
            .read_thread("https://x.slack.com/archives/C1/p1000002")
            .unwrap();
        assert_eq!(
            text,
            "Alice：上传失败没提示 [附件：shot.png]\nAlice：先建单"
        );
        assert_eq!(runner.calls().iter().filter(|c| c[0] == "user").count(), 1);
    }
}
