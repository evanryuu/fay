use crate::workspace::*;

impl Workspace {
    pub(crate) fn task_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        if self.tasks[ix].task.is_archived() {
            return self.archived_content(ix, cx);
        }
        if self.tasks[ix].task.is_external() {
            return self.external_content(ix, cx);
        }
        if self.tasks[ix].archiving {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child("正在保存会话并停止终端…")
                .into_any_element();
        }
        let view = &self.tasks[ix];
        let conversation = v_flex()
            .size_full()
            .min_h_0()
            .when_some(view.agent_terminal.clone(), |el, terminal| {
                el.child(div().flex_1().min_h_0().child(terminal))
            })
            .when(view.agent_terminal.is_none(), |el| {
                el.when_some(view.archive_preview.clone(), |el, editor| {
                    el.child(Editor::new(&editor).readonly(true).bordered(false).aria_label("历史会话缓存正文"))
                })
            })
            .when(
                view.agent_terminal.is_none()
                    || view
                        .agent_terminal
                        .as_ref()
                        .is_some_and(|v| v.read(cx).terminal().closed()),
                |el| {
                    el.child(
                        v_flex()
                            .p_4()
                            .gap_3()
                            .items_start()
                            .child(if view.task.imported() { "这是导入的历史会话。打开后会在原目录恢复 CLI，不会创建新的 worktree。" } else { "会话已停止，worktree 和 CLI 历史记录已保留。" })
                            .child(
                                Button::new("resume-agent")
                                    .primary()
                                    .label("打开 CLI 会话")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(ix) = this.index() {
                                            this.run(ix, window, cx);
                                        }
                                    })),
                            ),
                    )
                },
            );
        let files = self.files_panel(ix, cx);
        let file_name = view
            .document
            .as_ref()
            .and_then(|doc| doc.path().file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "编辑器".into());
        let editor = v_flex()
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .px_3()
                    .h_10()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().text_sm().child(format!(
                        "{file_name}{}",
                        if view.dirty { " · 未保存" } else { "" }
                    )))
                    .child(
                        Button::new("discard-file")
                            .ghost()
                            .xsmall()
                            .label("放弃编辑")
                            .disabled(!view.dirty || view.saving)
                            .on_click(cx.listener(|this, _, window, cx| this.discard(window, cx))),
                    )
                    .child(
                        Button::new("save-file")
                            .outline()
                            .xsmall()
                            .label(if view.saving {
                                "保存中…"
                            } else {
                                "保存 ⌘S"
                            })
                            .disabled(!view.dirty || view.saving)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_file(&SaveFile, window, cx)
                            })),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    Editor::new(&view.editor)
                        .bordered(false)
                        .readonly(view.document.is_none())
                        .h(relative(1.))
                        .aria_label("文件编辑器"),
                ),
            );
        let code = h_resizable("code-panes")
            .child(
                resizable_panel()
                    .size(cx.theme().font_size * 11.)
                    .child(files),
            )
            .child(resizable_panel().child(editor));
        let main = if view.show_code {
            h_resizable("conversation-code")
                .child(resizable_panel().child(conversation))
                .child(
                    resizable_panel()
                        .size(cx.theme().font_size * 35.)
                        .child(code),
                )
                .into_any_element()
        } else {
            conversation.into_any_element()
        };
        let body = if let Some(terminal) = view.shown_terminal() {
            v_resizable("workspace-terminal")
                .child(resizable_panel().child(main))
                .child(
                    resizable_panel()
                        .size(cx.theme().font_size * 17.)
                        .child(terminal.clone()),
                )
                .into_any_element()
        } else {
            main
        };
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .px_4()
                    .h(rems(3.5))
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(self.conversation_heading(&view.task, cx))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{}  ·  {}  ·  {}",
                                        view.task.agent().label(),
                                        view.task.branch(),
                                        view.task.status().label()
                                    )),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_shrink_0()
                            .items_end()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_3()
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .child(
                                                Button::new("toggle-code")
                                                    .ghost()
                                                    .small()
                                                    .icon(IconName::PanelRight)
                                                    .selected(view.show_code)
                                                    .toggled(view.show_code)
                                                    .accessibility_label(if view.show_code {
                                                        "收起文件与编辑器"
                                                    } else {
                                                        "打开文件与编辑器"
                                                    })
                                                    .tooltip(if view.show_code {
                                                        "收起文件与编辑器"
                                                    } else {
                                                        "文件与编辑器"
                                                    })
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            if let Some(ix) = this.index() {
                                                                this.tasks[ix].show_code =
                                                                    !this.tasks[ix].show_code;
                                                                if this.tasks[ix].show_code {
                                                                    let id = this.tasks[ix]
                                                                        .task
                                                                        .id()
                                                                        .to_owned();
                                                                    this.refresh_files(
                                                                        id, window, cx,
                                                                    );
                                                                }
                                                                cx.notify();
                                                            }
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("toggle-terminal")
                                                    .ghost()
                                                    .small()
                                                    .icon(IconName::SquareTerminal)
                                                    .selected(view.shown_terminal().is_some())
                                                    .toggled(view.shown_terminal().is_some())
                                                    .disabled(
                                                        !view.shown_terminal().is_some()
                                                            && (view.archiving
                                                                || view.task.is_archived()),
                                                    )
                                                    .accessibility_label(
                                                        if view.shown_terminal().is_some() {
                                                            "收起终端"
                                                        } else {
                                                            "打开终端"
                                                        },
                                                    )
                                                    .tooltip(if view.shown_terminal().is_some() {
                                                        "收起终端，里面的进程继续运行"
                                                    } else {
                                                        "在工作目录打开终端"
                                                    })
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.toggle_terminal(window, cx)
                                                        },
                                                    )),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .child(self.rename_action(ix, cx))
                                            .child(self.pending_action(ix, cx))
                                            .child(
                                                Button::new("copy-worktree")
                                                    .ghost()
                                                    .small()
                                                    .icon(IconName::Copy)
                                                    .accessibility_label("复制工作目录路径")
                                                    .tooltip("复制工作目录路径")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        if let Some(ix) = this.index() {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    this.tasks[ix]
                                                                        .task
                                                                        .worktree()
                                                                        .to_string_lossy()
                                                                        .into_owned(),
                                                                ),
                                                            );
                                                        }
                                                    })),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .child(
                                                Button::new("finish-conversation")
                                                    .ghost()
                                                    .small()
                                                    .icon(IconName::CircleCheck)
                                                    .accessibility_label("完成并归档…")
                                                    .tooltip("完成并归档…")
                                                    .disabled(view.archiving)
                                                    .on_click(cx.listener({
                                                        let id = view.task.id().to_owned();
                                                        move |this, _, window, cx| {
                                                            this.request_archive(
                                                                &id,
                                                                Closure::Completed,
                                                                window,
                                                                cx,
                                                            )
                                                        }
                                                    })),
                                            )
                                            .child(
                                                Button::new("archive-conversation")
                                                    .ghost()
                                                    .small()
                                                    .icon(gpui_kit::assets::IconName::Archive)
                                                    .accessibility_label("归档…")
                                                    .tooltip("归档…")
                                                    .disabled(view.archiving)
                                                    .on_click(cx.listener({
                                                        let id = view.task.id().to_owned();
                                                        move |this, _, window, cx| {
                                                            this.request_archive(
                                                                &id,
                                                                Closure::Archived,
                                                                window,
                                                                cx,
                                                            )
                                                        }
                                                    })),
                                            ),
                                    ),
                            )
                            .children(self.linked_items_line(view.task.id(), cx)),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    pub(crate) fn conversation_heading(&self, task: &AgentTask, cx: &Context<Self>) -> AnyElement {
        // Use the CLI cwd, not the repository or the containing checkout.
        let path = task.worktree().to_string_lossy().into_owned();
        let label = if path.chars().count() > 48 {
            let tail = task
                .worktree()
                .components()
                .rev()
                .take(2)
                .collect::<Vec<_>>();
            format!(
                "…/{}",
                tail.into_iter()
                    .rev()
                    .map(|part| part.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/")
            )
        } else {
            path.clone()
        };
        let parent = task.parent().and_then(|id| {
            self.tasks
                .iter()
                .find(|view| view.task.id() == id)
                .map(|view| (id.to_owned(), view.task.title().to_owned()))
        });
        h_flex()
            .min_w_0()
            .gap_3()
            .child(
                div()
                    .max_w(relative(0.5))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(task.title().to_owned()),
            )
            .when_some(parent, |el, (id, title)| {
                el.child(
                    Button::new("conversation-parent")
                        .ghost()
                        .xsmall()
                        .label(format!("派发自 {title}"))
                        .tooltip("打开派发这个会话的父会话")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_conversation(id.clone(), window, cx)
                        })),
                )
            })
            .child(
                h_flex()
                    .id("conversation-working-directory")
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(Icon::new(IconName::FolderClosed).size_3p5().flex_shrink_0())
                    .child(div().min_w_0().truncate().child(label))
                    .tooltip(move |window, cx| {
                        tooltip::Tooltip::new(format!("终端工作目录：{path}")).build(window, cx)
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn rename_action(&self, ix: usize, cx: &mut Context<Self>) -> Button {
        let id = self.tasks[ix].task.id().to_owned();
        Button::new("rename-conversation")
            .ghost()
            .small()
            .icon(gpui_kit::assets::IconName::Pencil)
            .accessibility_label("重命名会话…")
            .tooltip("重命名会话…")
            .on_click(cx.listener(move |this, _, window, cx| this.request_rename(&id, window, cx)))
    }

    pub(crate) fn pending_action(&self, ix: usize, cx: &mut Context<Self>) -> Button {
        let task = &self.tasks[ix].task;
        let id = task.id().to_owned();
        let pending = task.needs_attention();
        let label = if pending {
            "标记已处理"
        } else {
            "加入待处理"
        };
        Button::new(SharedString::from(format!("pending-action-{id}")))
            .ghost()
            .small()
            .icon(IconName::Inbox)
            .selected(pending)
            .toggled(pending)
            .accessibility_label(label)
            .tooltip(label)
            .disabled(self.tasks[ix].archiving || task.is_archived())
            .on_click(cx.listener(move |this, _, _, cx| this.set_pending(&id, !pending, cx)))
    }
}
