//! Await macOS authorization and report submission errors; GPUI retains the click delegate.
use fay::session::task::{Status, Task};
use gpui_kit::SystemNotification;

#[derive(Clone)]
pub(crate) struct Ticket {
    pub id: String,
    run: u64,
    epoch: u64,
    status: Status,
    title: String,
    body: String,
}

impl Ticket {
    pub fn completed(task: &Task) -> Self {
        Self {
            id: task.id().to_owned(),
            run: task.run(),
            epoch: task.completion_epoch(),
            status: Status::Completed,
            title: format!("{} · 本轮已完成", task.title()),
            body: format!("{} 已完成本轮任务，点击返回会话。", task.agent().label()),
        }
    }

    pub fn waiting(task: &Task) -> Self {
        Self {
            id: task.id().to_owned(),
            run: task.run(),
            epoch: task.completion_epoch(),
            status: Status::Waiting,
            title: format!("{} · 等待授权", task.title()),
            body: format!("{} 正在等待你的授权，点击返回会话。", task.agent().label()),
        }
    }

    pub fn current(&self, task: &Task) -> bool {
        self.same_turn(task) && task.status() == self.status && task.is_unread()
    }

    pub fn same_turn(&self, task: &Task) -> bool {
        task.id() == self.id && task.run() == self.run && task.completion_epoch() == self.epoch
    }

    pub fn notice(&self) -> SystemNotification {
        SystemNotification {
            tag: format!("fay-task-{}", self.id).into(),
            title: self.title.clone().into(),
            body: self.body.clone().into(),
            actions: vec![],
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use anyhow::{Result, anyhow, ensure};
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
        UNNotificationSound, UNUserNotificationCenter,
    };
    use std::{ffi::c_void, sync::OnceLock};

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn LSRegisterURL(url: *const c_void, update: u8) -> i32;
    }

    pub async fn authorize() -> Result<()> {
        ensure!(
            NSBundle::mainBundle().bundleIdentifier().is_some(),
            "请从 Fay.app 启动应用，以启用系统通知"
        );
        // The bundle may have moved after unpacking an update. Register this actual
        // path, rather than depending on an old copy's Launch Services registration.
        static REGISTRATION: OnceLock<i32> = OnceLock::new();
        let status = REGISTRATION.get_or_init(|| {
            let url = NSBundle::mainBundle().bundleURL();
            // NSURL and CFURL are toll-free bridged; the retained URL spans the call.
            unsafe { LSRegisterURL(Retained::as_ptr(&url).cast(), 1) }
        });
        ensure!(
            *status == 0,
            "无法登记应用的通知身份（{status}），请重新打开 Fay.app"
        );
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let (sender, receiver) = async_channel::bounded(1);
        let completion = RcBlock::new(move |granted: Bool, error: *mut NSError| {
            // The framework owns the error for the duration of this callback only.
            let result = if let Some(error) = unsafe { error.as_ref() } {
                Err(anyhow!(
                    "通知授权失败：{}。请将应用放在固定目录，并在系统设置 → 通知中允许此应用发送通知；返回 Fay 后会自动重试",
                    error.localizedDescription()
                ))
            } else if granted.as_bool() {
                Ok(())
            } else {
                Err(anyhow!(
                    "通知权限已关闭，请在系统设置 → 通知中允许 Fay 通知；返回 Fay 后会重试未读任务的通知"
                ))
            };
            let _ = sender.try_send(result);
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &completion,
        );
        receiver.recv().await?
    }

    pub async fn submit(notice: &gpui_kit::SystemNotification) -> Result<()> {
        let content = content(notice);
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&notice.tag),
            &content,
            None,
        );
        let (sender, receiver) = async_channel::bounded(1);
        let completion = RcBlock::new(move |error: *mut NSError| {
            let result = match unsafe { error.as_ref() } {
                Some(error) => Err(anyhow!("{}", error.localizedDescription())),
                None => Ok(()),
            };
            let _ = sender.try_send(result);
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&completion));
        receiver.recv().await?
    }

    fn content(notice: &gpui_kit::SystemNotification) -> Retained<UNMutableNotificationContent> {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notice.title));
        content.setBody(&NSString::from_str(&notice.body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        content
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn native_task_notice_requests_a_sound_in_addition_to_its_banner() {
            let notice = gpui_kit::SystemNotification {
                tag: "sound-regression".into(),
                title: "任务 · 本轮已完成".into(),
                body: "点击返回会话。".into(),
                actions: vec![],
            };
            let content = content(&notice);
            assert_eq!(content.title().to_string(), notice.title.as_ref());
            assert_eq!(content.body().to_string(), notice.body.as_ref());
            assert!(
                content.sound().is_some(),
                "without a sound the system silently displays the task notice"
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use macos::{authorize, submit};

#[cfg(not(target_os = "macos"))]
pub(crate) async fn authorize() -> anyhow::Result<()> {
    anyhow::bail!("当前版本仅支持 macOS 系统通知")
}
#[cfg(not(target_os = "macos"))]
pub(crate) async fn submit(_: &SystemNotification) -> anyhow::Result<()> {
    anyhow::bail!("当前版本仅支持 macOS 系统通知")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn completed() -> Task {
        let mut task = Task::new(
            "通知目标".into(),
            "任务".into(),
            "/worktree".into(),
            fay::session::task::AgentKind::Claude,
            "claude".into(),
        );
        task.start();
        task.complete();
        task
    }
    #[test]
    fn authorization_wait_must_not_deliver_after_reading_or_archiving() {
        let mut task = completed();
        let ticket = Ticket::completed(&task);
        assert!(ticket.current(&task));
        task.acknowledge();
        assert!(!ticket.current(&task));
        task.archive(fay::session::task::Closure::Archived);
        assert!(!ticket.current(&task));
    }
    #[test]
    fn authorization_wait_must_not_deliver_a_previous_run() {
        let mut task = completed();
        let ticket = Ticket::completed(&task);
        task.start();
        task.complete();
        assert!(!ticket.current(&task));
    }
    #[test]
    fn history_metadata_does_not_cancel_an_unread_completion_waiting_for_authorization() {
        let mut task = completed();
        let ticket = Ticket::completed(&task);
        task.record_activity(task.last_activity_ms() + 1000);
        assert!(ticket.current(&task));
        task.transition(Status::Running);
        task.complete();
        assert!(!ticket.current(&task));
    }
    #[test]
    fn notice_retains_the_exact_conversation_identity_for_tab_navigation() {
        let task = completed();
        let ticket = Ticket::completed(&task);
        assert_eq!(
            ticket.notice().tag.as_ref(),
            format!("fay-task-{}", task.id())
        );
        assert_eq!(ticket.id, task.id());
    }

    #[test]
    fn a_completed_turn_does_not_claim_the_whole_task_is_finished() {
        let task = completed();
        assert_eq!(
            Ticket::completed(&task).notice().title.as_ref(),
            "通知目标 · 本轮已完成"
        );
    }

    #[test]
    fn waiting_notice_is_cancelled_by_reading_resuming_or_archiving() {
        let mut task = completed();
        task.transition(Status::Running);
        task.transition(Status::Waiting);
        let ticket = Ticket::waiting(&task);
        assert!(ticket.current(&task));
        assert_eq!(ticket.notice().title.as_ref(), "通知目标 · 等待授权");
        assert!(ticket.notice().body.contains("点击返回会话"));
        assert_eq!(ticket.notice().tag, Ticket::completed(&task).notice().tag);
        task.record_activity(task.last_activity_ms() + 1000);
        assert!(
            ticket.current(&task),
            "metadata updates must not discard a pending permission notice"
        );
        task.acknowledge();
        assert!(!ticket.current(&task));
        task.transition(Status::Running);
        assert!(!ticket.current(&task));
        task.transition(Status::Waiting);
        let newest = Ticket::waiting(&task);
        assert!(newest.current(&task));
        task.archive(fay::session::task::Closure::Archived);
        assert!(!newest.current(&task));
    }

    #[test]
    fn a_later_permission_request_cannot_reuse_a_previous_notice() {
        let mut task = completed();
        task.transition(Status::Running);
        task.transition(Status::Waiting);
        let first = Ticket::waiting(&task);
        task.transition(Status::Waiting);
        assert!(
            first.same_turn(&task),
            "duplicate waiting signals must share one notification"
        );
        task.transition(Status::Running);
        task.transition(Status::Waiting);
        assert!(!first.same_turn(&task));
        assert!(!first.current(&task));
        assert!(Ticket::waiting(&task).current(&task));
        task.complete();
        assert!(!Ticket::waiting(&task).current(&task));
    }
}
