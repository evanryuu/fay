use crate::workspace::*;

impl Workspace {
    pub(crate) fn external_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                self.page_header(
                    self.conversation_heading(&view.task, Some("外部 Claude Code"), cx),
                    [
                        self.more_menu(ix, cx).into_any_element(),
                        Button::new("resume-external")
                            .outline()
                            .small()
                            .label("在 Fay 中继续…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.resume_external(window, cx)),
                            )
                            .into_any_element(),
                    ],
                    cx,
                ),
            )
            .child(
                div()
                    .px_5()
                    .py_3()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(if view.task.status() == Status::Waiting {
                        "请回到原应用处理授权。Fay 会自动同步后续状态。"
                    } else {
                        "此会话来自其他应用。查看记录不会启动新的 Agent。"
                    }),
            )
            .child(div().flex_1().min_h_0().px_5().pb_4().when_some(
                view.archive_preview.clone(),
                |el, editor| {
                    el.child(
                        Editor::new(&editor)
                            .readonly(true)
                            .bordered(false)
                            .h(relative(1.))
                            .aria_label("外部会话正文"),
                    )
                },
            ))
            .into_any_element()
    }
}
