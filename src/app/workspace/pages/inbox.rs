use crate::workspace::*;

impl Workspace {
    pub(crate) fn open_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.worktree_filter = None;
        self.inbox = true;
        self.todos_open = false;
        self.archived = false;
        self.project_filter = None;
        self.searching = false;
        self.show_form = false;
        self.focus.focus(window, cx);
        // One timer for the visible inbox, never one timer or CLI per conversation.
        self.inbox_clock = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                smol::Timer::after(std::time::Duration::from_secs(60)).await;
                let visible = this.update_in(cx, |this, window, cx| {
                    if this.inbox && window.is_window_active() {
                        cx.notify();
                    }
                    this.inbox
                });
                if !matches!(visible, Ok(true)) {
                    break;
                }
            }
        }));
        self.refresh_inbox_previews(window, cx);
        cx.notify();
    }

    pub(crate) fn refresh_inbox_previews(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tasks: Vec<_> = self
            .tasks
            .iter_mut()
            .filter(|view| view.task.needs_attention() && !view.archiving)
            .map(|view| {
                view.inbox_preview_revision += 1;
                (view.task.clone(), view.inbox_preview_revision)
            })
            .collect();
        if tasks.is_empty() {
            return;
        }
        let root = self.store.root().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let previews = smol::unblock(move || {
                tasks
                    .into_iter()
                    .filter_map(|(task, revision)| {
                        task.external_preview()
                            .map(str::to_owned)
                            .or_else(|| search::preview_task(&root, &task).ok().flatten())
                            .map(|preview| (task.id().to_owned(), task.run(), revision, preview))
                    })
                    .collect::<Vec<_>>()
            })
            .await;
            let _ = this.update_in(cx, |this, _, cx| {
                for (id, run, revision, preview) in previews {
                    if let Some(view) = this.tasks.iter_mut().find(|view| {
                        view.task.id() == id
                            && view.task.run() == run
                            && view.inbox_preview_revision == revision
                    }) {
                        view.inbox_preview = preview;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn inbox_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let now_ms = chrono::Local::now().timestamp_millis();
        let mut pending: Vec<_> = self
            .tasks
            .iter()
            .filter(|view| view.task.needs_attention())
            .collect();
        pending.sort_by_key(|view| {
            (
                std::cmp::Reverse(view.task.is_unread()),
                std::cmp::Reverse(view.task.last_activity_ms()),
            )
        });
        let unread = pending.iter().filter(|view| view.task.is_unread()).count();
        v_flex()
            .size_full()
            .min_h_0()
            .p_6()
            .gap_4()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_2()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("待处理"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{} 个待处理会话，{} 个未读",
                                        pending.len(),
                                        unread
                                    )),
                            ),
                    )
                    .child(
                        Button::new("leave-inbox")
                            .ghost()
                            .label("所有未归档会话")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.inbox = false;
                                this.focus.focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("inbox-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_3()
                    .children(pending.iter().map(|view| {
                        let task = &view.task;
                        let id = task.id().to_owned();
                        let handled_id = id.clone();
                        let project = task
                            .repository()
                            .and_then(Path::file_name)
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "无项目".into());
                        let reply = if view.inbox_preview.is_empty() {
                            "暂无回复"
                        } else {
                            &view.inbox_preview
                        };
                        let updated = status::local_time(task.last_activity_ms());
                        let waiting = status::waiting_time(task.attention_since_ms(), now_ms);
                        let details = format!(
                            "{}\n最新回复：{reply}\n会话目录：{}\nWorktree：{}\n最后更新：{updated}\n{waiting}",
                            task.title(),
                            task.worktree().display(),
                            task.checkout().display(),
                        );
                        v_flex()
                            .w_full()
                            .border_1()
                            .border_color(cx.theme().border)
                            .rounded_lg()
                            .child(Button::new(SharedString::from(format!("inbox-task-{id}")))
                            .ghost()
                            .w_full()
                            .h_auto()
                            .p_4()
                            .accessibility_label(format!("打开待处理会话：{details}"))
                            .tooltip(details)
                            .child(
                                v_flex()
                                    .w_full()
                                    .min_w_0()
                                    .gap_3()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .min_w_0()
                                            .gap_3()
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .text_left()
                                                            .line_clamp(2)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .child(task.title().to_owned()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_left()
                                                            .text_xs()
                                                            .text_color(cx.theme().muted_foreground)
                                                            .child(format!("{} · {project}", task.agent().label())),
                                                    ),
                                            )
                                            .when(task.is_unread(), |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_xs()
                                                        .text_color(cx.theme().danger)
                                                        .child("未读"),
                                                )
                                            })
                                            .when(!task.is_unread(), |el| {
                                                el.child(div().text_xs().text_color(cx.theme().muted_foreground).child("已查看 · 待处理"))
                                            })
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_md()
                                                    .bg(cx.theme().muted)
                                                    .child(status::status(task.status(), self.window_active, cx.theme())),
                                            )
                                            .child(
                                                Icon::new(IconName::ChevronRight)
                                                    .size_4()
                                                    .text_color(cx.theme().muted_foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .text_left()
                                            .text_sm()
                                            .line_clamp(3)
                                            .child(format!("最新回复：{reply}")),
                                    )
                                    .child(
                                        v_flex()
                                            .w_full()
                                            .min_w_0()
                                            .gap_1()
                                            .text_left()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(
                                                div()
                                                    .w_full()
                                                    .truncate()
                                                    .child(format!("会话目录：{}", task.worktree().display())),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .truncate()
                                                    .child(format!("Worktree：{}", task.checkout().display())),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_wrap()
                                                    .gap_x_4()
                                                    .gap_y_1()
                                                    .child(format!("最后更新：{updated}"))
                                                    .child(
                                                        div()
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(cx.theme().foreground)
                                                            .child(waiting),
                                                    ),
                                            ),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_conversation(id.clone(), window, cx);
                            })))
                            .child(h_flex().px_4().pb_3().justify_end().child(
                                Button::new(SharedString::from(format!("handle-inbox-{handled_id}")))
                                    .ghost().small().label("标记已处理")
                                    .on_click(cx.listener(move |this, _, _, cx| this.set_pending(&handled_id, false, cx)))
                            ))
                    }))
                    .when(pending.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .gap_3()
                                .py_12()
                                .child(
                                    Icon::new(IconName::Inbox)
                                        .size_8()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("暂无待处理会话"),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("需要关注的会话会显示在这里。"),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }
}
