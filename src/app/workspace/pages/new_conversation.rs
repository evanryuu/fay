use crate::workspace::*;
use fay::tracker::TrackerKind;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};

impl Workspace {
    pub(crate) fn form(&self, cx: &mut Context<Self>) -> AnyElement {
        let repository = self.repository.read(cx).value().trim().to_owned();
        let project = Path::new(&repository)
            .file_name()
            .unwrap_or(Path::new(&repository).as_os_str())
            .to_string_lossy()
            .into_owned();
        let heading = if repository.is_empty() {
            "要让 Agent 做什么？".to_owned()
        } else {
            format!("在 {project} 里做什么？")
        };
        let muted = cx.theme().muted_foreground;
        let current_agent = self.agent;
        let workspace = cx.entity().downgrade();
        let composer = v_flex()
            .w_full()
            .rounded(cx.theme().radius_lg * 1.5)
            .border_1()
            .border_color(cx.theme().input)
            .bg(cx.theme().background)
            .shadow_sm()
            .child(
                div().px_4().pt_3().child(
                    Textarea::new(&self.prompt)
                        .appearance(false)
                        .h(rems(8.))
                        .disabled(self.creating)
                        .aria_label("任务"),
                ),
            )
            .child(
                h_flex()
                    .px_2()
                    .py_2()
                    .gap_1()
                    .child(
                        Button::new("choose-repo")
                            .ghost()
                            .small()
                            .icon(IconName::FolderClosed)
                            .label(if repository.is_empty() {
                                "选择项目…".to_owned()
                            } else {
                                project
                            })
                            .tooltip(if repository.is_empty() {
                                "选择本地 Git 仓库".to_owned()
                            } else {
                                format!("{repository}\n点击更换项目")
                            })
                            .disabled(self.creating)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_repository(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("choose-agent")
                            .ghost()
                            .small()
                            .icon(IconName::Bot)
                            .label(current_agent.label())
                            .dropdown_caret(true)
                            .accessibility_label(format!("Agent：{}", current_agent.label()))
                            .disabled(self.creating)
                            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                                for agent in AgentKind::ALL {
                                    let workspace = workspace.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(agent.label())
                                            .checked(agent == current_agent)
                                            .on_click(move |_, window, cx| {
                                                let _ = workspace.update(cx, |this, cx| {
                                                    this.choose_agent(agent, window, cx)
                                                });
                                            }),
                                    );
                                }
                                menu
                            }),
                    )
                    .child(
                        Button::new("new-options")
                            .ghost()
                            .small()
                            .icon(IconName::Settings2)
                            .selected(self.new_options_open)
                            .toggled(self.new_options_open)
                            .accessibility_label(if self.new_options_open {
                                "收起高级设置"
                            } else {
                                "展开高级设置"
                            })
                            .tooltip("名称、起始分支和 CLI 路径")
                            .disabled(self.creating)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.new_options_open = !this.new_options_open;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .when(self.selected.is_some(), |el| {
                        el.child(
                            Button::new("cancel-new")
                                .ghost()
                                .small()
                                .label("取消")
                                .tooltip("回到刚才的会话 · Esc")
                                .disabled(self.creating)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.cancel_form(window, cx)),
                                ),
                        )
                    })
                    .child(
                        Button::new("create-task")
                            .primary()
                            .small()
                            .label(if self.creating {
                                "正在创建 worktree…"
                            } else {
                                "开始任务"
                            })
                            .loading(self.creating)
                            .disabled(self.creating)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.create_task(window, cx)),
                            ),
                    ),
            );
        v_flex()
            .id("new-conversation-form")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.selected.is_some() && !this.creating {
                    cx.stop_propagation();
                    this.cancel_form(window, cx);
                }
            }))
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .items_center()
            .px_8()
            .py_12()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(44.))
                    .flex_shrink_0()
                    .my_auto()
                    .gap_4()
                    .child(
                        div()
                            .pb_2()
                            .text_center()
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(heading),
                    )
                    .children(self.pending_todo_notice(cx))
                    .child(composer)
                    .when(self.new_options_open, |el| {
                        el.child(
                            v_flex()
                                .w_full()
                                .gap_3()
                                .p_4()
                                .rounded(cx.theme().radius_lg)
                                .bg(cx.theme().muted)
                                .child(h_flex().gap_3()
                                    .child(div().w(rems(7.)).flex_shrink_0().text_sm().child("自定义名称"))
                                    .child(div().flex_1().child(Input::new(&self.title).small().disabled(self.creating).aria_label("自定义名称"))))
                                .child(h_flex().gap_3()
                                    .child(div().w(rems(7.)).flex_shrink_0().text_sm().child("起始分支"))
                                    .child(div().flex_1().child(Input::new(&self.base).small().disabled(self.creating).aria_label("起始分支"))))
                                .child(h_flex().gap_3()
                                    .child(div().w(rems(7.)).flex_shrink_0().text_sm().child("CLI 路径"))
                                    .child(div().flex_1().child(Input::new(&self.executable).small().disabled(self.creating).aria_label("CLI 路径"))))
                                .child(div().text_xs().text_color(muted)
                                    .child("名称默认取任务第一行。新 worktree 不包含原目录未提交的修改。")),
                        )
                    })
                    .when(self.trackers.get(TrackerKind::Meegle).is_some() && self.todo.pending.is_none(), |el| {
                        el.child(
                            v_flex()
                                .px_1()
                                .gap_1()
                                .child(Checkbox::new("create-requirement")
                                    .label("同时在 Meegle 建需求单")
                                    .checked(self.todo.create_requirement)
                                    .disabled(self.creating)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.todo.create_requirement = *checked;
                                        cx.notify();
                                    })))
                                .child(div().pl_6().text_xs().text_color(muted)
                                    .child("用任务第一行做标题、任务内容做描述，照需求模板建单并关联到这个会话，团队成员都能看到。")),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Workspace {
    fn cancel_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_form = false;
        if let Some(id) = self.selected.clone() {
            self.select(id, window, cx);
        }
        cx.notify();
    }

    fn choose_agent(&mut self, agent: AgentKind, window: &mut Window, cx: &mut Context<Self>) {
        self.agent = agent;
        let path = agent::discover(agent)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if path.is_empty() {
            self.new_options_open = true;
        }
        self.executable
            .update(cx, |state, cx| state.set_value(path, window, cx));
        self.error = None;
        cx.notify();
    }
}
