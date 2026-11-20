use fay::session::task::Status;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Hsla, IntoElement, ParentElement, Styled, Transformation,
    assets::IconName,
    component::{Icon, Theme, h_flex},
    percentage,
};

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

/// 列表行尾的短时间：一周以内说「5分钟」「3小时」「2天」，更早的显示月/日，跨年再带上年份
pub(crate) fn short_ago(at_ms: i64, now_ms: i64) -> String {
    if at_ms <= 0 {
        return String::new();
    }
    match now_ms.saturating_sub(at_ms).max(0) / 60_000 {
        0 => "刚刚".into(),
        minutes @ 1..60 => format!("{minutes}分钟"),
        minutes @ 60..1440 => format!("{}小时", minutes / 60),
        minutes @ 1440..10080 => format!("{}天", minutes / 1440),
        _ => {
            let local = |ms| {
                chrono::DateTime::from_timestamp_millis(ms)
                    .map(|time| time.with_timezone(&chrono::Local))
            };
            match (local(at_ms), local(now_ms)) {
                (Some(at), Some(now))
                    if chrono::Datelike::year(&at) == chrono::Datelike::year(&now) =>
                {
                    at.format("%-m/%-d").to_string()
                }
                (Some(at), _) => at.format("%Y/%-m/%-d").to_string(),
                _ => String::new(),
            }
        }
    }
}

/// 列表行尾的状态点：运行中转圈，等回答琥珀色，失败红色，有未读蓝色，只是待处理灰色；都没有时返回 None
pub(crate) fn row_indicator(
    status: Status,
    unread: bool,
    pending: bool,
    animate: bool,
    theme: &Theme,
) -> Option<AnyElement> {
    let dot = |color: Hsla| {
        gpui_kit::div()
            .size_2()
            .rounded_full()
            .bg(color)
            .into_any_element()
    };
    match status {
        Status::Running => Some(
            h_flex()
                .text_color(theme.info)
                .child(status_icon(status, animate))
                .into_any_element(),
        ),
        Status::Waiting => Some(dot(theme.warning)),
        Status::Failed => Some(dot(theme.danger)),
        _ if unread => Some(dot(theme.info)),
        _ if pending => Some(dot(theme.muted_foreground)),
        _ => None,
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
    use super::{ago, local_time, short_ago, waiting_time};

    #[test]
    fn sidebar_times_stay_short_and_fall_back_to_a_date_after_a_week() {
        let now = 400 * 86_400_000;
        assert_eq!(short_ago(now - 30_000, now), "刚刚");
        assert_eq!(short_ago(now - 5 * 60_000, now), "5分钟");
        assert_eq!(short_ago(now - 3 * 3_600_000, now), "3小时");
        assert_eq!(short_ago(now - 2 * 86_400_000, now), "2天");
        assert!(short_ago(now - 30 * 86_400_000, now).contains('/'));
        assert_eq!(short_ago(0, now), "");
    }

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
