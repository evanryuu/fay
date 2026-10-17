use super::*;

impl Workspace {
    pub(crate) fn refresh_files(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.tasks.iter_mut().find(|v| v.task.id() == id) else {
            return;
        };
        if view.files_loading || view.archiving || view.task.is_archived() {
            return;
        }
        view.files_loading = true;
        let path = view.task.worktree().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || worktree::files(&path)).await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(view) = this.tasks.iter_mut().find(|v| v.task.id() == id) {
                    view.files_loading = false;
                    match result {
                        Ok(files) => view.tree.update(cx, |tree, cx| {
                            tree.set_items(file_items(&files, Path::new("")), cx)
                        }),
                        Err(error) => this.error = Some(error.to_string()),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_file(
        &mut self,
        id: String,
        relative: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.tasks.iter_mut().find(|v| v.task.id() == id) else {
            return;
        };
        if view.dirty {
            self.error = Some("当前文件有未保存的编辑。请先保存，或点击“放弃编辑”。".into());
            cx.notify();
            return;
        }
        if view.file_loading || view.saving || view.archiving || view.task.is_archived() {
            return;
        }
        view.file_loading = true;
        let root = view.task.worktree().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || Document::open(&root, &relative)).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(view) = this.tasks.iter_mut().find(|v| v.task.id() == id) {
                    view.file_loading = false;
                    match result {
                        Ok(document) => {
                            let language = match document
                                .path()
                                .extension()
                                .and_then(|s| s.to_str())
                                .unwrap_or("")
                            {
                                "rs" => "rust",
                                "ts" | "tsx" => "typescript",
                                "toml" => "toml",
                                "md" => "markdown",
                                _ => "plain_text",
                            };
                            view.editor.update(cx, |state, cx| {
                                state.set_highlighter(language, cx);
                                state.set_value(document.text(), window, cx);
                            });
                            view.document = Some(document);
                            view.dirty = false;
                        }
                        Err(error) => this.error = Some(error.to_string()),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn save_file(&mut self, _: &SaveFile, _: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index() else {
            return;
        };
        let view = &mut self.tasks[ix];
        if view.saving || view.archiving || view.task.is_archived() {
            return;
        }
        let Some(mut document) = view.document.clone() else {
            return;
        };
        let value = view.editor.read(cx).value().to_string();
        let id = view.task.id().to_owned();
        view.saving = true;
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || document.save(&value).map(|_| document)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(view) = this.tasks.iter_mut().find(|v| v.task.id() == id) {
                    view.saving = false;
                    match result {
                        Ok(doc) => {
                            view.dirty = view.editor.read(cx).value().as_str() != doc.text();
                            view.document = Some(doc);
                            this.error = None;
                        }
                        Err(error) => this.error = Some(error.to_string()),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index() else {
            return;
        };
        let id = self.tasks[ix].task.id().to_owned();
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let id = id.clone();
            let view = view.clone();
            dialog
                .confirm()
                .title("放弃未保存的编辑？")
                .child("磁盘上的文件会保留，编辑器将重新读取该文件。")
                .ok_text("放弃编辑")
                .cancel_text("继续编辑")
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if let Some(ix) = this.tasks.iter().position(|v| v.task.id() == id) {
                            this.tasks[ix].dirty = false;
                            if let Some(doc) = &this.tasks[ix].document {
                                let relative = doc
                                    .path()
                                    .strip_prefix(this.tasks[ix].task.worktree())
                                    .unwrap_or(doc.path())
                                    .to_path_buf();
                                this.open_file(id.clone(), relative, window, cx);
                            }
                        }
                    });
                    true
                })
        });
    }
}

fn file_items(paths: &[PathBuf], prefix: &Path) -> Vec<TreeItem> {
    let mut groups: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for path in paths {
        if let Ok(relative) = path.strip_prefix(prefix)
            && let Some(name) = relative.components().next()
        {
            groups
                .entry(name.as_os_str().to_string_lossy().into_owned())
                .or_default()
                .push(path.clone());
        }
    }
    groups
        .into_iter()
        .map(|(name, paths)| {
            let path = prefix.join(&name);
            let item = TreeItem::new(path.to_string_lossy().into_owned(), name);
            if paths.iter().any(|p| p != &path) {
                item.children(file_items(&paths, &path))
            } else {
                item
            }
        })
        .collect()
}
