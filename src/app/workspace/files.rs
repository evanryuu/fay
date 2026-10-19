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

    pub(crate) fn search_files(
        &mut self,
        _: &SearchFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self
            .index()
            .filter(|_| !self.show_form && !self.searching && !self.inbox)
        else {
            cx.propagate();
            return;
        };
        let view = &mut self.tasks[ix];
        if view.archiving || view.task.is_archived() || view.task.is_external() {
            cx.propagate();
            return;
        }
        if !view.show_code {
            view.show_code = true;
            let id = view.task.id().to_owned();
            self.refresh_files(id, window, cx);
        }
        self.tasks[ix].file_query.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn query_files(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.tasks.iter_mut().find(|v| v.task.id() == id) else {
            return;
        };
        view.file_search_revision += 1;
        let revision = view.file_search_revision;
        let query = view.file_query.read(cx).value().trim().to_owned();
        if query.is_empty() {
            view.file_results = None;
            view.file_search_loading = false;
            cx.notify();
            return;
        }
        view.file_search_loading = true;
        let root = view.task.worktree().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            smol::Timer::after(std::time::Duration::from_millis(150)).await;
            let current = this
                .read_with(cx, |this, _| {
                    this.tasks
                        .iter()
                        .any(|v| v.task.id() == id && v.file_search_revision == revision)
                })
                .unwrap_or(false);
            if !current {
                return;
            }
            let result = smol::unblock(move || worktree::search(&root, &query)).await;
            let _ = this.update(cx, |this, cx| {
                let Some(view) = this
                    .tasks
                    .iter_mut()
                    .find(|v| v.task.id() == id && v.file_search_revision == revision)
                else {
                    return;
                };
                view.file_search_loading = false;
                match result {
                    Ok(results) => view.file_results = Some(results),
                    Err(error) => this.error = Some(format!("搜索文件失败：{error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn files_panel(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        let task_id = view.task.id().to_owned();
        let query = view.file_query.read(cx).value().trim().to_owned();
        let header = h_flex()
            .h_10()
            .flex_none()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&view.file_query)
                        .small()
                        .cleanable(true)
                        .aria_label("在文件中搜索")
                        .prefix(
                            Icon::new(IconName::Search)
                                .small()
                                .text_color(cx.theme().muted_foreground),
                        ),
                ),
            )
            .child(
                Button::new("refresh-files")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .tooltip("刷新文件")
                    .disabled(view.files_loading)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.refresh_files(task_id.clone(), window, cx)
                    })),
            );
        let body = if query.is_empty() {
            self.file_tree(ix, cx)
        } else {
            self.file_results(ix, &query, cx)
        };
        v_flex()
            .size_full()
            .min_h_0()
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    fn file_tree(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        let id = view.task.id().to_owned();
        let owner = cx.entity().downgrade();
        let muted = cx.theme().muted_foreground;
        tree(&view.tree, move |_, entry, _, _, _| {
            let item = entry.item().clone();
            let folder = entry.is_folder();
            let expanded = entry.is_expanded();
            let id = id.clone();
            let owner = owner.clone();
            file_row(SharedString::from(format!("file-{}", item.id)))
                .pl(rems(0.5 + entry.depth() as f32 * 0.75))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(icon_lane().when(folder, |el| {
                            el.child(
                                Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall()
                                .text_color(muted),
                            )
                        }))
                        .child(
                            Icon::new(match (folder, expanded) {
                                (true, true) => IconName::FolderOpen,
                                (true, false) => IconName::FolderClosed,
                                _ => IconName::File,
                            })
                            .small()
                            .text_color(muted),
                        )
                        .child(div().min_w_0().truncate().child(item.label.clone())),
                )
                .on_click(move |_, window, cx| {
                    if !item.is_folder() {
                        let _ = owner.update(cx, |this, cx| {
                            this.open_file(
                                id.clone(),
                                PathBuf::from(item.id.as_str()),
                                None,
                                window,
                                cx,
                            )
                        });
                    }
                })
        })
        .size_full()
        .into_any_element()
    }

    fn file_results(&self, ix: usize, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let Some(results) = &view.file_results else {
            return file_notice("正在搜索…", cx);
        };
        if results.names.is_empty() && results.lines.is_empty() {
            return file_notice(
                if view.file_search_loading {
                    "正在搜索…".to_owned()
                } else {
                    format!("没有找到“{query}”")
                },
                cx,
            );
        }
        let section = |label: String| {
            div()
                .px_3()
                .pt_3()
                .pb_1()
                .text_xs()
                .text_color(muted)
                .child(label)
        };
        let path_row = |key: String, path: &Path, cx: &mut Context<Self>| {
            let (name, dir) = split_path(path);
            let id = view.task.id().to_owned();
            let relative = path.to_path_buf();
            file_row(SharedString::from(key))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            icon_lane().child(Icon::new(IconName::File).small().text_color(muted)),
                        )
                        .child(div().flex_none().max_w_full().truncate().child(name))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(muted)
                                .child(dir),
                        ),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_file(id.clone(), relative.clone(), None, window, cx)
                }))
        };
        let mut list = v_flex()
            .id("file-search-results")
            .size_full()
            .overflow_y_scroll()
            .pb_2();
        if !results.names.is_empty() {
            list = list.child(section(format!("文件名 · {}", results.names.len())));
            for path in &results.names {
                list = list.child(path_row(format!("name-{}", path.display()), path, cx));
            }
        }
        if !results.lines.is_empty() {
            list = list.child(section(format!("内容 · {} 行", results.lines.len())));
            let mut previous: Option<&Path> = None;
            for (n, hit) in results.lines.iter().enumerate() {
                if previous != Some(hit.path.as_path()) {
                    list = list.child(path_row(
                        format!("group-{}", hit.path.display()),
                        &hit.path,
                        cx,
                    ));
                    previous = Some(hit.path.as_path());
                }
                let id = view.task.id().to_owned();
                let relative = hit.path.clone();
                let line = hit.line;
                let highlights = match_ranges(&hit.text, query)
                    .into_iter()
                    .map(|range| {
                        (
                            range,
                            HighlightStyle {
                                color: Some(foreground),
                                font_weight: Some(FontWeight::SEMIBOLD),
                                ..Default::default()
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                list = list.child(
                    file_row(SharedString::from(format!("line-{n}")))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .text_color(muted)
                                .child(icon_lane())
                                .child(
                                    div()
                                        .w_8()
                                        .flex_none()
                                        .text_right()
                                        .text_xs()
                                        .child(line.to_string()),
                                )
                                .child(div().min_w_0().truncate().child(
                                    StyledText::new(hit.text.clone()).with_highlights(highlights),
                                )),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_file(id.clone(), relative.clone(), Some(line), window, cx)
                        })),
                );
            }
        }
        if results.truncated {
            list = list.child(
                div()
                    .px_3()
                    .pt_2()
                    .text_xs()
                    .text_color(muted)
                    .child("结果太多，只显示了一部分。换个更具体的关键词试试。"),
            );
        }
        list.into_any_element()
    }

    /// `line` 从 1 开始；目标就是当前打开的文件时只移动光标，不重新读盘
    pub(crate) fn open_file(
        &mut self,
        id: String,
        relative: PathBuf,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.tasks.iter_mut().find(|v| v.task.id() == id) else {
            return;
        };
        if let Some(line) = line
            && let Some(doc) = &view.document
            && view
                .task
                .worktree()
                .canonicalize()
                .is_ok_and(|root| doc.path() == root.join(&relative))
        {
            jump_to_line(&view.editor, line, window, cx);
            return;
        }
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
                            if let Some(line) = line {
                                jump_to_line(&view.editor, line, window, cx);
                            }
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
                                this.open_file(id.clone(), relative, None, window, cx);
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
    let mut entries: Vec<_> = groups
        .into_iter()
        .map(|(name, paths)| {
            let path = prefix.join(&name);
            let folder = paths.iter().any(|p| p != &path);
            (folder, name, path, paths)
        })
        .collect();
    entries.sort_by_cached_key(|(folder, name, ..)| (!folder, name.to_lowercase()));
    entries
        .into_iter()
        .map(|(folder, name, path, paths)| {
            let item = TreeItem::new(path.to_string_lossy().into_owned(), name);
            if folder {
                item.children(file_items(&paths, &path))
            } else {
                item
            }
        })
        .collect()
}

fn jump_to_line(editor: &Entity<EditorState>, line: u32, window: &mut Window, cx: &mut App) {
    editor.update(cx, |state, cx| {
        state.set_cursor_position(Position::new(line.saturating_sub(1), 0), window, cx)
    });
}

/// 文件名和所在目录分开，方便目录用次要颜色显示
fn split_path(path: &Path) -> (String, String) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    (name, dir)
}

/// 忽略大小写找出 `query` 在 `text` 里的位置；转小写后字节长度变了就不标
fn match_ranges(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let lower = text.to_lowercase();
    let needle = query.to_lowercase();
    if needle.is_empty() || lower.len() != text.len() {
        return vec![];
    }
    lower
        .match_indices(&needle)
        .map(|(start, _)| start..start + needle.len())
        .filter(|r| text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
        .collect()
}

/// 文件树和搜索结果共用的一行，保证两边行高、内边距一致
fn file_row(id: SharedString) -> ListItem {
    ListItem::new(id).px_2().py_0p5().text_sm()
}

/// 固定宽度的图标位，没有图标时也占位，保证文字左边缘对齐
fn icon_lane() -> Div {
    div()
        .size_4()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
}

fn file_notice(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .p_3()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}
