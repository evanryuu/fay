use crate::workspace::*;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};

/// 每个项目默认只列最近的几个会话，其余的点「显示其余」再展开
const RECENT_PER_PROJECT: usize = 5;

/// 侧栏会话树的一行；所有行同高，才能放进按行号取内容的虚拟列表
#[derive(Clone)]
enum SidebarRow {
    /// 空路径代表没有关联 Git 仓库的会话
    Project {
        path: PathBuf,
        count: usize,
        collapsed: bool,
    },
    Conversation(usize),
    /// hidden 为 0 时这一行是「收起」
    More {
        path: PathBuf,
        hidden: usize,
    },
}

impl Workspace {
    pub(crate) fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let pending = self
            .tasks
            .iter()
            .filter(|v| v.task.needs_attention())
            .count();
        let unread = self.tasks.iter().filter(|v| v.task.is_unread()).count();
        let todos = self.todo_count();
        let rows = self.sidebar_rows();
        let empty = rows.is_empty();
        let archived_count = self.tasks.iter().filter(|v| v.task.is_archived()).count();
        let busy = if self.history_importing {
            Some("正在同步本机会话")
        } else if self.search_indexing {
            Some("正在更新会话正文，用于搜索")
        } else {
            None
        };
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .child(
                v_flex()
                    .px_2()
                    .pt_1()
                    .gap_px()
                    .child(
                        self.nav_row("new-task", Icon::new(Lucide::SquarePen), "新会话", cx)
                            .selected(self.show_form)
                            .disabled(self.creating)
                            .child(nav_hint("⌘N", cx))
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.new_conversation(window, cx)
                                }),
                            ),
                    )
                    .child(
                        self.nav_row(
                            "search-conversations",
                            Icon::new(IconName::Search),
                            "搜索",
                            cx,
                        )
                        .selected(self.searching)
                        .child(nav_hint("⌘K", cx))
                        .on_click(cx.listener(|this, _, window, cx| this.open_search(window, cx))),
                    )
                    .child(
                        self.nav_row("inbox", Icon::new(IconName::Inbox), "待处理", cx)
                            .selected(self.inbox && !self.searching)
                            .accessibility_label(format!("待处理 {pending} 个，未读 {unread} 个"))
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1p5()
                                    .when(unread > 0, |el| {
                                        el.child(
                                            div().size_1p5().rounded_full().bg(cx.theme().info),
                                        )
                                    })
                                    .when(pending > 0, |el| {
                                        el.child(nav_hint(pending.to_string(), cx))
                                    }),
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_inbox(window, cx)),
                            ),
                    )
                    .child(
                        self.nav_row("todos", Icon::new(Lucide::ListTodo), "待办", cx)
                            .selected(self.todos_open && !self.searching)
                            .accessibility_label(self.todo_label())
                            .when(todos > 0, |el| el.child(nav_hint(todos.to_string(), cx)))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_todos(window, cx)),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .mt_4()
                    .mb_1()
                    .px_4()
                    .h_5()
                    .gap_2()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.theme().muted_foreground)
                    .child(div().flex_1().child(if self.archived {
                        "已归档会话"
                    } else {
                        "会话"
                    }))
                    .when_some(busy, |el, busy| {
                        el.child(
                            div()
                                .id("sidebar-syncing")
                                .child(status::status_icon(Status::Running, self.window_active))
                                .tooltip(move |window, cx| {
                                    tooltip::Tooltip::new(busy).build(window, cx)
                                }),
                        )
                    }),
            )
            .when(!empty, |el| {
                el.child(
                    uniform_list(
                        "sidebar-conversations",
                        rows.len(),
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|row| this.sidebar_row(&rows[row], cx))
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
                        .px_4()
                        .py_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(if self.archived {
                            "还没有归档的会话"
                        } else {
                            "新会话会出现在这里"
                        }),
                )
            })
            .when_some(self.history_status.clone(), |el, status| {
                el.child(
                    div()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(cx.theme().sidebar_border)
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(status),
                )
            })
            .child(
                h_flex()
                    .px_2()
                    .py_2()
                    .gap_1()
                    .border_t_1()
                    .border_color(cx.theme().sidebar_border)
                    .child(
                        Button::new("toggle-archived")
                            .ghost()
                            .small()
                            .flex_1()
                            .selected(self.archived)
                            .accessibility_label(if self.archived {
                                "返回未归档会话".to_owned()
                            } else {
                                format!("查看已归档会话，{archived_count} 个")
                            })
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(
                                        Icon::new(if self.archived {
                                            Lucide::ArrowLeft
                                        } else {
                                            Lucide::Archive
                                        })
                                        .size_4()
                                        .text_color(cx.theme().muted_foreground),
                                    )
                                    .child(div().flex_1().text_left().child(if self.archived {
                                        "返回会话"
                                    } else {
                                        "已归档"
                                    }))
                                    .when(!self.archived && archived_count > 0, |el| {
                                        el.child(nav_hint(archived_count.to_string(), cx))
                                    }),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.archived = !this.archived;
                                cx.notify();
                            })),
                    )
                    .child(self.settings_menu(cx)),
            )
            .into_any_element()
    }

    fn nav_row(
        &self,
        id: &'static str,
        icon: Icon,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .ghost()
            .w_full()
            .accessibility_label(label)
            .child(
                icon.size_4()
                    .flex_shrink_0()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(div().flex_1().min_w_0().text_left().child(label))
    }

    /// 按项目分组、组内按最近活动排序；选中的会话即使排在第五个之后也会露出来
    fn sidebar_rows(&self) -> Vec<SidebarRow> {
        let mut groups: Vec<(PathBuf, Vec<usize>)> = Vec::new();
        for ix in self.ordered_tasks() {
            let task = &self.tasks[ix].task;
            if task.is_archived() != self.archived {
                continue;
            }
            let key = task.repository().map(Path::to_path_buf).unwrap_or_default();
            match groups.iter_mut().find(|(path, _)| *path == key) {
                Some((_, members)) => members.push(ix),
                None => groups.push((key, vec![ix])),
            }
        }
        let mut rows = Vec::new();
        for (path, members) in groups {
            let collapsed = self.collapsed_projects.contains(&path);
            rows.push(SidebarRow::Project {
                path: path.clone(),
                count: members.len(),
                collapsed,
            });
            if collapsed {
                continue;
            }
            let selected = members
                .iter()
                .position(|ix| self.selected.as_deref() == Some(self.tasks[*ix].task.id()));
            let shown = if self.expanded_lists.contains(&path) {
                members.len()
            } else {
                RECENT_PER_PROJECT.max(selected.map_or(0, |at| at + 1))
            };
            rows.extend(
                members
                    .iter()
                    .take(shown)
                    .map(|ix| SidebarRow::Conversation(*ix)),
            );
            if members.len() > shown {
                rows.push(SidebarRow::More {
                    path,
                    hidden: members.len() - shown,
                });
            } else if self.expanded_lists.contains(&path) && members.len() > RECENT_PER_PROJECT {
                rows.push(SidebarRow::More { path, hidden: 0 });
            }
        }
        rows
    }

    fn sidebar_row(&self, row: &SidebarRow, cx: &mut Context<Self>) -> AnyElement {
        let content = match row {
            SidebarRow::Project {
                path,
                count,
                collapsed,
            } => self.project_row(path, *count, *collapsed, cx),
            SidebarRow::Conversation(ix) => self.conversation_row(*ix, cx),
            SidebarRow::More { path, hidden } => {
                let path = path.clone();
                Button::new(SharedString::from(format!(
                    "project-more-{}",
                    path.display()
                )))
                .ghost()
                .w_full()
                .child(div().size_4().flex_shrink_0())
                .child(
                    div()
                        .flex_1()
                        .text_left()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(if *hidden == 0 {
                            "收起".to_owned()
                        } else {
                            format!("显示其余 {hidden} 个")
                        }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded_lists.remove(&path) {
                        this.expanded_lists.insert(path.clone());
                    }
                    cx.notify();
                }))
                .into_any_element()
            }
        };
        div().h_8().px_2().child(content).into_any_element()
    }

    fn project_row(
        &self,
        path: &Path,
        count: usize,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if path.as_os_str().is_empty() {
            "其他".to_owned()
        } else {
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        let toggle = path.to_path_buf();
        let header = Button::new(SharedString::from(format!("project-{}", path.display())))
            .ghost()
            .flex_1()
            .min_w_0()
            .accessibility_label(format!(
                "{}项目 {label}，{count} 个会话",
                if collapsed { "展开" } else { "收起" }
            ))
            .when(!path.as_os_str().is_empty(), |el| {
                el.tooltip(path.display().to_string())
            })
            .child(
                Icon::new(if collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size_3p5()
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_left()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(label.clone()),
            )
            .when(collapsed, |el| el.child(nav_hint(count.to_string(), cx)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed_projects.remove(&toggle) {
                    this.collapsed_projects.insert(toggle.clone());
                }
                cx.notify();
            }));
        if path.as_os_str().is_empty() {
            return header.w_full().into_any_element();
        }
        let directory = path.to_path_buf();
        let new_button = Button::new(SharedString::from(format!(
            "new-in-directory-{}",
            path.display()
        )))
        .ghost()
        .xsmall()
        .icon(IconName::Plus)
        .disabled(self.creating || self.tasks.iter().any(|view| view.archiving))
        .accessibility_label(format!("在项目 {label} 目录新建会话"))
        .tooltip(format!("在 {label} 中直接开始 {} 会话", self.agent.label()))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.new_directory_conversation(directory.clone(), window, cx);
        }));
        h_flex()
            .id(SharedString::from(format!(
                "project-row-{}",
                path.display()
            )))
            .group("project-row")
            .size_full()
            .min_w_0()
            .child(header)
            .child(
                div()
                    .absolute()
                    .right_1()
                    .invisible()
                    .group_hover("project-row", |style| style.visible())
                    .child(new_button),
            )
            .relative()
            .context_menu(self.project_menu(path, cx))
            .into_any_element()
    }

    /// 项目行的右键菜单：悬停才出现的「+」在这里也有，键盘和读屏用户不依赖悬停
    fn project_menu(
        &self,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let path = path.to_path_buf();
        let busy = self.creating || self.tasks.iter().any(|view| view.archiving);
        let agent = self.agent.label();
        let workspace = cx.entity().downgrade();
        move |menu, _, _| {
            let direct = (workspace.clone(), path.clone());
            let form = (workspace.clone(), path.clone());
            let copy = path.to_string_lossy().into_owned();
            let reveal = path.clone();
            menu.item(
                PopupMenuItem::new(format!("在此目录开始 {agent} 会话"))
                    .disabled(busy)
                    .on_click(move |_, window, cx| {
                        let (workspace, path) = direct.clone();
                        let _ = workspace.update(cx, |this, cx| {
                            this.new_directory_conversation(path, window, cx)
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("新会话（独立 worktree）…")
                    .disabled(busy)
                    .on_click(move |_, window, cx| {
                        let (workspace, path) = form.clone();
                        let _ = workspace.update(cx, |this, cx| {
                            this.project_filter = Some(path);
                            this.new_conversation(window, cx)
                        });
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("复制项目路径").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                }),
            )
            .item(
                PopupMenuItem::new("在访达中显示")
                    .disabled(!path.exists())
                    .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
            )
        }
    }

    pub(crate) fn conversation_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        let id = view.task.id().to_owned();
        let status = view.task.status();
        let unread = view.task.is_unread();
        let selected = self.selected.as_deref() == Some(id.as_str()) && !self.covering_page();
        let now = chrono::Utc::now().timestamp_millis();
        Button::new(SharedString::from(format!("task-{id}")))
            .ghost()
            .w_full()
            .selected(selected)
            .accessibility_label(format!(
                "{}，{}，{}{}",
                view.task.title(),
                view.task.agent().label(),
                status.label(),
                if unread { "，未读" } else { "" }
            ))
            .tooltip(format!(
                "{}\n{} · {}\n{}",
                view.task.title(),
                view.task.agent().label(),
                status.label(),
                view.task.branch()
            ))
            .child(div().size_3p5().flex_shrink_0())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_left()
                    .truncate()
                    .when(unread, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .when(!unread && !selected, |el| {
                        el.text_color(cx.theme().sidebar_foreground.opacity(0.88))
                    })
                    .child(view.task.title().to_owned()),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1p5()
                    .children(status::row_indicator(
                        status,
                        unread,
                        view.task.needs_attention(),
                        self.window_active,
                        cx.theme(),
                    ))
                    .child(nav_hint(
                        status::short_ago(view.task.last_activity_ms(), now),
                        cx,
                    )),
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
            }))
            .context_menu(self.conversation_menu(ix, cx))
            .into_any_element()
    }

    fn settings_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = self.appearance;
        let importing = self.history_importing;
        let history = self.history_status.clone();
        let external = if self.external_changing {
            "外部 Claude Code：正在连接…"
        } else if self.external_enabled {
            "外部 Claude Code：已开启…"
        } else {
            "外部 Claude Code：未启用…"
        };
        let external_changing = self.external_changing;
        let workspace = cx.entity().downgrade();
        Button::new("settings")
            .ghost()
            .small()
            .icon(IconName::Settings2)
            .accessibility_label("设置")
            .tooltip("同步、外部 Claude Code 和外观")
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
                if let Some(history) = &history {
                    menu = menu.label(history.clone());
                }
                let import = workspace.clone();
                let external_settings = workspace.clone();
                menu = menu
                    .item(
                        PopupMenuItem::new(if importing {
                            "正在同步本机会话…"
                        } else {
                            "同步本机会话"
                        })
                        .disabled(importing)
                        .on_click(move |_, window, cx| {
                            let _ = import.update(cx, |this, cx| this.import_history(window, cx));
                        }),
                    )
                    .item(
                        PopupMenuItem::new(external)
                            .disabled(external_changing)
                            .on_click(move |_, window, cx| {
                                let _ = external_settings
                                    .update(cx, |this, cx| this.external_settings(window, cx));
                            }),
                    )
                    .separator()
                    .label("外观");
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

    pub(crate) fn conversation_menu(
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

/// 行尾的弱化提示：快捷键、数量或时间
fn nav_hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_shrink_0()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}
