//! Await macOS authorization and report submission errors; GPUI retains the click delegate.
use fay::task::{Status, Task};
use gpui_kit::SystemNotification;

#[derive(Clone)]
pub(crate) struct Ticket {
    pub id: String,
    run: u64,
    epoch: u64,
    title: String,
    body: String,
}

impl Ticket {
    pub fn completed(task: &Task) -> Self {
        Self {
            id: task.id().to_owned(),
            run: task.run(),
            epoch: task.completion_epoch(),
            title: format!("{} · 已完成", task.title()),
            body: format!("{} 已完成本轮任务，点击返回会话。", task.agent().label()),
        }
    }

    pub fn current(&self, task: &Task) -> bool {
        self.same_turn(task) && task.status() == Status::Completed && task.is_unread()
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
        UNUserNotificationCenter,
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
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notice.title));
        content.setBody(&NSString::from_str(&notice.body));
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
            fay::task::AgentKind::Claude,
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
        task.archive(fay::task::Closure::Archived);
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
}
