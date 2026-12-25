//! 待办页：Meegle 待办、Slack 待办、会话和工作项的关联；规则都在 fay::workflow::todos
use crate::{Blocking, Fay, State, error};
use fay::{
    integrations::slack_todos::{SlackTodo, SlackWatch},
    mcp::slack::Slack,
    tracker::{ItemRef, TrackerKind, WorkItem, registry::Trackers},
    workflow::todos::{self, LinkIndex, LinkIntent, Notice},
};
use napi::bindgen_prelude::AsyncTask;
use napi_derive::napi;
use serde_json::{Value, json};
use std::{thread, time::Duration};

/// 关联的单子每张都要读一次 Meegle，隔这么久才查一遍关没关
const CLOSED_CHECK: Duration = Duration::from_secs(5 * 60);

/// 待办页的状态。工作项以 Meegle 为准，这里只放上次拉到的列表和进度
#[derive(Default)]
pub(crate) struct TodoState {
    pub(crate) trackers: Trackers,
    items: Vec<WorkItem>,
    fetched_ms: Option<i64>,
    refreshing: bool,
    error: Option<String>,
    pub(crate) index: LinkIndex,
    /// 正在为哪个会话建单；建单要调好几次命令，期间不允许再点一次
    creating_item: Option<String>,
    /// 正在读详情、准备开始会话的那一条，Slack 待办的 key 带 slack: 前缀
    starting: Option<String>,
    start_error: Option<String>,
    /// 新会话表单打开时预先选定的关联；提交时取走
    pending: Option<WorkItem>,
    declined: Option<ItemRef>,
    pending_slack: Option<SlackTodo>,
    slack: Vec<SlackTodo>,
    slack_watch: SlackWatch,
    slack_cli: bool,
}

fn notice_json(notice: Notice) -> String {
    json!({"title": notice.title, "body": notice.body}).to_string()
}

/// 带上 key：界面按它找待办、数关联，不用自己拼编号
fn with_key(value: impl serde::Serialize, key: String) -> Value {
    let mut value = serde_json::to_value(value).unwrap_or(Value::Null);
    value["key"] = Value::String(key);
    value
}

fn slack_json(todo: &SlackTodo) -> Value {
    let latest = todo.latest();
    json!({
        "key": todo.key,
        "place": todo.place,
        "source": todo.source,
        "thread": todo.thread.is_some(),
        "title": todo.title(),
        "author": latest.map(|message| message.author.clone()),
        "text": latest.map(|message| message.text.clone()),
        "permalink": latest.map(|message| message.permalink.clone()),
        "latestMs": todo.latest_ms(),
        "unhandled": todo.unhandled().count(),
    })
}

impl TodoState {
    pub(crate) fn new(trackers: Trackers) -> Self {
        Self {
            trackers,
            ..Default::default()
        }
    }

    pub(crate) fn json(&self, store: &fay::storage::store::Store) -> Value {
        let watch = &self.slack_watch;
        // 在项目管理工具里已经被删除的单，会话页标题栏标成已删除
        let closed = store.closed_items().unwrap_or_default();
        json!({
            "kind": "todos",
            "items": self.items.iter().map(|item| with_key(item, item.reference.key())).collect::<Vec<_>>(),
            "fetchedMs": self.fetched_ms,
            "refreshing": self.refreshing,
            "error": self.error,
            "starting": self.starting,
            "startError": self.start_error,
            "creatingItem": self.creating_item,
            "pending": self.pending.as_ref().map(|item| json!({"title": item.title, "tracker": item.reference.tracker.label()})),
            "pendingSlack": self.pending_slack.as_ref().map(|todo| todo.title()),
            "slack": self.slack.iter().map(slack_json).collect::<Vec<_>>(),
            "slackWatch": {
                "enabled": watch.enabled,
                "floor": watch.floor.is_some(),
                "syncedMs": watch.synced_ms,
                "error": watch.error,
                "live": watch.live,
                "liveError": watch.live_error,
            },
            "slackCli": self.slack_cli,
            "ready": !self.trackers.is_empty(),
            "meegle": self.trackers.get(TrackerKind::Meegle).is_some(),
            "site": store.tracker_site(TrackerKind::Meegle).ok().flatten(),
            "template": store.tracker_template(TrackerKind::Meegle).ok().flatten(),
            "linkCounts": self.index.counts,
            "links": self.index.by_task.iter().map(|(task, links)| {
                (task.clone(), links.iter().map(|link| {
                    let key = link.item.key();
                    let mut value = with_key(link, key.clone());
                    value["deleted"] = Value::Bool(closed.get(&key).is_some_and(|closed| closed.deleted));
                    value
                }).collect::<Value>())
            }).collect::<serde_json::Map<_, _>>(),
            "trackerLabels": TrackerKind::ALL.iter().map(|kind| (kind.key(), kind.label())).collect::<std::collections::BTreeMap<_, _>>(),
            "setup": todos::MEEGLE_SETUP,
        })
    }

    pub(crate) fn reload_slack(&mut self, store: &fay::storage::store::Store) {
        self.slack_watch = store.slack_watch().unwrap_or_default();
        self.slack = todos::open_slack_todos(store);
        self.slack_cli = Slack::detect().is_some();
    }

    /// 提交新会话时取走表单当时的关联意图
    pub(crate) fn take_intent(&mut self) -> LinkIntent {
        LinkIntent {
            pending: self.pending.take(),
            declined: self.declined.take(),
            slack: self.pending_slack.take(),
        }
    }
}

impl Fay {
    pub(crate) fn todos_changed(&self, state: &State) {
        Self::send(&self.emit, state.todo.json(&state.store));
    }

    /// 关联变了之后在后台重新建索引
    pub(crate) fn reload_links(&self) {
        let fay = self.handle_clone();
        thread::spawn(move || {
            let store = fay.lock().store.clone();
            let index = todos::link_index(&store);
            let mut state = fay.lock();
            state.todo.index = index;
            fay.todos_changed(&state);
        });
    }

    /// 新会话建好后：Slack 来源算处理完，关联来源待办和任务描述里贴的工作项链接
    pub(crate) fn link_new_conversation(
        &self,
        task_id: String,
        prompt: String,
        intent: LinkIntent,
    ) {
        let fay = self.handle_clone();
        thread::spawn(move || {
            let (store, trackers, known) = {
                let state = fay.lock();
                (
                    state.store.clone(),
                    state.todo.trackers.clone(),
                    state.todo.items.clone(),
                )
            };
            todos::link_new_conversation(&store, &trackers, &known, &task_id, &prompt, intent);
            let index = todos::link_index(&store);
            let mut state = fay.lock();
            state.todo.index = index;
            state.todo.reload_slack(&store);
            fay.todos_changed(&state);
        });
    }

    /// `check_closed` 为 true 时不管上次什么时候查过，都再查一遍关联的单子关没关
    pub(crate) fn refresh(&self, check_closed: bool) {
        let fay = self.handle_clone();
        let (store, trackers, before) = {
            let mut state = self.lock();
            if state.todo.refreshing || state.todo.trackers.is_empty() {
                return;
            }
            state.todo.refreshing = true;
            self.todos_changed(&state);
            let trackers = state.todo.trackers.clone();
            let before = todos::sites(&state.store, &trackers.kinds());
            (state.store.clone(), trackers, before)
        };
        thread::spawn(move || {
            let result = todos::refresh(&store, &trackers, &before);
            let index = todos::link_index(&store);
            let check = {
                let mut state = fay.lock();
                state.todo.refreshing = false;
                state.todo.index = index;
                if let Some(refreshed) = &result {
                    state.todo.error = refreshed.error.clone();
                    if let Some(items) = &refreshed.items {
                        state.todo.items = items.clone();
                        state.todo.fetched_ms = Some(refreshed.fetched_ms);
                    }
                }
                fay.todos_changed(&state);
                let due = check_closed
                    || state
                        .links_checked
                        .is_none_or(|at| at.elapsed() >= CLOSED_CHECK);
                due.then(|| {
                    state.links_checked = Some(std::time::Instant::now());
                    state
                        .views
                        .iter()
                        .filter(|view| !view.task.is_archived())
                        .map(|view| view.task.id().to_owned())
                        .collect()
                })
            };
            if let Some(open) = check {
                todos::refresh_closed(&store, &trackers, &open);
                fay.todos_changed(&fay.lock());
            }
            // 读取期间换了地址，用新地址再读一次
            if result.is_none() {
                fay.refresh(false);
            }
        });
    }
}

#[napi]
impl Fay {
    /// 当前待办页的完整状态，之后的变化以 kind 为 todos 的事件推送
    #[napi]
    pub fn todos(&self) -> String {
        let state = self.lock();
        state.todo.json(&state.store).to_string()
    }

    /// 打开待办页：先显示上次缓存的列表，再重新读取
    #[napi]
    pub fn open_todos(&self) {
        {
            let mut state = self.lock();
            if state.todo.fetched_ms.is_none() {
                let (items, fetched) =
                    todos::cached_todos(&state.store, &state.todo.trackers.kinds());
                if fetched.is_some() {
                    state.todo.items = items;
                    state.todo.fetched_ms = fetched;
                }
            }
            let store = state.store.clone();
            state.todo.reload_slack(&store);
            state.todo.index = todos::link_index(&store);
            self.todos_changed(&state);
        }
        self.refresh(false);
    }

    #[napi]
    pub fn refresh_todos(&self) {
        self.refresh(true);
    }

    /// 保存 Meegle 地址；地址格式不对或保存失败时抛出 {title, body}，地址存了但不能用时返回说明
    #[napi]
    pub fn set_tracker_site(&self, typed: String) -> napi::Result<Option<String>> {
        let origin = todos::parse_site(&typed).map_err(|notice| error(notice_json(notice)))?;
        let mut state = self.lock();
        let (trackers, notice) = todos::save_site(&state.store, origin.as_deref())
            .map_err(|notice| error(notice_json(notice)))?;
        // 换了地址，旧地址下的待办不再可信
        state.todo.items.clear();
        state.todo.fetched_ms = None;
        state.todo.error = None;
        state.todo.trackers = trackers;
        self.todos_changed(&state);
        drop(state);
        if notice.is_none() {
            self.refresh(true);
        }
        Ok(notice.map(notice_json))
    }

    /// 会话在等哪些 Slack 回复：每条等待的来源、链接、什么时候停，还有攒着没送的回复条数
    #[napi]
    pub fn slack_follow(&self, id: String) -> napi::Result<String> {
        let state = self.lock();
        let store = &state.store;
        let follow = store.slack_follow(&id).map_err(error)?.unwrap_or_default();
        let waits: Vec<Value> = follow
            .waits
            .iter()
            .map(|wait| {
                let requirement = wait.requirement.as_deref().map(|key| {
                    ItemRef::parse_key(key)
                        .and_then(|item| store.links_for_item(&item).ok()?.links.pop())
                        .map_or_else(|| key.to_owned(), |link| link.title)
                });
                json!({
                    "channel": wait.channel,
                    "postedTs": wait.posted_ts,
                    "place": wait.place,
                    "link": wait.link,
                    "requirement": requirement,
                    "expiresMs": wait.requirement.is_none().then_some(wait.expires_ms),
                })
            })
            .collect();
        Ok(json!({
            "enabled": store.slack_watch().map(|watch| watch.enabled).unwrap_or(false),
            "waits": waits,
            "queued": follow.queue.len() + follow.skipped,
        })
        .to_string())
    }

    /// 界面上点「停止关注」：不再等这一条；需求的讨论串记下来，之后同步也不加回来
    #[napi]
    pub fn stop_slack_follow(
        &self,
        id: String,
        channel: String,
        posted_ts: String,
    ) -> napi::Result<()> {
        let state = self.lock();
        fay::integrations::slack_follow::unregister(
            &state.store,
            &id,
            Some((&channel, &posted_ts)),
        )
        .map_err(error)?;
        Ok(())
    }

    /// 打开或关闭 Slack 监听；失败时抛出 {title, body}
    #[napi]
    pub fn set_slack_watch(&self, enable: bool) -> napi::Result<()> {
        let mut state = self.lock();
        todos::set_slack_watch(&state.store, enable)
            .map_err(|notice| error(notice_json(notice)))?;
        let store = state.store.clone();
        state.todo.reload_slack(&store);
        self.todos_changed(&state);
        Ok(())
    }

    #[napi]
    pub fn finish_slack_todo(&self, key: String) -> napi::Result<()> {
        let mut state = self.lock();
        let Some(todo) = state
            .todo
            .slack
            .iter()
            .find(|todo| todo.key == key)
            .cloned()
        else {
            return Ok(());
        };
        todos::finish_slack_todo(&state.store, &todo)
            .map_err(|notice| error(notice_json(notice)))?;
        let store = state.store.clone();
        state.todo.reload_slack(&store);
        self.todos_changed(&state);
        Ok(())
    }

    /// 读完整需求或讨论串，返回新会话表单要填的 {prompt, title}；读失败时返回 null，原因在 startError
    #[napi]
    pub fn start_from_todo(&self, key: String) -> napi::Result<AsyncTask<Blocking>> {
        let mut state = self.lock();
        if state.todo.starting.is_some() || state.creating > 0 {
            return Err(error("正在读取另一条待办，完成后再试。"));
        }
        state.todo.starting = Some(key.clone());
        state.todo.start_error = None;
        self.todos_changed(&state);
        let slack = key.strip_prefix("slack:").and_then(|slack_key| {
            state
                .todo
                .slack
                .iter()
                .find(|todo| todo.key == slack_key)
                .cloned()
        });
        let item = state
            .todo
            .items
            .iter()
            .find(|item| item.reference.key() == key)
            .cloned();
        let trackers = state.todo.trackers.clone();
        drop(state);
        let fay = self.handle_clone();
        Ok(Blocking::spawn(move || {
            let result = match (&slack, &item) {
                (Some(todo), _) => Ok(todos::start_from_slack(todo)),
                (None, Some(item)) => {
                    todos::start_from_todo(&trackers, item).map(|brief| (brief, item.title.clone()))
                }
                (None, None) => Err("这条待办已经不在列表里了。".to_owned()),
            };
            let mut state = fay.lock();
            if state.todo.starting.as_deref() == Some(key.as_str()) {
                state.todo.starting = None;
            }
            let reply = match result {
                Ok((prompt, title)) => json!({"prompt": prompt, "title": title}),
                Err(message) => {
                    state.todo.start_error = Some(message);
                    Value::Null
                }
            };
            fay.todos_changed(&state);
            Ok(reply.to_string())
        }))
    }

    /// 界面真的用读到的内容打开了新会话表单，才把这条待办记成待关联
    #[napi]
    pub fn hold_todo(&self, key: String) {
        let mut state = self.lock();
        if let Some(slack_key) = key.strip_prefix("slack:") {
            state.todo.pending_slack = state
                .todo
                .slack
                .iter()
                .find(|todo| todo.key == slack_key)
                .cloned();
        } else {
            state.todo.pending = state
                .todo
                .items
                .iter()
                .find(|item| item.reference.key() == key)
                .cloned();
        }
        self.todos_changed(&state);
    }

    /// 表单里的「取消关联」和「保留待办」；`all` 为 true 时清空全部，用在重新打开一张空表单
    #[napi]
    pub fn release_todo(&self, slack: bool, all: bool) {
        let mut state = self.lock();
        if all {
            drop(state.todo.take_intent());
        } else if slack {
            state.todo.pending_slack = None;
        } else {
            state.todo.declined = state.todo.pending.take().map(|item| item.reference);
        }
        self.todos_changed(&state);
    }

    /// 照需求模板在 Meegle 建单并关联到会话，返回 {title, body}
    #[napi]
    pub fn create_work_item(
        &self,
        id: String,
        title: String,
        description: String,
        template: String,
    ) -> napi::Result<AsyncTask<Blocking>> {
        let mut state = self.lock();
        if state.todo.creating_item.is_some() {
            return Err(error("上一张需求单还在创建中。"));
        }
        state.todo.creating_item = Some(id.clone());
        self.todos_changed(&state);
        let (store, trackers) = (state.store.clone(), state.todo.trackers.clone());
        drop(state);
        let fay = self.handle_clone();
        Ok(Blocking::spawn(move || {
            let notice =
                todos::create_work_item(&store, &trackers, &id, &title, &description, &template);
            let index = todos::link_index(&store);
            let mut state = fay.lock();
            state.todo.creating_item = None;
            state.todo.index = index;
            fay.todos_changed(&state);
            Ok(notice_json(notice))
        }))
    }

    #[napi]
    pub fn link_work_item(&self, id: String, url: String) -> AsyncTask<Blocking> {
        let state = self.lock();
        let (store, trackers) = (state.store.clone(), state.todo.trackers.clone());
        drop(state);
        let fay = self.handle_clone();
        Blocking::spawn(move || {
            let result = todos::link_work_item(&store, &trackers, &id, url.trim());
            fay.reload_links();
            result.map(|()| String::new())
        })
    }

    #[napi]
    pub fn unlink_work_item(&self, id: String, key: String) -> napi::Result<()> {
        let reference = ItemRef::parse_key(&key).ok_or_else(|| error("工作项编号不对"))?;
        let store = self.lock().store.clone();
        let result = store.unlink_work_item(&id, &reference);
        self.reload_links();
        result.map_err(|failure| error(format!("取消关联失败：{failure:#}")))
    }
}
