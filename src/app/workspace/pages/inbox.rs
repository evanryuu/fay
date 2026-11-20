use crate::workspace::*;

impl Workspace {
    pub(crate) fn open_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.inbox = true;
        self.todos_open = false;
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
        let muted = cx.theme().muted_foreground;
        v_flex()
            .size_full()
            .min_h_0()
            .child(list_page_heading(
                "待处理",
                format!("{} 个会话等你查看，其中 {unread} 个未读", pending.len()),
                cx,
            ))
            .child(
                v_flex()
                    .id("inbox-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_4()
                    .pb_6()
                    .gap_0p5()
                    .children(pending.iter().map(|view| {
                        let task = &view.task;
                        let id = task.id().to_owned();
                        let handled_id = id.clone();
                        let unread = task.is_unread();
                        let project = task
                            .repository()
                            .and_then(Path::file_name)
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "无项目".into());
                        let reply = if view.inbox_preview.is_empty() {
                            "暂无回复".to_owned()
                        } else {
                            view.inbox_preview.clone()
                        };
                        let waiting = status::waiting_time(task.attention_since_ms(), now_ms);
                        let details = format!(
                            "{}\n会话目录：{}\nWorktree：{}\n最后更新：{}\n{waiting}",
                            task.title(),
                            task.worktree().display(),
                            task.checkout().display(),
                            status::local_time(task.last_activity_ms()),
                        );
                        h_flex()
                            .w_full()
                            .max_w(rems(60.))
                            .gap_2()
                            .child(
                                Button::new(SharedString::from(format!("inbox-task-{id}")))
                                    .ghost()
                                    .flex_1()
                                    .min_w_0()
                                    .h_auto()
                                    .px_3()
                                    .py_2p5()
                                    .accessibility_label(format!(
                                        "打开待处理会话：{}，{}，{}{}",
                                        task.title(),
                                        task.status().label(),
                                        waiting,
                                        if unread { "，未读" } else { "" }
                                    ))
                                    .tooltip(details)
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
                                                        h_flex()
                                                            .w_3()
                                                            .flex_shrink_0()
                                                            .justify_center()
                                                            .children(status::row_indicator(
                                                                task.status(),
                                                                unread,
                                                                false,
                                                                self.window_active,
                                                                cx.theme(),
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .when(unread, |el| {
                                                                el.font_weight(FontWeight::SEMIBOLD)
                                                            })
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
                                                            .child(project),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_xs()
                                                            .text_color(muted)
                                                            .child(format!(
                                                                "{} · {}",
                                                                task.status().label(),
                                                                status::short_ago(
                                                                    task.last_activity_ms(),
                                                                    now_ms
                                                                )
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .pl_5()
                                                    .text_left()
                                                    .text_sm()
                                                    .text_color(muted)
                                                    .whitespace_normal()
                                                    .line_clamp(2)
                                                    .child(reply),
                                            ),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_conversation(id.clone(), window, cx);
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "handle-inbox-{handled_id}"
                                )))
                                .ghost()
                                .small()
                                .icon(gpui_kit::assets::IconName::Check)
                                .label("已处理")
                                .accessibility_label(format!("把「{}」标记为已处理", task.title()))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.set_pending(&handled_id, false, cx),
                                )),
                            )
                    }))
                    .when(pending.is_empty(), |el| {
                        el.child(empty_state(
                            IconName::Inbox,
                            "没有待处理的会话",
                            "Agent 跑完一轮或需要你授权时，会话会出现在这里。",
                            cx,
                        ))
                    }),
            )
            .into_any_element()
    }
}

/// 待处理和待办页共用的页头：标题加一行说明，左边线和列表行对齐
pub(crate) fn list_page_heading(
    title: &'static str,
    description: impl Into<SharedString>,
    cx: &App,
) -> Div {
    v_flex()
        .flex_shrink_0()
        .px_7()
        .pt_8()
        .pb_4()
        .gap_1()
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(description.into()),
        )
}

/// 列表为空时的居中说明：图标、一句状态和一句下一步
pub(crate) fn empty_state(
    icon: IconName,
    title: &'static str,
    description: &'static str,
    cx: &App,
) -> Div {
    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .py_16()
        .child(
            Icon::new(icon)
                .size_8()
                .mb_2()
                .text_color(cx.theme().muted_foreground),
        )
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(description),
        )
}
