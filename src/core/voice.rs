//! 按住说话：用系统语音识别把中文转成文字，只在本机识别，音频不离开这台电脑

/// 识别过程中陆续送回界面的结果
pub enum Heard {
    Partial(String),
    Final(String),
    Failed(String),
}

#[cfg(target_os = "macos")]
mod macos {
    use super::Heard;
    use anyhow::{Context, Result, anyhow, ensure};
    use block2::RcBlock;
    use objc2::{AnyThread, rc::Retained, runtime::Bool};
    use objc2_avf_audio::{AVAudioApplication, AVAudioEngine, AVAudioPCMBuffer, AVAudioTime};
    use objc2_foundation::{NSBundle, NSError, NSLocale, NSString};
    use objc2_speech::{
        SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask,
        SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus,
    };
    use std::ptr::NonNull;

    /// 没写用途说明就请求权限，系统会直接结束进程，所以先确认是从打包后的 Fay.app 启动的
    pub async fn authorize() -> Result<()> {
        let bundle = NSBundle::mainBundle();
        for key in [
            "NSSpeechRecognitionUsageDescription",
            "NSMicrophoneUsageDescription",
        ] {
            ensure!(
                bundle
                    .objectForInfoDictionaryKey(&NSString::from_str(key))
                    .is_some(),
                "语音输入需要从打包后的 Fay.app 启动"
            );
        }
        let status = unsafe { SFSpeechRecognizer::authorizationStatus() };
        let status = if status == SFSpeechRecognizerAuthorizationStatus::NotDetermined {
            let (sender, receiver) = async_channel::bounded(1);
            let handler = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
                let _ = sender.try_send(status);
            });
            unsafe { SFSpeechRecognizer::requestAuthorization(&handler) };
            receiver.recv().await?
        } else {
            status
        };
        ensure!(
            status == SFSpeechRecognizerAuthorizationStatus::Authorized,
            "语音识别权限已关闭，请在系统设置 → 隐私与安全性 → 语音识别里允许 Fay"
        );
        // 旧系统没有这个接口，开始录音时系统会自己弹出麦克风授权
        if objc2::available!(macos = 14.0) {
            let (sender, receiver) = async_channel::bounded(1);
            let handler = RcBlock::new(move |granted: Bool| {
                let _ = sender.try_send(granted.as_bool());
            });
            unsafe { AVAudioApplication::requestRecordPermissionWithCompletionHandler(&handler) };
            ensure!(
                receiver.recv().await?,
                "麦克风权限已关闭，请在系统设置 → 隐私与安全性 → 麦克风里允许 Fay"
            );
        }
        Ok(())
    }

    /// 一次录音；只能在主线程上创建和结束
    pub struct Session {
        engine: Retained<AVAudioEngine>,
        request: Retained<SFSpeechAudioBufferRecognitionRequest>,
        task: Retained<SFSpeechRecognitionTask>,
        _recognizer: Retained<SFSpeechRecognizer>,
    }

    impl Session {
        pub fn start(heard: async_channel::Sender<Heard>) -> Result<Self> {
            let locale =
                NSLocale::initWithLocaleIdentifier(NSLocale::alloc(), &NSString::from_str("zh-CN"));
            let recognizer =
                unsafe { SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &locale) }
                    .context("这台电脑不支持中文语音识别")?;
            // 不支持本机识别时宁可报错，也不能悄悄把录音交给 Apple 的服务器
            ensure!(
                unsafe { recognizer.supportsOnDeviceRecognition() },
                "这台电脑还不能在本机识别中文，请在系统设置 → 键盘 → 听写里添加中文"
            );
            ensure!(
                unsafe { recognizer.isAvailable() },
                "系统语音识别暂时不可用，稍后再试"
            );
            let request = unsafe { SFSpeechAudioBufferRecognitionRequest::new() };
            unsafe {
                request.setShouldReportPartialResults(true);
                request.setRequiresOnDeviceRecognition(true);
                request.setAddsPunctuation(true);
            }
            let engine = unsafe { AVAudioEngine::new() };
            let input = unsafe { engine.inputNode() };
            let format = unsafe { input.outputFormatForBus(0) };
            // 没有麦克风时格式是 0 声道，这时安装录音回调会抛出 Objective-C 异常直接让 App 退出
            ensure!(
                unsafe { format.channelCount() } > 0 && unsafe { format.sampleRate() } > 0.,
                "没有找到可用的麦克风"
            );
            let tap_request = request.clone();
            // 系统在录音线程上调用这个回调，appendAudioPCMBuffer 本来就是给这种用法准备的
            let tap = RcBlock::new(
                move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| unsafe {
                    tap_request.appendAudioPCMBuffer(buffer.as_ref());
                },
            );
            unsafe {
                input.installTapOnBus_bufferSize_format_block(
                    0,
                    1024,
                    Some(&format),
                    RcBlock::as_ptr(&tap),
                );
                engine.prepare();
            }
            if let Err(error) = unsafe { engine.startAndReturnError() } {
                unsafe { input.removeTapOnBus(0) };
                return Err(anyhow!("无法打开麦克风：{}", error.localizedDescription()));
            }
            let handler = RcBlock::new(
                move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
                    // 这两个对象只在回调期间有效
                    if let Some(result) = unsafe { result.as_ref() } {
                        let text = unsafe { result.bestTranscription().formattedString() };
                        let text = text.to_string();
                        let _ = heard.try_send(if unsafe { result.isFinal() } {
                            Heard::Final(text)
                        } else {
                            Heard::Partial(text)
                        });
                    } else if let Some(error) = unsafe { error.as_ref() } {
                        let _ =
                            heard.try_send(Heard::Failed(error.localizedDescription().to_string()));
                    }
                },
            );
            let task =
                unsafe { recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler) };
            Ok(Self {
                engine,
                request,
                task,
                _recognizer: recognizer,
            })
        }

        fn stop_recording(&self) {
            unsafe {
                self.engine.stop();
                self.engine.inputNode().removeTapOnBus(0);
            }
        }

        /// 停止录音；最终结果之后通过 Heard::Final 送回
        pub fn finish(&self) {
            self.stop_recording();
            unsafe { self.request.endAudio() };
        }

        pub fn cancel(&self) {
            self.stop_recording();
            unsafe { self.task.cancel() };
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            self.cancel();
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos::{Session, authorize};

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn an_unpackaged_build_refuses_before_asking_for_permission() {
        // 测试程序没有 Info.plist；真的去请求权限的话系统会直接结束这个进程
        let mut authorize = std::pin::pin!(super::authorize());
        let polled = authorize
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        let std::task::Poll::Ready(Err(error)) = polled else {
            panic!("没有 Info.plist 时应当在请求权限之前就返回错误");
        };
        assert!(error.to_string().contains("打包后的 Fay.app"), "{error}");
    }
}

#[cfg(not(target_os = "macos"))]
pub async fn authorize() -> anyhow::Result<()> {
    anyhow::bail!("当前版本仅支持 macOS 语音输入")
}

#[cfg(not(target_os = "macos"))]
pub struct Session;

#[cfg(not(target_os = "macos"))]
impl Session {
    pub fn start(_: async_channel::Sender<Heard>) -> anyhow::Result<Self> {
        anyhow::bail!("当前版本仅支持 macOS 语音输入")
    }
    pub fn finish(&self) {}
    pub fn cancel(&self) {}
}
