use crate::workspace::*;
use fay::tracker::TrackerKind;
use gpui_kit::component::checkbox::Checkbox;

impl Workspace {
    pub(crate) fn form(&self, cx: &mut Context<Self>) -> AnyElement {
        let repository = self.repository.read(cx).value().trim().to_owned();
        let project = Path::new(&repository)
            .file_name()
            .unwrap_or(Path::new(&repository).as_os_str())
            .to_string_lossy()
            .into_owned();
        v_flex()
            .id("new-conversation-form")
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .items_center()
            .p_8()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(42.))
                    .flex_shrink_0()
                    .my_auto()
                    .gap_6()
                    .child(v_flex().gap_2()
                        .child(div().text_2xl().font_weight(FontWeight::SEMIBOLD).child("新会话"))
                        .child(div().text_sm().text_color(cx.theme().muted_foreground)
                            .child("写下任务，Agent 会在独立 worktree 中开始工作。")))
                    .children(self.pending_todo_notice(cx))
                    .child(h_flex().gap_3()
                        .child(Icon::new(IconName::FolderClosed).size_4().text_color(cx.theme().muted_foreground))
                        .child(div().flex_1().min_w_0().truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(if repository.is_empty() { "从左侧选择项目".to_owned() } else { project }))
                        .child(Button::new("choose-repo").ghost().small()
                            .tooltip(if repository.is_empty() { "选择本地 Git 仓库".to_owned() } else { repository.clone() })
                            .label(if repository.is_empty() { "添加项目…" } else { "更换…" })
                            .disabled(self.creating)
                            .on_click(cx.listener(|this, _, window, cx| this.pick_repository(window, cx)))))
                    .child(v_flex().gap_2()
                        .child("任务")
                        .child(Textarea::new(&self.prompt).h(rems(8.)).disabled(self.creating).aria_label("任务")))
                    .child(v_flex().gap_2()
                        .child(div().text_sm().text_color(cx.theme().muted_foreground).child("Agent"))
                        .child(h_flex().gap_2().flex_wrap().children(AgentKind::ALL.map(|agent| {
                            Button::new(agent.executable()).outline().selected(self.agent == agent)
                                .label(agent.label()).disabled(self.creating)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.agent = agent;
                                    let path = agent::discover(agent)
                                        .map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                                    if path.is_empty() { this.new_options_open = true; }
                                    this.executable.update(cx, |state, cx| state.set_value(path, window, cx));
                                    this.error = None;
                                    cx.notify();
                                }))
                        }))))
                    .when(self.trackers.get(TrackerKind::Meegle).is_some() && self.todo.pending.is_none(), |el| el.child(v_flex().gap_1()
                        .child(Checkbox::new("create-requirement")
                            .label("同时在 Meegle 建需求单")
                            .checked(self.todo.create_requirement)
                            .disabled(self.creating)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.todo.create_requirement = *checked;
                                cx.notify();
                            })))
                        .child(div().pl_6().text_xs().text_color(cx.theme().muted_foreground)
                            .child("会话建好后，用任务第一行做标题、任务内容做描述，照需求模板建单并关联到这个会话。团队成员都能看到。还没有设置模板时，会先弹窗请你填写。"))))
                    .child(v_flex().gap_4().items_start()
                        .child(Button::new("new-options").ghost().small()
                            .icon(if self.new_options_open { IconName::ChevronDown } else { IconName::ChevronRight })
                            .label("高级设置").accessibility_label(if self.new_options_open { "收起高级设置" } else { "展开高级设置" })
                            .disabled(self.creating)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.new_options_open = !this.new_options_open;
                                cx.notify();
                            })))
                        .when(self.new_options_open, |el| el.child(v_flex().w_full().gap_4()
                            .child(v_flex().gap_2().child("自定义名称（可选）")
                                .child(Input::new(&self.title).disabled(self.creating).aria_label("自定义名称")))
                            .child(v_flex().gap_2().child("起始分支")
                                .child(Input::new(&self.base).disabled(self.creating).aria_label("起始分支")))
                            .child(v_flex().gap_2().child("本机 CLI 路径")
                                .child(Input::new(&self.executable).disabled(self.creating).aria_label("CLI 路径")))
                            .child(div().text_xs().text_color(cx.theme().muted_foreground)
                                .child("名称默认取任务第一行。worktree 不包含原目录未提交的修改。")))))
                    .child(h_flex().justify_end().gap_2()
                        .child(Button::new("cancel-new").ghost().label("取消").disabled(self.creating)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_form = false;
                                if let Some(id) = this.selected.clone() { this.select(id, window, cx); }
                                cx.notify();
                            })))
                        .child(Button::new("create-task").primary()
                            .label(if self.creating { "正在创建 worktree…" } else { "开始任务" })
                            .disabled(self.creating)
                            .on_click(cx.listener(|this, _, window, cx| this.create_task(window, cx)))))
            )
            .into_any_element()
    }
}
