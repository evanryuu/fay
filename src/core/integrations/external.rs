//! Local Claude hooks enqueue status only; the desktop owns task and unread state.
use crate::{
    session::task::{AgentKind, Status, Task},
    session::{history, search},
    storage::store::Store,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
    },
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const FLAG: &str = "--external-claude-event";
const EVENTS: &[&str] = &[
    "UserPromptSubmit",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "StopFailure",
    "Notification",
    "SessionEnd",
];

/// 以前装过、现在不再需要的事件：配置时只把 Fay 自己的那一条清掉，不再安装
const RETIRED: &[&str] = &["PermissionRequest"];

pub fn claude_home() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude")
        })
}

fn resolved(path: &Path) -> PathBuf {
    // A hook can arrive before its transcript exists. Resolve existing ancestors too.
    path.ancestors()
        .find_map(|parent| {
            parent.canonicalize().ok().and_then(|base| {
                path.strip_prefix(parent).ok().map(|tail| {
                    if tail.as_os_str().is_empty() {
                        base
                    } else {
                        base.join(tail)
                    }
                })
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}
fn quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}
fn command(root: &Path, home: &Path) -> String {
    format!(
        "{} {FLAG} {} {}",
        quote(&root.join("bin/fay-hook")),
        quote(root),
        quote(home)
    )
}

/// Only appends/removes the exact hook command owned by this Fay data directory.
pub fn configure(root: &Path, home: &Path, executable: &Path, enabled: bool) -> Result<()> {
    fs::create_dir_all(root)?;
    fs::create_dir_all(home)?;
    let _lock = lock(&home.join(".fay-settings.lock"))?;
    let settings = resolved(&home.join("settings.json"));
    let before = match fs::read(&settings) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e.into()),
    };
    let mut value: Value = if before.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&before)
            .context("Claude settings.json 不是有效 JSON，已保留原文件")?
    };
    ensure!(
        value.is_object(),
        "Claude settings.json 必须是对象，已保留原文件"
    );
    if enabled {
        ensure!(
            value["disableAllHooks"] != true,
            "Claude 已停用所有 hooks，请先在 Claude 配置中启用"
        );
    }
    let owned = command(root, home);
    let hooks = value
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| json!({}));
    ensure!(hooks.is_object(), "Claude hooks 配置格式无效，已保留原文件");
    for event in EVENTS.iter().chain(RETIRED) {
        if let Some(entries) = hooks.get(*event) {
            ensure!(
                entries.is_array(),
                "Claude {event} hooks 配置格式无效，已保留原文件"
            );
        }
    }
    for event in EVENTS {
        let entries = hooks
            .as_object_mut()
            .unwrap()
            .entry(*event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        entries.retain_mut(|entry| {
            if let Some(handlers) = entry.get_mut("hooks").and_then(Value::as_array_mut) {
                let count = handlers.len();
                handlers.retain(|hook| {
                    let command = hook["command"].as_str().unwrap_or_default();
                    command != owned && !orphaned(command)
                });
                return handlers.len() == count || !handlers.is_empty();
            }
            true
        });
        if enabled {
            let mut entry = json!({"hooks":[{"type":"command","command":owned,"timeout":10}]});
            if *event == "Notification" {
                entry["matcher"] =
                    "permission_prompt|elicitation_dialog|elicitation_url_dialog".into();
            }
            entries.push(entry);
        }
    }
    for event in RETIRED {
        let object = hooks.as_object_mut().unwrap();
        let Some(entries) = object.get_mut(*event).and_then(Value::as_array_mut) else {
            continue;
        };
        let before = entries.len();
        entries.retain_mut(|entry| {
            let Some(handlers) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let count = handlers.len();
            handlers.retain(|hook| {
                let command = hook["command"].as_str().unwrap_or_default();
                command != owned && !orphaned(command)
            });
            handlers.len() == count || !handlers.is_empty()
        });
        // 只有删掉了 Fay 的那一条才去掉空键，用户自己留着的空数组不动
        if entries.is_empty() && before > 0 {
            object.remove(*event);
        }
    }
    // Keep other applications' hooks and all unrelated settings, including future fields.
    if enabled {
        let helper = root.join("bin/fay-hook");
        fs::create_dir_all(helper.parent().unwrap())?;
        // macOS checks a new executable's signature on its first run, which can outlast the hook timeout, so keep an identical helper.
        let unchanged = fs::metadata(&helper).ok().map(|m| m.len())
            == fs::metadata(executable).ok().map(|m| m.len())
            && fs::read(&helper).ok() == Some(fs::read(executable)?);
        if !unchanged {
            let temporary = helper.with_extension(uuid::Uuid::new_v4().to_string());
            fs::copy(executable, &temporary)?;
            fs::set_permissions(&temporary, fs::Permissions::from_mode(0o755))?;
            fs::rename(temporary, helper)?;
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&value)?;
    bytes.push(b'\n');
    if bytes != before {
        let current = fs::read(&settings).unwrap_or_default();
        ensure!(current == before, "Claude 配置刚被其他应用修改，请重试");
        if !before.is_empty() {
            let backup =
                settings.with_extension(format!("json.fay-backup-{}", uuid::Uuid::new_v4()));
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(backup)?;
            file.write_all(&before)?;
            file.sync_all()?;
        }
        let temporary = settings.with_extension(format!("json.fay-{}", uuid::Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        if let Ok(metadata) = fs::metadata(&settings) {
            fs::set_permissions(&temporary, metadata.permissions())?;
        }
        fs::rename(temporary, &settings)?;
    }
    fs::write(
        root.join("external-claude-enabled"),
        if enabled { "true" } else { "false" },
    )?;
    Ok(())
}

fn saved_choice(root: &Path) -> Option<bool> {
    fs::read_to_string(root.join("external-claude-enabled"))
        .ok()
        .map(|s| s.trim() != "false")
}

/// Whether hooks from this data directory should record events.
pub fn enabled(root: &Path) -> bool {
    saved_choice(root).unwrap_or(true)
}

/// Whether the app should install its hooks on launch. Only the default data directory opts in
/// unasked: a temporary directory would leave a hook in the global settings that outlives it.
pub fn enabled_on_launch(root: &Path) -> bool {
    saved_choice(root).unwrap_or_else(|| root == crate::storage::default_root())
}

/// A hook another Fay data directory installed whose helper no longer exists, e.g. a deleted test directory.
fn orphaned(command: &str) -> bool {
    let Some((helper, _)) = command.split_once(&format!(" {FLAG} ")) else {
        return false;
    };
    let Some(helper) = helper.strip_prefix('\'').and_then(|h| h.strip_suffix('\'')) else {
        return false;
    };
    !Path::new(&helper.replace("'\\''", "'")).exists()
}

struct Lock(File);
impl Drop for Lock {
    fn drop(&mut self) {
        // Explicit unlock also releases the lock if a concurrently spawned child inherited the fd.
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
fn lock(path: &Path) -> Result<Lock> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    ensure!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "另一个 Fay 正在使用外部会话同步"
    );
    Ok(Lock(file))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ClaudeEvent {
    #[serde(default)]
    pub at_ms: i64,
    #[serde(skip)]
    pub sequence: i64,
    pub session: String,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub transcript: PathBuf,
    pub status: Status,
    pub preview: String,
    /// 新一轮提问时记录文件的字节数：hook 先于提问写进记录，末尾还是上一轮的打断标记；其他事件记 0，免得按 Esc 太快时标记落在长度之前
    #[serde(default)]
    pub transcript_len: u64,
}

impl ClaudeEvent {
    pub fn parse(home: &Path, payload: &str) -> Result<Option<Self>> {
        let value: Value = serde_json::from_str(payload)?;
        if value.get("agent_id").is_some_and(|v| !v.is_null()) || value["isSidechain"] == true {
            return Ok(None);
        }
        let status = match value["hook_event_name"].as_str() {
            Some("UserPromptSubmit" | "PostToolUse" | "PostToolUseFailure") => Status::Running,
            // 这个 hook 在其他 hook 决定自动批准之前就会触发，只有 Notification 说明对话框真的显示出来了
            Some("PermissionRequest") => return Ok(None),
            Some("Notification")
                if matches!(
                    value["notification_type"].as_str(),
                    Some("permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog")
                ) =>
            {
                Status::Waiting
            }
            Some("Stop") if value["stop_hook_active"] != true => Status::Completed,
            Some("StopFailure") => Status::Failed,
            Some("SessionEnd") => Status::Interrupted,
            _ => return Ok(None),
        };
        let session = value["session_id"]
            .as_str()
            .context("Claude 事件缺少 session_id")?;
        uuid::Uuid::parse_str(session)?;
        let transcript = PathBuf::from(
            value["transcript_path"]
                .as_str()
                .context("Claude 事件缺少 transcript_path")?,
        );
        let cwd = PathBuf::from(value["cwd"].as_str().context("Claude 事件缺少 cwd")?);
        ensure!(
            cwd.is_absolute() && transcript.is_absolute(),
            "Claude 事件路径必须是绝对路径"
        );
        ensure!(
            !transcript.components().any(|p| p == Component::ParentDir),
            "Claude 记录路径无效"
        );
        let home = resolved(home);
        let transcript = resolved(&transcript);
        ensure!(
            transcript.starts_with(home.join("projects"))
                && transcript.file_stem().and_then(|s| s.to_str()) == Some(session),
            "Claude 事件不属于当前配置目录"
        );
        if transcript
            .components()
            .any(|p| p.as_os_str() == "subagents")
        {
            return Ok(None);
        }
        let preview = if status == Status::Waiting {
            value["message"]
                .as_str()
                .map(search::brief)
                .unwrap_or_else(|| {
                    format!(
                        "等待授权：{}",
                        value["tool_name"].as_str().unwrap_or("Claude Code")
                    )
                })
        } else {
            search::brief(value["last_assistant_message"].as_str().unwrap_or_default())
        };
        let transcript_len = if value["hook_event_name"] == "UserPromptSubmit" {
            fs::metadata(&transcript).map(|m| m.len()).unwrap_or(0)
        } else {
            0
        };
        Ok(Some(Self {
            at_ms: crate::session::task::now_ms(),
            sequence: 0,
            session: session.to_owned(),
            home,
            cwd,
            transcript,
            status,
            preview,
            transcript_len,
        }))
    }
    pub fn conversation(&self) -> Task {
        history::claude_event_task(&self.home, &self.session, &self.transcript, &self.cwd)
    }
    pub fn matches(&self, task: &Task) -> bool {
        task.agent() == AgentKind::Claude
            && (task.session() == Some(self.session.as_str())
                || (!task.imported() && task.id() == self.session))
            && resolved(task.agent_home().unwrap_or(&claude_home())) == self.home
    }
}

/// 用户按 Esc 打断外部 Claude Code 时没有任何 hook，只会在记录末尾写一条「[Request interrupted by user…]」；from 之前的打断标记属于上一轮
pub fn interrupted_after(transcript: &Path, from: u64) -> bool {
    let Ok(mut file) = File::open(transcript) else {
        return false;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len <= from {
        return false;
    }
    let mut tail = vec![];
    if file
        .seek(SeekFrom::Start(from.max(len.saturating_sub(64 * 1024))))
        .and_then(|_| file.read_to_end(&mut tail))
        .is_err()
    {
        return false;
    }
    let last = tail
        .split(|byte| *byte == b'\n')
        .rev()
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|value| {
            matches!(value["type"].as_str(), Some("user" | "assistant"))
                && value["isSidechain"] != true
        });
    let Some(last) = last else {
        return false;
    };
    let content = &last["message"]["content"];
    let text = content.as_str().or_else(|| {
        content
            .as_array()
            .and_then(|items| items.iter().find_map(|item| item["text"].as_str()))
    });
    last["type"] == "user"
        && text.is_some_and(|text| text.starts_with("[Request interrupted by user"))
}

/// Invoked by Claude without starting a window or returning permission decisions.
pub fn record(root: &Path, home: &Path, payload: &str) -> Result<()> {
    // A running Claude process may retain hooks after they are removed from settings.
    if !enabled(root) {
        return Ok(());
    }
    if let Some(event) = ClaudeEvent::parse(home, payload)? {
        Store::open(root)?.enqueue_external(&serde_json::to_string(&event)?)?;
    }
    Ok(())
}

pub struct Monitor {
    store: Arc<Store>,
    _lock: Lock,
}
impl Monitor {
    pub fn new(store: Arc<Store>) -> Result<Self> {
        let lock = lock(&store.root().join("external-claude-monitor.lock"))?;
        Ok(Self { store, _lock: lock })
    }
    pub fn pending(&self) -> Result<(i64, Vec<ClaudeEvent>)> {
        let rows = self.store.external_events()?;
        let through = rows.last().map(|row| row.0).unwrap_or(0);
        if !enabled(self.store.root()) {
            return Ok((through, vec![]));
        }
        let events = rows
            .into_iter()
            .filter_map(|(sequence, body)| {
                let mut event: ClaudeEvent = serde_json::from_str(&body).ok()?;
                event.sequence = sequence;
                Some(event)
            })
            .collect();
        Ok((through, events))
    }
}
