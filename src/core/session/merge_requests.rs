//! 从 Claude Code 的会话记录里找出这个会话提过的 MR / PR。
use super::{search, task::Task};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{BufRead, BufReader, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequest {
    pub url: String,
    /// 例如 longbridge/allsum-cloud
    pub repository: String,
    pub number: u64,
    /// 会话记录里的 ISO 时间
    pub created_at: String,
}

/// 一个记录文件读到了哪里；记录只会往后追加，下次从 offset 接着读
#[derive(Default)]
struct Scan {
    offset: u64,
    /// 已经发出、还没看到输出的建 MR 命令
    pending: BTreeSet<String>,
    found: Vec<MergeRequest>,
}

static SCANS: LazyLock<Mutex<HashMap<PathBuf, Scan>>> = LazyLock::new(Mutex::default);

/// 会阻塞。最近提的排在最前面
pub fn list(root: &Path, task: &Task) -> Result<Vec<MergeRequest>> {
    let mut scans = SCANS.lock().unwrap();
    let mut result: Vec<MergeRequest> = vec![];
    for path in search::claude_files(root, task)? {
        if !path.is_file() {
            continue;
        }
        let scan = scans.entry(path.clone()).or_default();
        scan.read(&path)?;
        for item in &scan.found {
            if !result.iter().any(|known| known.url == item.url) {
                result.push(item.clone());
            }
        }
    }
    result.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(result)
}

impl Scan {
    fn read(&mut self, path: &Path) -> Result<()> {
        let mut file = fs::File::open(path)?;
        if file.metadata()?.len() < self.offset {
            *self = Self::default();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::with_capacity(1 << 20, file);
        let mut line = vec![];
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            // CLI 可能正写到一半，没有换行的末行留到下次再读
            if read == 0 || line.last() != Some(&b'\n') {
                return Ok(());
            }
            self.offset += read as u64;
            self.line(&String::from_utf8_lossy(&line));
        }
    }

    fn line(&mut self, line: &str) {
        let relevant = line.contains("\"pr-link\"")
            || (line.contains("\"tool_use\"")
                && (line.contains("merge_request") || line.contains("/pulls")))
            || (!self.pending.is_empty() && line.contains("\"tool_result\""));
        if !relevant {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let at = value["timestamp"].as_str().unwrap_or_default();
        if value["type"] == "pr-link" {
            if let Some(url) = value["prUrl"].as_str() {
                self.add(url, at);
            }
            return;
        }
        for part in value["message"]["content"].as_array().into_iter().flatten() {
            if part["type"] == "tool_use" {
                if let (Some(id), Some(command)) =
                    (part["id"].as_str(), part["input"]["command"].as_str())
                    && creates_by_api(command)
                {
                    self.pending.insert(id.to_owned());
                }
            } else if part["type"] == "tool_result"
                && let Some(id) = part["tool_use_id"].as_str()
                && self.pending.remove(id)
            {
                let mut urls = BTreeSet::new();
                collect_urls(&part["content"], &mut urls);
                // 输出里有好几个链接时分不清哪个是刚建的，不猜
                if urls.len() == 1 {
                    self.add(urls.first().unwrap(), at);
                }
            }
        }
    }

    fn add(&mut self, url: &str, at: &str) {
        let Some((url, repository, number)) = parse(url) else {
            return;
        };
        if self.found.iter().any(|item| item.url == url) {
            return;
        }
        self.found.push(MergeRequest {
            url: url.to_owned(),
            repository: repository.to_owned(),
            number,
            created_at: at.to_owned(),
        });
    }
}

/// Claude Code 自己会给 gh pr create、glab mr create 这类命令记 pr-link，这里只补它不记的：直接调接口和 git push 选项
fn creates_by_api(command: &str) -> bool {
    if command.contains("merge_request.create") {
        return true;
    }
    // merge_requests/123/notes 这种是操作已有的 MR
    let collection = ["/merge_requests", "/pulls"].iter().any(|name| {
        command
            .match_indices(name)
            .any(|(at, _)| !command[at + name.len()..].starts_with(['/', '?']))
    });
    collection && (command.contains("POST") || command.contains("title="))
}

fn collect_urls(content: &Value, urls: &mut BTreeSet<String>) {
    match content {
        Value::String(text) => urls.extend(
            text.match_indices("https://")
                .filter_map(|(at, _)| parse(&text[at..]))
                .map(|(url, ..)| url.to_owned()),
        ),
        Value::Array(parts) => parts
            .iter()
            .for_each(|part| collect_urls(&part["text"], urls)),
        _ => {}
    }
}

/// 从文字开头取出 MR / PR 链接，返回去掉后缀的链接、仓库和编号
fn parse(text: &str) -> Option<(&str, &str, u64)> {
    let host = text.strip_prefix("https://")?;
    let end = host
        .find(|c: char| !(c.is_ascii_alphanumeric() || "._-/".contains(c)))
        .unwrap_or(host.len());
    let (_, path) = host[..end].split_once('/')?;
    let (repository, rest) = path
        .split_once("/-/merge_requests/")
        .or_else(|| path.split_once("/pull/"))?;
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let number = rest[..digits].parse().ok()?;
    let length = rest.as_ptr() as usize - text.as_ptr() as usize + digits;
    Some((&text[..length], repository, number))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::task::AgentKind;
    use serde_json::json;
    use std::io::Write;

    const MR: &str = "https://gitlab.example.com/web/h5/-/merge_requests/12";

    fn append(path: &Path, lines: &[Value]) {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }

    fn link(url: &str, at: &str) -> Value {
        json!({"type": "pr-link", "prUrl": url, "timestamp": at})
    }

    fn command(id: &str, command: &str, output: &str) -> [Value; 2] {
        [
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "input": {"command": command}}]}}),
            json!({"type": "user", "timestamp": "2026-12-25T01:00:00Z", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": output}]}}),
        ]
    }

    fn listed(path: &Path) -> Vec<String> {
        let mut task = Task::new(
            "会话".into(),
            "任务".into(),
            "/repo".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.transcript = Some(path.to_path_buf());
        list(Path::new("/missing"), &task)
            .unwrap()
            .into_iter()
            .map(|item| format!("{}#{}", item.repository, item.number))
            .collect()
    }

    #[test]
    fn repeated_links_are_listed_once_and_new_ones_show_up_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        append(
            &path,
            &[
                link(MR, "2026-12-24T01:00:00Z"),
                link(MR, "2026-12-24T02:00:00Z"),
            ],
        );
        assert_eq!(listed(&path), ["web/h5#12"]);
        append(
            &path,
            &[link(
                "https://github.com/acme/app/pull/7",
                "2026-12-24T03:00:00Z",
            )],
        );
        assert_eq!(listed(&path), ["acme/app#7", "web/h5#12"]);
    }

    #[test]
    fn a_line_still_being_written_is_picked_up_once_it_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        let line = link(MR, "2026-12-24T01:00:00Z").to_string();
        fs::write(&path, &line[..40]).unwrap();
        assert!(listed(&path).is_empty());
        fs::write(&path, format!("{line}\n")).unwrap();
        assert_eq!(listed(&path), ["web/h5#12"]);
    }

    #[test]
    fn merge_requests_created_through_the_api_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        let output = format!(r#"{{"iid":12,"web_url":"{MR}"}}"#);
        append(
            &path,
            &command(
                "1",
                "glab api projects/1/merge_requests -X POST -f title=x",
                &output,
            ),
        );
        assert_eq!(listed(&path), ["web/h5#12"]);
    }

    #[test]
    fn merge_requests_that_were_only_looked_at_are_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        append(
            &path,
            &command(
                "1",
                "curl https://gitlab.example.com/api/v4/projects/1/merge_requests",
                MR,
            ),
        );
        append(
            &path,
            &command(
                "2",
                "glab api projects/1/merge_requests/12/notes -X POST -f body=x",
                MR,
            ),
        );
        append(&path, &command("3", "glab mr view 12", MR));
        assert!(listed(&path).is_empty());
    }
}
