//! 待办页的规则：Meegle 待办的缓存和刷新、Slack 待办、从待办开始会话、会话和工作项的关联
use crate::{
    integrations::slack_todos::SlackTodo,
    mcp::slack::Slack,
    session::task::now_ms,
    storage::store::{Closed, Store},
    tracker::{
        ItemRef, TrackerKind, WorkItem, WriteMode,
        link::{Link, LinkSource},
        meegle::{CreateUncertain, site_origin},
        registry::Trackers,
    },
};
use std::collections::{BTreeMap, HashSet};

pub const MEEGLE_SETUP: &str = "在「待办」页 Meegle 标题右侧点「Meegle 地址…」，填写你们团队的 Meegle 地址。还需要安装并登录 meegle 命令行工具：npm install -g @lark-project/meegle，然后运行 meegle auth login。";

/// 弹窗里给人看的一条结果：标题加正文
#[derive(Debug)]
pub struct Notice {
    pub title: &'static str,
    pub body: String,
}

impl Notice {
    fn new(title: &'static str, body: impl Into<String>) -> Self {
        Self {
            title,
            body: body.into(),
        }
    }
}

/// 会阻塞。上次拉到的待办，Meegle 慢的时候页面不至于空着；没有缓存时 fetched 为 None
pub fn cached_todos(store: &Store, kinds: &[TrackerKind]) -> (Vec<WorkItem>, Option<i64>) {
    let mut items = Vec::new();
    let mut fetched = None::<i64>;
    for kind in kinds {
        if let Ok(Some(snapshot)) = store.todo_snapshot(*kind) {
            items.extend(snapshot.items);
            fetched = Some(fetched.map_or(snapshot.fetched_ms, |at| at.min(snapshot.fetched_ms)));
        }
    }
    (items, fetched)
}

/// 各来源当前保存的地址；在拿到 `Trackers` 的同时记下，刷新时用来判断期间有没有换地址
pub fn sites(store: &Store, kinds: &[TrackerKind]) -> Vec<Option<String>> {
    kinds
        .iter()
        .map(|kind| store.tracker_site(*kind).ok().flatten())
        .collect()
}

/// 刷新的结果；`items` 为 None 时界面保留原来的列表（全部来源都失败了）
pub struct Refreshed {
    pub items: Option<Vec<WorkItem>>,
    pub fetched_ms: i64,
    pub error: Option<String>,
}

/// 会阻塞。从各个来源读待办并写缓存；`before` 是拿到 `trackers` 时的地址，期间换了地址返回 None，调用方应重新刷新
pub fn refresh(store: &Store, trackers: &Trackers, before: &[Option<String>]) -> Option<Refreshed> {
    let kinds = trackers.kinds();
    let todos = trackers.todos();
    // 读取期间换了地址，这批是旧团队的待办，界面和缓存都不要
    if sites(store, &kinds) != before {
        return None;
    }
    let now = now_ms();
    // 只保存成功的来源，失败的来源保留上一次的缓存
    let failed: Vec<_> = todos.failures.iter().map(|(kind, _)| *kind).collect();
    for kind in kinds.into_iter().filter(|kind| !failed.contains(kind)) {
        let items: Vec<_> = todos
            .items
            .iter()
            .filter(|item| item.reference.tracker == kind)
            .cloned()
            .collect();
        let _ = store.save_todo_snapshot(kind, &items, now);
    }
    let error = (!todos.failures.is_empty()).then(|| {
        todos
            .failures
            .iter()
            .map(|(kind, error)| format!("{} 读取失败：{error:#}", kind.label()))
            .collect::<Vec<_>>()
            .join("\n")
    });
    let keep = todos.failures.is_empty() || !todos.items.is_empty();
    Some(Refreshed {
        items: keep.then_some(todos.items),
        fetched_ms: now,
        error,
    })
}

/// 单子关了这么久就不再查；在这之前重新打开的能跟着恢复
const REOPEN_WINDOW_MS: i64 = 14 * 86_400_000;

/// 会阻塞。查没归档的会话关联的需求单是不是走完流程或被删除了；读不到的保持原样
pub fn refresh_closed(store: &Store, trackers: &Trackers, open: &HashSet<String>) {
    let (Ok(assignments), Ok(closed)) = (store.assignments(), store.closed_items()) else {
        return;
    };
    let keys: HashSet<String> = assignments
        .into_iter()
        .filter(|(task_id, _)| open.contains(task_id))
        .map(|(_, key)| key)
        .collect();
    let now = now_ms();
    for key in keys {
        if closed
            .get(&key)
            .is_some_and(|closed| closed.at_ms < now - REOPEN_WINDOW_MS)
        {
            continue;
        }
        let Some((item, tracker)) = ItemRef::parse_key(&key)
            .and_then(|item| Some((item.clone(), trackers.get(item.tracker)?)))
        else {
            continue;
        };
        let deleted = match tracker.item(&item) {
            Ok(detail) if !detail.finished => {
                let _ = store.set_item_closed(&item, None);
                continue;
            }
            Ok(_) => false,
            Err(error) if crate::tracker::is_not_found(&error) => true,
            Err(_) => continue,
        };
        let _ = store.set_item_closed(
            &item,
            Some(Closed {
                deleted,
                at_ms: now,
            }),
        );
    }
}

/// 填 Meegle 地址的输入框里：留空是删掉地址，也可以直接粘贴工作项链接，只取网站地址
pub fn parse_site(typed: &str) -> Result<Option<String>, Notice> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Ok(None);
    }
    site_origin(typed).map(Some).ok_or_else(|| {
        Notice::new(
            "Meegle 地址格式不对",
            format!("需要以 https:// 开头，例如 https://project.example.com。你填的是：{typed}"),
        )
    })
}

/// 保存地址后重新检测；返回新的来源，地址存了但命令行工具不能用时附带说明
pub fn save_site(
    store: &Store,
    origin: Option<&str>,
) -> Result<(Trackers, Option<Notice>), Notice> {
    store
        .set_tracker_site(TrackerKind::Meegle, origin)
        .map_err(|error| Notice::new("没能保存 Meegle 地址", format!("{error:#}")))?;
    let trackers = Trackers::detect(store);
    let notice =
        (origin.is_some() && trackers.is_empty()).then(|| Notice::new("地址已保存", MEEGLE_SETUP));
    Ok((trackers, notice))
}

/// 会阻塞。读完整需求，返回新会话的任务描述；失败时返回给人看的原因
pub fn start_from_todo(trackers: &Trackers, item: &WorkItem) -> Result<String, String> {
    let tracker = trackers
        .get(item.reference.tracker)
        .ok_or_else(|| format!("没有可用的 {}", item.reference.tracker.label()))?;
    tracker
        .item(&item.reference)
        .map(|detail| detail.brief())
        .map_err(|error| format!("读取「{}」失败：{error:#}", item.title))
}

/// 还没处理的 Slack 待办，最新的在前
pub fn open_slack_todos(store: &Store) -> Vec<SlackTodo> {
    let mut open: Vec<_> = store
        .slack_todos()
        .unwrap_or_default()
        .into_iter()
        .filter(SlackTodo::open)
        .collect();
    open.sort_by_key(|todo| std::cmp::Reverse(todo.latest_ms()));
    open
}

/// 只改数据库里的开关，后台服务几秒内读到后开始或停止同步
pub fn set_slack_watch(store: &Store, enable: bool) -> Result<(), Notice> {
    if enable && Slack::detect().is_none() {
        return Err(Notice::new(
            "没有找到 slackctl",
            "Slack 监听靠 slackctl 命令读取消息。先安装 slackctl，再运行 slackctl auth import-desktop 登录。",
        ));
    }
    store
        .set_slack_watch(enable)
        .map_err(|error| Notice::new("没能切换 Slack 监听", format!("{error:#}")))
}

/// 移出待办；这条待办有新消息时会自动回来
pub fn finish_slack_todo(store: &Store, todo: &SlackTodo) -> Result<(), Notice> {
    let Some(latest) = todo.latest() else {
        return Ok(());
    };
    store
        .handle_slack_todo(&todo.key, &latest.ts, now_ms())
        .map_err(|error| Notice::new("没能把这条消息标为完成", format!("{error:#}")))
}

/// 会阻塞。新会话表单要填的任务描述和名称：讨论串先读完整内容，读不到就用收到的那几条
pub fn start_from_slack(todo: &SlackTodo) -> (String, String) {
    let thread = todo
        .thread
        .as_ref()
        .and_then(|_| todo.latest())
        .and_then(|message| Slack::detect()?.read_thread(&message.permalink).ok());
    let title: String = todo.title().chars().take(40).collect();
    (todo.brief(thread.as_deref()), title)
}

/// 提交新会话那一刻确定的关联意图，之后表单怎么变都不影响这一次
#[derive(Default)]
pub struct LinkIntent {
    /// 从这条待办开始的会话
    pub pending: Option<WorkItem>,
    /// 用户在表单里取消关联的那一条：预填的需求里带着它的链接，识别链接时要跳过它
    pub declined: Option<ItemRef>,
    /// 会话建好后算处理完的 Slack 待办
    pub slack: Option<SlackTodo>,
}

impl LinkIntent {
    /// 从待办开始的会话已经关联了那条需求，不需要再建单
    pub fn started_from_todo(&self) -> bool {
        self.pending.is_some()
    }
}

/// 会阻塞。新会话建好后：Slack 来源算处理完，关联来源待办，再识别任务描述里贴的工作项链接
pub fn link_new_conversation(
    store: &Store,
    trackers: &Trackers,
    known: &[WorkItem],
    task_id: &str,
    prompt: &str,
    intent: LinkIntent,
) {
    let LinkIntent {
        pending,
        declined,
        slack,
    } = intent;
    if let Some(todo) = slack {
        let _ = finish_slack_todo(store, &todo);
    }
    if let Some(item) = &pending {
        let _ = store.link_work_item(&Link::new(task_id, item, LinkSource::Todo));
    }
    if trackers.is_empty() {
        return;
    }
    let known: BTreeMap<String, &WorkItem> = known
        .iter()
        .map(|item| (item.reference.key(), item))
        .collect();
    // 链接解析不了（比如没有权限）不影响会话本身，这里只关联能确认的
    for reference in trackers
        .detect_refs(prompt)
        .refs
        .into_iter()
        .filter(|reference| Some(reference) != declined.as_ref())
    {
        let item = known
            .get(&reference.key())
            .map(|item| (*item).clone())
            .unwrap_or_else(|| untitled(reference));
        let _ = store.link_work_item(&Link::new(task_id, &item, LinkSource::Url));
    }
}

/// 任务描述里贴的链接不一定在待办列表里，先用单号当标题，看板以后再补全
fn untitled(reference: ItemRef) -> WorkItem {
    WorkItem {
        title: reference.id.clone(),
        reference,
        space_name: None,
        kind: None,
        stage: None,
        due: None,
        url: None,
    }
}

/// 关联按两个方向建好索引：待办页按工作项数会话，会话页按会话列出工作项
#[derive(Default)]
pub struct LinkIndex {
    pub counts: BTreeMap<String, usize>,
    pub by_task: BTreeMap<String, Vec<Link>>,
}

/// 会阻塞。数据库里的关联是唯一真值，这里只是界面用的索引
pub fn link_index(store: &Store) -> LinkIndex {
    let mut index = LinkIndex::default();
    if let Ok(links) = store.all_links() {
        for link in links.links {
            *index.counts.entry(link.item.key()).or_insert(0) += 1;
            index
                .by_task
                .entry(link.task_id.clone())
                .or_default()
                .push(link);
        }
    }
    index
}

/// 会阻塞。照需求模板在 Meegle 建一张单并关联到会话；单建好后本地的几步失败只算提醒
pub fn create_work_item(
    store: &Store,
    trackers: &Trackers,
    task_id: &str,
    title: &str,
    description: &str,
    template_url: &str,
) -> Notice {
    let result = (|| -> anyhow::Result<(WorkItem, Vec<String>)> {
        let tracker = trackers
            .get(TrackerKind::Meegle)
            .ok_or_else(|| anyhow::anyhow!("{MEEGLE_SETUP}"))?;
        let template = tracker
            .resolve_url(template_url)?
            .ok_or_else(|| anyhow::anyhow!("这不是当前 Meegle 租户的工作项链接：{template_url}"))?;
        // Meegle 的演练模式不做服务端校验，必填字段不全只会在真建时报错，报错原样给用户看
        // 这里没有 agent 分析需求涉及哪些角色，所以不设角色，提醒用户去 Meegle 上补
        let created =
            tracker.create_from_template(&template, title, description, &[], WriteMode::Execute)?;
        let item = created
            .item
            .ok_or_else(|| anyhow::anyhow!("Meegle 没有返回新建的工作项"))?;
        let mut warnings = created.warnings;
        if let Err(error) = store.link_work_item(&Link::new(task_id, &item, LinkSource::Created)) {
            warnings.push(format!("没能把单关联到会话：{error:#}"));
        }
        let _ = store.set_tracker_template(TrackerKind::Meegle, template_url);
        Ok((item, warnings))
    })();
    match result {
        Ok((item, warnings)) if warnings.is_empty() => Notice::new("已在 Meegle 建单", item.title),
        Ok((item, warnings)) => Notice::new(
            "单已建好，有一步没完成",
            format!("{}\n\n{}", item.title, warnings.join("\n")),
        ),
        Err(error) if error.downcast_ref::<CreateUncertain>().is_some() => {
            Notice::new("建单结果不确定", format!("{error:#}"))
        }
        Err(error) => Notice::new("建单失败", format!("{error:#}")),
    }
}

/// 会阻塞。把一张已有的单关联到会话，粘贴链接即可
pub fn link_work_item(
    store: &Store,
    trackers: &Trackers,
    task_id: &str,
    url: &str,
) -> anyhow::Result<()> {
    let detected = trackers.detect_refs(url);
    if let Some((_, error)) = detected.failures.into_iter().next() {
        return Err(error);
    }
    let reference = detected
        .refs
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("没有识别出工作项链接：{url}"))?;
    let tracker = trackers
        .get(reference.tracker)
        .ok_or_else(|| anyhow::anyhow!("没有可用的 {}", reference.tracker.label()))?;
    let item = tracker.item(&reference)?.item;
    store.link_work_item(&Link::new(task_id, &item, LinkSource::Manual))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::slack_todos::{SlackMessage, Source};
    use crate::tracker::ItemRef;

    fn item(id: &str) -> WorkItem {
        WorkItem {
            reference: ItemRef::new(TrackerKind::Meegle, "p_demo", id),
            title: format!("需求 {id}"),
            space_name: None,
            kind: None,
            stage: None,
            due: None,
            url: None,
        }
    }

    #[test]
    fn an_empty_site_removes_the_address_and_a_bad_one_says_what_was_typed() {
        assert!(parse_site("  ").unwrap().is_none());
        let notice = parse_site("project.example.com").err().unwrap();
        assert!(notice.body.contains("project.example.com"));
    }

    #[test]
    fn starting_from_a_todo_links_it_and_finishes_its_slack_source() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let todo = item("1001");
        link_new_conversation(
            &store,
            &Trackers::default(),
            &[],
            "task-1",
            "任务",
            LinkIntent {
                pending: Some(todo.clone()),
                ..Default::default()
            },
        );
        let index = link_index(&store);
        assert_eq!(index.counts.get(&todo.reference.key()), Some(&1));
        assert_eq!(index.by_task["task-1"][0].source, LinkSource::Todo);
    }

    #[test]
    fn a_slack_todo_without_a_thread_starts_from_the_messages_it_received() {
        let todo = SlackTodo {
            key: "C1".into(),
            place: "私信".into(),
            source: Source::Direct,
            thread: None,
            messages: vec![SlackMessage {
                ts: "1794992703.599849".into(),
                author: "同事".into(),
                text: "帮忙看下登录页\n第二行".into(),
                permalink: "https://slack.example.com/p1".into(),
            }],
            handled: None,
        };
        let (brief, title) = start_from_slack(&todo);
        assert_eq!(title, "同事：帮忙看下登录页");
        assert!(brief.contains("同事：帮忙看下登录页\n第二行"));
    }
}
