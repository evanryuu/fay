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

pub fn create(
    repository: &Path,
    base: &str,
    branch: &str,
    root: &Path,
    id: &str,
) -> Result<PathBuf> {
    uuid::Uuid::parse_str(id)?;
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
    let path = root.canonicalize()?.join(id);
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

#[cfg(test)]
mod tests {
    use super::*;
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
        let id = uuid::Uuid::new_v4().to_string();
        let task = create(&repo, "HEAD", "agent/test", &temp.path().join("trees"), &id).unwrap();
        assert_eq!(
            std::fs::read_to_string(task.join("file.txt")).unwrap(),
            "original"
        );
        std::fs::write(task.join("file.txt"), "agent change").unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join("file.txt")).unwrap(),
            "user draft"
        );
        assert!(
            create(
                &repo,
                "--help",
                "agent/oops",
                &temp.path().join("trees"),
                &uuid::Uuid::new_v4().to_string()
            )
            .is_err()
        );
    }
}
