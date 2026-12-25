//! 项目页的操作；规则都在 fay::workflow::projects，改完推送一份新的状态
use crate::{Fay, State, error};
use fay::{
    storage::store::Store,
    workflow::projects::{self, Membership},
};
use napi_derive::napi;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// 手动添加的、会话所在的和写过内容的项目
pub(crate) fn projects_json(state: &State, membership: &Membership) -> Value {
    let mut saved: HashMap<PathBuf, _> = state
        .store
        .projects()
        .unwrap_or_default()
        .into_iter()
        .map(|project| (project.path.clone(), project))
        .collect();
    let mut paths: Vec<PathBuf> = state.added_projects.clone();
    let used = state
        .views
        .iter()
        .filter_map(|view| membership.of(&view.task));
    let written = saved
        .values()
        .filter(|project| !project.is_empty() || project.archived_ms.is_some())
        .map(|project| project.path.clone());
    let mut rest: Vec<PathBuf> = used.chain(written).collect();
    rest.sort();
    rest.dedup();
    rest.retain(|path| !paths.contains(path));
    paths.extend(rest);
    paths
        .iter()
        .map(|path| {
            let project = saved
                .remove(path)
                .unwrap_or_else(|| fay::storage::store::Project::new(path));
            json!({
                "path": path,
                "name": project.label(),
                "added": state.added_projects.contains(path),
                "git": fay::session::projects::is_repository(path),
                "exists": path.is_dir(),
                "archived": project.archived_ms.is_some(),
                "instructions": project.instructions,
                "files": project.files.iter().map(|file| file_json(&state.store, file)).collect::<Vec<_>>(),
                "memories": project.memories,
            })
        })
        .collect()
}

fn file_json(store: &Store, file: &Path) -> Value {
    json!({
        "path": file,
        "directory": file.is_dir(),
        "exists": file.exists(),
        "pasted": projects::is_pasted(store, file),
    })
}

impl Fay {
    fn change_project(
        &self,
        change: impl FnOnce(&State) -> anyhow::Result<()>,
    ) -> napi::Result<()> {
        let state = self.lock();
        change(&state).map_err(error)?;
        self.changed(&state);
        Ok(())
    }
}

#[napi]
impl Fay {
    /// 名称留空就用文件夹名
    #[napi]
    pub fn rename_project(&self, path: String, name: String) -> napi::Result<()> {
        self.change_project(|state| projects::rename(&state.store, path.as_ref(), &name))
    }

    /// 归档后侧栏不再列出，会话和内容都不动
    #[napi]
    pub fn archive_project(&self, path: String, archived: bool) -> napi::Result<()> {
        self.change_project(|state| projects::archive(&state.store, path.as_ref(), archived))
    }

    #[napi]
    pub fn set_project_instructions(&self, path: String, text: String) -> napi::Result<()> {
        self.change_project(|state| projects::set_instructions(&state.store, path.as_ref(), &text))
    }

    #[napi]
    pub fn add_project_files(&self, path: String, files: Vec<String>) -> napi::Result<()> {
        let files: Vec<PathBuf> = files.into_iter().map(PathBuf::from).collect();
        self.change_project(|state| projects::add_files(&state.store, path.as_ref(), &files))
    }

    #[napi]
    pub fn add_project_text(&self, path: String, title: String, text: String) -> napi::Result<()> {
        self.change_project(|state| projects::add_text(&state.store, path.as_ref(), &title, &text))
    }

    #[napi]
    pub fn remove_project_file(&self, path: String, file: String) -> napi::Result<()> {
        self.change_project(|state| {
            projects::remove_file(&state.store, path.as_ref(), file.as_ref())
        })
    }

    /// `replaces` 是要换掉的那条的编号，不传就是新加一条
    #[napi]
    pub fn remember_project(
        &self,
        path: String,
        text: String,
        replaces: Option<u32>,
    ) -> napi::Result<()> {
        self.change_project(|state| {
            let path = path.as_ref();
            // 编辑期间会话可能已经换掉这条，用户写好的内容改为新加一条
            let replaces = replaces.map(u64::from).filter(|id| {
                state
                    .store
                    .project(path)
                    .is_ok_and(|project| project.memories.iter().any(|memory| memory.id == *id))
            });
            projects::remember(&state.store, path, None, &text, replaces).map(|_| ())
        })
    }

    #[napi]
    pub fn forget_project(&self, path: String, id: u32) -> napi::Result<()> {
        self.change_project(|state| {
            projects::forget(&state.store, path.as_ref(), None, id.into()).map(|_| ())
        })
    }

    /// `path` 为 null 是移出项目
    #[napi]
    pub fn move_to_project(&self, id: String, path: Option<String>) -> napi::Result<()> {
        let state = self.lock();
        let ix = state.index(&id).ok_or_else(|| error("会话已经不存在"))?;
        projects::move_conversation(
            &state.store,
            &state.views[ix].task,
            path.as_deref().map(Path::new),
        )
        .map_err(error)?;
        self.changed(&state);
        Ok(())
    }
}
