use super::*;

impl Workspace {
    /// 按住说话，松开结束；按钮本身不取焦点，文字才能填回原来的输入位置
    fn voice_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let listening = self.voice.is_some();
        div()
            .id("voice-input")
            .flex()
            .size_7()
            .items_center()
            .justify_center()
            .rounded_md()
            .when(listening, |el| el.bg(cx.theme().muted))
            .hover(|el| el.bg(cx.theme().muted))
            .child(
                Icon::new(gpui_kit::assets::IconName::Mic)
                    .size_4()
                    .text_color(if listening {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    }),
            )
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new("按住说话 · ⌘⇧Space").build(window, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.voice_pressed(super::voice::Trigger::Mouse, window, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.voice_released(super::voice::Trigger::Mouse, window, cx)
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.voice_released(super::voice::Trigger::Mouse, window, cx)
                }),
            )
    }

    pub(crate) fn title_bar(&self, window: &Window, cx: &mut Context<Self>) -> TitleBar {
        let visible: Vec<_> = self
            .tabs
            .ids()
            .iter()
            .filter_map(|id| self.tasks.iter().find(|view| view.task.id() == id))
            .collect();
        let selected = visible
            .iter()
            .position(|view| self.selected.as_deref() == Some(view.task.id()));
        let tab_ids: Vec<_> = visible
            .iter()
            .map(|view| view.task.id().to_owned())
            .collect();
        let tabs = tab::TabBar::new("conversation-tabs")
            .segmented()
            .small()
            .flex_1()
            .min_w_0()
            .menu(true)
            .max_width(cx.theme().font_size * 16.)
            .track_scroll(&self.tab_scroll)
            .on_click(cx.listener(move |this, index: &usize, window, cx| {
                if let Some(id) = tab_ids.get(*index) {
                    this.open_conversation(id.clone(), window, cx);
                }
            }))
            .when(!self.covering_page(), |bar| {
                bar.when_some(selected, |bar, index| bar.selected_index(index))
            })
            .children(visible.iter().map(|view| {
                let id = view.task.id().to_owned();
                let close_id = id.clone();
                let name = view.task.title().to_owned();
                tab::Tab::new()
                    .label(name.clone())
                    .aria_label(format!(
                        "会话标签：{name}，{}，{}{}",
                        view.task.checkout().display(),
                        view.task.status().label(),
                        if view.task.is_unread() {
                            "，未读"
                        } else {
                            ""
                        }
                    ))
                    .prefix(h_flex().flex_shrink_0().children(status::row_indicator(
                        view.task.status(),
                        view.task.is_unread(),
                        view.task.needs_attention(),
                        self.window_active,
                        cx.theme(),
                    )))
                    .suffix(
                        Button::new(SharedString::from(format!("close-tab-{id}")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .accessibility_label(format!("关闭会话标签：{name}，后台任务继续运行"))
                            .tooltip("关闭标签 · ⌘W，后台任务继续运行")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(&close_id, window, cx);
                            })),
                    )
            }));
        let sidebar = rems(SIDEBAR_REMS).to_pixels(window.rem_size());
        TitleBar::new()
            .w_full()
            .pl_0()
            .border_b_0()
            .bg(cx.theme().sidebar)
            .child(div().w(sidebar).h_full().flex_shrink_0())
            .child(
                h_flex()
                    // The SDK title bar's inner flex row does not shrink to its viewport.
                    // Bound this row so all opened tabs retain their scroll/menu controls.
                    .w((window.viewport_size().width - sidebar).max(px(0.)))
                    .flex_shrink_0()
                    .min_w_0()
                    .h_full()
                    .pl_1()
                    .pr_2()
                    .gap_2()
                    .child(tabs)
                    .child(self.voice_button(cx)),
            )
    }
}
