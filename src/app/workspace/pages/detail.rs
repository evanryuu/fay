use crate::workspace::*;
use gpui_kit::component::menu::DropdownMenu;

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
                            .flex_1()
                            .min_h_0()
                            .items_center()
                            .justify_center()
                            .gap_4()
                            .p_8()
                            .child(
                                Icon::new(IconName::SquareTerminal)
                                    .size_8()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                div()
                                    .max_w(rems(28.))
                                    .text_center()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(if view.task.imported() {
                                        "这是导入的历史会话。打开后会在原目录恢复 CLI，不会创建新的 worktree。"
                                    } else {
                                        "会话已停止，worktree 和 CLI 历史记录都还在。"
                                    }),
                            )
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
        let show_code = view.show_code;
        let terminal_shown = view.shown_terminal().is_some();
        let status = view.task.status();
        let actions = vec![
            div()
                .flex_shrink_0()
                .when(status.active(), |el| {
                    el.child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .children(status::row_indicator(
                                status,
                                false,
                                false,
                                self.window_active,
                                cx.theme(),
                            ))
                            .child(status.label()),
                    )
                })
                .into_any_element(),
            div()
                .min_w_0()
                .children(self.linked_items_line(view.task.id(), cx))
                .into_any_element(),
            h_flex()
                .flex_shrink_0()
                .gap_0p5()
                .child(
                    Button::new("toggle-code")
                        .ghost()
                        .small()
                        .icon(IconName::PanelRight)
                        .selected(show_code)
                        .toggled(show_code)
                        .accessibility_label(if show_code {
                            "收起文件与编辑器"
                        } else {
                            "打开文件与编辑器"
                        })
                        .tooltip("文件与编辑器")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(ix) = this.index() {
                                this.tasks[ix].show_code = !this.tasks[ix].show_code;
                                if this.tasks[ix].show_code {
                                    let id = this.tasks[ix].task.id().to_owned();
                                    this.refresh_files(id, window, cx);
                                }
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new("toggle-terminal")
                        .ghost()
                        .small()
                        .icon(IconName::SquareTerminal)
                        .selected(terminal_shown)
                        .toggled(terminal_shown)
                        .disabled(!terminal_shown && (view.archiving || view.task.is_archived()))
                        .accessibility_label(if terminal_shown {
                            "收起终端"
                        } else {
                            "打开终端"
                        })
                        .tooltip(if terminal_shown {
                            "收起终端，里面的进程继续运行"
                        } else {
                            "在工作目录打开终端"
                        })
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx)),
                        ),
                )
                .child(self.more_menu(ix, cx))
                .into_any_element(),
        ];
        v_flex()
            .size_full()
            .min_h_0()
            .child(self.page_header(self.conversation_heading(&view.task, None, cx), actions, cx))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// 会话类页面共用的单行头部：左边标题和来源，右边操作；高度固定，切换会话时不跳
    pub(crate) fn page_header(
        &self,
        heading: AnyElement,
        actions: impl IntoIterator<Item = AnyElement>,
        cx: &Context<Self>,
    ) -> Div {
        h_flex()
            .h_12()
            .flex_shrink_0()
            .pl_5()
            .pr_3()
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().flex_1().min_w_0().child(heading))
            .children(actions)
    }

    /// 「⋯」菜单和侧栏右键菜单是同一份，改一处两边都变
    pub(crate) fn more_menu(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        Button::new("conversation-more")
            .ghost()
            .small()
            .icon(IconName::Ellipsis)
            .accessibility_label("会话操作")
            .dropdown_menu_with_anchor(Anchor::TopRight, self.conversation_menu(ix, cx))
    }

    /// 标题后面跟着目录和分支；note 替换分支位置，用在归档、外部这类没有分支可看的页面
    pub(crate) fn conversation_heading(
        &self,
        task: &AgentTask,
        note: Option<&str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        // Use the CLI cwd, not the repository or the containing checkout.
        let path = task.worktree().to_string_lossy().into_owned();
        let directory = task
            .worktree()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        let parent = task.parent().and_then(|id| {
            self.tasks
                .iter()
                .find(|view| view.task.id() == id)
                .map(|view| (id.to_owned(), view.task.title().to_owned()))
        });
        let muted = cx.theme().muted_foreground;
        h_flex()
            .min_w_0()
            .gap_3()
            .child(
                div()
                    .min_w_0()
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
                    .flex_shrink_0()
                    .max_w(rems(14.))
                    .gap_1()
                    .text_xs()
                    .text_color(muted)
                    .child(Icon::new(IconName::FolderClosed).size_3p5().flex_shrink_0())
                    .child(div().min_w_0().truncate().child(directory))
                    .tooltip(move |window, cx| {
                        tooltip::Tooltip::new(format!("终端工作目录：{path}")).build(window, cx)
                    }),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .text_xs()
                    .text_color(muted)
                    .when(note.is_none(), |el| {
                        el.child(
                            Icon::new(gpui_kit::assets::IconName::GitBranch)
                                .size_3p5()
                                .flex_shrink_0(),
                        )
                    })
                    .child(
                        div().min_w_0().truncate().child(
                            note.map(str::to_owned)
                                .unwrap_or_else(|| task.branch().to_owned()),
                        ),
                    ),
            )
            .into_any_element()
    }
}
