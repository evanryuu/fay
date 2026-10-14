use alacritty_terminal::vte::ansi::{Color, NamedColor};
use fay::terminal::{DEFAULT_BACKGROUND, DEFAULT_FOREGROUND, ScreenLine, Terminal};
use gpui_kit::component::{button::*, *};
use gpui_kit::{prelude::FluentBuilder, *};
use std::{ops::Range, sync::Arc, time::Duration};

pub struct Submitted;
pub struct TerminalView {
    terminal: Arc<Terminal>,
    focus: FocusHandle,
    rows: Vec<ScreenLine>,
    error: Option<String>,
    composition: String,
    selection: Range<usize>,
    cell: gpui_kit::Size<Pixels>,
}
impl EventEmitter<Submitted> for TerminalView {}
impl TerminalView {
    pub fn new(terminal: Arc<Terminal>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                smol::Timer::after(Duration::from_millis(50)).await;
                if this
                    .update(cx, |this, cx| {
                        if this.terminal.changed() {
                            this.rows = this.terminal.styled_screen();
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            rows: terminal.styled_screen(),
            terminal,
            focus: cx.focus_handle().tab_stop(true),
            error: None,
            composition: String::new(),
            selection: 0..0,
            cell: size(px(8.), px(18.)),
        }
    }
    pub fn terminal(&self) -> Arc<Terminal> {
        self.terminal.clone()
    }
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    fn write(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.error = self.terminal.write(bytes).err().map(|e| e.to_string());
        cx.notify();
    }
    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.platform {
            match key.key.as_str() {
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        self.error = self.terminal.paste(&text).err().map(|e| e.to_string());
                    }
                }
                "c" => cx.write_to_clipboard(ClipboardItem::new_string(
                    self.terminal.screen().join("\n"),
                )),
                _ => return,
            }
        } else {
            if !self.composition.is_empty() {
                return;
            }
            let app = self.terminal.application_cursor();
            let bytes = if key.modifiers.control && key.key.len() == 1 {
                vec![key.key.as_bytes()[0] & 0x1f]
            } else {
                match key.key.as_str() {
                    "enter" => {
                        cx.emit(Submitted);
                        if key.modifiers.shift || key.modifiers.alt {
                            b"\x1b\r".to_vec()
                        } else {
                            vec![13]
                        }
                    }
                    "backspace" => vec![127],
                    "escape" => vec![27],
                    "tab" => {
                        if key.modifiers.shift {
                            b"\x1b[Z".to_vec()
                        } else {
                            vec![9]
                        }
                    }
                    "up" => {
                        if app {
                            b"\x1bOA".to_vec()
                        } else {
                            b"\x1b[A".to_vec()
                        }
                    }
                    "down" => {
                        if app {
                            b"\x1bOB".to_vec()
                        } else {
                            b"\x1b[B".to_vec()
                        }
                    }
                    "right" => {
                        if app {
                            b"\x1bOC".to_vec()
                        } else {
                            b"\x1b[C".to_vec()
                        }
                    }
                    "left" => {
                        if app {
                            b"\x1bOD".to_vec()
                        } else {
                            b"\x1b[D".to_vec()
                        }
                    }
                    "home" => b"\x1b[H".to_vec(),
                    "end" => b"\x1b[F".to_vec(),
                    "delete" => b"\x1b[3~".to_vec(),
                    "pageup" => {
                        self.terminal.scroll(12);
                        return;
                    }
                    "pagedown" => {
                        self.terminal.scroll(-12);
                        return;
                    }
                    _ if key.modifiers.alt => {
                        let mut bytes = vec![27];
                        bytes.extend(key.key_char.as_deref().unwrap_or(&key.key).as_bytes());
                        bytes
                    }
                    // macOS delivers ordinary text and IME commits through EntityInputHandler.
                    _ => return,
                }
            };
            self.write(&bytes, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }
}
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text: Vec<u16> = self.composition.encode_utf16().collect();
        let range = range.start.min(text.len())..range.end.min(text.len());
        *actual = Some(range.clone());
        Some(String::from_utf16_lossy(&text[range]))
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.selection.clone(),
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.composition.is_empty()).then(|| 0..self.composition.encode_utf16().count())
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let text = std::mem::take(&mut self.composition);
        self.selection = 0..0;
        if !text.is_empty() {
            self.write(text.as_bytes(), cx);
        }
    }
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composition.clear();
        self.selection = 0..0;
        self.write(text.as_bytes(), cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut units: Vec<u16> = self.composition.encode_utf16().collect();
        let range = range.unwrap_or(0..units.len());
        let start = range.start.min(units.len());
        let end = range.end.min(units.len()).max(start);
        units.splice(start..end, text.encode_utf16());
        self.composition = String::from_utf16_lossy(&units);
        self.selection = selected
            .map(|r| start + r.start..start + r.end)
            .unwrap_or(units.len()..units.len());
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (row, col) = self.terminal.cursor();
        Some(Bounds::new(
            bounds.origin + point(self.cell.width * col as f32, self.cell.height * row as f32),
            size(self.cell.width, self.cell.height),
        ))
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.selection.end)
    }
}
impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font_size = window.rem_size() * 0.8125;
        let font_id = window
            .text_system()
            .resolve_font(&font(cx.theme().mono_font_family.clone()));
        let width = window
            .text_system()
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(px(8.));
        self.cell = size(width, window.rem_size() * 1.125);
        let cell = self.cell;
        let terminal = self.terminal.clone();
        let focus = self.focus.clone();
        let input = cx.entity();
        let (row, col) = self.terminal.cursor();
        v_flex()
            .size_full()
            .min_h_0()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(if self.terminal.closed() {
                                "终端 · 已退出"
                            } else {
                                "终端 · 原生 CLI"
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("terminal-interrupt")
                            .ghost()
                            .xsmall()
                            .label("中断 Ctrl-C")
                            .on_click(cx.listener(|this, _, _, cx| this.write(&[3], cx))),
                    )
                    .child(
                        Button::new("terminal-copy")
                            .ghost()
                            .xsmall()
                            .label("复制输出")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    this.terminal.screen().join("\n"),
                                ))
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("terminal-screen")
                    .bg(rgb(DEFAULT_BACKGROUND))
                    .text_color(rgb(DEFAULT_FOREGROUND))
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .px_4()
                    .py_3()
                    .overflow_hidden()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::key))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        focus.focus(window, cx)
                    })
                    .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, _| {
                        this.terminal
                            .scroll(if event.delta.pixel_delta(px(18.)).y > px(0.) {
                                3
                            } else {
                                -3
                            })
                    }))
                    .child(
                        // One padded viewport owns text, PTY sizing and IME coordinates.
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(
                                canvas(
                                    move |bounds, _, _| {
                                        let _ = terminal.resize(
                                            (f32::from(bounds.size.height) / f32::from(cell.height))
                                                .floor()
                                                as u16,
                                            (f32::from(bounds.size.width) / f32::from(cell.width))
                                                .floor()
                                                as u16,
                                        );
                                    },
                                    move |bounds, _, window, cx| {
                                        let focus = input.read(cx).focus.clone();
                                        window.handle_input(
                                            &focus,
                                            ElementInputHandler::new(bounds, input.clone()),
                                            cx,
                                        );
                                    },
                                )
                                .absolute()
                                .size_full(),
                            )
                            .child(
                                v_flex()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(font_size)
                                    .children(self.rows.iter().map(|line| {
                                        div()
                                            .h(cell.height)
                                            .line_height(cell.height)
                                            .whitespace_nowrap()
                                            .child(
                                                StyledText::new(line.text.clone()).with_highlights(
                                                    line.spans.iter().map(|span| {
                                                        let mut foreground =
                                                            terminal_color(span.foreground);
                                                        let mut background =
                                                            terminal_color(span.background);
                                                        if span.inverse {
                                                            std::mem::swap(
                                                                &mut foreground,
                                                                &mut background,
                                                            );
                                                        }
                                                        (
                                                            span.range.clone(),
                                                            HighlightStyle {
                                                                color: Some(foreground),
                                                                background_color: Some(background),
                                                                font_weight: span
                                                                    .bold
                                                                    .then_some(FontWeight::BOLD),
                                                                ..Default::default()
                                                            },
                                                        )
                                                    }),
                                                ),
                                            )
                                    })),
                            )
                            .when(!self.composition.is_empty(), |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .left(cell.width * col as f32)
                                        .top(cell.height * row as f32)
                                        .bg(rgb(DEFAULT_BACKGROUND))
                                        .text_color(rgb(DEFAULT_FOREGROUND))
                                        .underline()
                                        .child(self.composition.clone()),
                                )
                            }),
                    ),
            )
            .when_some(self.error.clone(), |el, error| {
                el.child(div().text_xs().text_color(cx.theme().danger).child(error))
            })
    }
}

fn terminal_color(color: Color) -> Hsla {
    match color {
        Color::Named(NamedColor::Foreground) => rgb(DEFAULT_FOREGROUND).into(),
        Color::Named(NamedColor::Background) => rgb(DEFAULT_BACKGROUND).into(),
        Color::Spec(color) => {
            rgb((color.r as u32) << 16 | (color.g as u32) << 8 | color.b as u32).into()
        }
        Color::Named(color) => ansi_color(color as usize),
        Color::Indexed(index) => ansi_color(index as usize),
    }
}

fn ansi_color(index: usize) -> Hsla {
    // These colors are terminal data (the xterm palette), not application UI tokens.
    const ANSI: [u32; 16] = [
        0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5, 0x7f7f7f,
        0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
    ];
    if index < 16 {
        return rgb(ANSI[index]).into();
    }
    if index < 232 {
        let n = index - 16;
        let channel = |v| if v == 0 { 0 } else { 55 + v * 40 };
        return rgb(((channel(n / 36) << 16) | (channel(n / 6 % 6) << 8) | channel(n % 6)) as u32)
            .into();
    }
    if index < 256 {
        let c = (8 + (index - 232) * 10) as u32;
        return rgb(c << 16 | c << 8 | c).into();
    }
    rgb(DEFAULT_FOREGROUND).into()
}
