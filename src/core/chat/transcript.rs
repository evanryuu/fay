//! 把 Claude Code 自己存的会话记录（`~/.claude/projects/<项目>/<id>.jsonl`）拆成一问一答，聊天界面打开历史会话时用
use super::{Image, result_text};
use crate::workflow::overseer;
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Entry {
    User {
        text: String,
        images: Vec<Image>,
    },
    /// Fay 自动叫醒总管的消息
    Wake {
        text: String,
    },
    Assistant {
        text: String,
    },
    Thinking {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        input: Value,
        result: Option<String>,
        error: bool,
        patch: Value,
    },
    /// 后台任务跑完或停下时系统插入的通知，只留它自带的那行摘要
    Task {
        text: String,
    },
    Interrupted,
    Compacted,
}

/// 斜杠命令和 `!` 命令在记录里留下的标签行，不是用户打的话
const COMMAND_ECHO: [&str; 3] = ["<command-", "<local-command-", "<bash-"];
const INTERRUPTED: &str = "[Request interrupted by user";

/// 派出子 Agent 的工具调用编号写在它记录旁边的 meta 文件里；还没开始写记录时返回空
pub fn read_agent(transcripts: &[PathBuf], tool_use: &str) -> Result<Vec<Entry>> {
    let files = transcripts
        .iter()
        .filter_map(|path| fs::read_dir(path.with_extension("").join("subagents")).ok())
        .flatten();
    for path in files.filter_map(|file| Some(file.ok()?.path())) {
        let Some(stem) = path
            .to_str()
            .and_then(|path| path.strip_suffix(".meta.json"))
        else {
            continue;
        };
        let meta: Value = serde_json::from_slice(&fs::read(&path)?).unwrap_or_default();
        let record = format!("{stem}.jsonl");
        if meta["toolUseId"] == tool_use && Path::new(&record).exists() {
            return parse(BufReader::new(fs::File::open(record)?), |_| true);
        }
    }
    Ok(vec![])
}

/// 只读这个会话自己的主对话：跳过子 Agent（sidechain）、系统插入的 meta 行和别的会话的行，和 `session::search` 的过滤一致；只看前 bytes 个字节
pub fn read(path: &Path, session: &str, bytes: u64) -> Result<Vec<Entry>> {
    parse(BufReader::new(fs::File::open(path)?.take(bytes)), |value| {
        value["sessionId"] == session && value["isSidechain"] != true
    })
}

fn parse(lines: impl BufRead, belongs: impl Fn(&Value) -> bool) -> Result<Vec<Entry>> {
    let mut entries = vec![];
    let mut tools: HashMap<String, usize> = HashMap::new();
    for line in lines.lines() {
        let line = line?;
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // `/compact` 之后的长摘要以用户身份写进记录，但它不是用户说的话
        if !belongs(&value) || value["isMeta"] == true || value["isCompactSummary"] == true {
            continue;
        }
        let content = &value["message"]["content"];
        match value["type"].as_str() {
            Some("system") if value["subtype"] == "compact_boundary" => {
                entries.push(Entry::Compacted)
            }
            // Claude 干活时发来的消息不单独成行，记在附件里
            Some("attachment")
                if value["attachment"]["type"] == "queued_command"
                    && value["attachment"]["isMeta"] != true =>
            {
                push_message(&mut entries, &value["attachment"]["prompt"]);
            }
            Some("user") => {
                push_message(&mut entries, content);
                for part in content.as_array().into_iter().flatten() {
                    let id = part["tool_use_id"].as_str().unwrap_or_default();
                    if part["type"] == "tool_result"
                        && let Some(Entry::Tool {
                            result,
                            error,
                            patch,
                            ..
                        }) = tools.get(id).and_then(|index| entries.get_mut(*index))
                    {
                        *result = Some(result_text(&part["content"]));
                        *error = part["is_error"] == true;
                        *patch = value["toolUseResult"]["structuredPatch"].clone();
                    }
                }
            }
            Some("assistant") => {
                for part in content.as_array().into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("text") => {
                            push_assistant(&mut entries, part["text"].as_str().unwrap_or_default())
                        }
                        Some("thinking") => {
                            let text = part["thinking"].as_str().unwrap_or_default();
                            if !text.is_empty() {
                                entries.push(Entry::Thinking { text: text.into() });
                            }
                        }
                        // 后台子 Agent 用这个工具交最终报告，报告就是它的回答
                        Some("tool_use") if part["name"] == "SubagentHandback" => {
                            let report = part["input"]["message"].as_str().unwrap_or_default();
                            push_assistant(&mut entries, report)
                        }
                        Some("tool_use") => {
                            let id = part["id"].as_str().unwrap_or_default().to_owned();
                            tools.insert(id.clone(), entries.len());
                            entries.push(Entry::Tool {
                                id,
                                name: part["name"].as_str().unwrap_or_default().to_owned(),
                                input: part["input"].clone(),
                                result: None,
                                error: false,
                                patch: Value::Null,
                            });
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(entries)
}

/// 一条以用户身份发出的消息，内容是一段文字，或者文字和图片混排
fn push_message(entries: &mut Vec<Entry>, content: &Value) {
    if let Some(text) = content.as_str() {
        return push_user(entries, text, vec![]);
    }
    let parts = || content.as_array().into_iter().flatten();
    let mut images: Vec<Image> = parts()
        .filter(|part| part["type"] == "image")
        .filter_map(|part| {
            Some(Image {
                media_type: part["source"]["media_type"].as_str()?.to_owned(),
                data: part["source"]["data"].as_str()?.to_owned(),
            })
        })
        .collect();
    for part in parts().filter(|part| part["type"] == "text") {
        let text = part["text"].as_str().unwrap_or_default();
        push_user(entries, text, std::mem::take(&mut images));
    }
    if !images.is_empty() {
        entries.push(Entry::User {
            text: String::new(),
            images,
        });
    }
}

/// 第一对 `<tag>…</tag>` 中间的文字
fn tagged<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{tag}>"))?;
    Some(rest.split_once(&format!("</{tag}>"))?.0.trim())
}

/// 用户实际打的内容：斜杠命令还原成一行，粘贴内容去掉外面的标签
fn typed(text: &str) -> String {
    if text.starts_with("<command-message>")
        && let Some(name) = tagged(text, "command-name")
    {
        let args = tagged(text, "command-args").unwrap_or_default();
        return format!("{name} {args}").trim().to_owned();
    }
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| {
            !(line.starts_with("<pasted_content id=") || line.starts_with("</pasted_content"))
        })
        .collect();
    kept.join("\n").trim().to_owned()
}

fn push_user(entries: &mut Vec<Entry>, text: &str, images: Vec<Image>) {
    if text.trim_start().starts_with("<task-notification>") {
        entries.extend(
            text.split("<task-notification>")
                .filter_map(|notice| tagged(notice, "summary"))
                .map(|text| Entry::Task { text: text.into() }),
        );
        return;
    }
    let text = typed(text.trim());
    if (text.is_empty() && images.is_empty())
        || COMMAND_ECHO.iter().any(|prefix| text.starts_with(prefix))
    {
        return;
    }
    if text.starts_with(INTERRUPTED) {
        entries.push(Entry::Interrupted);
    } else if text.starts_with(overseer::WAKE) {
        entries.push(Entry::Wake { text });
    } else {
        entries.push(Entry::User {
            text: text.to_owned(),
            images,
        });
    }
}

/// 记录里每个内容块单独一行，同一段回复的几块文字合成一个气泡
fn push_assistant(entries: &mut Vec<Entry>, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    if let Some(Entry::Assistant { text: previous }) = entries.last_mut() {
        previous.push_str("\n\n");
        previous.push_str(text);
    } else {
        entries.push(Entry::Assistant {
            text: text.to_owned(),
        });
    }
}
