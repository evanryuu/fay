//! 项目的规则：会话属于哪个项目，项目内容怎么交给 Agent，说明、资料和记忆怎么改
use crate::{
    session::task::{Task, now_ms},
    storage::store::{Project, Store},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

pub const INSTRUCTIONS_LIMIT: usize = 5000;
const FILES_LIMIT: usize = 30;
/// 记忆每轮都可能交给 Agent，满了要先合并或删掉旧的
const MEMORIES_LIMIT: usize = 50;
pub const MEMORY_LIMIT: usize = 200;
/// Claude Code 的 hook 输出超过 10000 字会被换成一个文件路径，Agent 不一定去读
const CONTEXT_LIMIT: usize = 9000;
const SEE_ALL: &str = "，用 mcp__fay__fay_project 看全部";
const PEERS_SHOWN: usize = 10;
/// 粘贴的文字存成文件，放在数据目录的这个子目录里
const TEXTS: &str = "project-files";

/// 一次读出全部归属，给会话列表用；判断归属只有这一处
pub struct Membership {
    moves: HashMap<String, PathBuf>,
    overseers: HashSet<String>,
}

impl Membership {
    pub fn load(store: &Store) -> Self {
        Self {
            moves: store.project_moves().unwrap_or_default(),
            overseers: store
                .overseers()
                .unwrap_or_default()
                .into_iter()
                .map(|lead| lead.task_id)
                .collect(),
        }
    }

    /// 默认是会话所在的仓库或文件夹，手动移动过的听用户的；总管管所有项目，不属于哪一个
    pub fn of(&self, task: &Task) -> Option<PathBuf> {
        if self.overseers.contains(task.id()) && !task.is_archived() {
            return None;
        }
        match self.moves.get(task.id()) {
            Some(path) if path.as_os_str().is_empty() => None,
            Some(path) => Some(path.clone()),
            None => task.repository().map(Path::to_path_buf),
        }
    }
}

pub fn project_of(store: &Store, task: &Task) -> Option<PathBuf> {
    Membership::load(store).of(task)
}

/// 派发的子任务留在父会话手动移动到的项目里
pub fn inherit(store: &Store, parent: &str, child: &str) -> Result<()> {
    if let Some(path) = store.project_moves()?.get(parent) {
        store.set_project_move(child, Some(path))?;
    }
    Ok(())
}

/// None 是移出项目
pub fn move_conversation(store: &Store, task: &Task, target: Option<&Path>) -> Result<()> {
    if target == task.repository() {
        return store.set_project_move(task.id(), None);
    }
    store.set_project_move(task.id(), Some(target.unwrap_or(Path::new(""))))
}

/// `more` 告诉 Agent 放不下的部分去哪里看
fn sections(project: &Project, limit: usize, more: &str) -> String {
    let mut text = String::new();
    let mut room = limit;
    if !project.instructions.is_empty() {
        text.push_str("项目说明（用户写的，项目里的会话都按它做）：\n");
        text.push_str(&project.instructions);
        text.push('\n');
        room = room.saturating_sub(project.instructions.chars().count());
    }
    let mut list = |heading: &str, lines: Vec<String>| {
        if lines.is_empty() {
            return;
        }
        text.push_str(heading);
        let total = lines.len();
        for (shown, line) in lines.into_iter().enumerate() {
            let size = line.chars().count() + 1;
            if size > room {
                text.push_str(&format!("（还有 {} 条没列出来{more}）\n", total - shown));
                return;
            }
            room -= size;
            text.push_str(&line);
            text.push('\n');
        }
    };
    list(
        "项目资料（和任务有关时先用读文件的工具读，不用全读）：\n",
        project
            .files
            .iter()
            .map(|path| format!("- {}", path.display()))
            .collect(),
    );
    list(
        "项目记忆（项目里的会话和用户记下的，方括号里是编号，新的在前）：\n",
        project
            .memories
            .iter()
            .rev()
            .map(|memory| format!("- [{}] {}", memory.id, memory.text))
            .collect(),
    );
    text
}

/// 不限长度的全文，Agent 自己来查时用
pub fn full_text(project: &Project) -> String {
    let content = if project.is_empty() {
        "还没有说明、资料和记忆。\n".to_owned()
    } else {
        sections(project, usize::MAX, "")
    };
    format!(
        "fay 项目「{}」（{}）\n{content}",
        project.label(),
        project.path.display()
    )
}

/// 启动时交给 Codex 和 pi：它们没接 fay 的 hook 和工具，运行期间的变化要等下次启动
pub fn launch_text(store: &Store, task: &Task) -> Option<String> {
    let project = store.project(&project_of(store, task)?).ok()?;
    (!project.is_empty()).then(|| {
        format!(
            "fay 项目「{}」\n{}",
            project.label(),
            sections(&project, CONTEXT_LIMIT, "")
        )
    })
}

/// 要读的是不是会话所在项目的资料；解析掉软链接和 `..` 再比，免得借资料文件夹读到外面
pub fn is_project_file(store: &Store, task_id: &str, path: &Path) -> bool {
    let files = store
        .task(task_id)
        .ok()
        .flatten()
        .and_then(|task| project_of(store, &task))
        .and_then(|path| store.project(&path).ok())
        .map(|project| project.files)
        .unwrap_or_default();
    path.canonicalize().is_ok_and(|path| {
        files
            .iter()
            .filter_map(|file| file.canonicalize().ok())
            .any(|file| path.starts_with(file))
    })
}

/// 项目内容会话还没拿到过、或者拿到之后变了，就返回要附给 Agent 的文字并记下已经给过；`fresh` 表示会话的上下文刚清空或压缩过，以前给的不算
pub fn hint(store: &Store, task_id: &str, fresh: bool) -> Option<String> {
    let task = store.task(task_id).ok()??;
    let known = store.project_seen(task_id).ok()?.filter(|_| !fresh);
    let Some(path) = project_of(store, &task) else {
        store.set_project_seen(task_id, None).ok()?;
        let old = store.project(&known?.0).ok()?;
        return Some(format!(
            "这个会话已经移出 fay 项目「{}」，之前收到的项目说明、资料和记忆不再适用。",
            old.label()
        ));
    };
    let project = store.project(&path).ok()?;
    let current = (path, project.revision);
    if known.as_ref() == Some(&current) {
        return None;
    }
    store
        .set_project_seen(task_id, Some((&current.0, current.1)))
        .ok()?;
    let label = project.label();
    match (known, project.is_empty()) {
        (None, true) => None,
        (None, false) => Some(format!(
            "fay 项目「{label}」\n{}",
            sections(&project, CONTEXT_LIMIT, SEE_ALL)
        )),
        (Some(_), true) => Some(format!(
            "fay 项目「{label}」现在没有说明、资料和记忆，之前收到的项目内容不再适用。"
        )),
        (Some(_), false) => Some(format!(
            "fay 项目「{label}」（内容有变化，以这份为准）\n{}",
            sections(&project, CONTEXT_LIMIT, SEE_ALL)
        )),
    }
}

/// 同一个项目里最近有动静的其他会话；已归档的不算
pub fn peers(store: &Store, task_id: &str) -> Result<Vec<Task>> {
    let membership = Membership::load(store);
    let Some(path) = store.task(task_id)?.and_then(|task| membership.of(&task)) else {
        return Ok(vec![]);
    };
    let mut peers: Vec<_> = store
        .load_snapshot()?
        .into_iter()
        .filter(|task| {
            task.id() != task_id
                && !task.is_archived()
                && membership.of(task).as_ref() == Some(&path)
        })
        .collect();
    peers.sort_by_key(|task| std::cmp::Reverse(task.last_activity_ms()));
    peers.truncate(PEERS_SHOWN);
    Ok(peers)
}

pub fn rename(store: &Store, path: &Path, name: &str) -> Result<()> {
    let name = name.trim().to_owned();
    store.update_project(path, |project| {
        project.name = name;
        Ok(())
    })?;
    Ok(())
}

pub fn archive(store: &Store, path: &Path, archived: bool) -> Result<()> {
    store.update_project(path, |project| {
        project.archived_ms = archived.then(now_ms);
        Ok(())
    })?;
    Ok(())
}

pub fn set_instructions(store: &Store, path: &Path, text: &str) -> Result<()> {
    let text = text.trim();
    let length = text.chars().count();
    ensure!(
        length <= INSTRUCTIONS_LIMIT,
        "项目说明最多 {INSTRUCTIONS_LIMIT} 字，现在有 {length} 字。长内容可以放进资料，Agent 需要时会去读"
    );
    store.update_project(path, |project| {
        project.instructions = text.to_owned();
        Ok(())
    })?;
    Ok(())
}

/// 已经在资料里的不重复添加
pub fn add_files(store: &Store, path: &Path, files: &[PathBuf]) -> Result<()> {
    store.update_project(path, |project| {
        for file in files {
            ensure!(file.exists(), "找不到这个文件：{}", file.display());
            if !project.files.contains(file) {
                project.files.push(file.clone());
            }
        }
        ensure!(
            project.files.len() <= FILES_LIMIT,
            "一个项目最多放 {FILES_LIMIT} 份资料，文件多时可以直接添加整个文件夹"
        );
        Ok(())
    })?;
    Ok(())
}

/// 粘贴的文字存成数据目录里的一个文件，再当成普通资料加进去
pub fn add_text(store: &Store, path: &Path, title: &str, text: &str) -> Result<()> {
    ensure!(!text.trim().is_empty(), "内容是空的");
    let name: String = title
        .trim()
        .trim_start_matches('.')
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:".contains(c) {
                '-'
            } else {
                c
            }
        })
        .take(60)
        .collect();
    ensure!(!name.is_empty(), "先给这份资料起个名字");
    let id = uuid::Uuid::new_v4().simple().to_string();
    let directory = store.root().join(TEXTS).join(&id[..12]);
    std::fs::create_dir_all(&directory).context("资料没有保存")?;
    let file = directory.join(format!("{name}.md"));
    let added = std::fs::write(&file, text)
        .context("资料没有保存")
        .and_then(|()| add_files(store, path, std::slice::from_ref(&file)));
    if added.is_err() {
        let _ = std::fs::remove_dir_all(&directory);
    }
    added
}

/// 用户自己的文件只从列表里去掉；粘贴文字存成的文件一起删除
pub fn remove_file(store: &Store, path: &Path, file: &Path) -> Result<()> {
    let (_, listed) = store.update_project(path, |project| {
        let before = project.files.len();
        project.files.retain(|item| item != file);
        Ok(project.files.len() < before)
    })?;
    if listed && is_pasted(store, file) {
        std::fs::remove_file(file).context("资料已经从项目里去掉，但文件没有删掉")?;
        if let Some(directory) = file.parent() {
            let _ = std::fs::remove_dir(directory);
        }
    }
    Ok(())
}

pub fn is_pasted(store: &Store, file: &Path) -> bool {
    file.starts_with(store.root().join(TEXTS))
}

fn memory_line(text: &str) -> Result<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let length = text.chars().count();
    ensure!(length > 0, "记忆是空的");
    ensure!(
        length <= MEMORY_LIMIT,
        "一条记忆最多 {MEMORY_LIMIT} 字，现在有 {length} 字，请精简或拆成几条"
    );
    Ok(text)
}

/// 记一条；`replaces` 是要换掉的旧记忆编号。`task_id` 为空是用户在项目页写的
pub fn remember(
    store: &Store,
    path: &Path,
    task_id: Option<&str>,
    text: &str,
    replaces: Option<u64>,
) -> Result<(Project, u64)> {
    let text = memory_line(text)?;
    let changed = store.update_project(path, |project| {
        if let Some(id) = replaces {
            take_memory(project, id)?;
        }
        ensure!(
            replaces.is_some() || project.memories.len() < MEMORIES_LIMIT,
            "项目记忆已经有 {MEMORIES_LIMIT} 条，先把过时的删掉，或者用新的一条换掉旧的"
        );
        Ok(project.push_memory(text, task_id, now_ms()))
    })?;
    keep_author_current(store, task_id, &changed.0)?;
    Ok(changed)
}

pub fn forget(store: &Store, path: &Path, task_id: Option<&str>, id: u64) -> Result<Project> {
    let (project, ()) = store.update_project(path, |project| take_memory(project, id))?;
    keep_author_current(store, task_id, &project)?;
    Ok(project)
}

fn take_memory(project: &mut Project, id: u64) -> Result<()> {
    let Some(at) = project.memories.iter().position(|memory| memory.id == id) else {
        bail!("没有编号是 {id} 的记忆，可能已经被改过，用 fay_project 看现在的列表");
    };
    project.memories.remove(at);
    Ok(())
}

/// 自己记的不用再发给自己；中间还有别人的改动没看过时照常再给一次
fn keep_author_current(store: &Store, task_id: Option<&str>, project: &Project) -> Result<()> {
    let Some(task_id) = task_id else {
        return Ok(());
    };
    let before = (project.path.clone(), project.revision - 1);
    let seen = store.project_seen(task_id)?;
    if seen.as_ref() == Some(&before) || (seen.is_none() && before.1 == 0) {
        store.set_project_seen(task_id, Some((&project.path, project.revision)))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::task::AgentKind;

    struct Fixture {
        _root: tempfile::TempDir,
        store: Store,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let store = Store::open(root.path()).unwrap();
            Self { _root: root, store }
        }

        fn task(&self, path: &str) -> Task {
            let task = Task::new(
                "会话".into(),
                String::new(),
                path.into(),
                AgentKind::Claude,
                "claude".into(),
            );
            self.store.save(&task).unwrap();
            task
        }
    }

    const SITE: &str = "/work/site";

    #[test]
    fn a_conversation_gets_the_project_once_and_again_after_it_changes() {
        let f = Fixture::new();
        let (a, b) = (f.task(SITE), f.task(SITE));
        let site = Path::new(SITE);
        assert_eq!(
            hint(&f.store, a.id(), false),
            None,
            "an empty project adds nothing"
        );
        set_instructions(&f.store, site, "提交信息用中文").unwrap();
        let text = hint(&f.store, a.id(), false).unwrap();
        assert!(
            text.contains("「site」") && text.contains("提交信息用中文"),
            "{text}"
        );
        assert_eq!(hint(&f.store, a.id(), false), None);
        assert!(hint(&f.store, b.id(), false).is_some());

        remember(&f.store, site, Some(a.id()), "接口走 /v2", None).unwrap();
        assert_eq!(
            hint(&f.store, a.id(), false),
            None,
            "the author already knows it"
        );
        assert!(
            hint(&f.store, b.id(), false)
                .unwrap()
                .contains("[1] 接口走 /v2")
        );
        // b 记了一条而 a 还没看到，a 再记时不能把 b 的那条漏掉
        remember(&f.store, site, Some(b.id()), "b 的约定", None).unwrap();
        remember(&f.store, site, Some(a.id()), "a 的约定", None).unwrap();
        assert!(hint(&f.store, a.id(), false).unwrap().contains("b 的约定"));

        assert!(
            hint(&f.store, a.id(), true)
                .unwrap()
                .contains("提交信息用中文")
        );
        assert_eq!(hint(&f.store, a.id(), false), None);
    }

    #[test]
    fn moving_a_conversation_swaps_the_project_it_follows() {
        let f = Fixture::new();
        let (task, other) = (f.task(SITE), f.task("/work/api"));
        set_instructions(&f.store, Path::new(SITE), "官网的说明").unwrap();
        set_instructions(&f.store, Path::new("/work/api"), "接口的说明").unwrap();
        hint(&f.store, task.id(), false).unwrap();
        move_conversation(&f.store, &task, Some(Path::new("/work/api"))).unwrap();
        assert!(
            hint(&f.store, task.id(), false)
                .unwrap()
                .contains("接口的说明")
        );
        assert_eq!(peers(&f.store, task.id()).unwrap()[0].id(), other.id());
        let child = f.task(SITE);
        inherit(&f.store, task.id(), child.id()).unwrap();
        assert_eq!(
            project_of(&f.store, &child).unwrap(),
            Path::new("/work/api")
        );

        move_conversation(&f.store, &task, None).unwrap();
        assert!(hint(&f.store, task.id(), false).unwrap().contains("移出"));
        assert_eq!(hint(&f.store, task.id(), false), None);
        assert!(peers(&f.store, task.id()).unwrap().is_empty());
        move_conversation(&f.store, &task, Some(Path::new(SITE))).unwrap();
        assert!(!f.store.project_moves().unwrap().contains_key(task.id()));
    }

    #[test]
    fn memories_can_be_replaced_and_stop_at_the_limit() {
        let f = Fixture::new();
        let site = Path::new(SITE);
        for n in 1..=MEMORIES_LIMIT {
            remember(&f.store, site, None, &format!("第 {n} 条"), None).unwrap();
        }
        assert!(remember(&f.store, site, None, "多出来的", None).is_err());
        let (project, id) = remember(&f.store, site, None, "合并后的", Some(1)).unwrap();
        assert_eq!((project.memories.len(), id), (MEMORIES_LIMIT, 51));
        assert!(remember(&f.store, site, None, "换不存在的", Some(1)).is_err());
        assert!(
            remember(
                &f.store,
                site,
                None,
                &"字".repeat(MEMORY_LIMIT + 1),
                Some(2)
            )
            .is_err()
        );
        assert_eq!(
            forget(&f.store, site, None, 51).unwrap().memories.len(),
            MEMORIES_LIMIT - 1
        );
    }

    #[test]
    fn only_the_files_of_the_own_project_are_readable_without_asking() {
        let f = Fixture::new();
        let root = tempfile::tempdir().unwrap();
        let docs = root.path().join("资料 [税?]");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("怎么算(.md"), "").unwrap();
        std::fs::write(root.path().join("别的.md"), "").unwrap();
        let (own, other) = (f.task("/work/site"), f.task("/work/api"));
        let read = |task: &Task, file: PathBuf| is_project_file(&f.store, task.id(), &file);
        assert!(!read(&own, docs.join("怎么算(.md")));
        add_files(
            &f.store,
            Path::new("/work/site"),
            std::slice::from_ref(&docs),
        )
        .unwrap();
        assert!(read(&own, docs.join("怎么算(.md")));
        assert!(!read(&own, docs.join("../别的.md")));
        assert!(!read(&own, docs.join("没有.md")));
        assert!(!read(&other, docs.join("怎么算(.md")));
    }

    #[test]
    fn what_agents_receive_fits_in_a_hook_and_says_what_was_left_out() {
        let f = Fixture::new();
        let task = f.task(SITE);
        let site = Path::new(SITE);
        set_instructions(&f.store, site, &"说".repeat(INSTRUCTIONS_LIMIT)).unwrap();
        for _ in 0..MEMORIES_LIMIT {
            remember(&f.store, site, None, &"记".repeat(MEMORY_LIMIT), None).unwrap();
        }
        let text = hint(&f.store, task.id(), false).unwrap();
        assert!(text.chars().count() < 10_000 && text.contains("没列出来"));
        assert!(set_instructions(&f.store, site, &"说".repeat(INSTRUCTIONS_LIMIT + 1)).is_err());
        assert!(!full_text(&f.store.project(site).unwrap()).contains("没列出来"));
    }

    #[test]
    fn removing_a_file_only_deletes_what_fay_saved() {
        let f = Fixture::new();
        let site = Path::new(SITE);
        let own = f._root.path().join("own.md");
        std::fs::write(&own, "用户的文件").unwrap();
        add_files(&f.store, site, &[own.clone(), own.clone()]).unwrap();
        add_text(&f.store, site, "../口径/说明", "先算税").unwrap();
        let files = f.store.project(site).unwrap().files;
        assert_eq!(files.len(), 2);
        assert!(is_pasted(&f.store, &files[1]) && files[1].exists());
        for file in &files {
            remove_file(&f.store, site, file).unwrap();
        }
        assert!(own.exists() && !files[1].exists());
        assert!(add_files(&f.store, site, &["/不存在".into()]).is_err());
    }
}
