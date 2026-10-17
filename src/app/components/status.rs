use fay::session::task::Status;
use gpui_kit::{
    Animation, AnimationExt, Div, Hsla, IntoElement, ParentElement, Styled, Transformation,
    assets::IconName,
    component::{Icon, Theme, h_flex},
    percentage,
};

pub(crate) fn status_color(status: Status, theme: &Theme) -> Hsla {
    match status {
        Status::Completed => theme.success,
        Status::Interrupted | Status::Waiting => theme.warning,
        Status::Failed => theme.danger,
        Status::Running => theme.info,
        Status::Ready => theme.muted_foreground,
    }
}

pub(crate) fn status(status: Status, theme: &Theme) -> Div {
    let icon = match status {
        Status::Completed => IconName::CircleCheck,
        Status::Interrupted => IconName::CirclePause,
        Status::Waiting => IconName::Clock,
        Status::Failed => IconName::CircleX,
        Status::Running => IconName::LoaderCircle,
        Status::Ready => IconName::Circle,
    };
    let indicator = if status == Status::Running {
        Icon::new(icon)
            .size_3()
            .with_animation(
                "running-indicator",
                // 每帧重建会话列表和它的祖先视图，内容页是缓存视图会直接复用（见 workspace::Part），所以 60 帧的开销可以接受
                Animation::new(std::time::Duration::from_millis(800))
                    .repeat_synced()
                    .with_max_fps(60.)
                    .with_easing(|phase| phase),
                |icon, phase| icon.transform(Transformation::rotate(percentage(phase))),
            )
            .into_any_element()
    } else {
        Icon::new(icon).size_3().into_any_element()
    };
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(status_color(status, theme))
        .child(indicator)
        .child(status.label())
}

pub(crate) fn local_time(at_ms: i64) -> String {
    if at_ms <= 0 {
        return "时间未知".into();
    }
    chrono::DateTime::from_timestamp_millis(at_ms)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "时间未知".into())
}

pub(crate) fn waiting_time(since_ms: Option<i64>, now_ms: i64) -> String {
    let Some(since_ms) = since_ms.filter(|time| *time > 0) else {
        return "待处理时长未知".into();
    };
    let minutes = now_ms.saturating_sub(since_ms).max(0) / 60_000;
    let duration = match minutes {
        0 => return "待处理不到 1 分钟".into(),
        1..60 => format!("{minutes} 分钟"),
        60..1440 => format!("{} 小时 {} 分钟", minutes / 60, minutes % 60),
        _ => format!("{} 天 {} 小时", minutes / 1440, minutes % 1440 / 60),
    };
    format!("已待处理 {duration}")
}

#[cfg(test)]
mod tests {
    use super::{local_time, waiting_time};

    #[test]
    fn waiting_time_displays_minutes_hours_days_and_unknown_history() {
        let since = 1000;
        assert_eq!(waiting_time(None, since), "待处理时长未知");
        assert_eq!(waiting_time(Some(0), since), "待处理时长未知");
        assert_eq!(waiting_time(Some(since), since), "待处理不到 1 分钟");
        assert_eq!(
            waiting_time(Some(since), since + 59_999),
            "待处理不到 1 分钟"
        );
        assert_eq!(waiting_time(Some(since), since + 60_000), "已待处理 1 分钟");
        assert_eq!(
            waiting_time(Some(since), since + 125 * 60_000),
            "已待处理 2 小时 5 分钟"
        );
        assert_eq!(
            waiting_time(Some(since), since + 3000 * 60_000),
            "已待处理 2 天 2 小时"
        );
    }

    #[test]
    fn clock_changes_do_not_display_a_negative_wait() {
        assert_eq!(waiting_time(Some(2000), 1000), "待处理不到 1 分钟");
        assert_eq!(local_time(0), "时间未知");
        assert_eq!(local_time(-1000), "时间未知");
        assert_eq!(local_time(i64::MAX), "时间未知");
    }
}
