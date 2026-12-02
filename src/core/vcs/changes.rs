use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::{
    ffi::OsStr,
    io::Read,
    path::Path,
    process::{Command, Output},
};

/// 对比的起点：上游默认分支和当前提交的分叉点；没有上游时就是当前提交，只看未提交的改动
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Base {
    pub commit: String,
    /// 界面上显示的名字，例如 `origin/main`；为 None 时表示起点就是当前提交
    pub label: Option<String>,
    /// 起点之后已经提交的个数
    pub commits: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    pub path: String,
    pub old_path: Option<String>,
    /// A 新增、M 修改、D 删除、R 改名、T 类型变化
    pub status: char,
    /// 二进制文件没有行数
    pub added: Option<u32>,
    pub removed: Option<u32>,
    pub untracked: bool,
}

#[derive(Debug, Serialize)]
pub struct Changes {
    pub base: Base,
    pub files: Vec<ChangedFile>,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    /// ' ' 上下文、'+' 新增、'-' 删除
    pub kind: char,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub binary: bool,
    pub hunks: Vec<Hunk>,
    pub truncated: bool,
}

/// 一个文件最多显示的差异行数，再多界面会卡，也没人能逐行看完
const LINE_LIMIT: usize = 4000;
/// 未跟踪文件超过这个大小就不数行数、不显示内容
const UNTRACKED_LIMIT: u64 = 2 * 1024 * 1024;

fn run(root: &Path, args: &[&OsStr]) -> Result<Output> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "core.quotepath=off"])
        .args(args)
        // 路径按字面匹配：`app/[id]/page.tsx` 不能被当成通配符，把 `app/i/page.tsx` 也算进来
        .env("GIT_LITERAL_PATHSPECS", "1")
        .output()
        .context("无法执行 Git")
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let output = run(root, &args)?;
    if !output.status.success() {
        bail!("Git: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn ok(root: &Path, args: &[&str]) -> Option<String> {
    git(root, args).ok().filter(|out| !out.is_empty())
}

/// 上游默认分支：先看 origin/HEAD 指向哪里，再试本地的 main、master
fn upstream(root: &Path) -> Option<String> {
    if let Some(full) = ok(
        root,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    ) {
        return full.strip_prefix("refs/remotes/").map(str::to_owned);
    }
    ["origin/main", "origin/master", "main", "master"]
        .into_iter()
        .find(|name| {
            ok(
                root,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{name}^{{commit}}"),
                ],
            )
            .is_some()
        })
        .map(str::to_owned)
}

pub fn base(root: &Path) -> Result<Base> {
    if git(root, &["rev-parse", "--show-toplevel"]).is_err() {
        bail!("这个文件夹不是 Git 仓库，没有可以对比的改动记录。");
    }
    let head =
        git(root, &["rev-parse", "--verify", "HEAD^{commit}"]).context("这个仓库还没有提交")?;
    let fork = upstream(root)
        .and_then(|name| ok(root, &["merge-base", "HEAD", &name]).map(|commit| (name, commit)));
    Ok(match fork {
        Some((name, commit)) if commit != head => {
            let commits = git(root, &["rev-list", "--count", &format!("{commit}..HEAD")])?
                .parse()
                .unwrap_or(0);
            Base {
                commit,
                label: Some(name),
                commits,
            }
        }
        _ => Base {
            commit: head,
            label: None,
            commits: 0,
        },
    })
}

/// 起点到工作区的改动，包括还没 git add 的新文件；只看会话目录里面，路径相对会话目录，和 Agent 看到的一样
pub fn changes(root: &Path) -> Result<Changes> {
    let base = base(root)?;
    let raw = git_z(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--relative",
            "--raw",
            "--numstat",
            "-z",
            "-M",
            &base.commit,
        ],
    )?;
    let mut files = parse_tracked(&raw);
    let untracked = git_z(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    // 以 / 结尾的是里面套着的另一个仓库；和已跟踪的同名的是 git rm --cached 过的文件，已经作为删除列出
    for path in untracked
        .split('\0')
        .filter(|path| !path.is_empty() && !path.ends_with('/'))
        .collect::<Vec<_>>()
    {
        if files.iter().any(|file| file.path == path) {
            continue;
        }
        let lines = count_lines(&root.join(path));
        files.push(ChangedFile {
            path: path.to_owned(),
            old_path: None,
            status: 'A',
            added: lines,
            removed: lines.map(|_| 0),
            untracked: true,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Changes { base, files })
}

/// 一个文件从起点到工作区的逐行差异；`base` 用 `changes` 返回的那个，前后两次读取才对得上
pub fn file_diff(
    root: &Path,
    base: &str,
    path: &str,
    old_path: Option<&str>,
    untracked: bool,
) -> Result<FileDiff> {
    if base.starts_with('-') || path.starts_with('-') {
        bail!("无效的路径");
    }
    let output = if untracked {
        if std::fs::metadata(root.join(path))
            .map(|meta| meta.len() > UNTRACKED_LIMIT)
            .unwrap_or(false)
        {
            return Ok(FileDiff {
                binary: false,
                hunks: vec![],
                truncated: true,
            });
        }
        // 文件和 /dev/null 不同时 --no-index 的退出码是 1，不算失败
        run(
            root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-color",
                "--no-index",
                "--",
                "/dev/null",
                path,
            ]
            .map(OsStr::new),
        )?
    } else {
        let mut args = vec![
            "diff",
            "--no-ext-diff",
            "--no-color",
            "--relative",
            "-M",
            base,
            "--",
        ];
        args.extend(old_path);
        args.push(path);
        let args: Vec<&OsStr> = args.into_iter().map(OsStr::new).collect();
        run(root, &args)?
    };
    // --no-index 读不到文件时退出码也是 1，只能看有没有报错文字
    if output.status.code().is_none_or(|code| code > 1)
        || (output.stdout.is_empty() && !output.stderr.is_empty())
    {
        bail!("Git: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(parse_diff(&String::from_utf8_lossy(&output.stdout)))
}

fn git_z(root: &Path, args: &[&str]) -> Result<String> {
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let output = run(root, &args)?;
    if !output.status.success() {
        bail!("Git: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// 前 8000 字节里有 0 字节就当二进制，和 Git 的判断一致
fn count_lines(path: &Path) -> Option<u32> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > UNTRACKED_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(UNTRACKED_LIMIT).read_to_end(&mut bytes).ok()?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return None;
    }
    let newlines = bytes.iter().filter(|b| **b == b'\n').count();
    Some((newlines + usize::from(bytes.last().is_some_and(|b| *b != b'\n'))) as u32)
}

/// 一次 `--raw --numstat -z` 的输出：先是每个文件的 raw 记录（以 : 开头），再按同样顺序是行数；两份来自同一次调用才不会错位
fn parse_tracked(output: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut tokens = output.split('\0').peekable();
    while let Some(token) = tokens.next_if(|token| token.starts_with(':')) {
        let kind = token
            .rsplit(' ')
            .next()
            .and_then(|status| status.chars().next())
            .unwrap_or('M');
        let first = tokens.next().unwrap_or_default().to_owned();
        let (old_path, path) = if matches!(kind, 'R' | 'C') {
            (Some(first), tokens.next().unwrap_or_default().to_owned())
        } else {
            (None, first)
        };
        files.push(ChangedFile {
            path,
            old_path,
            status: if kind == 'C' { 'A' } else { kind },
            added: None,
            removed: None,
            untracked: false,
        });
    }
    let mut ix = 0;
    while let Some(token) = tokens.next() {
        let mut fields = token.splitn(3, '\t');
        let (Some(added), Some(removed), Some(rest)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // 改名时路径字段为空，后面跟着旧路径和新路径两段
        if rest.is_empty() {
            tokens.next();
            tokens.next();
        }
        if let Some(file) = files.get_mut(ix) {
            file.added = added.parse().ok();
            file.removed = removed.parse().ok();
        }
        ix += 1;
    }
    files
}

fn parse_diff(text: &str) -> FileDiff {
    let mut diff = FileDiff {
        binary: false,
        hunks: vec![],
        truncated: false,
    };
    let (mut old, mut new, mut count) = (0u32, 0u32, 0usize);
    for line in text.lines() {
        if line.starts_with("Binary files ") || line == "GIT binary patch" {
            diff.binary = true;
            continue;
        }
        if let Some(header) = line.strip_prefix("@@ ") {
            let mut parts = header.split(' ');
            old = start(parts.next(), '-');
            new = start(parts.next(), '+');
            diff.hunks.push(Hunk {
                header: line.to_owned(),
                lines: vec![],
            });
            continue;
        }
        let Some(hunk) = diff.hunks.last_mut() else {
            continue;
        };
        if count >= LINE_LIMIT {
            diff.truncated = true;
            break;
        }
        let (kind, rest) = match line.chars().next() {
            Some(c @ (' ' | '+' | '-')) => (c, &line[1..]),
            // 「\ No newline at end of file」这类说明不算内容
            Some('\\') => continue,
            None => (' ', ""),
            _ => continue,
        };
        let entry = match kind {
            '+' => {
                new += 1;
                DiffLine {
                    kind,
                    old: None,
                    new: Some(new - 1),
                    text: rest.to_owned(),
                }
            }
            '-' => {
                old += 1;
                DiffLine {
                    kind,
                    old: Some(old - 1),
                    new: None,
                    text: rest.to_owned(),
                }
            }
            _ => {
                old += 1;
                new += 1;
                DiffLine {
                    kind,
                    old: Some(old - 1),
                    new: Some(new - 1),
                    text: rest.to_owned(),
                }
            }
        };
        hunk.lines.push(entry);
        count += 1;
    }
    diff
}

/// `-12,5` → 12；空文件那一侧写作 `-0,0`，下一行就从 1 开始
fn start(field: Option<&str>, sign: char) -> u32 {
    let number = field
        .and_then(|field| field.strip_prefix(sign))
        .and_then(|field| field.split(',').next())
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(0);
    number.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sh(root: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repository() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        sh(&root, &["init", "-b", "main"]);
        std::fs::write(root.join("keep.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(root.join("old.txt"), "a\nb\nc\nd\ne\n").unwrap();
        std::fs::write(root.join("gone.txt"), "bye\n").unwrap();
        sh(&root, &["add", "."]);
        sh(&root, &["commit", "-m", "start"]);
        (temp, root)
    }

    #[test]
    fn lists_uncommitted_edits_renames_deletions_and_new_files() {
        let (_temp, root) = repository();
        std::fs::write(root.join("keep.txt"), "one\n2\nthree\nfour\n").unwrap();
        sh(&root, &["mv", "old.txt", "new.txt"]);
        std::fs::remove_file(root.join("gone.txt")).unwrap();
        std::fs::write(root.join("fresh.md"), "x\ny").unwrap();
        let found = changes(&root).unwrap();
        assert_eq!(found.base.label, None);
        let summary: Vec<_> = found
            .files
            .iter()
            .map(|file| {
                (
                    file.path.as_str(),
                    file.status,
                    file.added,
                    file.removed,
                    file.untracked,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("fresh.md", 'A', Some(2), Some(0), true),
                ("gone.txt", 'D', Some(0), Some(1), false),
                ("keep.txt", 'M', Some(2), Some(1), false),
                ("new.txt", 'R', Some(0), Some(0), false),
            ]
        );
        assert_eq!(found.files[3].old_path.as_deref(), Some("old.txt"));
    }

    #[test]
    fn counts_commits_made_since_the_branch_left_main() {
        let (_temp, root) = repository();
        sh(&root, &["switch", "-c", "fay/work"]);
        std::fs::write(root.join("keep.txt"), "one\n").unwrap();
        sh(&root, &["commit", "-am", "edit"]);
        std::fs::write(root.join("keep.txt"), "one\nmore\n").unwrap();
        let found = changes(&root).unwrap();
        assert_eq!(found.base.label.as_deref(), Some("main"));
        assert_eq!(found.base.commits, 1);
        assert_eq!(found.files.len(), 1);
        assert_eq!(
            (found.files[0].added, found.files[0].removed),
            (Some(1), Some(2))
        );
    }

    #[test]
    fn numbers_each_side_of_a_modified_file() {
        let (_temp, root) = repository();
        std::fs::write(root.join("keep.txt"), "one\n2\nthree\n").unwrap();
        let base = changes(&root).unwrap().base.commit;
        let diff = file_diff(&root, &base, "keep.txt", None, false).unwrap();
        let lines: Vec<_> = diff.hunks[0]
            .lines
            .iter()
            .map(|line| (line.kind, line.old, line.new, line.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            vec![
                (' ', Some(1), Some(1), "one"),
                ('-', Some(2), None, "two"),
                ('+', None, Some(2), "2"),
                (' ', Some(3), Some(3), "three"),
            ]
        );
    }

    #[test]
    fn shows_a_new_untracked_file_as_all_added() {
        let (_temp, root) = repository();
        std::fs::write(root.join("fresh.md"), "x\ny").unwrap();
        let base = changes(&root).unwrap().base.commit;
        let diff = file_diff(&root, &base, "fresh.md", None, true).unwrap();
        let lines: Vec<_> = diff.hunks[0]
            .lines
            .iter()
            .map(|line| (line.kind, line.new, line.text.as_str()))
            .collect();
        assert_eq!(lines, vec![('+', Some(1), "x"), ('+', Some(2), "y")]);
    }

    #[test]
    fn brackets_in_a_path_match_only_that_file() {
        let (_temp, root) = repository();
        std::fs::create_dir_all(root.join("app/[id]")).unwrap();
        std::fs::create_dir_all(root.join("app/i")).unwrap();
        std::fs::write(root.join("app/[id]/page.tsx"), "a\n").unwrap();
        std::fs::write(root.join("app/i/page.tsx"), "b\n").unwrap();
        sh(&root, &["add", "."]);
        sh(&root, &["commit", "-m", "pages"]);
        std::fs::write(root.join("app/[id]/page.tsx"), "a2\n").unwrap();
        std::fs::write(root.join("app/i/page.tsx"), "b2\n").unwrap();
        let base = changes(&root).unwrap().base.commit;
        let diff = file_diff(&root, &base, "app/[id]/page.tsx", None, false).unwrap();
        let texts: Vec<_> = diff
            .hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!(texts, vec!["a", "a2"]);
    }

    #[test]
    fn a_subdirectory_conversation_sees_only_its_own_files_with_paths_relative_to_it() {
        let (_temp, root) = repository();
        std::fs::create_dir(root.join("web")).unwrap();
        std::fs::write(root.join("web/app.ts"), "1\n").unwrap();
        sh(&root, &["add", "."]);
        sh(&root, &["commit", "-m", "web"]);
        std::fs::write(root.join("web/app.ts"), "2\n").unwrap();
        std::fs::write(root.join("web/extra.ts"), "x\n").unwrap();
        std::fs::write(root.join("keep.txt"), "changed\n").unwrap();
        let web = root.join("web");
        let found = changes(&web).unwrap();
        let paths: Vec<_> = found.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["app.ts", "extra.ts"]);
        let diff = file_diff(&web, &found.base.commit, "app.ts", None, false).unwrap();
        assert_eq!(diff.hunks[0].lines.len(), 2);
    }

    #[test]
    fn an_untracked_file_that_disappeared_reports_an_error() {
        let (_temp, root) = repository();
        let base = changes(&root).unwrap().base.commit;
        assert!(file_diff(&root, &base, "gone-already.txt", None, true).is_err());
    }

    #[test]
    fn an_untracked_copy_of_a_file_removed_from_the_index_is_listed_once() {
        let (_temp, root) = repository();
        sh(&root, &["rm", "--cached", "-q", "keep.txt"]);
        let found = changes(&root).unwrap();
        let keep: Vec<_> = found
            .files
            .iter()
            .filter(|file| file.path == "keep.txt")
            .map(|file| file.status)
            .collect();
        assert_eq!(keep, vec!['D']);
    }

    #[test]
    fn marks_binary_files() {
        let (_temp, root) = repository();
        std::fs::write(root.join("image.bin"), [0u8, 1, 2, 3]).unwrap();
        sh(&root, &["add", "image.bin"]);
        let found = changes(&root).unwrap();
        assert_eq!(
            (found.files[0].added, found.files[0].untracked),
            (None, false)
        );
        assert!(
            file_diff(&root, &found.base.commit, "image.bin", None, false)
                .unwrap()
                .binary
        );
    }
}
