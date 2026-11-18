use super::*;
use crate::voice::{self, Heard};
use std::time::{Duration, Instant};

/// 按住超过这么久才算「按住说话」，松开就结束；更短的一按算切换，再按一次才结束
const HOLD: Duration = Duration::from_millis(300);
/// 松开后最多等这么久的最终结果，等不到就用已经识别出的文字
const FINAL_WAIT: Duration = Duration::from_millis(1500);

/// 从哪里开始说话；只有同一个来源的松开才算结束，键盘按住时在别处点鼠标不会打断录音
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    Key,
    Mouse,
    Menu,
}

pub(crate) struct Listening {
    /// 每次开始说话都换一个编号，上一次留下的计时器和识别结果认不出这一次
    id: u64,
    session: Option<voice::Session>,
    /// 开始说话时有焦点的输入位置，文字最后填回这里
    target: Option<FocusHandle>,
    text: String,
    started: Instant,
    trigger: Trigger,
    held: bool,
    finishing: bool,
}

impl Workspace {
    /// 没在听就开始；正在听（切换模式）就结束
    pub(crate) fn voice_pressed(
        &mut self,
        trigger: Trigger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.voice.is_some() {
            self.finish_voice(window, cx);
            return;
        }
        self.voice_sessions += 1;
        let id = self.voice_sessions;
        self.voice = Some(Listening {
            id,
            session: None,
            target: window.focused(cx),
            text: String::new(),
            started: Instant::now(),
            trigger,
            held: trigger != Trigger::Menu,
            finishing: false,
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let authorized = voice::authorize().await;
            let _ = this.update_in(cx, |this, window, cx| {
                // 授权弹窗期间已经松手、取消或者换成了新的一次，就不再开始录音
                let Some(listening) = this.voice.as_ref().filter(|voice| voice.id == id) else {
                    return;
                };
                if listening.finishing {
                    this.voice = None;
                    cx.notify();
                    return;
                }
                if let Err(error) = authorized {
                    this.voice = None;
                    this.error = Some(error.to_string());
                    cx.notify();
                    return;
                }
                let (heard, received) = async_channel::unbounded();
                match voice::Session::start(heard) {
                    Ok(session) => {
                        if let Some(voice) = &mut this.voice {
                            voice.session = Some(session);
                        }
                        cx.spawn_in(window, async move |this, cx| {
                            while let Ok(heard) = received.recv().await {
                                if this
                                    .update_in(cx, |this, window, cx| {
                                        this.voice_heard(id, heard, window, cx)
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        })
                        .detach();
                    }
                    Err(error) => {
                        this.voice = None;
                        this.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 松开：按住够久就结束，否则转成切换模式继续听
    pub(crate) fn voice_released(
        &mut self,
        trigger: Trigger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(voice) = &mut self.voice else {
            return;
        };
        if voice.trigger != trigger || !voice.held || voice.finishing {
            return;
        }
        if voice.started.elapsed() >= HOLD {
            self.finish_voice(window, cx);
        } else {
            voice.held = false;
            cx.notify();
        }
    }

    pub(crate) fn finish_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(voice) = &mut self.voice else {
            return;
        };
        if voice.finishing {
            return;
        }
        voice.finishing = true;
        let id = voice.id;
        let Some(session) = &voice.session else {
            // 还在等授权，什么都没录到
            return;
        };
        session.finish();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            smol::Timer::after(FINAL_WAIT).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(text) = this
                    .voice
                    .as_ref()
                    .filter(|voice| voice.id == id)
                    .map(|voice| voice.text.clone())
                {
                    this.insert_voice(text, window, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn cancel_voice(&mut self, cx: &mut Context<Self>) {
        if self.voice.take().is_some() {
            cx.notify();
        }
    }

    fn voice_heard(&mut self, id: u64, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        let Some(voice) = self.voice.as_mut().filter(|voice| voice.id == id) else {
            return;
        };
        match heard {
            Heard::Partial(text) => voice.text = text,
            Heard::Final(text) => return self.insert_voice(text, window, cx),
            Heard::Failed(error) => {
                // 已经听到的部分照样填进去，只把错误告诉用户
                let text = voice.text.clone();
                self.error = Some(format!("语音识别中断：{error}"));
                return self.insert_voice(text, window, cx);
            }
        }
        cx.notify();
    }

    /// 把焦点还给开始说话时的输入位置，下一帧它的输入处理就绪后，再像打字一样把文字送进去
    fn insert_voice(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(voice) = self.voice.take() else {
            return;
        };
        cx.notify();
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let Some(target) = voice.target else {
            self.voice_to_clipboard(text, cx);
            return;
        };
        target.focus(window, cx);
        let this = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let typed = window.dispatch_keystroke(
                Keystroke {
                    modifiers: Modifiers::default(),
                    key: String::new(),
                    key_char: Some(text.clone()),
                },
                cx,
            );
            if !typed {
                let _ = this.update(cx, |this, cx| this.voice_to_clipboard(text, cx));
            }
        });
    }

    /// 说完时原来的输入框已经不在了，至少不能把识别结果丢掉
    fn voice_to_clipboard(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.error = Some("没有可以填入的输入框，识别结果已复制到剪贴板。".into());
        cx.notify();
    }

    pub(crate) fn voice_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let voice = self.voice.as_ref()?;
        let status = if voice.session.is_none() {
            "正在准备麦克风…"
        } else if voice.finishing {
            "正在识别…"
        } else {
            "正在听"
        };
        let hint = match (voice.held, voice.trigger) {
            (true, Trigger::Mouse) => "松开麦克风按钮结束 · Esc 取消",
            (true, _) => "松开 ⌘⇧Space 结束 · Esc 取消",
            (false, _) => "再按 ⌘⇧Space 结束 · Esc 取消",
        };
        Some(
            h_flex()
                .absolute()
                .bottom_6()
                .left_0()
                .right_0()
                .justify_center()
                .child(
                    h_flex()
                        .max_w(px(640.))
                        .gap_3()
                        .px_4()
                        .py_2()
                        .rounded_full()
                        .shadow_lg()
                        .bg(cx.theme().popover)
                        .border_1()
                        .border_color(cx.theme().border)
                        .child(
                            Icon::new(gpui_kit::assets::IconName::Mic)
                                .size_4()
                                .text_color(cx.theme().danger),
                        )
                        .child(div().font_weight(FontWeight::MEDIUM).child(status))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(cx.theme().muted_foreground)
                                .child(if voice.text.is_empty() {
                                    hint.to_owned()
                                } else {
                                    voice.text.clone()
                                }),
                        ),
                )
                .into_any_element(),
        )
    }
}
