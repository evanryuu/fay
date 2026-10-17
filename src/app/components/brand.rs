use gpui_kit::{
    component::menu::{ContextMenuExt, PopupMenuItem},
    *,
};
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

const SIZE: f32 = 180.;
const FRAMES: usize = 21;
const SEEDS: usize = 3;
const MOTION_DURATION: Duration = Duration::from_millis(620);
const BOIL_DURATION: Duration = Duration::from_millis(140);

/// The shared, embedded sidebar mark. GPUI caches the decoded image by its ID.
pub fn mark() -> Arc<Image> {
    static MARK: OnceLock<Arc<Image>> = OnceLock::new();
    MARK.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../../assets/brand/fay-mark.png").to_vec(),
        ))
    })
    .clone()
}

/// A reversible hover illustration. Animation frames are requested only while
/// this view is rendered, so leaving the welcome page cannot leave a timer alive.
pub struct PuppyIllustration {
    atlas: Arc<Image>,
    start_progress: f32,
    target_progress: f32,
    motion_started: Instant,
    hovered_since: Option<Instant>,
    line_boil: bool,
}

impl PuppyIllustration {
    pub fn new(_: &mut Context<Self>) -> Self {
        static ATLAS: OnceLock<Arc<Image>> = OnceLock::new();
        let atlas = ATLAS
            .get_or_init(|| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    include_bytes!("../../../assets/brand/fay-welcome-atlas.png").to_vec(),
                ))
            })
            .clone();
        Self {
            atlas,
            start_progress: 0.,
            target_progress: 0.,
            motion_started: Instant::now(),
            hovered_since: None,
            line_boil: true,
        }
    }

    fn progress(&self, now: Instant) -> f32 {
        let elapsed =
            now.duration_since(self.motion_started).as_secs_f32() / MOTION_DURATION.as_secs_f32();
        if self.target_progress > self.start_progress {
            (self.start_progress + elapsed).min(self.target_progress)
        } else {
            (self.start_progress - elapsed).max(self.target_progress)
        }
    }

    fn hover_changed(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.hovered_since.is_some() == hovered {
            return;
        }
        let now = Instant::now();
        self.start_progress = if cx.reduce_motion() {
            0.
        } else {
            self.progress(now)
        };
        self.target_progress = if hovered && !cx.reduce_motion() {
            1.
        } else {
            0.
        };
        self.motion_started = now;
        self.hovered_since = hovered.then_some(now);
        cx.notify();
    }

    fn toggle_line_boil(&mut self, cx: &mut Context<Self>) {
        self.line_boil = !self.line_boil;
        if self.hovered_since.is_some() {
            self.hovered_since = Some(Instant::now());
        }
        cx.notify();
    }
}

impl Render for PuppyIllustration {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let reduce_motion = cx.reduce_motion();
        let progress = if reduce_motion {
            0.
        } else {
            self.progress(now)
        };
        let boil = !reduce_motion && self.line_boil && self.hovered_since.is_some();
        let seed = if boil {
            (now.duration_since(self.hovered_since.unwrap()).as_millis()
                / BOIL_DURATION.as_millis()) as usize
                % SEEDS
        } else {
            0
        };
        if !reduce_motion && (progress != self.target_progress || boil) {
            window.request_animation_frame();
        }
        // Easing and staggered parts are already drawn into the atlas frames.
        let frame = (progress * (FRAMES - 1) as f32).round() as usize;
        let view = cx.entity().downgrade();
        div()
            .id("fay-puppy-welcome")
            .relative()
            .size(px(SIZE))
            .flex_shrink_0()
            .overflow_hidden()
            .aria_label("Fay 小狗插画")
            .on_hover(cx.listener(|this, hovered, _, cx| this.hover_changed(*hovered, cx)))
            .child(
                img(self.atlas.clone())
                    .absolute()
                    .w(px(FRAMES as f32 * SIZE))
                    .h(px(SEEDS as f32 * SIZE))
                    .left(px(-(frame as f32) * SIZE))
                    .top(px(-(seed as f32) * SIZE)),
            )
            .context_menu(move |menu, _, cx| {
                let enabled = view
                    .read_with(cx, |this, _| this.line_boil)
                    .unwrap_or(false);
                let view = view.clone();
                menu.item(
                    PopupMenuItem::new(if enabled {
                        "关闭手绘线条动效"
                    } else {
                        "启用手绘线条动效"
                    })
                    .checked(enabled)
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| this.toggle_line_boil(cx));
                    }),
                )
            })
    }
}
