//! 侧栏里手动添加的项目：任何文件夹都可以，不要求是 Git 仓库，也不要求已经有会话
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

const FILE: &str = "projects.json";

/// 文件读不出来时当成空列表，坏掉的文件不该让侧栏打不开
pub fn load(data_root: &Path) -> Vec<PathBuf> {
    read(data_root).unwrap_or_default()
}

/// 改列表之前用它读：文件坏了就报错，不能拿空列表覆盖掉原来的内容
fn read(data_root: &Path) -> Result<Vec<PathBuf>> {
    let path = data_root.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("项目列表文件损坏，请修好或删掉后再试：{}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(error) => Err(error).context("读不了项目列表"),
    }
}

fn save(data_root: &Path, projects: &[PathBuf]) -> Result<()> {
    std::fs::write(
        data_root.join(FILE),
        serde_json::to_string_pretty(projects)?,
    )
    .context("项目列表没有保存")
}

/// 已经在列表里时不重复添加；返回值表示列表变了
pub fn add(data_root: &Path, path: &Path) -> Result<bool> {
    let mut projects = read(data_root)?;
    if projects.iter().any(|item| item == path) {
        return Ok(false);
    }
    projects.push(path.to_path_buf());
    save(data_root, &projects)?;
    Ok(true)
}

pub fn remove(data_root: &Path, path: &Path) -> Result<()> {
    let mut projects = read(data_root)?;
    projects.retain(|item| item != path);
    save(data_root, &projects)
}

/// 侧栏和表单显示用：只看文件，不起 Git 进程，每次刷新侧栏都要判断；裸仓库没有 .git，要看 HEAD 和 objects
pub fn is_repository(path: &Path) -> bool {
    path.join(".git").exists() || (path.join("HEAD").is_file() && path.join("objects").is_dir())
}

/// 新建会话时用：有提交才能建 worktree，刚 git init 还没提交的仓库也只能在原地工作
pub fn can_branch(path: &Path) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_each_folder_once_and_removes_it() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        assert!(load(data).is_empty());
        assert!(add(data, Path::new("/work/notes")).unwrap());
        assert!(!add(data, Path::new("/work/notes")).unwrap());
        assert!(add(data, Path::new("/work/site")).unwrap());
        assert_eq!(
            load(data),
            vec![PathBuf::from("/work/notes"), PathBuf::from("/work/site")]
        );
        remove(data, Path::new("/work/notes")).unwrap();
        assert_eq!(load(data), vec![PathBuf::from("/work/site")]);
    }

    #[test]
    fn a_damaged_list_reads_as_empty_but_is_never_overwritten() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(FILE), "not json").unwrap();
        assert!(load(temp.path()).is_empty());
        assert!(add(temp.path(), Path::new("/work/notes")).is_err());
        assert_eq!(
            std::fs::read_to_string(temp.path().join(FILE)).unwrap(),
            "not json"
        );
    }

    #[test]
    fn a_bare_repository_counts_as_a_repository() {
        let temp = tempfile::tempdir().unwrap();
        let bare = temp.path().join("repo.git");
        let status = std::process::Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&bare)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(is_repository(&bare));
        assert!(!is_repository(temp.path()));
        assert!(!can_branch(&bare));
    }
}
