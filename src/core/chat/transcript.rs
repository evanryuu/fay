//! 把 Claude Code 自己存的会话记录（`~/.claude/projects/<项目>/<id>.jsonl`）拆成一问一答，聊天界面打开历史会话时用
use super::{Image, result_text};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read},
    path::Path,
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
    Interrupted,
    Compacted,
}

/// 斜杠命令和 `!` 命令在记录里留下的标签行，不是用户打的话
const COMMAND_ECHO: [&str; 3] = ["<command-", "<local-command-", "<bash-"];
const INTERRUPTED: &str = "[Request interrupted by user";

/// 只读这个会话自己的主对话：跳过子 Agent（sidechain）、系统插入的 meta 行和别的会话的行，和 `session::search` 的过滤一致；只看前 bytes 个字节
pub fn read(path: &Path, session: &str, bytes: u64) -> Result<Vec<Entry>> {
    let mut entries = vec![];
    let mut tools: HashMap<String, usize> = HashMap::new();
    for line in BufReader::new(fs::File::open(path)?.take(bytes)).lines() {
        let line = line?;
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // `/compact` 之后的长摘要以用户身份写进记录，但它不是用户说的话
        if value["sessionId"] != session
            || value["isSidechain"] == true
            || value["isMeta"] == true
            || value["isCompactSummary"] == true
        {
            continue;
        }
        let content = &value["message"]["content"];
        match value["type"].as_str() {
            Some("system") if value["subtype"] == "compact_boundary" => {
                entries.push(Entry::Compacted)
            }
            Some("user") => {
                let mut images: Vec<Image> = content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"] == "image")
                    .filter_map(|part| {
                        Some(Image {
                            media_type: part["source"]["media_type"].as_str()?.to_owned(),
                            data: part["source"]["data"].as_str()?.to_owned(),
                        })
                    })
                    .collect();
                if let Some(text) = content.as_str() {
                    push_user(&mut entries, text, vec![]);
                }
                for part in content.as_array().into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("text") => {
                            let text = part["text"].as_str().unwrap_or_default();
                            push_user(&mut entries, text, std::mem::take(&mut images))
                        }
                        Some("tool_result") => {
                            let id = part["tool_use_id"].as_str().unwrap_or_default();
                            if let Some(Entry::Tool {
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
                        _ => {}
                    }
                }
                if !images.is_empty() {
                    entries.push(Entry::User {
                        text: String::new(),
                        images,
                    });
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

fn push_user(entries: &mut Vec<Entry>, text: &str, images: Vec<Image>) {
    let text = text.trim();
    if (text.is_empty() && images.is_empty())
        || COMMAND_ECHO.iter().any(|prefix| text.starts_with(prefix))
    {
        return;
    }
    if text.starts_with(INTERRUPTED) {
        entries.push(Entry::Interrupted);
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
