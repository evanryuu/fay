use crate::workspace::*;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};

impl Workspace {
    pub(crate) fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = self
            .tasks
            .iter()
            .filter(|v| v.task.needs_attention())
            .count();
        let unread = self.tasks.iter().filter(|v| v.task.is_unread()).count();
        let ordered = self.ordered_tasks();
        let mut projects = Vec::new();
        let mut project_counts = BTreeMap::<PathBuf, usize>::new();
        let mut project_checkouts = BTreeMap::<PathBuf, Vec<PathBuf>>::new();
        let mut checkout_counts = BTreeMap::<PathBuf, usize>::new();
        for ix in &ordered {
            let task = &self.tasks[*ix].task;
            if task.is_archived() == self.archived
                && let Some(repository) = task.repository()
            {
                if !project_counts.contains_key(repository) {
                    projects.push(repository.to_path_buf());
                }
                *project_counts.entry(repository.to_path_buf()).or_default() += 1;
                let checkout = task.checkout().to_path_buf();
                if !checkout_counts.contains_key(&checkout) {
                    project_checkouts
                        .entry(repository.to_path_buf())
                        .or_default()
                        .push(checkout.clone());
                }
                *checkout_counts.entry(checkout).or_default() += 1;
            }
        }
        let project_rows =
            v_flex()
                .w_full()
                .id("project-list")
                .max_h(rems(16.))
                .overflow_y_scroll()
                .pl_4()
                .gap_2()
                .children(projects.iter().map(|path| {
                    let project = path.clone();
                    let directory = path.clone();
                    let toggle_project = project.clone();
                    let count = project_counts.get(path).copied().unwrap_or(0);
                    let expanded = self.expanded_projects.contains(path);
                    let label = path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned();
                    let checkouts = project_checkouts
                        .get(path)
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    let first_checkout = checkouts.first().cloned();
                    let project_selected = self.project_filter.as_ref() == Some(path)
                        && self.worktree_filter.is_none();
                    let project_button =
                        Button::new(SharedString::from(format!("project-{}", path.display())))
                            .ghost()
                            .flex_1()
                            .min_w_0()
                            .disabled(self.creating)
                            .selected(project_selected)
                            .accessibility_label(format!("项目 {label}"))
                            .tooltip(format!(
                                "{}\n{count} 个{}会话 · 点击新建会话",
                                path.display(),
                                if self.archived {
                                    "已归档"
                                } else {
                                    "未归档"
                                }
                            ))
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .gap_2()
                                    .child(
                                        Icon::new(IconName::FolderClosed)
                                            .size_4()
                                            .text_color(cx.theme().muted_foreground),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_left()
                                            .truncate()
                                            .child(label.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(count.to_string()),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.creating {
                                    return;
                                }
                                this.project_filter = Some(project.clone());
                                this.expanded_projects.insert(project.clone());
                                if let Some(path) = &first_checkout {
                                    this.tabs.switch(
                                        path,
                                        this.tasks.iter().map(|view| &view.task),
                                        false,
                                    );
                                }
                                this.new_conversation(window, cx);
                            }));
                    gpui_kit::component::collapsible::Collapsible::new()
                        .open(expanded)
                        .gap_1()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "expand-project-{}",
                                        path.display()
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .icon(if expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .accessibility_label(format!(
                                        "{}项目 {} 的 worktree",
                                        if expanded { "收起" } else { "展开" },
                                        path.file_name()
                                            .unwrap_or(path.as_os_str())
                                            .to_string_lossy()
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.expanded_projects.remove(&toggle_project) {
                                            this.expanded_projects.insert(toggle_project.clone());
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(project_button)
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "new-in-directory-{}",
                                        path.display()
                                    )))
                                    .ghost()
                                    .small()
                                    .icon(IconName::Plus)
                                    .disabled(
                                        self.creating
                                            || self.tasks.iter().any(|view| view.archiving),
                                    )
                                    .accessibility_label(format!("在项目 {label} 目录新建会话"))
                                    .tooltip(format!(
                                        "在 {} 中直接新建 {} 会话",
                                        path.display(),
                                        self.agent.label()
                                    ))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.new_directory_conversation(
                                            directory.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                                ),
                        )
                        .content(
                            v_flex()
                                .ml_8()
                                .pl_3()
                                .py_1()
                                .border_l_1()
                                .border_color(cx.theme().border)
                                .gap_1()
                                .children(checkouts.iter().filter(|_| expanded).map(|checkout| {
                                    let count = checkout_counts.get(checkout).copied().unwrap_or(0);
                                    self.worktree_row(path, checkout.clone(), count, cx)
                                })),
                        )
                }))
                .when(projects.is_empty(), |el| {
                    el.child(
                        div()
                            .px_2()
                            .py_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("新会话会自动添加项目"),
                    )
                });
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                v_flex()
                    .p_3()
                    .gap_1()
                    .child(
                        h_flex()
                            .px_2()
                            .pb_3()
                            .gap_2()
                            .child(img(brand::mark()).size_8().flex_shrink_0())
                            .child(
                                div()
                                    .flex_1()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Fay"),
                            )
                            .child(
                                Button::new("import-history")
                                    .ghost()
                                    .small()
                                    .icon(IconName::RefreshCw)
                                    .accessibility_label("同步本机会话")
                                    .tooltip("导入 Claude Code 和 Codex 历史会话")
                                    .disabled(self.history_importing)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.import_history(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("search-conversations")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Search)
                                    .accessibility_label("搜索会话")
                                    .tooltip("搜索所有会话 ⌘K")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_search(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        Button::new("new-task")
                            .ghost()
                            .w_full()
                            .disabled(self.creating)
                            .selected(self.show_form)
                            .accessibility_label("新会话")
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(Icon::new(IconName::Plus).size_4())
                                    .child("新会话"),
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.new_conversation(window, cx)
                                }),
                            ),
                    )
                    .child(
                        Button::new("inbox")
                            .ghost()
                            .w_full()
                            .selected(self.inbox)
                            .accessibility_label(format!("待处理 {count}，未读 {unread}"))
                            .tooltip(format!("{count} 个待处理会话，{unread} 个未读"))
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(Icon::new(IconName::Inbox).size_4())
                                    .child(div().flex_1().text_left().child(if count > 0 {
                                        format!("待处理 {count}")
                                    } else {
                                        "待处理".into()
                                    }))
                                    .when(unread > 0, |el| {
                                        el.child(
                                            div()
                                                .h_5()
                                                .min_w_5()
                                                .px_1p5()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded_full()
                                                .bg(cx.theme().danger)
                                                .text_color(cx.theme().danger_foreground)
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(if unread > 99 {
                                                    "99+".into()
                                                } else {
                                                    unread.to_string()
                                                }),
                                        )
                                    }),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_inbox(window, cx);
                            })),
                    )
                    .child(
                        Button::new("todos")
                            .ghost()
                            .w_full()
                            .selected(self.todos_open)
                            .accessibility_label(self.todo_label())
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(Icon::new(gpui_kit::assets::IconName::ListTodo).size_4())
                                    .child(div().flex_1().text_left().child(self.todo_label())),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_todos(window, cx);
                            })),
                    )
                    .child(
                        gpui_kit::component::collapsible::Collapsible::new()
                            .open(self.projects_open)
                            .child(
                                Button::new("projects")
                                    .ghost()
                                    .w_full()
                                    .accessibility_label(if self.projects_open {
                                        "收起项目"
                                    } else {
                                        "展开项目"
                                    })
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_2()
                                            .child(Icon::new(IconName::Folder).size_4())
                                            .child(div().flex_1().text_left().child("项目"))
                                            .child(
                                                Icon::new(if self.projects_open {
                                                    IconName::ChevronDown
                                                } else {
                                                    IconName::ChevronRight
                                                })
                                                .size_4()
                                                .text_color(cx.theme().muted_foreground),
                                            ),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.projects_open = !this.projects_open;
                                        cx.notify();
                                    })),
                            )
                            .content(project_rows),
                    ),
            )
            .child(
                self.conversation_list
                    .clone()
                    .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
            )
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                // 覆盖小号按钮的内边距，让文字落在和会话行相同的左边线上
                                Button::new("external-claude-settings")
                                    .ghost()
                                    .small()
                                    .flex_1()
                                    .min_w_0()
                                    .px_2p5()
                                    .child(div().w_full().text_left().text_xs().truncate().child(
                                        if self.external_changing {
                                            "外部 Claude：正在连接…"
                                        } else if self.external_enabled {
                                            "外部 Claude：已开启"
                                        } else {
                                            "外部 Claude：未启用"
                                        },
                                    ))
                                    .tooltip(self.external_status.clone())
                                    .disabled(self.external_changing)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.external_settings(window, cx)
                                    })),
                            )
                            .child(self.appearance_menu(cx)),
                    )
                    .child(
                        div()
                            .px_2p5()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(if self.history_importing {
                                "正在导入本机会话…".to_owned()
                            } else if self.search_indexing {
                                "正在准备历史正文搜索…".to_owned()
                            } else {
                                self.history_status.clone().unwrap_or_default()
                            }),
                    ),
            )
            .into_any_element()
    }

    fn worktree_row(
        &self,
        project: &Path,
        checkout: PathBuf,
        count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = checkout_name(&checkout, Some(project));
        let directory = checkout.clone();
        let row = Button::new(SharedString::from(format!(
            "worktree-{}",
            checkout.display()
        )))
        .ghost()
        .small()
        .flex_1()
        .min_w_0()
        .selected(self.worktree_filter.as_ref() == Some(&checkout))
        .accessibility_label(format!(
            "Worktree {name}，项目 {}，{count} 个会话",
            project
                .file_name()
                .unwrap_or(project.as_os_str())
                .to_string_lossy()
        ))
        .tooltip(format!(
            "{}\n{count} 个会话 · 查看此目录的会话",
            checkout.display()
        ))
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(
                    Icon::new(IconName::Folder)
                        .size_3p5()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_left()
                        .child(name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(count.to_string()),
                ),
        )
        .on_click(cx.listener({
            let checkout = checkout.clone();
            move |this, _, window, cx| this.switch_worktree(checkout.clone(), window, cx)
        }));
        let new_button = Button::new(SharedString::from(format!(
            "new-in-worktree-{}",
            checkout.display()
        )))
        .ghost()
        .small()
        .icon(IconName::Plus)
        .disabled(self.creating || self.tasks.iter().any(|view| view.archiving))
        .accessibility_label(format!("在 Worktree {name} 目录新建会话"))
        .tooltip(format!(
            "在 {} 中直接新建 {} 会话",
            checkout.display(),
            self.agent.label()
        ))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.new_directory_conversation(directory.clone(), window, cx);
        }));
        h_flex()
            .group("worktree-row")
            .w_full()
            .min_w_0()
            .gap_1()
            .child(row)
            .child(
                div()
                    .invisible()
                    .group_hover("worktree-row", |style| style.visible())
                    .child(new_button),
            )
    }

    pub(crate) fn conversation_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let ordered = self.ordered_tasks();
        let in_scope = |ix: &usize| {
            let task = &self.tasks[*ix].task;
            self.project_filter
                .as_ref()
                .is_none_or(|project| task.repository() == Some(project.as_path()))
                && self
                    .worktree_filter
                    .as_ref()
                    .is_none_or(|path| task.checkout() == path)
        };
        let archived = ordered
            .iter()
            .filter(|ix| in_scope(ix) && self.tasks[**ix].task.is_archived())
            .count();
        let unarchived = ordered.iter().filter(|ix| in_scope(ix)).count() - archived;
        let visible: Vec<_> = ordered
            .iter()
            .copied()
            .filter(|ix| {
                let view = &self.tasks[*ix];
                view.task.is_archived() == self.archived
                    && (!self.inbox || view.task.needs_attention())
                    && in_scope(ix)
            })
            .collect();
        let empty = visible.is_empty();
        let mut scope = self
            .project_filter
            .as_deref()
            .map(|path| {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| "所有项目".into());
        if let Some(path) = &self.worktree_filter {
            scope.push_str(" / ");
            scope.push_str(&checkout_name(path, self.project_filter.as_deref()));
        }
        let scope_path = self
            .worktree_filter
            .as_ref()
            .or(self.project_filter.as_ref())
            .map(|path| path.to_string_lossy().into_owned());
        let list_label = if self.inbox {
            "待处理"
        } else if self.archived {
            "已归档"
        } else {
            "未归档"
        };
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .px_3()
                    .pt_4()
                    .pb_2()
                    .gap_2()
                    .child(
                        h_flex()
                            .h_6()
                            .px_2p5()
                            .min_w_0()
                            .gap_1()
                            .text_sm()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if self.inbox { "待处理" } else { "会话" }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("·"),
                            )
                            .child(
                                div()
                                    .id("conversation-project-scope")
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(scope.clone())
                                    .when_some(scope_path.clone(), |el, path| {
                                        el.tooltip(move |window, cx| {
                                            tooltip::Tooltip::new(path.clone()).build(window, cx)
                                        })
                                    }),
                            )
                            .when(self.inbox, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("{} 个", visible.len())),
                                )
                            })
                            .when(self.project_filter.is_some(), |el| {
                                el.child(
                                    Button::new("all-projects")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .accessibility_label(format!(
                                            "当前项目 {scope}，清除项目筛选，显示所有项目"
                                        ))
                                        .tooltip(format!(
                                            "{}\n显示所有项目，保留归档状态",
                                            scope_path.as_deref().unwrap_or_default()
                                        ))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.project_filter = None;
                                            this.worktree_filter = None;
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .when(!self.inbox, |el| {
                        el.child(
                            tab::TabBar::new("conversation-status")
                                .segmented()
                                .small()
                                .w_full()
                                .selected_index(usize::from(self.archived))
                                .child(
                                    tab::Tab::new()
                                        .flex_1()
                                        .label(format!("未归档 {unarchived}"))
                                        .aria_label(format!(
                                            "显示{scope}的未归档会话，{unarchived} 个"
                                        )),
                                )
                                .child(
                                    tab::Tab::new()
                                        .flex_1()
                                        .label(format!("已归档 {archived}"))
                                        .aria_label(format!(
                                            "显示{scope}的已归档会话，{archived} 个"
                                        )),
                                )
                                .on_click(cx.listener(|this, index: &usize, _, cx| {
                                    this.archived = *index == 1;
                                    cx.notify();
                                })),
                        )
                    })
                    .when(self.inbox, |el| {
                        el.child(
                            Button::new("all-conversations")
                                .small()
                                .w_full()
                                .label("查看所有未归档会话")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.inbox = false;
                                    this.focus.focus(window, cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(!empty, |el| {
                el.child(
                    uniform_list(
                        "conversation-list",
                        visible.len(),
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|row| this.conversation_row(visible[row], cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h_0(),
                )
            })
            .when(empty, |el| {
                el.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .mx_3()
                        .px_2p5()
                        .py_3()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("暂无{list_label}会话")),
                )
            })
            .into_any_element()
    }

    fn appearance_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = self.appearance;
        let workspace = cx.entity().downgrade();
        Button::new("appearance")
            .ghost()
            .small()
            .icon(gpui_kit::assets::IconName::SunMoon)
            .accessibility_label(format!("外观：{}", current.label()))
            .tooltip(format!("外观：{}", current.label()))
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
                for appearance in Appearance::ALL {
                    let workspace = workspace.clone();
                    menu = menu.item(
                        PopupMenuItem::new(appearance.label())
                            .checked(appearance == current)
                            .on_click(move |_, window, cx| {
                                let _ = workspace.update(cx, |this, cx| {
                                    this.set_appearance(appearance, window, cx)
                                });
                            }),
                    );
                }
                menu
            })
    }

    pub(crate) fn conversation_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        let id = view.task.id().to_owned();
        let status = view.task.status();
        let selected = self.selected.as_deref() == Some(id.as_str())
            && !self.show_form
            && !self.searching
            && !self.todos_open;
        let menu = self.conversation_menu(ix, cx);
        div()
            .id(SharedString::from(format!("task-row-{id}")))
            .px_3()
            .py_0p5()
            .child(
                Button::new(SharedString::from(format!("task-{id}")))
                    .ghost()
                    .w_full()
                    .selected(selected)
                    .accessibility_label(format!(
                        "{}，{}{}",
                        view.task.title(),
                        view.task.agent().label(),
                        if view.task.is_unread() {
                            "，未读"
                        } else {
                            ""
                        }
                    ))
                    .tooltip(format!(
                        "{}\n{} · {}\n{}",
                        view.task.title(),
                        view.task.agent().label(),
                        status.label(),
                        view.task.branch()
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_left()
                                    .truncate()
                                    .when(view.task.is_unread(), |el| {
                                        el.font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .child(view.task.title().to_owned()),
                            )
                            .when(view.task.is_unread(), |el| {
                                el.child(
                                    div()
                                        .size_1p5()
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(cx.theme().danger),
                                )
                            })
                            .when(status.active() || view.task.needs_attention(), |el| {
                                el.child(div().flex_shrink_0().text_xs().child(status::status(
                                    status,
                                    self.window_active,
                                    cx.theme(),
                                )))
                            }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.inbox {
                            this.open_conversation(id.clone(), window, cx);
                        } else {
                            this.select(id.clone(), window, cx);
                            if let Some(ix) = this.index()
                                && this.tasks[ix].task.imported()
                                && !this.tasks[ix].task.is_external()
                            {
                                this.run(ix, window, cx);
                            }
                        }
                    })),
            )
            .context_menu(menu)
            .into_any_element()
    }

    fn conversation_menu(
        &self,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let view = &self.tasks[ix];
        let id = view.task.id().to_owned();
        let archived = view.task.is_archived();
        let pending = view.task.needs_attention();
        let can_complete = !view.task.is_external();
        // 归档页和外部会话页不显示关联栏，关联了也看不到，所以不提供
        let linkable = !archived && can_complete;
        let creating_item = self.todo.creating_item.is_some();
        let busy = view.archiving || self.tasks.iter().any(|v| v.archiving);
        let worktree = view.task.worktree().to_path_buf();
        let workspace = cx.entity().downgrade();
        move |menu, _, _| {
            let act = |handler: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| {
                let workspace = workspace.clone();
                let id = id.clone();
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = workspace.update(cx, |this, cx| handler(this, &id, window, cx));
                }
            };
            let copy_path = worktree.to_string_lossy().into_owned();
            let reveal_path = worktree.clone();
            let menu = menu
                .item(
                    PopupMenuItem::new("重命名…").on_click(act(|this, id, window, cx| {
                        this.request_rename(id, window, cx)
                    })),
                )
                .item(
                    PopupMenuItem::new(if pending {
                        "标记已处理"
                    } else {
                        "加入待处理"
                    })
                    .disabled(archived || busy)
                    .on_click(act(if pending {
                        |this, id, _, cx| this.set_pending(id, false, cx)
                    } else {
                        |this, id, _, cx| this.set_pending(id, true, cx)
                    })),
                )
                .separator()
                .item(
                    PopupMenuItem::new("在 Meegle 建需求单…")
                        .disabled(!linkable || creating_item)
                        .on_click(act(|this, id, window, cx| {
                            this.request_create_work_item(id, window, cx)
                        })),
                )
                .item(
                    PopupMenuItem::new("关联 Meegle 工作项…")
                        .disabled(!linkable)
                        .on_click(act(|this, id, window, cx| {
                            this.request_link_work_item(id, window, cx)
                        })),
                )
                .separator()
                .item(
                    PopupMenuItem::new("复制工作目录路径").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()))
                    }),
                )
                .item(
                    PopupMenuItem::new("在访达中显示")
                        .disabled(!worktree.exists())
                        .on_click(move |_, _, cx| cx.reveal_path(&reveal_path)),
                )
                .separator();
            if archived {
                menu.item(PopupMenuItem::new("取消归档").disabled(busy).on_click(act(
                    |this, id, window, cx| this.unarchive_conversation(id, window, cx),
                )))
            } else {
                menu.when(can_complete, |menu| {
                    menu.item(
                        PopupMenuItem::new("完成并归档…")
                            .disabled(busy)
                            .on_click(act(|this, id, window, cx| {
                                this.request_archive(id, Closure::Completed, window, cx)
                            })),
                    )
                })
                .item(PopupMenuItem::new("归档").disabled(busy).on_click(act(
                    |this, id, window, cx| this.request_archive(id, Closure::Archived, window, cx),
                )))
            }
        }
    }
}
