//! Discover local primary conversations without modifying native CLI history.
use crate::{
    agent,
    session::task::{AgentKind, Status, Task},
};
use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, UNIX_EPOCH},
};

pub struct Discovery {
    sessions: Vec<(Task, i64)>,
    skipped: usize,
}

impl Discovery {
    pub fn sessions(&self) -> &[(Task, i64)] {
        &self.sessions
    }
    pub fn skipped(&self) -> usize {
        self.skipped
    }
}

pub fn discover(cache: &mut HistoryCache) -> Result<Discovery> {
    discover_cached(
        &home("CLAUDE_CONFIG_DIR", ".claude"),
        &home("CODEX_HOME", ".codex"),
        cache,
    )
}

fn home(variable: &str, default: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(default)
        })
}

pub fn primary_codex_source(source: &str) -> bool {
    matches!(
        source,
        "cli" | "vscode" | "exec" | "mcp" | "app-server" | "app_server"
    )
}

fn files(directory: &Path, depth: usize, output: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                files(&entry.path(), depth - 1, output);
            } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "jsonl") {
                output.push(entry.path());
            }
        }
    }
}

// Only list metadata is sampled. Full user/assistant text is streamed separately.
/// 第二个值是文件末尾那段从第几行开始；文件小到整个读完时是 0，此时每一行都算末尾
fn metadata_lines(path: &Path) -> Result<(Vec<Value>, usize)> {
    let parse = |bytes: &[u8]| {
        bytes
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice(line).ok())
            .collect::<Vec<Value>>()
    };
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let mut head = vec![];
    (&mut file).take(256 * 1024).read_to_end(&mut head)?;
    let mut lines = parse(&head);
    if len <= head.len() as u64 {
        return Ok((lines, 0));
    }
    let tail_start = lines.len();
    file.seek(SeekFrom::Start(
        len.saturating_sub(64 * 1024).max(head.len() as u64),
    ))?;
    let mut tail = vec![];
    file.read_to_end(&mut tail)?;
    lines.extend(parse(&tail));
    Ok((lines, tail_start))
}

fn message(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| matches!(part["type"].as_str(), Some("text" | "input_text" | "Text")))
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn modified(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn native_task(
    kind: AgentKind,
    id: &str,
    cwd: &Path,
    title: &str,
    prompt: &str,
    transcript: &Path,
    home: &Path,
) -> Task {
    let title = if title.trim().is_empty() {
        format!(
            "{} · {}",
            kind.label(),
            id.chars().take(8).collect::<String>()
        )
    } else {
        title
            .lines()
            .next()
            .unwrap_or(title)
            .chars()
            .take(120)
            .collect()
    };
    let mut task = Task::new(
        title,
        prompt.to_owned(),
        cwd.to_path_buf(),
        kind,
        agent::discover(kind).unwrap_or_else(|| kind.executable().into()),
    );
    task.worktree = cwd.to_path_buf();
    task.repository = None;
    task.session = Some(id.to_owned());
    task.branch = "历史会话".into();
    task.status = Status::Ready;
    task.imported = true;
    task.last_activity_ms = 0;
    task.transcript = Some(transcript.to_path_buf());
    task.agent_home = Some(home.to_path_buf());
    task
}

/// A hook identifies one native conversation; sample metadata without scanning every project.
pub fn claude_event_task(home: &Path, id: &str, transcript: &Path, cwd: &Path) -> Task {
    let mut prompt = String::new();
    let mut title = None;
    let mut native_title = None;
    let mut ai_title = None;
    let (lines, tail_start) = metadata_lines(transcript).unwrap_or_default();
    for (ix, value) in lines.into_iter().enumerate() {
        if value["isSidechain"] == true || value["sessionId"].as_str().is_some_and(|s| s != id) {
            continue;
        }
        if let Some(name) = value["customTitle"].as_str() {
            title = Some(name.to_owned());
            // 中间没读到的部分可能有更新的 /rename，开头读到的旧名字不能当成最新的
            if ix >= tail_start {
                native_title = title.clone();
            }
        }
        if let Some(name) = value["aiTitle"].as_str() {
            ai_title = Some(name.to_owned());
        }
        if prompt.is_empty()
            && value["sessionId"] == id
            && value["type"] == "user"
            && value["isMeta"] != true
        {
            prompt = message(&value["message"]["content"]);
        }
    }
    let mut task = native_task(
        AgentKind::Claude,
        id,
        cwd,
        title.as_deref().or(ai_title.as_deref()).unwrap_or(&prompt),
        &prompt,
        transcript,
        home,
    );
    task.native_title = native_title;
    task.last_activity_ms = modified(transcript).saturating_mul(1000);
    resolve_locations(std::slice::from_mut(&mut task));
    task
}

/// 一个 Claude Code 历史文件读出来的内容。按文件大小和修改时间缓存在数据库里，文件没变就不再整份解析
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClaudeFile {
    /// 读出这份内容时的解析规则版本；规则改了要加一，旧缓存才会重新解析
    #[serde(default)]
    version: u32,
    len: u64,
    modified_ns: u64,
    /// 对话实际所在的目录；恢复会话时的启动记录可能写错，有真正的对话时以对话里的为准
    cwd: Option<String>,
    has_dialogue: bool,
    prompt: String,
    custom_title: Option<String>,
    ai_title: Option<String>,
    /// 读到一半出错，读到的部分照样用，算一个读不了的会话
    broken: bool,
}

/// 历史文件路径到读出来的内容
pub type HistoryCache = BTreeMap<String, ClaudeFile>;

/// read_claude 的规则改了（目录、标题、有没有对话的判断）就加一
const CLAUDE_PARSE_VERSION: u32 = 1;

/// 文件大小和修改时间（纳秒），用来判断缓存还能不能用
fn stamp(path: &Path) -> Option<(u64, u64)> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((metadata.len(), modified.as_nanos() as u64))
}

/// 从头到尾读一个 Claude Code 历史文件；打不开时返回 None
fn read_claude(path: &Path, id: &str, (len, modified_ns): (u64, u64)) -> Option<ClaudeFile> {
    let file = fs::File::open(path).ok()?;
    let mut broken = false;
    let mut cwd = None;
    let mut conversation_cwd = None;
    let mut has_dialogue = false;
    let mut prompt = String::new();
    let mut custom_title = None;
    let mut ai_title = None;
    // Titles may appear anywhere after a resumed turn, so stream the complete history.
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else {
            broken = true;
            break;
        };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value["isSidechain"] == true
            || value["sessionId"]
                .as_str()
                .is_some_and(|session| session != id)
        {
            continue;
        }
        if let Some(title) = value["customTitle"].as_str() {
            custom_title = Some(title.to_owned());
        }
        if let Some(title) = value["aiTitle"].as_str() {
            ai_title = Some(title.to_owned());
        }
        if value["sessionId"] == id {
            let content = &value["message"]["content"];
            if matches!(value["type"].as_str(), Some("user" | "assistant"))
                && value["isMeta"] != true
                && (content.as_str().is_some_and(|text| !text.trim().is_empty())
                    || content.as_array().is_some_and(|parts| !parts.is_empty()))
            {
                has_dialogue = true;
            }
            if cwd.is_none() {
                cwd = value["cwd"].as_str().map(str::to_owned);
            }
            if matches!(value["type"].as_str(), Some("user" | "assistant"))
                && value["isMeta"] != true
                && let Some(path) = value["cwd"].as_str().filter(|path| !path.is_empty())
            {
                // Resume startup records may contain the wrong launch directory.
                // Only actual primary dialogue can supersede the original fallback.
                conversation_cwd = Some(path.to_owned());
            }
            if prompt.is_empty() && value["type"] == "user" && value["isMeta"] != true {
                prompt = message(&value["message"]["content"]);
            }
        }
    }
    Some(ClaudeFile {
        version: CLAUDE_PARSE_VERSION,
        len,
        modified_ns,
        cwd: conversation_cwd.or(cwd),
        has_dialogue,
        prompt,
        custom_title,
        ai_title,
        broken,
    })
}

/// 不带缓存，每个文件都重新读；测试用
pub fn discover_in(claude_home: &Path, codex_home: &Path) -> Result<Discovery> {
    discover_cached(claude_home, codex_home, &mut HistoryCache::new())
}

/// `cache` 里大小和修改时间都对得上的文件不再解析，读完后换成这次见到的文件
pub fn discover_cached(
    claude_home: &Path,
    codex_home: &Path,
    cache: &mut HistoryCache,
) -> Result<Discovery> {
    let mut discovery = Discovery {
        sessions: vec![],
        skipped: 0,
    };
    let mut seen = BTreeSet::new();
    let mut claude_files = vec![];
    files(&claude_home.join("projects"), 2, &mut claude_files);
    let mut kept = HistoryCache::new();
    for path in claude_files {
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| uuid::Uuid::parse_str(s).is_ok())
        else {
            continue;
        };
        let key = path.to_string_lossy().into_owned();
        let stamp = stamp(&path);
        let cached = cache.get(&key).filter(|file| {
            file.version == CLAUDE_PARSE_VERSION && stamp == Some((file.len, file.modified_ns))
        });
        let Some(file) = cached.cloned().or_else(|| read_claude(&path, id, stamp?)) else {
            discovery.skipped += 1;
            continue;
        };
        kept.insert(key, file.clone());
        if file.broken {
            discovery.skipped += 1;
        }
        // Startup metadata and abandoned CLI sessions cannot be resumed as conversations.
        if !file.has_dialogue {
            continue;
        }
        let Some(cwd) = file.cwd else {
            discovery.skipped += 1;
            continue;
        };
        let title = file
            .custom_title
            .as_deref()
            .or(file.ai_title.as_deref())
            .unwrap_or(&file.prompt);
        let mut task = native_task(
            AgentKind::Claude,
            id,
            Path::new(&cwd),
            title,
            &file.prompt,
            &path,
            claude_home,
        );
        task.native_title = file.custom_title;
        discovery.sessions.push((task, modified(&path)));
    }
    // 已经删掉的历史文件不再记着
    *cache = kept;
    let database = fs::read_dir(codex_home)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version: u32 = name
                .to_str()?
                .strip_prefix("state_")?
                .strip_suffix(".sqlite")?
                .parse()
                .ok()?;
            Some((version, entry.path()))
        })
        .max_by_key(|(version, _)| *version);
    if let Some((_, database)) = database {
        let result = (|| -> Result<()> {
            let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            db.busy_timeout(Duration::from_secs(1))?;
            let mut schema = db.prepare("PRAGMA table_info(threads)")?;
            let columns: BTreeSet<String> = schema
                .query_map([], |row| row.get(1))?
                .collect::<rusqlite::Result<_>>()?;
            let optional = |column: &str, fallback: &str| {
                if columns.contains(column) {
                    format!("COALESCE({column},{fallback})")
                } else {
                    fallback.into()
                }
            };
            let sql = format!(
                "SELECT id,cwd,rollout_path,source,{},{},{},{} FROM threads",
                if columns.contains("name") {
                    "COALESCE(NULLIF(name,''),title,'')".into()
                } else {
                    optional("title", "''")
                },
                optional("first_user_message", "''"),
                optional("updated_at", "0"),
                optional("thread_source", "''")
            );
            let mut statement = db.prepare(&sql)?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })?;
            for row in rows {
                let (id, cwd, path, source, title, prompt, updated, thread_source) = row?;
                if !primary_codex_source(&source)
                    || matches!(
                        thread_source.as_str(),
                        "subagent" | "guardian_review" | "memory_consolidation"
                    )
                {
                    continue;
                }
                if uuid::Uuid::parse_str(&id).is_err() {
                    continue;
                }
                let path = PathBuf::from(path);
                let task = native_task(
                    AgentKind::Codex,
                    &id,
                    Path::new(&cwd),
                    &title,
                    &prompt,
                    &path,
                    codex_home,
                );
                discovery.sessions.push((
                    task,
                    if updated > 1_000_000_000_000 {
                        updated / 1000
                    } else {
                        updated
                    },
                ));
                seen.insert(id);
            }
            Ok(())
        })();
        if result.is_err() {
            discovery.skipped += 1;
        }
    }
    // Archives and older CLI versions may have valid files absent from the current database.
    let mut codex_files = vec![];
    files(&codex_home.join("sessions"), 6, &mut codex_files);
    files(&codex_home.join("archived_sessions"), 6, &mut codex_files);
    for path in codex_files {
        let Ok((lines, _)) = metadata_lines(&path) else {
            discovery.skipped += 1;
            continue;
        };
        let Some(meta) = lines
            .iter()
            .find(|v| v["type"] == "session_meta")
            .map(|v| &v["payload"])
        else {
            continue;
        };
        let (Some(id), Some(cwd), Some(source)) = (
            meta["id"].as_str(),
            meta["cwd"].as_str(),
            meta["source"].as_str(),
        ) else {
            continue;
        };
        if !primary_codex_source(source) || uuid::Uuid::parse_str(id).is_err() {
            continue;
        }
        if seen.contains(id) {
            // Repair stale absolute paths after the CLI home was moved or a session archived.
            if let Some((task, _)) = discovery
                .sessions
                .iter_mut()
                .find(|(task, _)| task.agent() == AgentKind::Codex && task.session() == Some(id))
                && task.transcript().is_some_and(|file| !file.is_file())
            {
                task.transcript = Some(path);
            }
            continue;
        }
        let prompt = lines
            .iter()
            .find_map(|v| {
                let payload = &v["payload"];
                if v["type"] != "event_msg" {
                    return None;
                }
                if payload["type"] == "user_message" {
                    return payload["message"].as_str().map(str::to_owned);
                }
                (payload["type"] == "item_completed" && payload["item"]["type"] == "UserMessage")
                    .then(|| message(&payload["item"]["content"]))
            })
            .unwrap_or_default();
        discovery.sessions.push((
            native_task(
                AgentKind::Codex,
                id,
                Path::new(cwd),
                &prompt,
                &prompt,
                &path,
                codex_home,
            ),
            modified(&path),
        ));
        seen.insert(id.to_owned());
    }
    assign_projects(&mut discovery.sessions);
    discovery
        .sessions
        .sort_by_key(|session| std::cmp::Reverse(session.1));
    Ok(discovery)
}

fn git_output(directory: &Path, arguments: &[&str]) -> Option<Vec<u8>> {
    Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(arguments)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| output.stdout)
}

fn assign_projects(sessions: &mut [(Task, i64)]) {
    let directories: Vec<_> = sessions
        .iter()
        .map(|(task, _)| task.worktree.clone())
        .collect();
    let locations = project_locations(&directories);
    for (task, updated) in sessions {
        task.last_activity_ms = updated.saturating_mul(1000);
        if let Some(Some((repository, checkout))) = locations.get(&task.worktree) {
            task.repository = Some(repository.clone());
            task.checkout = Some(checkout.clone());
        }
    }
}

/// Cache Git identities away from rendering; known repositories also resolve missing worktrees.
pub fn resolve_locations(tasks: &mut [Task]) {
    let directories: Vec<_> = tasks
        .iter()
        .flat_map(|task| std::iter::once(task.worktree.clone()).chain(task.repository.clone()))
        .collect();
    let locations = project_locations(&directories);
    for task in tasks {
        if let Some(Some((repository, checkout))) = locations.get(&task.worktree) {
            task.repository = Some(repository.clone());
            task.checkout = Some(checkout.clone());
        }
    }
}

/// Resolve a newly created task to the same project used by imported conversations.
pub fn repository_for(directory: &Path) -> Option<PathBuf> {
    project_locations(&[directory.to_path_buf()])
        .remove(directory)
        .flatten()
        .map(|location| location.0)
}

/// 先并行查出每个目录的仓库根和 Git 公共目录：几百个目录一个个跑 git 要好几秒
fn rev_parse_all(directories: &[PathBuf]) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let unique: Vec<&PathBuf> = directories
        .iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for _ in 0..unique.len().min(8) {
            scope.spawn(|| {
                while let Some(directory) =
                    unique.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    let output = git_output(
                        directory,
                        &[
                            "rev-parse",
                            "--show-toplevel",
                            "--path-format=absolute",
                            "--git-common-dir",
                        ],
                    );
                    results.lock().unwrap().insert((*directory).clone(), output);
                }
            });
        }
    });
    results.into_inner().unwrap()
}

fn project_locations(directories: &[PathBuf]) -> BTreeMap<PathBuf, Option<(PathBuf, PathBuf)>> {
    let parsed = rev_parse_all(directories);
    let mut repositories = BTreeMap::new();
    let mut common_roots = BTreeMap::<PathBuf, PathBuf>::new();
    let mut registered = Vec::<(PathBuf, PathBuf)>::new();
    for directory in directories {
        if repositories.contains_key(directory) {
            continue;
        }
        let repository = (|| {
            let output = parsed.get(directory)?.as_ref()?;
            let output = String::from_utf8_lossy(output);
            let mut lines = output.lines();
            let checkout = PathBuf::from(lines.next()?);
            let common = PathBuf::from(lines.next()?);
            let common = fs::canonicalize(&common).unwrap_or(common);
            if let Some(root) = common_roots.get(&common) {
                return Some((root.clone(), checkout));
            }
            let worktrees: Vec<PathBuf> =
                git_output(&checkout, &["worktree", "list", "--porcelain", "-z"])
                    .unwrap_or_default()
                    .split(|byte| *byte == 0)
                    .filter_map(|field| field.strip_prefix(b"worktree "))
                    .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
                    .collect();
            // Git lists the main checkout first, including when it no longer exists.
            let root = worktrees.first().cloned().unwrap_or_else(|| {
                if common.file_name().is_some_and(|name| name == ".git") {
                    common.parent().unwrap_or(&checkout).to_path_buf()
                } else {
                    checkout.clone()
                }
            });
            registered.extend(worktrees.into_iter().map(|path| (path, root.clone())));
            common_roots.insert(common, root.clone());
            Some((root, checkout))
        })();
        repositories.insert(directory.clone(), repository);
    }
    for (directory, repository) in &mut repositories {
        if repository.is_none() {
            let normalized = normalized_directory(directory);
            *repository = registered
                .iter()
                .filter(|(checkout, _)| normalized.starts_with(normalized_directory(checkout)))
                .max_by_key(|(checkout, _)| checkout.components().count())
                .map(|(checkout, root)| (root.clone(), checkout.clone()));
        }
    }
    repositories
}

fn normalized_directory(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(mut resolved) = ancestor.canonicalize() {
            for component in path.strip_prefix(ancestor).unwrap().components() {
                match component {
                    std::path::Component::Normal(name) => resolved.push(name),
                    std::path::Component::ParentDir => {
                        resolved.pop();
                    }
                    _ => {}
                }
            }
            return resolved;
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn git(directory: &Path, args: &[&str]) {
        let result = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    fn repository(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        fs::create_dir_all(&path).unwrap();
        git(&path, &["init", "--initial-branch=main"]);
        git(
            &path,
            &[
                "-c",
                "user.name=Fay",
                "-c",
                "user.email=fay@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "fixture",
            ],
        );
        path
    }

    fn conversation(claude: &Path, cwd: &Path) -> String {
        let project = claude.join("projects/fixture");
        fs::create_dir_all(&project).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        fs::write(project.join(format!("{id}.jsonl")), format!("{}\n", json!({"type":"user","sessionId":id,"cwd":cwd,"message":{"role":"user","content":"Keep this conversation"}}))).unwrap();
        id
    }

    fn task_for<'a>(discovery: &'a Discovery, id: &str) -> &'a Task {
        &discovery
            .sessions
            .iter()
            .find(|(task, _)| task.session() == Some(id))
            .unwrap()
            .0
    }

    #[test]
    fn unchanged_history_files_come_from_the_cache_and_changed_ones_are_read_again() {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let claude = root.join("claude");
        let folder = root.join("folder");
        fs::create_dir_all(&folder).unwrap();
        let id = conversation(&claude, &folder);
        let mut cache = HistoryCache::new();
        discover_cached(&claude, &root.join("codex"), &mut cache).unwrap();
        assert_eq!(cache.len(), 1);
        // 文件没变：用缓存里的内容，不重新解析
        let key = cache.keys().next().unwrap().clone();
        cache.get_mut(&key).unwrap().prompt = "缓存里的内容".into();
        let discovery = discover_cached(&claude, &root.join("codex"), &mut cache).unwrap();
        assert_eq!(task_for(&discovery, &id).prompt(), "缓存里的内容");
        // 文件变了：重新读
        let path = PathBuf::from(&key);
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str(&format!("{}\n", json!({"type":"assistant","sessionId":id,"cwd":folder,"message":{"role":"assistant","content":"好的"}})));
        fs::write(&path, text).unwrap();
        let discovery = discover_cached(&claude, &root.join("codex"), &mut cache).unwrap();
        assert_eq!(task_for(&discovery, &id).prompt(), "Keep this conversation");
        // 文件删了：缓存里也去掉
        fs::remove_file(&path).unwrap();
        discover_cached(&claude, &root.join("codex"), &mut cache).unwrap();
        assert!(cache.is_empty());
    }

    #[test]
    fn project_grouping_keeps_non_git_conversations_without_a_project() {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let claude = root.join("claude");
        let existing = root.join("ordinary-folder");
        fs::create_dir_all(&existing).unwrap();
        let missing = root.join("old-folder");
        let ids = [
            conversation(&claude, &existing),
            conversation(&claude, &missing),
        ];
        let discovery = discover_in(&claude, &root.join("codex")).unwrap();
        assert_eq!(discovery.sessions.len(), 2);
        for (id, cwd) in ids.iter().zip([existing, missing]) {
            let task = task_for(&discovery, id);
            assert_eq!(task.worktree(), cwd);
            assert!(serde_json::to_value(task).unwrap()["repository"].is_null());
        }
    }

    #[test]
    fn project_grouping_uses_common_repository_for_worktrees_and_subdirectories() {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let main = repository(&root, "project");
        let checkout = root.join("project-feature");
        git(
            &main,
            &[
                "worktree",
                "add",
                "--detach",
                checkout.to_str().unwrap(),
                "HEAD",
            ],
        );
        let nested = checkout.join("frontend/web");
        fs::create_dir_all(&nested).unwrap();
        let claude = root.join("claude");
        let ids = [
            conversation(&claude, &main),
            conversation(&claude, &checkout),
            conversation(&claude, &nested),
        ];
        let discovery = discover_in(&claude, &root.join("codex")).unwrap();
        assert_eq!(discovery.sessions.len(), 3);
        for id in &ids {
            assert_eq!(
                serde_json::to_value(task_for(&discovery, id)).unwrap()["repository"],
                json!(main)
            );
        }
        assert_eq!(task_for(&discovery, &ids[2]).worktree(), nested);
        assert_eq!(task_for(&discovery, &ids[0]).checkout(), main);
        assert_eq!(task_for(&discovery, &ids[1]).checkout(), checkout);
        assert_eq!(task_for(&discovery, &ids[2]).checkout(), checkout);
        assert_eq!(repository_for(&nested), Some(main));
    }

    #[test]
    fn project_grouping_retains_registered_deleted_worktrees() {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let main = repository(&root, "project");
        let checkout = root.join("project-feature");
        git(
            &main,
            &[
                "worktree",
                "add",
                "--detach",
                checkout.to_str().unwrap(),
                "HEAD",
            ],
        );
        let nested = checkout.join("frontend/web");
        fs::rename(&checkout, root.join("detached-directory")).unwrap();
        let claude = root.join("claude");
        conversation(&claude, &main);
        let id = conversation(&claude, &nested);
        let discovery = discover_in(&claude, &root.join("codex")).unwrap();
        assert_eq!(task_for(&discovery, &id).worktree(), nested);
        assert_eq!(
            serde_json::to_value(task_for(&discovery, &id)).unwrap()["repository"],
            json!(main)
        );
    }

    #[test]
    fn project_grouping_keeps_independent_clones_separate() {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let main = repository(&root, "project");
        let clone = root.join("project-copy");
        git(
            &root,
            &["clone", main.to_str().unwrap(), clone.to_str().unwrap()],
        );
        let claude = root.join("claude");
        let main_id = conversation(&claude, &main);
        let clone_id = conversation(&claude, &clone);
        let discovery = discover_in(&claude, &root.join("codex")).unwrap();
        assert_eq!(
            serde_json::to_value(task_for(&discovery, &main_id)).unwrap()["repository"],
            json!(main)
        );
        assert_eq!(
            serde_json::to_value(task_for(&discovery, &clone_id)).unwrap()["repository"],
            json!(clone)
        );
    }

    #[test]
    fn project_grouping_prefers_the_closest_registered_checkout() {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let outer = repository(&root, "outer");
        let inner = repository(&root, "inner");
        let checkout = outer.join("nested-checkout");
        git(
            &inner,
            &[
                "worktree",
                "add",
                "--detach",
                checkout.to_str().unwrap(),
                "HEAD",
            ],
        );
        fs::rename(&checkout, root.join("detached-directory")).unwrap();
        let claude = root.join("claude");
        conversation(&claude, &outer);
        conversation(&claude, &inner);
        let id = conversation(&claude, &checkout.join("src"));
        let discovery = discover_in(&claude, &root.join("codex")).unwrap();
        assert_eq!(
            task_for(&discovery, &id).repository(),
            Some(inner.as_path())
        );
    }

    #[test]
    fn claude_discovery_ignores_empty_startup_and_auxiliary_records() {
        let root = tempfile::tempdir().unwrap();
        let claude = root.path().join("claude");
        let project = claude.join("projects/fixture");
        fs::create_dir_all(&project).unwrap();
        for record in [
            json!({"type":"attachment"}),
            json!({"type":"user","isSidechain":true,"message":{"content":"child"}}),
            json!({"type":"user","isMeta":true,"message":{"content":"startup"}}),
        ] {
            let id = uuid::Uuid::new_v4().to_string();
            let mut record = record;
            record["sessionId"] = json!(id);
            record["cwd"] = json!(root.path());
            fs::write(project.join(format!("{id}.jsonl")), record.to_string()).unwrap();
        }
        let discovery = discover_in(&claude, &root.path().join("codex")).unwrap();
        assert!(discovery.sessions().is_empty());
    }

    #[test]
    fn claude_discovery_keeps_primary_user_and_assistant_only_conversations() {
        let root = tempfile::tempdir().unwrap();
        let claude = root.path().join("claude");
        let project = claude.join("projects/fixture");
        fs::create_dir_all(&project).unwrap();
        let mut ids = vec![];
        for role in ["user", "assistant"] {
            let id = uuid::Uuid::new_v4().to_string();
            let record = json!({"type":role,"sessionId":id,"cwd":root.path(),"message":{"role":role,"content":"actual conversation"}});
            fs::write(project.join(format!("{id}.jsonl")), record.to_string()).unwrap();
            ids.push(id);
        }
        let discovery = discover_in(&claude, &root.path().join("codex")).unwrap();
        assert_eq!(discovery.sessions().len(), 2);
        for id in ids {
            assert_eq!(task_for(&discovery, &id).session(), Some(id.as_str()));
        }
    }

    #[test]
    fn imports_claude_identity_beyond_sample_and_prefers_custom_title() {
        let root = tempfile::tempdir().unwrap();
        let claude = root.path().join("claude");
        let project = claude.join("projects/project");
        fs::create_dir_all(&project).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let mut file = fs::File::create(project.join(format!("{id}.jsonl"))).unwrap();
        writeln!(
            file,
            "{}",
            json!({"type":"tool", "content":"x".repeat(300_000)})
        )
        .unwrap();
        writeln!(file, "{}", json!({"type":"user","sessionId":id,"cwd":root.path(),"message":{"role":"user","content":"历史描述"}})).unwrap();
        writeln!(file, "{}", json!({"customTitle":"我的名称"})).unwrap();
        writeln!(file, "{}", json!({"aiTitle":"AI 名称"})).unwrap();
        writeln!(
            file,
            "{}",
            json!({"type":"tool","content":"x".repeat(100_000)})
        )
        .unwrap();
        let child = project.join("children");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join(format!("{}.jsonl", uuid::Uuid::new_v4())), "{}").unwrap();
        let discovery = discover_in(&claude, &root.path().join("codex")).unwrap();
        assert_eq!(discovery.sessions.len(), 1);
        let task = &discovery.sessions[0].0;
        assert_eq!(task.session(), Some(id.as_str()));
        assert_eq!(task.prompt(), "历史描述");
        assert_eq!(task.title(), "我的名称");
        assert_eq!(task.native_title.as_deref(), Some("我的名称"));
        assert!(task.imported());
        // Metadata outside the initial sample still yields a usable conversation.
        assert_eq!(task.worktree(), root.path());
        let id2 = uuid::Uuid::new_v4().to_string();
        fs::write(project.join(format!("{id2}.jsonl")), format!("{}\n{}\n{}\n",
            json!({"type":"user","sessionId":id2,"cwd":root.path(),"message":{"role":"user","content":"说明"}}),
            json!({"customTitle":"自定义名称"}),json!({"aiTitle":"后来生成的名称"}))).unwrap();
        let discovery = discover_in(&claude, &root.path().join("codex")).unwrap();
        assert_eq!(
            discovery
                .sessions
                .iter()
                .find(|(t, _)| t.session() == Some(&id2))
                .unwrap()
                .0
                .title(),
            "自定义名称"
        );
    }

    #[test]
    fn a_hook_only_reports_a_cli_rename_it_knows_is_the_latest() {
        let root = tempfile::tempdir().unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let path = root.path().join(format!("{id}.jsonl"));
        let filler = json!({"type":"tool","content":"x".repeat(300_000)});
        let line = |value: Value| format!("{value}\n");
        let mut body = line(json!({"type":"user","sessionId":id,"message":{"content":"说明"}}))
            + &line(json!({"customTitle":"旧名字","sessionId":id}))
            + &line(filler.clone())
            + &line(json!({"customTitle":"中间的新名字","sessionId":id}))
            + &line(filler);
        fs::write(&path, &body).unwrap();
        let task = claude_event_task(root.path(), &id, &path, root.path());
        assert_eq!(
            task.native_title, None,
            "中间那次 /rename 没读到，不能拿开头的旧名字顶替"
        );

        body += &line(json!({"customTitle":"最后的名字","sessionId":id}));
        fs::write(&path, &body).unwrap();
        let task = claude_event_task(root.path(), &id, &path, root.path());
        assert_eq!(task.native_title.as_deref(), Some("最后的名字"));
    }

    #[test]
    fn imports_desktop_cli_exec_and_archives_but_not_auxiliary_sessions() {
        let root = tempfile::tempdir().unwrap();
        let codex = root.path().join("codex");
        fs::create_dir_all(codex.join("archived_sessions")).unwrap();
        let db = Connection::open(codex.join("state_5.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE threads(id TEXT,cwd TEXT,rollout_path TEXT,source TEXT,title TEXT,name TEXT,first_user_message TEXT,updated_at INTEGER,thread_source TEXT);").unwrap();
        let mut expected = vec![];
        for (source, thread_source) in [
            ("cli", "user"),
            ("vscode", "user"),
            ("exec", "user"),
            ("vscode", "guardian_review"),
            ("subagent", "subagent"),
        ] {
            let id = uuid::Uuid::new_v4().to_string();
            db.execute("INSERT INTO threads VALUES(?1,?2,'/moved/old.jsonl',?3,'generated','User name','prompt',123,?4)",rusqlite::params![id,root.path().to_str().unwrap(),source,thread_source]).unwrap();
            if thread_source == "user" {
                expected.push(id);
            }
        }
        let archived = codex.join("archived_sessions/archive.jsonl");
        fs::write(&archived,format!("{}\n",json!({"type":"session_meta","payload":{"id":expected[1],"cwd":root.path(),"source":"vscode"}}))).unwrap();
        let orphan = uuid::Uuid::new_v4().to_string();
        fs::write(codex.join("archived_sessions/orphan.jsonl"),format!("{}\n{}\n",json!({"type":"session_meta","payload":{"id":orphan,"cwd":root.path(),"source":"cli"}}),json!({"type":"event_msg","payload":{"type":"user_message","message":"Older native history"}}))).unwrap();
        expected.push(orphan);
        let discovery = discover_in(&root.path().join("claude"), &codex).unwrap();
        assert_eq!(discovery.sessions.len(), expected.len());
        assert!(expected.iter().all(|id| {
            discovery
                .sessions
                .iter()
                .any(|(t, _)| t.session() == Some(id))
        }));
        let desktop = &discovery
            .sessions
            .iter()
            .find(|(t, _)| t.session() == Some(&expected[1]))
            .unwrap()
            .0;
        assert_eq!(desktop.title(), "User name");
        assert_eq!(desktop.transcript(), Some(archived.as_path()));
        assert_eq!(desktop.agent_home(), Some(codex.as_path()));
    }
}
