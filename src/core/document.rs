use anyhow::{Context, Result, bail};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Document {
    root: PathBuf,
    path: PathBuf,
    original: String,
}

impl Document {
    pub fn open(root: &Path, relative: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        let path = root.join(relative).canonicalize().context("文件不存在")?;
        if !path.starts_with(&root) {
            bail!("文件位于 worktree 之外");
        }
        if fs::metadata(&path)?.len() > 2_000_000 {
            bail!("简单编辑器仅打开 2 MB 以内的文本文件");
        }
        let original = fs::read_to_string(&path).context("文件不是 UTF-8 文本")?;
        Ok(Self {
            root,
            path,
            original,
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn text(&self) -> &str {
        &self.original
    }
    pub fn save(&mut self, text: &str) -> Result<()> {
        if self.path.canonicalize()? != self.path || !self.path.starts_with(&self.root) {
            bail!("文件路径已发生变化，请重新打开");
        }
        let current = fs::read_to_string(&self.path)?;
        if current != self.original {
            bail!(
                "文件已被 Agent 或终端修改。请复制你的编辑，再重新打开文件；本次没有覆盖磁盘内容。"
            );
        }
        // A sibling temporary file keeps readers from seeing a partially written document.
        let temporary = self
            .path
            .with_file_name(format!(".fay-{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> Result<()> {
            use std::io::Write;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.set_permissions(fs::metadata(&self.path)?.permissions())?;
            file.sync_all()?;
            if fs::read_to_string(&self.path)? != self.original {
                bail!("保存期间文件再次被修改，请重新打开");
            }
            fs::rename(&temporary, &self.path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result?;
        self.original = text.to_owned();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_to_overwrite_an_agents_edit() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.rs"), "before").unwrap();
        let mut document = Document::open(dir.path(), Path::new("a.rs")).unwrap();
        fs::write(dir.path().join("a.rs"), "agent").unwrap();
        assert!(document.save("user").is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("a.rs")).unwrap(),
            "agent"
        );
    }
    #[test]
    fn saving_updates_the_file_and_conflict_baseline() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.rs"), "before").unwrap();
        let mut document = Document::open(dir.path(), Path::new("a.rs")).unwrap();
        document.save("中文").unwrap();
        document.save("next").unwrap();
        assert_eq!(fs::read_to_string(document.path()).unwrap(), "next");
    }
}
