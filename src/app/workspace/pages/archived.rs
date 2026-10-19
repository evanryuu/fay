use crate::workspace::*;

impl Workspace {
    pub(crate) fn archived_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .px_4()
                    .py_3()
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(view.task.title().to_owned()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(if view.task.is_finished() {
                                        "已完成并归档 · 对话记录只读"
                                    } else {
                                        "已归档 · 对话记录只读"
                                    }),
                            ),
                    )
                    .child(self.rename_action(ix, cx))
                    .child(
                        Button::new("unarchive-conversation")
                            .outline()
                            .small()
                            .label("取消归档")
                            .on_click(cx.listener({
                                let id = view.task.id().to_owned();
                                move |this, _, window, cx| {
                                    this.unarchive_conversation(&id, window, cx)
                                }
                            })),
                    ),
            )
            .child(div().flex_1().min_h_0().p_4().when_some(
                view.archive_preview.clone(),
                |el, editor| {
                    el.child(
                        Editor::new(&editor)
                            .readonly(true)
                            .bordered(false)
                            .h(relative(1.))
                            .aria_label("已归档对话正文"),
                    )
                },
            ))
            .into_any_element()
    }
}
