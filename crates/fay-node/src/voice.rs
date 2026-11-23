//! 按住说话：系统语音识别在本机把中文转成文字；录音会话只能在主线程上创建和结束
use crate::{Blocking, Fay, error};
use fay::voice::{self, Heard, Session};
use napi::bindgen_prelude::AsyncTask;
use napi_derive::napi;
use serde_json::json;
use std::{
    cell::RefCell,
    future::Future,
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    thread::{self, Thread},
};

thread_local! {
    /// Electron 主进程的 JS 就跑在 macOS 主线程上，会话放在这里，不会被别的线程碰到
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// 在当前线程上等一个 future 完成；授权回调由系统在别的队列上调用
fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
            return output;
        }
        thread::park();
    }
}

#[napi]
impl Fay {
    /// 请求语音识别和麦克风权限；没有权限或不是从打包后的应用启动时抛出原因
    #[napi]
    pub fn voice_authorize(&self) -> AsyncTask<Blocking> {
        Blocking::spawn(|| block_on(voice::authorize()).map(|()| String::new()))
    }

    /// 开始录音；识别结果以 {kind: "voice", id, partial | final | failed} 推送，`id` 用来认出是哪一次
    #[napi]
    pub fn voice_start(&self, id: u32) -> napi::Result<()> {
        let (heard, received) = async_channel::unbounded();
        let session = Session::start(heard).map_err(|failure| error(format!("{failure:#}")))?;
        SESSION.with(|slot| *slot.borrow_mut() = Some(session));
        let emit = self.emit.clone();
        thread::spawn(move || {
            while let Ok(heard) = received.recv_blocking() {
                let event = match heard {
                    Heard::Partial(text) => json!({"kind": "voice", "id": id, "partial": text}),
                    Heard::Final(text) => json!({"kind": "voice", "id": id, "final": text}),
                    Heard::Failed(reason) => json!({"kind": "voice", "id": id, "failed": reason}),
                };
                Fay::send(&emit, event);
            }
        });
        Ok(())
    }

    /// 停止录音，最终结果随后推送
    #[napi]
    pub fn voice_finish(&self) {
        SESSION.with(|slot| {
            if let Some(session) = slot.borrow().as_ref() {
                session.finish();
            }
        });
    }

    /// 放弃这一次：结束录音和识别
    #[napi]
    pub fn voice_cancel(&self) {
        SESSION.with(|slot| drop(slot.borrow_mut().take()));
    }
}
