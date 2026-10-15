use alacritty_terminal::{
    selection::SelectionType,
    vte::ansi::{Color, NamedColor},
};
use fay::terminal::{ScreenLine, ScreenSpan, Terminal, TerminalPalette};
use gpui_kit::component::{
    button::*,
    menu::{ContextMenuExt, PopupMenuItem},
    *,
};
use gpui_kit::{prelude::FluentBuilder, *};
use std::{cell::Cell, ops::Range, rc::Rc, sync::Arc, time::Duration};

pub struct Submitted;
pub struct TerminalView {
    terminal: Arc<Terminal>,
    focus: FocusHandle,
    rows: Vec<ScreenLine>,
    error: Option<String>,
    composition: String,
    selection: Range<usize>,
    cell: gpui_kit::Size<Pixels>,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    selecting: bool,
    pressed_link: Option<(String, Point<Pixels>)>,
    link_hovered: bool,
    scroll_remainder: f32,
    _theme_subscription: Subscription,
}
impl EventEmitter<Submitted> for TerminalView {}
impl TerminalView {
    pub fn new(terminal: Arc<Terminal>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let theme_subscription = cx.observe_global::<Theme>(|this, cx| {
            this.terminal.set_palette(palette(cx.theme()));
            cx.notify();
        });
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
            viewport: Rc::new(Cell::new(Bounds::default())),
            selecting: false,
            pressed_link: None,
            link_hovered: false,
            scroll_remainder: 0.,
            _theme_subscription: theme_subscription,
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
    fn copy_selection(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.terminal.selection_text()
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.error = self
                .terminal
                .paste(&text)
                .err()
                .map(|error| error.to_string());
            self.rows = self.terminal.styled_screen();
            cx.notify();
        }
    }
    fn select_all(&mut self, cx: &mut Context<Self>) {
        self.terminal.select_all();
        self.rows = self.terminal.styled_screen();
        cx.notify();
    }
    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.platform {
            match key.key.as_str() {
                "v" => self.paste_clipboard(cx),
                "c" => self.copy_selection(cx),
                "a" => self.select_all(cx),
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

    fn refresh_selection(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some((row, col, right)) = grid_position(self.viewport.get(), self.cell, position) {
            self.terminal.update_selection(row, col, right);
            self.rows = self.terminal.styled_screen();
            cx.notify();
        }
    }

    fn hover_link(&mut self, position: Point<Pixels>, alt: bool, cx: &mut Context<Self>) {
        let hovered = alt
            && self.viewport.get().contains(&position)
            && grid_position(self.viewport.get(), self.cell, position)
                .and_then(|(row, col, _)| self.terminal.link_at(row, col))
                .is_some();
        if self.link_hovered != hovered {
            self.link_hovered = hovered;
            cx.notify();
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.pressed_link = None;
        self.selecting = false;
        if let Some((row, col, right)) =
            grid_position(self.viewport.get(), self.cell, event.position)
        {
            if event.modifiers.alt
                && let Some(url) = self.terminal.link_at(row, col)
            {
                self.terminal.clear_selection();
                self.rows = self.terminal.styled_screen();
                self.pressed_link = Some((url, event.position));
            } else {
                if !event.modifiers.shift || !self.terminal.update_selection(row, col, right) {
                    self.terminal.start_selection(
                        row,
                        col,
                        right,
                        selection_kind(event.click_count),
                    );
                }
                self.selecting = true;
                self.rows = self.terminal.styled_screen();
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && event.dragging() {
            self.refresh_selection(event.position, cx);
        }
        self.hover_link(event.position, event.modifiers.alt, cx);
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, outside: bool, cx: &mut Context<Self>) {
        if self.selecting {
            self.refresh_selection(event.position, cx);
        }
        self.selecting = false;
        if let Some((url, origin)) = self.pressed_link.take()
            && !outside
            && event.modifiers.alt
            && (event.position.x - origin.x).abs() <= px(3.)
            && (event.position.y - origin.y).abs() <= px(3.)
            && grid_position(self.viewport.get(), self.cell, event.position)
                .and_then(|(row, col, _)| self.terminal.link_at(row, col))
                .as_deref()
                == Some(url.as_str())
        {
            cx.open_url(&url);
        }
    }
}

fn selection_kind(click_count: usize) -> SelectionType {
    match click_count {
        0 | 1 => SelectionType::Simple,
        2 => SelectionType::Semantic,
        _ => SelectionType::Lines,
    }
}

fn scroll_lines(remainder: &mut f32, event: &ScrollWheelEvent, line_height: Pixels) -> i32 {
    if event.touch_phase == TouchPhase::Started {
        *remainder = 0.;
    }
    let delta = f32::from(event.delta.pixel_delta(line_height).y);
    let height = f32::from(line_height);
    if delta == 0. || !delta.is_finite() || height <= 0. {
        return 0;
    }
    if remainder.signum() != delta.signum() {
        *remainder = 0.;
    }
    *remainder += delta;
    let lines = (*remainder / height).trunc() as i32;
    *remainder -= lines as f32 * height;
    lines
}

/// Map the measured, padded viewport to terminal cells, keeping drag endpoints
/// inside the visible grid even when the pointer is released outside the pane.
fn grid_position(
    bounds: Bounds<Pixels>,
    cell: gpui_kit::Size<Pixels>,
    position: Point<Pixels>,
) -> Option<(usize, usize, bool)> {
    let width = f32::from(cell.width);
    let height = f32::from(cell.height);
    let columns = (f32::from(bounds.size.width) / width).floor();
    let rows = (f32::from(bounds.size.height) / height).floor();
    if width <= 0. || height <= 0. || columns < 1. || rows < 1. {
        return None;
    }
    let x = (f32::from(position.x - bounds.origin.x) / width).max(0.);
    let y = (f32::from(position.y - bounds.origin.y) / height).max(0.);
    Some((
        y.floor().min(rows - 1.) as usize,
        x.floor().min(columns - 1.) as usize,
        x >= columns || x.fract() >= 0.5,
    ))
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
        let viewport = self.viewport.clone();
        let selection_color = cx.theme().selection;
        let palette = self.terminal.palette();
        let background = rgb(palette.color(Color::Named(NamedColor::Background)));
        let foreground = rgb(palette.color(Color::Named(NamedColor::Foreground)));
        let menu_view = cx.entity().downgrade();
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .truncate()
                            .child("双击选词 · 三击选行 · ⌘C 复制 · ⌘V 粘贴 · Option 点击链接"),
                    )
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
                    .bg(background)
                    .text_color(foreground)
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
                    .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                        let lines =
                            scroll_lines(&mut this.scroll_remainder, event, this.cell.height);
                        if lines != 0
                            && let Some((row, col, _)) =
                                grid_position(this.viewport.get(), this.cell, event.position)
                        {
                            this.error = this
                                .terminal
                                .scroll_wheel(
                                    lines,
                                    row,
                                    col,
                                    event.modifiers.shift,
                                    event.modifiers.alt,
                                    event.modifiers.control,
                                )
                                .err()
                                .map(|error| error.to_string());
                            this.rows = this.terminal.styled_screen();
                            this.hover_link(event.position, event.modifiers.alt, cx);
                            cx.notify();
                        }
                        if event.delta.pixel_delta(this.cell.height).y != px(0.) {
                            cx.stop_propagation();
                        }
                    }))
                    .context_menu(move |menu, _, cx| {
                        let can_copy = menu_view
                            .read_with(cx, |this, _| {
                                this.terminal
                                    .selection_text()
                                    .is_some_and(|text| !text.is_empty())
                            })
                            .unwrap_or(false);
                        let can_paste = cx
                            .read_from_clipboard()
                            .and_then(|item| item.text())
                            .is_some();
                        let copy_view = menu_view.clone();
                        let paste_view = menu_view.clone();
                        let select_view = menu_view.clone();
                        menu.item(PopupMenuItem::new("复制").disabled(!can_copy).on_click(
                            move |_, window, cx| {
                                let _ = copy_view.update(cx, |this, cx| {
                                    this.focus.focus(window, cx);
                                    this.copy_selection(cx);
                                });
                            },
                        ))
                        .item(PopupMenuItem::new("粘贴").disabled(!can_paste).on_click(
                            move |_, window, cx| {
                                let _ = paste_view.update(cx, |this, cx| {
                                    this.focus.focus(window, cx);
                                    this.paste_clipboard(cx);
                                });
                            },
                        ))
                        .separator()
                        .item(PopupMenuItem::new("全选").on_click(move |_, window, cx| {
                            let _ = select_view.update(cx, |this, cx| {
                                this.focus.focus(window, cx);
                                this.select_all(cx);
                            });
                        }))
                    })
                    .child(
                        // One padded viewport owns text, PTY sizing and IME coordinates.
                        div()
                            .id("terminal-content")
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .aria_label(
                                "终端输出，拖动选中，双击选词，三击选行，Option 点击打开链接",
                            )
                            .cursor(if self.link_hovered {
                                CursorStyle::PointingHand
                            } else {
                                CursorStyle::IBeam
                            })
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                            .on_mouse_move(cx.listener(Self::mouse_move))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, event, _, cx| this.mouse_up(event, false, cx)),
                            )
                            .on_mouse_up_out(
                                MouseButton::Left,
                                cx.listener(|this, event, _, cx| this.mouse_up(event, true, cx)),
                            )
                            .on_modifiers_changed(cx.listener(
                                |this, event: &ModifiersChangedEvent, window, cx| {
                                    this.hover_link(
                                        window.mouse_position(),
                                        event.modifiers.alt,
                                        cx,
                                    );
                                },
                            ))
                            .child(
                                canvas(
                                    move |bounds, _, _| {
                                        viewport.set(bounds);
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
                                            .relative()
                                            .w_full()
                                            .h(cell.height)
                                            .line_height(cell.height)
                                            .whitespace_nowrap()
                                            .children(
                                                background_runs(line.spans.iter().map(|span| {
                                                    (
                                                        span.column,
                                                        span.width,
                                                        terminal_style(
                                                            span,
                                                            selection_color,
                                                            &palette,
                                                        )
                                                        .background_color
                                                        .unwrap(),
                                                    )
                                                }))
                                                .into_iter()
                                                .map(|(columns, color)| {
                                                    div()
                                                        .absolute()
                                                        .left(cell.width * columns.start as f32)
                                                        .top_0()
                                                        .w(cell.width
                                                            * (columns.end - columns.start) as f32)
                                                        .h(cell.height)
                                                        .bg(color)
                                                }),
                                            )
                                            .children(grid_runs(&line.spans).into_iter().map(
                                                |spans| {
                                                    let first = &spans[0];
                                                    let last = &spans[spans.len() - 1];
                                                    let start = first.range.start;
                                                    let wide = first.width > 1;
                                                    div()
                                                        .absolute()
                                                        .left(cell.width * first.column as f32)
                                                        .top_0()
                                                        .w(cell.width
                                                            * (last.column + last.width
                                                                - first.column)
                                                                as f32)
                                                        .h(cell.height)
                                                        .when(wide, |el| el.text_center())
                                                        .child(
                                                            StyledText::new(
                                                                line.text[start..last.range.end]
                                                                    .to_owned(),
                                                            )
                                                            .with_highlights(spans.iter().map(
                                                                |span| {
                                                                    let mut style = terminal_style(
                                                                        span,
                                                                        selection_color,
                                                                        &palette,
                                                                    );
                                                                    style.background_color = None;
                                                                    (
                                                                        span.range.start - start
                                                                            ..span.range.end
                                                                                - start,
                                                                        style,
                                                                    )
                                                                },
                                                            )),
                                                        )
                                                },
                                            ))
                                    })),
                            )
                            .when(!self.composition.is_empty(), |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .left(cell.width * col as f32)
                                        .top(cell.height * row as f32)
                                        .bg(background)
                                        .text_color(foreground)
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

// Paint backgrounds with the same grid geometry used for hit testing, independent
// of font fallback and bold glyph advances. Adjacent equal colors form one strip.
fn background_runs(
    cells: impl IntoIterator<Item = (usize, usize, Hsla)>,
) -> Vec<(Range<usize>, Hsla)> {
    let mut runs: Vec<(Range<usize>, Hsla)> = Vec::new();
    for (column, width, color) in cells {
        if let Some((range, previous_color)) = runs.last_mut()
            && range.end == column
            && *previous_color == color
        {
            range.end += width;
        } else {
            runs.push((column..column + width, color));
        }
    }
    runs
}

// ASCII stays in runs; wide glyphs get their own two-column box. Font fallback
// advances do not necessarily equal Alacritty's cell width on macOS.
fn grid_runs(spans: &[ScreenSpan]) -> Vec<&[ScreenSpan]> {
    if spans.is_empty() {
        return vec![];
    }
    let mut runs = vec![];
    let mut start = 0;
    for index in 1..spans.len() {
        let previous = &spans[index - 1];
        let current = &spans[index];
        if previous.width != 1 || current.width != 1 || current.column != previous.column + 1 {
            runs.push(&spans[start..index]);
            start = index;
        }
    }
    runs.push(&spans[start..]);
    runs
}

fn terminal_style(
    span: &ScreenSpan,
    selection_color: Hsla,
    palette: &TerminalPalette,
) -> HighlightStyle {
    let mut foreground: Hsla = rgb(palette.color(span.foreground)).into();
    let mut background: Hsla = rgb(palette.color(span.background)).into();
    if span.inverse {
        std::mem::swap(&mut foreground, &mut background);
    }
    if span.selected {
        background = selection_color;
    }
    HighlightStyle {
        color: Some(foreground),
        background_color: Some(background),
        font_weight: span.bold.then_some(FontWeight::BOLD),
        ..Default::default()
    }
}

/// Project GPUI's active colors into the terminal protocol's palette.
pub fn palette(theme: &Theme) -> TerminalPalette {
    let rgb_value = |color: Hsla| {
        let color = color.to_rgb();
        let channel = |value: f32| (value * 255.).round() as u32;
        channel(color.r) << 16 | channel(color.g) << 8 | channel(color.b)
    };
    let bright = |normal, light| if theme.is_dark() { light } else { normal };
    let ansi_black = if theme.is_dark() {
        theme.background
    } else {
        theme.foreground
    };
    let ansi_white = if theme.is_dark() {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    TerminalPalette::new(
        rgb_value(theme.foreground),
        rgb_value(theme.background),
        [
            ansi_black,
            theme.red,
            theme.green,
            theme.yellow,
            theme.blue,
            theme.magenta,
            theme.cyan,
            ansi_white,
            theme.muted_foreground,
            bright(theme.red, theme.red_light),
            bright(theme.green, theme.green_light),
            bright(theme.yellow, theme.yellow_light),
            bright(theme.blue, theme.blue_light),
            bright(theme.magenta, theme.magenta_light),
            bright(theme.cyan, theme.cyan_light),
            theme.foreground,
        ]
        .map(rgb_value),
    )
}

#[cfg(test)]
mod tests {
    use super::{background_runs, grid_position, palette, scroll_lines, selection_kind};
    use alacritty_terminal::selection::SelectionType;
    use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
    use gpui_kit::component::{Theme, ThemeColor, ThemeMode};
    use gpui_kit::{Bounds, ScrollDelta, ScrollWheelEvent, TouchPhase, point, px, rgb, size};

    #[test]
    fn terminal_palette_follows_light_dark_and_custom_app_colors() {
        for (mode, colors) in [
            (ThemeMode::Light, ThemeColor::light()),
            (ThemeMode::Dark, ThemeColor::dark()),
        ] {
            let mut theme = Theme::from(colors.as_ref());
            theme.mode = mode;
            let current = palette(&theme);
            let rgb_value = |color: gpui_kit::Hsla| {
                let color = color.to_rgb();
                ((color.r * 255.).round() as u32) << 16
                    | ((color.g * 255.).round() as u32) << 8
                    | (color.b * 255.).round() as u32
            };
            assert_eq!(
                current.color(Color::Named(NamedColor::Background)),
                rgb_value(theme.background)
            );
            assert_eq!(
                current.color(Color::Named(NamedColor::Foreground)),
                rgb_value(theme.foreground)
            );
            assert_eq!(
                current.color(Color::Named(NamedColor::Blue)),
                rgb_value(theme.blue)
            );
            assert_eq!(current.color(Color::Indexed(4)), rgb_value(theme.blue));
            assert_eq!(
                current.color(Color::Spec(Rgb {
                    r: 12,
                    g: 34,
                    b: 56
                })),
                0x0c2238
            );
            assert_eq!(current.color(Color::Indexed(196)), 0xff0000);
            theme.background = rgb(0xf4eee5).into();
            theme.foreground = rgb(0x302821).into();
            let custom = palette(&theme);
            assert_eq!(custom.color(Color::Named(NamedColor::Background)), 0xf4eee5);
            assert_eq!(custom.color(Color::Named(NamedColor::Foreground)), 0x302821);
        }
    }

    #[test]
    fn mixed_width_selection_background_covers_every_cell_without_gaps() {
        let selection = rgb(0x335577).into();
        let normal = rgb(0x18181b).into();
        let cursor = rgb(0xe4e4e7).into();
        // ASCII, CJK, spaces and combining glyphs share terminal cell coordinates.
        let runs = background_runs([
            (0, 1, normal),
            (1, 2, selection),
            (3, 2, selection),
            (5, 1, selection),
            (6, 1, selection),
            (7, 2, selection),
            (9, 1, normal),
            (10, 1, cursor),
        ]);
        let cell_width = 7.827_f32;
        for column in 0..11 {
            let center = cell_width * (column as f32 + 0.5);
            let covered: Vec<_> = runs
                .iter()
                .filter(|(range, _)| {
                    center >= cell_width * range.start as f32
                        && center < cell_width * range.end as f32
                })
                .collect();
            assert_eq!(
                covered.len(),
                1,
                "column {column} has exactly one background"
            );
            assert_eq!(
                covered[0].1,
                if (1..9).contains(&column) {
                    selection
                } else if column == 10 {
                    cursor
                } else {
                    normal
                }
            );
        }
        assert!(
            runs.iter()
                .any(|(range, color)| *color == selection && *range == (1..9)),
            "the selected mixed-width text uses a continuous background"
        );
    }

    #[test]
    fn repeated_clicks_choose_word_and_line_selection() {
        assert_eq!(selection_kind(1), SelectionType::Simple);
        assert_eq!(selection_kind(2), SelectionType::Semantic);
        assert_eq!(selection_kind(3), SelectionType::Lines);
        assert_eq!(selection_kind(4), SelectionType::Lines);
    }

    #[test]
    fn precise_scroll_accumulates_distance_and_ignores_horizontal_and_end_events() {
        let mut remainder = 0.;
        let event = |x, y| ScrollWheelEvent {
            delta: ScrollDelta::Pixels(point(px(x), px(y))),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        };
        assert_eq!(scroll_lines(&mut remainder, &event(0., 7.), px(18.)), 0);
        assert_eq!(scroll_lines(&mut remainder, &event(0., 11.), px(18.)), 1);
        assert_eq!(scroll_lines(&mut remainder, &event(50., 0.), px(18.)), 0);
        assert_eq!(scroll_lines(&mut remainder, &event(0., 0.), px(18.)), 0);
        assert_eq!(scroll_lines(&mut remainder, &event(0., -36.), px(18.)), -2);
    }

    #[test]
    fn scroll_reverses_without_stale_distance_and_resets_for_a_new_gesture() {
        let mut remainder = 15.;
        let mut event = ScrollWheelEvent {
            delta: ScrollDelta::Pixels(point(px(0.), px(-18.))),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        };
        assert_eq!(scroll_lines(&mut remainder, &event, px(18.)), -1);
        remainder = 17.;
        event.touch_phase = TouchPhase::Started;
        event.delta = ScrollDelta::Pixels(point(px(0.), px(1.)));
        assert_eq!(scroll_lines(&mut remainder, &event, px(18.)), 0);
        event.touch_phase = TouchPhase::Moved;
        event.delta = ScrollDelta::Lines(point(0., 2.));
        assert_eq!(scroll_lines(&mut remainder, &event, px(18.)), 2);
    }

    #[test]
    fn pointer_coordinates_follow_the_padded_viewport_and_cell_edges() {
        let bounds = Bounds::new(point(px(116.), px(212.)), size(px(800.), px(360.)));
        let cell = size(px(8.), px(18.));
        assert_eq!(
            grid_position(bounds, cell, point(px(116.), px(212.))),
            Some((0, 0, false))
        );
        assert_eq!(
            grid_position(bounds, cell, point(px(128.), px(230.))),
            Some((1, 1, true))
        );
        assert_eq!(
            grid_position(bounds, cell, point(px(1000.), px(800.))),
            Some((19, 99, true))
        );
        assert_eq!(
            grid_position(bounds, cell, point(px(0.), px(0.))),
            Some((0, 0, false))
        );
        assert_eq!(
            grid_position(Bounds::default(), cell, point(px(0.), px(0.))),
            None
        );
    }
}
