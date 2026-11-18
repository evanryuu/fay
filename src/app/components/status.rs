use fay::session::task::Status;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Div, Hsla, IntoElement, ParentElement, Styled,
    Transformation,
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

/// `animate` 为 false 时运行中显示静止图标：gpui 每帧重画整个窗口，后台转圈白白占 CPU
pub(crate) fn status(status: Status, animate: bool, theme: &Theme) -> Div {
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(status_color(status, theme))
        .child(status_icon(status, animate))
        .child(status.label())
}

/// 不带文字也不带颜色的状态图标，颜色由外层的文字颜色决定
pub(crate) fn status_icon(status: Status, animate: bool) -> AnyElement {
    let icon = match status {
        Status::Completed => IconName::CircleCheck,
        Status::Interrupted => IconName::CirclePause,
        Status::Waiting => IconName::Clock,
        Status::Failed => IconName::CircleX,
        Status::Running => IconName::LoaderCircle,
        Status::Ready => IconName::Circle,
    };
    if status == Status::Running && animate {
        Icon::new(icon)
            .size_3()
            .with_animation(
                "running-indicator",
                // gpui 每帧重画整个窗口，实测 60 帧约占 29% CPU、不转约 1%；30 帧配 1.2 秒一圈，每帧转 9 度，看不出跳格
                Animation::new(std::time::Duration::from_millis(1200))
                    .repeat_synced()
                    .with_max_fps(30.)
                    .with_easing(|phase| phase),
                |icon, phase| icon.transform(Transformation::rotate(percentage(phase))),
            )
            .into_any_element()
    } else {
        Icon::new(icon).size_3().into_any_element()
    }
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

/// 「刚刚」「5 分钟前」「3 小时前」，超过一天显示日期和时间
pub(crate) fn ago(at_ms: i64, now_ms: i64) -> String {
    match now_ms.saturating_sub(at_ms).max(0) / 60_000 {
        0 => "刚刚".into(),
        minutes @ 1..60 => format!("{minutes} 分钟前"),
        minutes @ 60..1440 => format!("{} 小时前", minutes / 60),
        _ => local_time(at_ms),
    }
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
    use super::{ago, local_time, waiting_time};

    #[test]
    fn recent_times_read_as_minutes_or_hours_ago() {
        let now = 10 * 86_400_000;
        assert_eq!(ago(now - 30_000, now), "刚刚");
        assert_eq!(ago(now - 5 * 60_000, now), "5 分钟前");
        assert_eq!(ago(now - 3 * 3_600_000, now), "3 小时前");
        assert_eq!(ago(now + 60_000, now), "刚刚");
        assert_eq!(
            ago(now - 2 * 86_400_000, now),
            local_time(now - 2 * 86_400_000)
        );
    }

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
