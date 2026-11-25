//! 需求面板：需求、会话归属、之前待过的需求、会话之间的连线；规则都在 fay::workflow::board
use crate::{Blocking, Fay, State, error};
use fay::{
    storage::store::{Memory, Requirement, Store},
    tracker::{ItemRef, TrackerKind},
    workflow::board,
};
use napi::bindgen_prelude::AsyncTask;
use napi_derive::napi;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, thread};

pub(super) fn item(key: &str) -> napi::Result<ItemRef> {
    ItemRef::parse_key(key).ok_or_else(|| error("需求编号不对"))
}

/// 面板的完整数据；会话放进 Meegle 需求时还没有记忆的，这里按关联补一份
pub(crate) fn board_json(store: &Store) -> Value {
    let assignments = store.assignments().unwrap_or_default();
    for (task_id, key) in &assignments {
        let Some(reference) = ItemRef::parse_key(key) else {
            continue;
        };
        if store.memory(&reference).ok().flatten().is_none()
            && let Ok(Requirement::Linked(link)) = store.requirement(task_id)
        {
            let _ = store.ensure_memory(&Memory::new(link.item, &link.title, link.url));
        }
    }
    let requirements: Vec<Value> = store
        .memories()
        .unwrap_or_default()
        .into_iter()
        .filter(|memory| memory.archived_ms.is_none() && memory.deleted_ms.is_none())
        .map(|memory| {
            json!({
                "key": memory.item.key(),
                "local": memory.item.tracker == TrackerKind::Local,
                "source": memory.item.tracker.label(),
                "title": memory.title,
                "url": memory.url,
                "brief": memory.brief,
                "notes": memory.notes,
                "revision": memory.revision,
                "recentUntilMs": board::recent_until_ms(&memory),
                "stage": memory.stage,
                "finished": memory.finished_ms.is_some(),
                "text": board::memory_text(&memory),
            })
        })
        .collect();
    let current: BTreeMap<&str, &str> = assignments
        .iter()
        .map(|(task, key)| (task.as_str(), key.as_str()))
        .collect();
    let mut history: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for link in store
        .all_links()
        .map(|links| links.links)
        .unwrap_or_default()
    {
        let key = link.item.key();
        if current.get(link.task_id.as_str()) != Some(&key.as_str()) {
            history.entry(link.task_id.clone()).or_default().push(key);
        }
    }
    json!({
        "kind": "board",
        "requirements": requirements,
        "assignments": assignments.iter().map(|(task, key)| (task.clone(), Value::String(key.clone()))).collect::<Map<_, _>>(),
        "history": history,
        "channels": store.channels().unwrap_or_default(),
    })
}

/// 会话换了需求后马上更新要转发的需求讨论串，不等后台服务 30 秒一次的同步
pub(crate) fn sync_slack_threads(state: &State) {
    // 找不到的会话（已删除）也算归档，和后台服务的判断一致
    let archived = |id: &str| {
        !state
            .views
            .iter()
            .any(|view| view.task.id() == id && !view.task.is_archived())
    };
    let now_ms = fay::session::task::now_ms();
    if let Err(failure) =
        fay::integrations::slack_follow::sync_requirement_threads(&state.store, now_ms, archived)
    {
        eprintln!("没能更新需求的 Slack 讨论串：{failure:#}");
    }
}

impl Fay {
    pub(crate) fn board_changed(&self, state: &State) {
        Self::send(&self.emit, board_json(&state.store));
    }

    pub(super) fn conversation_moved(&self, state: &mut State, target: Option<ItemRef>) {
        state.todo.index = fay::workflow::todos::link_index(&state.store);
        sync_slack_threads(state);
        self.board_changed(state);
        self.todos_changed(state);
        if let Some(reference) = target.filter(|reference| reference.tracker != TrackerKind::Local)
        {
            let fay = self.handle_clone();
            thread::spawn(move || {
                let (store, trackers) = {
                    let state = fay.lock();
                    (state.store.clone(), state.todo.trackers.clone())
                };
                board::fill_brief(&store, &trackers, &reference);
                fay.board_changed(&fay.lock());
            });
        }
    }
}

#[napi]
impl Fay {
    /// 当前面板数据，之后的变化以 kind 为 board 的事件推送
    #[napi]
    pub fn board(&self) -> String {
        board_json(&self.lock().store).to_string()
    }

    /// 新建本地主题，返回它的编号
    #[napi]
    pub fn create_topic(&self, title: String, brief: String) -> napi::Result<String> {
        let state = self.lock();
        let memory = board::create_topic(&state.store, &title, &brief).map_err(error)?;
        self.board_changed(&state);
        Ok(memory.item.key())
    }

    #[napi]
    pub fn edit_requirement(&self, key: String, title: String, brief: String) -> napi::Result<()> {
        let state = self.lock();
        board::edit_memory(&state.store, &item(&key)?, &title, &brief).map_err(error)?;
        self.board_changed(&state);
        Ok(())
    }

    /// 收起本地主题，里面的会话回到自由区
    #[napi]
    pub fn archive_topic(&self, key: String) -> napi::Result<()> {
        let state = self.lock();
        board::archive_topic(&state.store, &item(&key)?).map_err(error)?;
        self.board_changed(&state);
        self.todos_changed(&state);
        Ok(())
    }

    /// 把会话放进一个需求；key 为 null 是放回自由区。Meegle 需求还没有底稿时在后台用需求描述补上
    #[napi]
    pub fn move_conversation(&self, id: String, key: Option<String>) -> napi::Result<()> {
        let target = key.as_deref().map(item).transpose()?;
        let mut state = self.lock();
        board::move_conversation(&state.store, &id, target.as_ref()).map_err(error)?;
        self.conversation_moved(&mut state, target);
        Ok(())
    }

    /// 打开面板时调用：后台去项目管理工具刷新需求的阶段，走完流程的标成已完成；5 分钟内刷新过就不再查
    #[napi]
    pub fn refresh_board(&self) {
        let (store, trackers) = {
            let mut state = self.lock();
            if state
                .board_checked
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(300))
            {
                return;
            }
            state.board_checked = Some(std::time::Instant::now());
            (state.store.clone(), state.todo.trackers.clone())
        };
        let fay = self.handle_clone();
        thread::spawn(move || {
            if board::refresh_status(&store, &trackers) {
                let state = fay.lock();
                fay.board_changed(&state);
                fay.todos_changed(&state);
            }
        });
    }

    /// 粘贴一张 Meegle 单的链接放上面板，返回它的编号
    #[napi]
    pub fn add_tracker_requirement(&self, url: String) -> AsyncTask<Blocking> {
        let (store, trackers) = {
            let state = self.lock();
            (state.store.clone(), state.todo.trackers.clone())
        };
        let fay = self.handle_clone();
        Blocking::spawn(move || {
            let memory = board::add_tracker_item(&store, &trackers, url.trim())?;
            fay.board_changed(&fay.lock());
            Ok(memory.item.key())
        })
    }
}
