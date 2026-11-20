use crate::workspace::*;

impl Workspace {
    pub(crate) fn archived_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.tasks[ix];
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                self.page_header(
                    self.conversation_heading(
                        &view.task,
                        Some(if view.task.is_finished() {
                            "已完成并归档 · 只读"
                        } else {
                            "已归档 · 只读"
                        }),
                        cx,
                    ),
                    [
                        self.more_menu(ix, cx).into_any_element(),
                        Button::new("unarchive-conversation")
                            .outline()
                            .small()
                            .label("取消归档")
                            .on_click(cx.listener({
                                let id = view.task.id().to_owned();
                                move |this, _, window, cx| {
                                    this.unarchive_conversation(&id, window, cx)
                                }
                            }))
                            .into_any_element(),
                    ],
                    cx,
                ),
            )
            .child(div().flex_1().min_h_0().px_5().py_4().when_some(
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
