use crate::workspace::*;

impl Workspace {
    pub(crate) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.searching = true;
        self.show_form = false;
        self.todos_open = false;
        self.search_query
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.search_query
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        self.query_search(window, cx);
        self.refresh_search_index(window, cx);
    }

    pub(crate) fn refresh_search_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_indexing {
            return;
        }
        self.search_indexing = true;
        self.search_error = None;
        let tasks: Vec<_> = self.tasks.iter().map(|view| view.task.clone()).collect();
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let failures = smol::unblock(move || {
                tasks
                    .iter()
                    .filter(|task| search::index_task(&store, task).is_err())
                    .count()
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.search_indexing = false;
                if failures > 0 {
                    this.search_error = Some(format!(
                        "{failures} 个会话的正文暂时无法更新，仍可搜索已保存的内容。"
                    ));
                }
                if this.searching {
                    this.query_search(window, cx);
                }
                if this.inbox {
                    this.refresh_inbox_previews(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn query_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_revision += 1;
        let revision = self.search_revision;
        let query = self.search_query.read(cx).value().to_string();
        self.search_loading = true;
        self.search_results.clear();
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            if !query.trim().is_empty() {
                smol::Timer::after(std::time::Duration::from_millis(150)).await;
            }
            let current = this
                .read_with(cx, |this, _| {
                    this.search_revision == revision && this.searching
                })
                .unwrap_or(false);
            if !current {
                return;
            }
            let result = smol::unblock(move || store.search(&query)).await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.search_revision != revision {
                    return;
                }
                this.search_loading = false;
                match result {
                    Ok(results) => this.search_results = results,
                    Err(error) => this.search_error = Some(format!("搜索失败：{error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.searching = false;
        if self.inbox {
            self.focus.focus(window, cx);
        } else if let Some(id) = self.selected.clone() {
            self.select(id, window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn search_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let empty = self.search_query.read(cx).value().trim().is_empty();
        let muted = cx.theme().muted_foreground;
        let now = chrono::Utc::now().timestamp_millis();
        let summary = if self.search_loading {
            if empty {
                "正在加载最近会话…"
            } else {
                "正在搜索…"
            }
            .to_owned()
        } else if empty {
            format!("最近 {} 个会话", self.search_results.len())
        } else if self.search_indexing {
            "正在更新本机会话正文…".to_owned()
        } else {
            format!(
                "找到 {} 个会话{}",
                self.search_results.len(),
                if self.search_results.len() == 100 {
                    "，最多显示 100 条，请缩小搜索范围"
                } else {
                    ""
                }
            )
        };
        v_flex()
            .key_context("ConversationSearch")
            .size_full()
            .items_center()
            .px_6()
            .pt_12()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(46.))
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .child(
                        Input::new(&self.search_query)
                            .large()
                            .aria_label("搜索所有会话")
                            .prefix(Icon::new(IconName::Search).text_color(muted)),
                    )
                    .child(
                        h_flex()
                            .px_1()
                            .gap_2()
                            .text_xs()
                            .text_color(muted)
                            .child(div().flex_1().child(summary))
                            .child("Esc 关闭")
                            .child(
                                Button::new("refresh-search")
                                    .ghost()
                                    .xsmall()
                                    .label("更新正文")
                                    .tooltip("重新读取本机 Claude Code 和 Codex 的对话正文")
                                    .disabled(self.search_indexing)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.refresh_search_index(window, cx)
                                    })),
                            ),
                    )
                    .when_some(self.search_error.clone(), |el, error| {
                        el.child(
                            div()
                                .px_1()
                                .text_sm()
                                .text_color(cx.theme().warning)
                                .child(error),
                        )
                    })
                    .child(
                        v_flex()
                            .id("search-results")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .pb_6()
                            .gap_0p5()
                            .children(self.search_results.iter().map(|(task, excerpt)| {
                                let id = task.id().to_owned();
                                let project = task
                                    .repository()
                                    .and_then(Path::file_name)
                                    .map(|name| name.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| "无项目".into());
                                let state = if task.is_finished() {
                                    " · 已完成并归档"
                                } else if task.is_archived() {
                                    " · 已归档"
                                } else {
                                    ""
                                };
                                Button::new(SharedString::from(format!("search-{id}")))
                                    .ghost()
                                    .w_full()
                                    .h_auto()
                                    .px_3()
                                    .py_2p5()
                                    .accessibility_label(format!("打开会话：{}", task.title()))
                                    .child(
                                        v_flex()
                                            .w_full()
                                            .min_w_0()
                                            .gap_1()
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .min_w_0()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .child(task.title().to_owned()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_left()
                                                            .text_xs()
                                                            .text_color(muted)
                                                            .child(format!(
                                                                "{project} · {}{state}",
                                                                task.agent().label()
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_xs()
                                                            .text_color(muted)
                                                            .child(status::short_ago(
                                                                task.last_activity_ms(),
                                                                now,
                                                            )),
                                                    ),
                                            )
                                            .when(!excerpt.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .w_full()
                                                        .text_left()
                                                        .text_sm()
                                                        .text_color(muted)
                                                        .whitespace_normal()
                                                        .line_clamp(2)
                                                        .child(excerpt.clone()),
                                                )
                                            }),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_conversation(id.clone(), window, cx)
                                    }))
                            }))
                            .when(
                                !self.search_loading
                                    && !self.search_indexing
                                    && self.search_results.is_empty(),
                                |el| {
                                    el.child(super::inbox::empty_state(
                                        IconName::Search,
                                        if empty {
                                            "还没有历史会话"
                                        } else {
                                            "没有找到匹配的会话"
                                        },
                                        if empty {
                                            "新建的和导入的会话都会出现在这里。"
                                        } else {
                                            "换个关键词试试，标题、任务描述和对话正文都会被搜索。"
                                        },
                                        cx,
                                    ))
                                },
                            ),
                    ),
            )
            .into_any_element()
    }
}
