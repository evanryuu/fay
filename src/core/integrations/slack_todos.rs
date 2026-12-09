//! @我的 Slack 消息和发给我的私信变成待办：实时消息和定时搜索的结果都在这里合并进数据库
use crate::{
    mcp::slack::{Slack, SlackUser, parse_permalink},
    storage::store::Store,
};
use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// 没有实时连接时两次搜索之间隔多久
pub const INTERVAL: Duration = Duration::from_secs(2 * 60);
/// 第一次开启监听时只收最近一天的消息，免得把几个月前的提及都变成待办
const FIRST_WINDOW: u64 = 24 * 60 * 60;
/// 每次搜索最多取这么多条，结果按时间从新到旧；slackctl 传更大的数会退回 20 条
const SEARCH_LIMIT: usize = 100;
/// 实时连接正常时，搜索只用来兜底补漏，间隔可以拉长
pub const BACKFILL_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// 一条待办最多留这么多条消息，更早的到 Slack 里看
const KEEP_MESSAGES: usize = 20;
const DAY: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackMessage {
    /// Slack 的消息时间戳，例如 `1794992703.599849`，同一个频道里唯一
    pub ts: String,
    pub author: String,
    pub text: String,
    pub permalink: String,
}

/// 和 Slack「动态」页一样按来源分组，应用通知不和真人的消息混在一起
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Mention,
    Direct,
    App,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackTodo {
    /// 频道加讨论串起点；私信里不在讨论串中的消息按频道合成一条
    pub key: String,
    /// 「#频道名」「私信」或「群私信」
    pub place: String,
    #[serde(default)]
    pub source: Source,
    /// 讨论串起点；没有时这条待办是一段私信
    #[serde(default)]
    pub thread: Option<String>,
    /// 旧的在前
    pub messages: Vec<SlackMessage>,
    /// 这个时间戳及以前的消息已经处理过
    #[serde(default)]
    pub handled: Option<String>,
}

impl SlackTodo {
    pub fn latest(&self) -> Option<&SlackMessage> {
        self.messages.last()
    }

    /// 有比上次处理更新的消息
    pub fn open(&self) -> bool {
        self.unhandled().next().is_some()
    }

    pub fn unhandled(&self) -> impl Iterator<Item = &SlackMessage> {
        self.messages.iter().filter(|message| {
            self.handled
                .as_deref()
                .is_none_or(|handled| later(&message.ts, handled))
        })
    }

    /// 最新一条消息的「发送人：第一行」
    pub fn title(&self) -> String {
        self.latest().map_or_else(String::new, |message| {
            let line = message.text.lines().find(|l| !l.trim().is_empty());
            format!("{}：{}", message.author, line.unwrap_or("").trim())
        })
    }

    pub fn latest_ms(&self) -> i64 {
        self.latest().map_or(0, |message| {
            let (seconds, micros) = parse_ts(&message.ts);
            (seconds * 1000 + micros / 1000) as i64
        })
    }

    /// 交给 Agent 的任务描述；`thread` 是读到的整个讨论串，读不到时用收到的这几条
    pub fn brief(&self, thread: Option<&str>) -> String {
        let mut text = format!("# {}\n", self.title());
        if let Some(message) = self.latest() {
            text.push_str(&format!("\nSlack {}：{}\n", self.place, message.permalink));
        }
        text.push('\n');
        match thread.map(str::trim).filter(|thread| !thread.is_empty()) {
            Some(thread) => text.push_str(thread),
            None => {
                let lines: Vec<String> = self
                    .unhandled()
                    .map(|m| format!("{}：{}", m.author, m.text))
                    .collect();
                text.push_str(&lines.join("\n"));
            }
        }
        text.push('\n');
        text
    }
}

/// 监听开关和上一次同步的结果，界面和后台服务都读这一份
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlackWatch {
    pub enabled: bool,
    /// 早于这个时间戳的消息不收；开启监听时清空，第一次同步时定下来
    pub floor: Option<String>,
    /// 上一次成功同步的时间
    pub synced_ms: Option<i64>,
    /// 上一次同步失败的原因，成功后清空
    pub error: Option<String>,
    /// 实时连接正连着
    pub live: bool,
    /// 实时连接用不了的原因，这时退回定时搜索
    pub live_error: Option<String>,
}

/// 后台服务持有一个，跨轮次记住查过的用户，不用每次重新查名字
#[derive(Default)]
pub struct Watcher {
    pub(crate) people: HashMap<String, SlackUser>,
}

impl Watcher {
    /// 搜一次并写库；成功和失败都记进监听状态
    pub fn run_once(&mut self, store: &Store) -> Result<()> {
        let now = now_seconds();
        let result = Slack::detect()
            .ok_or_else(|| anyhow!("没有找到 slackctl 命令"))
            .and_then(|slack| sync(&slack, store, now, &mut self.people));
        store.record_slack_sync(
            now as i64 * 1000,
            result.as_ref().err().map(|e| format!("{e:#}")).as_deref(),
        )?;
        result
    }
}

fn sync(
    slack: &Slack,
    store: &Store,
    now: u64,
    people: &mut HashMap<String, SlackUser>,
) -> Result<()> {
    let watch = store.slack_watch()?;
    let floor = match watch.floor {
        Some(floor) => floor,
        None => {
            let floor = format!("{}.000000", now.saturating_sub(FIRST_WINDOW));
            store.set_slack_floor(&floor)?;
            floor
        }
    };
    let synced = watch.synced_ms.map_or(0, |ms| (ms / 1000).max(0) as u64);
    let since = parse_ts(&floor).0.max(synced.saturating_sub(DAY));
    // Slack 的 after: 只认日期、不含当天，还按工作区时区算，所以多往前推两天，重复的消息合并时会去掉
    let after = date(since.saturating_sub(2 * DAY));
    let me = slack.identity()?.id;
    let mut hits = Vec::new();
    for query in [
        format!("<@{me}> after:{after}"),
        format!("to:me after:{after}"),
        format!("from:me after:{after}"),
    ] {
        for value in slack.search(&query, SEARCH_LIMIT)? {
            hits.extend(hit(&value, &me));
        }
    }
    hits.retain(|hit| later(&hit.message.ts, &floor));
    apply(slack, store, now, people, hits).map(drop)
}

/// 查发送人的名字、并进待办、按自己的回复标记处理进度，再写库；返回有没有待办变了
pub(crate) fn apply(
    slack: &Slack,
    store: &Store,
    now: u64,
    people: &mut HashMap<String, SlackUser>,
    hits: Vec<Hit>,
) -> Result<bool> {
    let (replies, mut hits): (Vec<_>, Vec<_>) = hits.into_iter().partition(|hit| hit.mine);
    // 搜索结果只有登录名，机器人连登录名都没有；查不到的下一轮再查，查到后 merge 会补正已存的待办
    for hit in hits.iter_mut().filter(|hit| !hit.user.is_empty()) {
        if !people.contains_key(&hit.user)
            && let Some(user) = slack.user(&hit.user)
        {
            people.insert(hit.user.clone(), user);
        }
        if let Some(user) = people.get(&hit.user) {
            hit.message.author = user.name.clone();
            hit.app |= user.bot;
            hit.known = true;
        }
    }
    let mut todos = store.slack_todos()?;
    let mut changed = merge(&mut todos, hits);
    for key in answer(&mut todos, &replies) {
        if !changed.contains(&key) {
            changed.push(key);
        }
    }
    let changed: Vec<_> = todos
        .into_iter()
        .filter(|todo| changed.contains(&todo.key))
        .collect();
    if changed.is_empty() {
        return Ok(false);
    }
    store.save_slack_todos(&changed, now as i64 * 1000)?;
    Ok(true)
}

pub(crate) struct Hit {
    pub(crate) key: String,
    pub(crate) place: String,
    thread: Option<String>,
    user: String,
    /// 自己发的消息不进待办，只用来判断对方的消息有没有回复过
    pub(crate) mine: bool,
    direct: bool,
    pub(crate) app: bool,
    /// 发送人查到了真实姓名和是不是机器人
    known: bool,
    pub(crate) message: SlackMessage,
}

/// 搜索结果和实时事件统一成这个样子，再决定归到哪条待办
pub(crate) struct Found<'a> {
    pub channel: &'a str,
    /// 频道名；群私信是 `mpdm-` 开头的内部名
    pub channel_name: &'a str,
    pub ts: &'a str,
    /// 讨论串起点；不在讨论串里的消息就是它自己的时间戳
    pub root: String,
    pub user: &'a str,
    pub user_name: Option<&'a str>,
    /// 机器人或应用发的，例如带 bot_id 的消息
    pub bot: bool,
    pub text: &'a str,
    pub permalink: String,
}

/// 一条搜索结果归到哪条待办
fn hit(value: &Value, me: &str) -> Option<Hit> {
    let permalink = value["permalink"].as_str()?;
    classify(
        Found {
            channel: value["channel_id"].as_str().filter(|c| !c.is_empty())?,
            channel_name: value["channel_name"].as_str().unwrap_or_default(),
            ts: value["ts"].as_str().filter(|ts| !ts.is_empty())?,
            root: parse_permalink(permalink)?.root,
            user: value["user"].as_str().unwrap_or_default(),
            user_name: value["user_name"].as_str(),
            bot: false,
            text: value["text"].as_str().unwrap_or_default(),
            permalink: permalink.to_string(),
        },
        me,
    )
}

pub(crate) fn classify(found: Found, me: &str) -> Option<Hit> {
    let Found {
        channel,
        channel_name: name,
        ts,
        root,
        user,
        user_name,
        bot,
        text,
        permalink,
    } = found;
    if channel.is_empty() || ts.is_empty() {
        return None;
    }
    let group = name.starts_with("mpdm-");
    let direct = channel.starts_with('D') || group;
    let place = if group {
        "群私信".to_string()
    } else if direct {
        "私信".to_string()
    } else if name.is_empty() {
        // 实时消息来自刚加入、还没取到名字的频道
        "频道".to_string()
    } else {
        format!("#{name}")
    };
    let (key, thread) = if direct && root == ts {
        (channel.to_string(), None)
    } else {
        (format!("{channel}:{root}"), Some(root))
    };
    let author = user_name
        .filter(|name| !name.is_empty())
        .unwrap_or(if user.is_empty() { "应用" } else { user });
    Some(Hit {
        key,
        place,
        thread,
        user: user.to_string(),
        mine: user == me,
        direct,
        // 没有用户 ID 的消息只可能是集成或机器人发的
        app: bot || user.is_empty(),
        known: false,
        message: SlackMessage {
            ts: ts.to_string(),
            author: author.to_string(),
            text: plain(text, me),
            permalink,
        },
    })
}

/// 把搜索结果并进已有待办，返回有新消息的那些待办的 key
fn merge(todos: &mut Vec<SlackTodo>, mut hits: Vec<Hit>) -> Vec<String> {
    hits.sort_by_key(|hit| parse_ts(&hit.message.ts));
    let mut changed = Vec::new();
    for hit in hits {
        let ix = match todos.iter().position(|todo| todo.key == hit.key) {
            Some(ix) => ix,
            None => {
                let source = if hit.app {
                    Source::App
                } else if hit.direct {
                    Source::Direct
                } else {
                    Source::Mention
                };
                todos.push(SlackTodo {
                    key: hit.key.clone(),
                    place: hit.place,
                    source,
                    thread: hit.thread,
                    messages: Vec::new(),
                    handled: None,
                });
                todos.len() - 1
            }
        };
        let todo = &mut todos[ix];
        // 裁掉的旧消息每次都会被搜回来，不跳过的话这条待办每轮都算有变化
        let trimmed = todo.messages.len() >= KEEP_MESSAGES
            && todo
                .messages
                .first()
                .is_some_and(|first| later(&first.ts, &hit.message.ts));
        if trimmed {
            continue;
        }
        if let Some(saved) = todo.messages.iter_mut().find(|m| m.ts == hit.message.ts) {
            // 上一轮查名字失败时存的是登录名和错误分组，这轮查到了就补正
            let mut fixed = false;
            if hit.known && saved.author != hit.message.author {
                saved.author = hit.message.author.clone();
                fixed = true;
            }
            if hit.known && hit.app && todo.source != Source::App {
                todo.source = Source::App;
                fixed = true;
            }
            if fixed && !changed.contains(&hit.key) {
                changed.push(hit.key);
            }
            continue;
        }
        todo.messages.push(hit.message);
        todo.messages.sort_by_key(|m| parse_ts(&m.ts));
        let extra = todo.messages.len().saturating_sub(KEEP_MESSAGES);
        todo.messages.drain(..extra);
        if !changed.contains(&hit.key) {
            changed.push(hit.key);
        }
    }
    changed
}

/// 自己在同一段私信或讨论串里回复过，回复之前的消息算处理完；返回处理进度有变化的待办的 key
fn answer(todos: &mut [SlackTodo], replies: &[Hit]) -> Vec<String> {
    let mut changed = Vec::new();
    for reply in replies {
        // 在私信某条消息下面开讨论串回复，也算回复了那段私信
        let answered = todos.iter_mut().filter(|todo| {
            todo.key == reply.key
                || (todo.thread.is_none()
                    && reply.key.split_once(':').map(|(channel, _)| channel) == Some(&todo.key)
                    && reply
                        .thread
                        .as_ref()
                        .is_some_and(|root| todo.messages.iter().any(|m| &m.ts == root)))
        });
        for todo in answered.filter(|todo| {
            todo.handled
                .as_deref()
                .is_none_or(|handled| later(&reply.message.ts, handled))
        }) {
            todo.handled = Some(reply.message.ts.clone());
            if !changed.contains(&todo.key) {
                changed.push(todo.key.clone());
            }
        }
    }
    changed
}

/// 我给待办里的某条消息点了表情，这条及以前的消息算处理完；返回有没有待办变了
pub(crate) fn react(store: &Store, channel: &str, ts: &str, now: u64) -> Result<bool> {
    let thread = format!("{channel}:");
    let mut todos = store.slack_todos()?;
    let changed: Vec<SlackTodo> = todos
        .iter_mut()
        .filter(|todo| todo.key == channel || todo.key.starts_with(&thread))
        .filter(|todo| todo.messages.iter().any(|m| m.ts == ts))
        .filter(|todo| {
            todo.handled
                .as_deref()
                .is_none_or(|handled| later(ts, handled))
        })
        .map(|todo| {
            todo.handled = Some(ts.to_string());
            todo.clone()
        })
        .collect();
    if changed.is_empty() {
        return Ok(false);
    }
    store.save_slack_todos(&changed, now as i64 * 1000)?;
    Ok(true)
}

/// Slack 的标记写法换成看得懂的文字：`<@我>` 变「@我」，`<链接|文字>` 只留文字
pub(crate) fn plain(text: &str, me: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start..].find('>') else {
            break;
        };
        out.push_str(&rest[..start]);
        let inner = &rest[start + 1..start + len];
        let (target, label) = match inner.split_once('|') {
            Some((target, label)) => (target, Some(label)),
            None => (inner, None),
        };
        if target.strip_prefix('@') == Some(me) {
            out.push_str("@我");
        } else if let Some(label) = label {
            out.push_str(label);
        } else if let Some(special) = target.strip_prefix('!') {
            out.push('@');
            out.push_str(special);
        } else {
            out.push_str(target);
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// `1794992703.599849` 拆成秒和微秒；字符串直接比较在位数不同时会出错
pub(crate) fn parse_ts(ts: &str) -> (u64, u64) {
    let (seconds, micros) = ts.split_once('.').unwrap_or((ts, "0"));
    (seconds.parse().unwrap_or(0), micros.parse().unwrap_or(0))
}

pub(crate) fn later(a: &str, b: &str) -> bool {
    parse_ts(a) > parse_ts(b)
}

pub(crate) fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// UTC 日期 `YYYY-MM-DD`；算法来自 Howard Hinnant 的 days_from_civil 逆运算
fn date(seconds: u64) -> String {
    let days = (seconds / DAY) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::command::fake::ScriptedRunner;
    use serde_json::json;
    use std::sync::Arc;

    const ME: &str = "UME";

    fn found(channel: &str, name: &str, ts: &str, root: Option<&str>, user: &str) -> Value {
        let compact = ts.replace('.', "");
        let thread = root.map_or(String::new(), |root| format!("?thread_ts={root}"));
        json!({
            "channel_id": channel,
            "channel_name": name,
            "ts": ts,
            "user": user,
            "user_name": user.to_lowercase(),
            "text": format!("<@{ME}> 看一下 {ts}"),
            "permalink": format!("https://x.slack.com/archives/{channel}/p{compact}{thread}"),
        })
    }

    fn hits(values: &[Value]) -> Vec<Hit> {
        values
            .iter()
            .filter_map(|v| hit(v, ME))
            .filter(|hit| !hit.mine)
            .collect()
    }

    #[test]
    fn a_thread_is_one_todo_and_loose_direct_messages_share_one() {
        let mut todos = Vec::new();
        merge(
            &mut todos,
            hits(&[
                found("C1", "dev", "100.000001", Some("90.000001"), "UA"),
                found("C1", "dev", "101.000001", Some("90.000001"), "UB"),
                found("C1", "dev", "102.000001", None, "UA"),
                found("D1", "UA", "103.000001", None, "UA"),
                found("D1", "UA", "104.000001", None, "UA"),
                found("D1", "UA", "105.000001", Some("80.000001"), "UA"),
                found("G1", "mpdm-a--b-1", "106.000001", None, "UA"),
            ]),
        );
        let summary: Vec<_> = todos
            .iter()
            .map(|t| (t.key.as_str(), t.place.as_str(), t.messages.len()))
            .collect();
        assert_eq!(
            summary,
            [
                ("C1:90.000001", "#dev", 2),
                ("C1:102.000001", "#dev", 1),
                ("D1", "私信", 2),
                ("D1:80.000001", "私信", 1),
                ("G1", "群私信", 1),
            ]
        );
    }

    #[test]
    fn my_reply_handles_the_messages_before_it_but_not_after() {
        let mut todos = Vec::new();
        merge(
            &mut todos,
            hits(&[
                found("D1", "UA", "10.000001", None, "UA"),
                found("D2", "UB", "10.000001", None, "UB"),
                found("D2", "UB", "12.000001", None, "UB"),
            ]),
        );
        let replies: Vec<_> = [
            found("D1", "UA", "11.000001", None, ME),
            found("D2", "UB", "11.000001", None, ME),
            found("D3", "UC", "11.000001", None, ME),
        ]
        .iter()
        .filter_map(|v| hit(v, ME))
        .collect();
        assert!(replies.iter().all(|reply| reply.mine));
        assert_eq!(answer(&mut todos, &replies), ["D1", "D2"]);
        let open: Vec<_> = todos
            .iter()
            .filter(|t| t.open())
            .map(|t| t.key.as_str())
            .collect();
        assert_eq!(open, ["D2"]);
        assert_eq!(todos[1].unhandled().count(), 1);
    }

    #[test]
    fn replying_in_a_thread_under_a_direct_message_handles_that_conversation() {
        let mut todos = Vec::new();
        merge(
            &mut todos,
            hits(&[found("D1", "UA", "10.000001", None, "UA")]),
        );
        let replies: Vec<_> = [found("D1", "UA", "11.000001", Some("10.000001"), ME)]
            .iter()
            .filter_map(|v| hit(v, ME))
            .collect();
        assert_eq!(answer(&mut todos, &replies), ["D1"]);
        assert!(!todos[0].open());
    }

    #[test]
    fn messages_trimmed_from_a_long_thread_do_not_count_as_new_again() {
        let mut todos = Vec::new();
        let all: Vec<_> = (0..KEEP_MESSAGES + 3)
            .map(|i| {
                found(
                    "C1",
                    "dev",
                    &format!("{}.000001", 100 + i),
                    Some("90.000001"),
                    "UA",
                )
            })
            .collect();
        merge(&mut todos, hits(&all));
        assert_eq!(todos[0].messages.len(), KEEP_MESSAGES);
        assert!(merge(&mut todos, hits(&all)).is_empty());
    }

    #[test]
    fn a_later_successful_lookup_fixes_the_sender_and_group() {
        let mut todos = Vec::new();
        merge(
            &mut todos,
            hits(&[found("D1", "UBOT", "10.000001", None, "UBOT")]),
        );
        assert_eq!(todos[0].source, Source::Direct);
        let mut again = hits(&[found("D1", "UBOT", "10.000001", None, "UBOT")]);
        again[0].known = true;
        again[0].app = true;
        again[0].message.author = "Approval".into();
        assert_eq!(merge(&mut todos, again), ["D1"]);
        assert_eq!(
            (todos[0].source, todos[0].messages[0].author.as_str()),
            (Source::App, "Approval")
        );
    }

    #[test]
    fn a_handled_todo_reopens_only_for_a_newer_message() {
        let mut todos = Vec::new();
        merge(
            &mut todos,
            hits(&[found("D1", "UA", "10.000001", None, "UA")]),
        );
        todos[0].handled = Some("10.000001".into());
        assert!(!todos[0].open());
        let changed = merge(
            &mut todos,
            hits(&[found("D1", "UA", "10.000001", None, "UA")]),
        );
        assert!(changed.is_empty());
        assert!(!todos[0].open());
        merge(
            &mut todos,
            hits(&[found("D1", "UA", "11.000001", None, "UA")]),
        );
        assert!(todos[0].open());
        assert_eq!(todos[0].unhandled().count(), 1);
    }

    #[test]
    fn slack_markup_becomes_readable_text() {
        assert_eq!(
            plain(
                "<@UME> 看 <https://a.b/c|这个链接> 和 <https://d.e> <!here> <@UX> a &lt;b&gt; &amp;",
                ME
            ),
            "@我 看 这个链接 和 https://d.e @here @UX a <b> &"
        );
        assert_eq!(plain("没有闭合 <@UME", ME), "没有闭合 <@UME");
    }

    #[test]
    fn timestamps_compare_as_numbers() {
        assert!(later("1000000000.000002", "999999999.999999"));
        assert!(!later("10.000001", "10.000001"));
    }

    #[test]
    fn dates_are_utc_calendar_days() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_794_992_703), "2026-11-18");
    }

    #[test]
    fn sync_searches_mentions_and_direct_messages_since_the_floor() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        store.set_slack_watch(true).unwrap();
        let now = 1_794_992_703;
        let old = format!("{}.000001", now - FIRST_WINDOW - 60);
        let fresh = format!("{}.000001", now - 60);
        let mentions = json!({"messages": [found("C1", "dev", &fresh, None, "UA"), found("C1", "dev", &old, None, "UA")]});
        let direct = json!({"messages": [found("D1", "UB", &fresh, None, "UB")]});
        let mut bot = found("D2", "UBOT", &fresh, None, "UBOT");
        bot.as_object_mut().unwrap().remove("user_name");
        let direct = json!({"messages": [direct["messages"][0], bot]});
        let runner = Arc::new(
            ScriptedRunner::default()
                .on(
                    &["auth", "test"],
                    r#"{"user_id":"UME","url":"https://x.slack.com/"}"#,
                )
                .on(&["<@UME> after:2026-11-15"], &mentions.to_string())
                .on(&["to:me after:2026-11-15"], &direct.to_string())
                .on(&["from:me after:2026-11-15"], r#"{"messages":[]}"#)
                .on(
                    &["user", "get", "UBOT"],
                    r#"{"real_name":"Approval","is_bot":true}"#,
                )
                .on(&["user", "get", "UA"], r#"{"real_name":"Alice"}"#),
        );
        let slack = Slack::new("/bin/slackctl".into(), runner.clone());
        let mut people = HashMap::new();
        sync(&slack, &store, now, &mut people).unwrap();
        let todos = store.slack_todos().unwrap();
        let mut keys: Vec<_> = todos.iter().map(|t| t.key.clone()).collect();
        keys.sort();
        assert_eq!(
            keys,
            [format!("C1:{fresh}"), "D1".to_string(), "D2".to_string()]
        );
        let by_key = |key: &str| todos.iter().find(|t| t.key == key).unwrap();
        assert_eq!(
            (
                by_key("D2").messages[0].author.as_str(),
                by_key("D2").source
            ),
            ("Approval", Source::App)
        );
        assert_eq!(by_key("D1").source, Source::Direct);
        let mention = by_key(&format!("C1:{fresh}"));
        assert_eq!(
            (mention.messages[0].author.as_str(), mention.source),
            ("Alice", Source::Mention)
        );
        assert_eq!(
            store.slack_watch().unwrap().floor,
            Some(format!("{}.000000", now - FIRST_WINDOW))
        );
        // 第二次同步搜到同样的消息，不会重复
        sync(&slack, &store, now + 120, &mut people).unwrap();
        assert!(
            store
                .slack_todos()
                .unwrap()
                .iter()
                .all(|t| t.messages.len() == 1)
        );
    }
}
