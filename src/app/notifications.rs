//! Await macOS authorization and report submission errors; GPUI retains the click delegate.
use gpui_kit::SystemNotification;

pub(crate) use fay::workflow::notice::Ticket;

pub(crate) fn system_notice(ticket: &Ticket) -> SystemNotification {
    SystemNotification {
        tag: ticket.tag().into(),
        title: ticket.title().to_owned().into(),
        body: ticket.body().to_owned().into(),
        actions: vec![],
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
