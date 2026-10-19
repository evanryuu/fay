use crate::session::task::Task;
use anyhow::{Context, Result, bail};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn git(repository: &Path, args: &[&std::ffi::OsStr]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(args)
        .output()
        .context("无法执行 Git")?;
    if !output.status.success() {
        bail!("Git: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// Fay-created worktrees live outside the app data directory, whose path contains a space and is hidden in Finder.
pub fn default_root() -> PathBuf {
    std::env::var_os("FAY_WORKTREES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("fay/worktrees")
        })
}

/// The worktree directory name: the last branch segment, limited to ASCII letters, digits and hyphens.
fn directory_name(branch: &str) -> Option<&str> {
    let name = branch.rsplit('/').next()?;
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .then_some(name)
}

pub fn create(repository: &Path, base: &str, branch: &str, root: &Path) -> Result<PathBuf> {
    if base.trim().is_empty() || base.starts_with('-') {
        bail!("请选择有效的起始分支或提交");
    }
    let repository = repository.canonicalize().context("仓库目录不存在")?;
    git(
        &repository,
        &["rev-parse".as_ref(), "--show-toplevel".as_ref()],
    )?;
    let commit = git(
        &repository,
        &[
            "rev-parse".as_ref(),
            "--verify".as_ref(),
            "--end-of-options".as_ref(),
            format!("{base}^{{commit}}").as_ref(),
        ],
    )?;
    std::fs::create_dir_all(root)?;
    let name = directory_name(branch).context("分支名不能作为 worktree 目录名")?;
    let parent = root
        .canonicalize()?
        .join(repository.file_name().context("仓库目录没有名称")?);
    std::fs::create_dir_all(&parent)?;
    let path = parent.join(name);
    if path.exists() {
        bail!("任务目录已存在：{}", path.display());
    }
    git(
        &repository,
        &[
            "worktree".as_ref(),
            "add".as_ref(),
            "-b".as_ref(),
            branch.as_ref(),
            path.as_os_str(),
            commit.as_ref(),
        ],
    )?;
    Ok(path)
}

pub fn files(root: &Path) -> Result<Vec<PathBuf>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()?;
    if !output.status.success() {
        bail!("无法读取 worktree 文件列表");
    }
    let mut files: Vec<_> = output
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .filter_map(|s| std::str::from_utf8(s).ok())
        .map(PathBuf::from)
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// 一行内容命中：`line` 从 1 开始
pub struct LineMatch {
    pub path: PathBuf,
    pub line: u32,
    pub text: String,
}

pub struct SearchResults {
    pub names: Vec<PathBuf>,
    pub lines: Vec<LineMatch>,
    pub truncated: bool,
}

const NAME_LIMIT: usize = 50;
const LINE_LIMIT: usize = 300;

/// 在 worktree 里按文件名和文件内容搜索，忽略大小写，跳过 .gitignore 里的文件和二进制文件
pub fn search(root: &Path, query: &str) -> Result<SearchResults> {
    let needle = query.to_lowercase();
    let mut names: Vec<_> = files(root)?
        .into_iter()
        .filter(|path| path.to_string_lossy().to_lowercase().contains(&needle))
        .collect();
    let mut truncated = names.len() > NAME_LIMIT;
    names.truncate(NAME_LIMIT);
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "grep",
            "-n",
            "-I",
            "-F",
            "-i",
            "-z",
            "--untracked",
            "--max-count=20",
            "-e",
        ])
        .arg(query)
        .output()
        .context("无法执行 Git")?;
    // git grep 没有命中时退出码是 1，不算失败
    if !output.status.success() && output.status.code() != Some(1) {
        bail!("Git: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let mut lines = Vec::new();
    for record in output.stdout.split(|b| *b == b'\n') {
        let mut parts = record.splitn(3, |b| *b == 0);
        let (Some(path), Some(line), Some(text)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Some(line) = std::str::from_utf8(line).ok().and_then(|s| s.parse().ok()) else {
            continue;
        };
        if lines.len() == LINE_LIMIT {
            truncated = true;
            break;
        }
        lines.push(LineMatch {
            path: PathBuf::from(String::from_utf8_lossy(path).into_owned()),
            line,
            text: String::from_utf8_lossy(text)
                .trim()
                .chars()
                .take(200)
                .collect(),
        });
    }
    Ok(SearchResults {
        names,
        lines,
        truncated,
    })
}

/// Remove only an exclusive linked worktree created under one of Fay's managed directories.
/// `legacy_root` holds worktrees from builds that named directories by task id.
/// The caller must stop terminals and finish file saves before calling this function.
pub fn remove_for_completion(
    task: &Task,
    peers: &[Task],
    root: &Path,
    legacy_root: &Path,
) -> Result<bool> {
    if task.imported()
        || task.uses_existing_directory()
        || uuid::Uuid::parse_str(task.id()).is_err()
    {
        return Ok(false);
    }
    let Some(repository) = task.repository() else {
        return Ok(false);
    };
    let metadata = match std::fs::symlink_metadata(task.worktree()) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Ok(false);
    }
    let path = task.worktree().canonicalize()?;
    // The folder is named after the directory picked at creation, not the resolved main checkout; Git checks below confirm ownership.
    let current_layout = root.canonicalize().is_ok_and(|root| {
        path.parent().and_then(Path::parent) == Some(root.as_path())
            && directory_name(task.branch())
                .is_some_and(|name| path.file_name() == Some(name.as_ref()))
    });
    let legacy_layout = legacy_root
        .canonicalize()
        .is_ok_and(|legacy_root| path == legacy_root.join(task.id()));
    if !current_layout && !legacy_layout {
        return Ok(false);
    }
    let marker = std::fs::symlink_metadata(path.join(".git"));
    if !marker.is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink()) {
        return Ok(false);
    }
    if peers.iter().any(|peer| {
        peer.id() != task.id()
            && resolve_existing_ancestor(peer.worktree()).is_some_and(|cwd| cwd.starts_with(&path))
    }) {
        return Ok(false);
    }
    let Some((common, git_dir)) = linked_worktree_identity(&path) else {
        return Ok(false);
    };
    let repository_common = git(
        repository,
        &[
            "rev-parse".as_ref(),
            "--path-format=absolute".as_ref(),
            "--git-common-dir".as_ref(),
        ],
    )
    .ok()
    .and_then(|common| PathBuf::from(common).canonicalize().ok());
    if repository_common.as_ref() != Some(&common) {
        return Ok(false);
    }
    let registry = git(
        repository,
        &[
            "worktree".as_ref(),
            "list".as_ref(),
            "--porcelain".as_ref(),
            "-z".as_ref(),
        ],
    )?;
    let entry = registry.split("\0\0").enumerate().find(|(_, entry)| {
        entry
            .split('\0')
            .find_map(|field| field.strip_prefix("worktree "))
            .and_then(|registered| Path::new(registered).canonicalize().ok())
            .as_ref()
            == Some(&path)
    });
    let Some((index, entry)) = entry else {
        return Ok(false);
    };
    if index == 0
        || !entry
            .split('\0')
            .any(|field| field == format!("branch refs/heads/{}", task.branch()))
    {
        return Ok(false);
    }
    if entry
        .split('\0')
        .any(|field| field == "locked" || field.starts_with("locked "))
    {
        bail!("worktree 已锁定，已保留目录。请先解除 Git worktree 锁定。");
    }
    let status = git(
        &path,
        &[
            "status".as_ref(),
            "--porcelain=v1".as_ref(),
            "-z".as_ref(),
            "--untracked-files=all".as_ref(),
            "--ignored=matching".as_ref(),
            "--ignore-submodules=none".as_ref(),
        ],
    )?;
    if !status.is_empty() {
        bail!("worktree 中有修改、未跟踪或被忽略的文件，已保留目录。");
    }
    // Recheck after inspecting the working tree so a replacement is never accepted
    // merely because an earlier path and Git registration matched.
    let current = std::fs::symlink_metadata(&path)?;
    if !current.is_dir() || current.file_type().is_symlink() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.dev() != current.dev() || metadata.ino() != current.ino() {
            return Ok(false);
        }
    }
    if linked_worktree_identity(&path) != Some((common, git_dir)) {
        return Ok(false);
    }
    git(
        repository,
        &["worktree".as_ref(), "remove".as_ref(), path.as_os_str()],
    )?;
    Ok(true)
}

fn linked_worktree_identity(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let result = git(
        path,
        &[
            "rev-parse".as_ref(),
            "--show-toplevel".as_ref(),
            "--path-format=absolute".as_ref(),
            "--git-common-dir".as_ref(),
            "--absolute-git-dir".as_ref(),
        ],
    )
    .ok()?;
    let mut fields = result.lines();
    if Path::new(fields.next()?).canonicalize().ok()?.as_path() != path {
        return None;
    }
    let common = PathBuf::from(fields.next()?).canonicalize().ok()?;
    let git_dir = PathBuf::from(fields.next()?).canonicalize().ok()?;
    let backlink = std::fs::read_to_string(git_dir.join("gitdir")).ok()?;
    let backlink = Path::new(backlink.trim_end_matches('\n'))
        .canonicalize()
        .ok()?;
    (git_dir != common
        && git_dir.parent() == Some(common.join("worktrees").as_path())
        && backlink == path.join(".git"))
    .then_some((common, git_dir))
}

// Native sessions can retain a child cwd after that subdirectory was removed.
// Resolve the existing ancestor to recognize aliases without requiring the leaf.
fn resolve_existing_ancestor(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    for ancestor in path.ancestors() {
        if let Ok(mut resolved) = ancestor.canonicalize() {
            for component in path.strip_prefix(ancestor).ok()?.components() {
                match component {
                    std::path::Component::Normal(name) => resolved.push(name),
                    std::path::Component::ParentDir => {
                        resolved.pop();
                    }
                    _ => {}
                }
            }
            return Some(resolved);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::task::AgentKind;

    fn managed_task() -> (tempfile::TempDir, PathBuf, Task) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repository");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init".as_ref()]).unwrap();
        std::fs::write(repo.join("file.txt"), "original").unwrap();
        std::fs::write(repo.join(".gitignore"), "ignored.log\n").unwrap();
        git(&repo, &["add".as_ref(), ".".as_ref()]).unwrap();
        git(
            &repo,
            &[
                "-c".as_ref(),
                "user.name=Test".as_ref(),
                "-c".as_ref(),
                "user.email=test@example.invalid".as_ref(),
                "-c".as_ref(),
                "commit.gpgsign=false".as_ref(),
                "commit".as_ref(),
                "-m".as_ref(),
                "fixture".as_ref(),
            ],
        )
        .unwrap();
        let data = root.join("data");
        let mut task = Task::new(
            "owned".into(),
            "prompt".into(),
            repo.clone(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.set_worktree(create(&repo, "HEAD", task.branch(), &data.join("trees")).unwrap());
        (temp, data, task)
    }

    #[test]
    fn search_finds_names_and_lines_but_skips_ignored_files() {
        let (_temp, _, task) = managed_task();
        let root = task.worktree();
        std::fs::create_dir(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/Guide.md"), "intro\nSee the GUIDE here\n").unwrap();
        std::fs::write(root.join("ignored.log"), "guide").unwrap();
        let results = search(root, "guide").unwrap();
        assert_eq!(results.names, vec![PathBuf::from("docs/Guide.md")]);
        assert_eq!(results.lines.len(), 1);
        assert_eq!(results.lines[0].path, PathBuf::from("docs/Guide.md"));
        assert_eq!(results.lines[0].line, 2);
        assert_eq!(results.lines[0].text, "See the GUIDE here");
        assert!(search(root, "-nothing-").unwrap().lines.is_empty());
    }

    #[test]
    fn completion_preserves_original_directory_sessions_even_in_managed_locations() {
        let (_temp, data, managed) = managed_task();
        let repository = managed.repository().unwrap();
        let before = git(
            repository,
            &["worktree".as_ref(), "list".as_ref(), "--porcelain".as_ref()],
        )
        .unwrap();
        for directory in [
            repository.to_path_buf(),
            managed.worktree().to_path_buf(),
            managed.worktree().join("client"),
        ] {
            std::fs::create_dir_all(&directory).unwrap();
            let dirty = directory.join("keep-uncommitted.txt");
            std::fs::write(&dirty, "user work").unwrap();
            let task = Task::in_directory(
                "direct".into(),
                directory.clone(),
                managed.branch().into(),
                AgentKind::Claude,
                "claude".into(),
            );
            assert!(
                !remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                    .unwrap()
            );
            assert_eq!(std::fs::read_to_string(dirty).unwrap(), "user work");
            assert!(directory.is_dir());
        }
        assert_eq!(
            git(
                repository,
                &["worktree".as_ref(), "list".as_ref(), "--porcelain".as_ref()]
            )
            .unwrap(),
            before
        );
    }

    #[test]
    fn completion_removes_clean_owned_worktree_but_keeps_branch_and_commit() {
        let (_temp, data, task) = managed_task();
        let repo = task.repository().unwrap();
        std::fs::write(task.worktree().join("agent-result.txt"), "committed result").unwrap();
        git(
            task.worktree(),
            &["add".as_ref(), "agent-result.txt".as_ref()],
        )
        .unwrap();
        git(
            task.worktree(),
            &[
                "-c".as_ref(),
                "user.name=Test".as_ref(),
                "-c".as_ref(),
                "user.email=test@example.invalid".as_ref(),
                "-c".as_ref(),
                "commit.gpgsign=false".as_ref(),
                "commit".as_ref(),
                "-m".as_ref(),
                "agent work".as_ref(),
            ],
        )
        .unwrap();
        let head = git(task.worktree(), &["rev-parse".as_ref(), "HEAD".as_ref()]).unwrap();
        assert!(
            remove_for_completion(
                &task,
                std::slice::from_ref(&task),
                &data.join("trees"),
                &data.join("worktrees")
            )
            .unwrap()
        );
        assert!(!task.worktree().exists());
        assert_eq!(
            git(repo, &["rev-parse".as_ref(), task.branch().as_ref()]).unwrap(),
            head
        );
        assert!(repo.join("file.txt").exists());
        assert_eq!(
            git(
                repo,
                &[
                    "show".as_ref(),
                    format!("{}:agent-result.txt", task.branch()).as_ref()
                ]
            )
            .unwrap(),
            "committed result"
        );
        assert!(
            !remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
    }

    #[test]
    fn completion_keeps_imported_main_and_shared_worktrees() {
        let (_temp, data, task) = managed_task();
        let mut imported = task.clone();
        imported.imported = true;
        assert!(
            !remove_for_completion(&imported, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        let mut main = task.clone();
        main.set_worktree(task.repository().unwrap().to_path_buf());
        assert!(
            !remove_for_completion(&main, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        for cwd in [
            task.worktree().to_path_buf(),
            task.worktree().join("nested"),
        ] {
            let mut peer = Task::new(
                "other".into(),
                "prompt".into(),
                task.repository().unwrap().to_path_buf(),
                AgentKind::Codex,
                "codex".into(),
            );
            peer.set_worktree(cwd);
            assert!(
                !remove_for_completion(
                    &task,
                    &[peer],
                    &data.join("trees"),
                    &data.join("worktrees")
                )
                .unwrap()
            );
        }
        assert!(task.worktree().join("file.txt").exists());
    }

    #[test]
    fn completion_allows_unrelated_conversations_in_ancestor_directories() {
        let (_temp, data, task) = managed_task();
        let peers: Vec<_> = [data.join("trees"), data.parent().unwrap().to_path_buf()]
            .into_iter()
            .map(|cwd| {
                let mut peer = Task::new(
                    "imported home conversation".into(),
                    "prompt".into(),
                    task.repository().unwrap().to_path_buf(),
                    AgentKind::Claude,
                    "claude".into(),
                );
                peer.imported = true;
                peer.set_worktree(cwd);
                peer
            })
            .collect();
        assert!(
            remove_for_completion(&task, &peers, &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        assert!(!task.worktree().exists());
        assert!(peers.iter().all(|peer| peer.worktree().is_dir()));
    }

    #[test]
    fn completion_rejects_tracked_untracked_and_ignored_changes() {
        for file in ["file.txt", "new.txt", "ignored.log"] {
            let (_temp, data, task) = managed_task();
            std::fs::write(task.worktree().join(file), "keep this work").unwrap();
            assert!(
                remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                    .is_err(),
                "should retain {file}"
            );
            assert_eq!(
                std::fs::read_to_string(task.worktree().join(file)).unwrap(),
                "keep this work"
            );
        }
    }

    #[test]
    fn completion_rejects_locked_worktrees() {
        let (_temp, data, task) = managed_task();
        git(
            task.repository().unwrap(),
            &[
                "worktree".as_ref(),
                "lock".as_ref(),
                task.worktree().as_os_str(),
            ],
        )
        .unwrap();
        assert!(
            remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                .is_err()
        );
        assert!(task.worktree().exists());
    }

    #[test]
    fn completion_keeps_replaced_directories_and_missing_paths() {
        let (_temp, data, mut task) = managed_task();
        let saved = data.join("original-worktree");
        std::fs::rename(task.worktree(), &saved).unwrap();
        assert!(
            !remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        std::fs::create_dir(task.worktree()).unwrap();
        std::fs::write(task.worktree().join("user.txt"), "keep replacement").unwrap();
        assert!(
            !remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        assert!(task.worktree().join("user.txt").exists());
        git(task.worktree(), &["init".as_ref()]).unwrap();
        assert!(
            !remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        assert!(task.worktree().join(".git").is_dir());
        task.id = "../outside".into();
        assert!(
            !remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn completion_keeps_symlink_replacements_and_shared_aliases() {
        use std::os::unix::fs::symlink;
        let (_temp, data, task) = managed_task();
        let alias = data.join("alias");
        symlink(task.worktree(), &alias).unwrap();
        let mut peer = Task::new(
            "other".into(),
            "prompt".into(),
            task.repository().unwrap().to_path_buf(),
            AgentKind::Codex,
            "codex".into(),
        );
        peer.set_worktree(alias.join("nested"));
        assert!(
            !remove_for_completion(&task, &[peer], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        let saved = data.join("original-worktree");
        std::fs::rename(task.worktree(), &saved).unwrap();
        symlink(&saved, task.worktree()).unwrap();
        assert!(
            !remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        assert!(saved.join("file.txt").exists());
    }
    #[test]
    fn completion_still_removes_worktrees_from_the_legacy_id_layout() {
        let (_temp, data, mut task) = managed_task();
        let repository = task.repository().unwrap().to_path_buf();
        git(
            &repository,
            &[
                "worktree".as_ref(),
                "remove".as_ref(),
                task.worktree().as_os_str(),
            ],
        )
        .unwrap();
        let legacy = data.join("worktrees").join(task.id());
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        git(
            &repository,
            &[
                "worktree".as_ref(),
                "add".as_ref(),
                legacy.as_os_str(),
                task.branch().as_ref(),
            ],
        )
        .unwrap();
        task.set_worktree(legacy.clone());
        assert!(
            remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        assert!(!legacy.exists());
    }

    #[test]
    fn completion_removes_worktrees_created_from_a_linked_checkout() {
        let (_temp, data, owned) = managed_task();
        let repository = owned.repository().unwrap().to_path_buf();
        let linked = repository.parent().unwrap().join("repository-feature");
        git(
            &repository,
            &[
                "worktree".as_ref(),
                "add".as_ref(),
                "--detach".as_ref(),
                linked.as_os_str(),
            ],
        )
        .unwrap();
        // History later resolves the linked checkout to the main repository.
        let mut task = Task::new(
            "from linked".into(),
            "prompt".into(),
            repository,
            AgentKind::Claude,
            "claude".into(),
        );
        task.set_worktree(create(&linked, "HEAD", task.branch(), &data.join("trees")).unwrap());
        assert!(
            task.worktree()
                .starts_with(data.join("trees/repository-feature"))
        );
        assert!(
            remove_for_completion(&task, &[], &data.join("trees"), &data.join("worktrees"))
                .unwrap()
        );
        assert!(!task.worktree().exists());
    }

    #[test]
    fn task_changes_do_not_touch_original_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo with spaces");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init".as_ref()]).unwrap();
        std::fs::write(repo.join("file.txt"), "original").unwrap();
        git(&repo, &["add".as_ref(), "file.txt".as_ref()]).unwrap();
        git(
            &repo,
            &[
                "-c".as_ref(),
                "user.name=Test".as_ref(),
                "-c".as_ref(),
                "user.email=test@example.invalid".as_ref(),
                "-c".as_ref(),
                "commit.gpgsign=false".as_ref(),
                "commit".as_ref(),
                "-m".as_ref(),
                "fixture".as_ref(),
            ],
        )
        .unwrap();
        std::fs::write(repo.join("file.txt"), "user draft").unwrap();
        let task = create(&repo, "HEAD", "fay/test-1a2b", &temp.path().join("trees")).unwrap();
        assert_eq!(
            task,
            temp.path()
                .canonicalize()
                .unwrap()
                .join("trees/repo with spaces/test-1a2b")
        );
        assert_eq!(
            std::fs::read_to_string(task.join("file.txt")).unwrap(),
            "original"
        );
        std::fs::write(task.join("file.txt"), "agent change").unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join("file.txt")).unwrap(),
            "user draft"
        );
        assert!(create(&repo, "--help", "fay/oops", &temp.path().join("trees")).is_err());
    }
}
