//! 用 `slackctl listen` 实时接收新消息；连不上、被拒绝或 slackctl 太旧时退回定时搜索
use super::{
    slack_follow,
    slack_todos::{
        BACKFILL_INTERVAL, Found, Hit, INTERVAL, Watcher, apply, classify, now_seconds, react,
    },
};
use crate::{
    mcp::slack::{Slack, SlackIdentity, SlackUser},
    storage::store::Store,
    tracker::command::find_executable,
};
use anyhow::{Result, anyhow};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

/// 登录失效后隔这么久再试，期间靠定时搜索报出同样的错误
const AUTH_RETRY: Duration = Duration::from_secs(5 * 60);
/// listen 意外退出后隔这么久重启
const EXIT_RETRY: Duration = Duration::from_secs(30);
/// 遇到不认识的频道时最多这么久重新取一次频道名
const CHANNELS_REFRESH: Duration = Duration::from_secs(60);
/// 开启收取后等实时连接这么久，还没连上就先搜一次
const FIRST_SEARCH_DELAY: Duration = Duration::from_secs(10);

/// 正在运行的 listen 进程；后台服务用 process::exit 退出，不会跑析构，退出前要调用 [`stop`]
static RUNNING: Mutex<Option<u32>> = Mutex::new(None);

/// 后台服务退出前调用，免得留下一个没人读输出的 listen 进程
pub fn stop() {
    if let Some(pid) = RUNNING.lock().unwrap().take() {
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    }
}

/// 隔这么久把排队的回复送进停在输入框的会话
const FLUSH_INTERVAL: Duration = Duration::from_secs(2);
/// 隔这么久按会话所属的需求更新要转发的需求讨论串
const SYNC_INTERVAL: Duration = Duration::from_secs(30);

/// 后台服务的 Slack 线程：开着收取时优先实时接收，没有实时连接就每两分钟搜一次；待办或连接状态变了就调用 `changed`。
/// 会话在等的回复由 `deliver(会话, 文字)` 送进去，会话正忙时返回 false，稍后再试；`archived` 说会话是不是已经归档
pub fn watch(
    store: &Store,
    changed: impl Fn(),
    deliver: impl Fn(&str, &str) -> bool,
    archived: impl Fn(&str) -> bool,
) {
    let mut last_flush = Instant::now();
    let mut last_sync: Option<Instant> = None;
    let mut watcher = Watcher::default();
    let mut live = Live::default();
    let mut last_search: Option<Instant> = None;
    let mut active = false;
    let _ = store.set_slack_live(false, None);
    loop {
        // 关掉收取后已经排队的回复照样送、到期的等待照样清，所以放在开关判断之前
        if last_sync.is_none_or(|at| at.elapsed() >= SYNC_INTERVAL) {
            last_sync = Some(Instant::now());
            if let Err(error) = slack_follow::sync_requirement_threads(
                store,
                now_seconds() as i64 * 1000,
                &archived,
            ) {
                eprintln!("没能更新需求的 Slack 讨论串：{error:#}");
            }
        }
        if last_flush.elapsed() >= FLUSH_INTERVAL {
            last_flush = Instant::now();
            let now_ms = now_seconds() as i64 * 1000;
            if let Err(error) = slack_follow::flush(store, now_ms, &archived, &deliver) {
                eprintln!("没能把 Slack 回复送进会话：{error:#}");
            }
        }
        if !store.slack_watch().is_ok_and(|watch| watch.enabled) {
            if active {
                // 失败原因和重试等待都清掉，重新打开时马上连
                live = Live::default();
                let _ = store.set_slack_live(false, None);
                active = false;
            }
            last_search = None;
            thread::sleep(Duration::from_secs(2));
            continue;
        }
        if !active {
            active = true;
            // 先等几秒：实时连接一连上就会补搜，不必在连上前再单独搜一次
            last_search = Instant::now().checked_sub(INTERVAL.saturating_sub(FIRST_SEARCH_DELAY));
        }
        let mut notify = false;
        let search_now = live.step(store, &mut watcher, &mut notify);
        let interval = if live.connected {
            BACKFILL_INTERVAL
        } else {
            INTERVAL
        };
        if search_now || last_search.is_none_or(|at| at.elapsed() >= interval) {
            last_search = Some(Instant::now());
            if let Err(error) = watcher.run_once(store) {
                eprintln!("Slack 同步失败：{error:#}");
            }
            if let Err(error) = live.backfill_follows(store, &mut watcher) {
                eprintln!("没能补拉会话在等的 Slack 回复：{error:#}");
            }
            notify = true;
        }
        if notify {
            changed();
        }
    }
}

#[derive(Default)]
struct Live {
    listener: Option<Listener>,
    connected: bool,
    /// 工作区拒绝实时连接或 slackctl 没有 listen 命令：这次开启收取期间不再尝试
    unsupported: bool,
    retry_at: Option<Instant>,
    identity: Option<SlackIdentity>,
    channels: HashMap<String, String>,
    channels_at: Option<Instant>,
}

impl Live {
    /// 读一行 listen 的输出，最多等一秒；返回 true 表示刚连上或重连，要补搜一次断线期间的消息
    fn step(&mut self, store: &Store, watcher: &mut Watcher, notify: &mut bool) -> bool {
        if self.listener.is_none()
            && !self.unsupported
            && self.retry_at.is_none_or(|at| Instant::now() >= at)
        {
            match Listener::start() {
                Ok(listener) => self.listener = Some(listener),
                Err(error) => self.give_up(store, &format!("{error:#}"), notify),
            }
        }
        let Some(listener) = self.listener.as_mut() else {
            thread::sleep(Duration::from_secs(1));
            return false;
        };
        let line = match listener.lines.recv_timeout(Duration::from_secs(1)) {
            Ok(Output::Line(line)) => line,
            Ok(Output::Dropped) => {
                // listen 自己会重连，重连成功会输出 _reconnected；这期间按没有实时连接对待
                if self.connected {
                    self.connected = false;
                    let _ = store.set_slack_live(false, Some("实时连接断开了，正在重连"));
                    *notify = true;
                }
                return false;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => return false,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let spoke = listener.spoke;
                self.disconnect();
                let signed_in = Slack::detect().is_some_and(|slack| slack.identity().is_ok());
                if spoke || !signed_in {
                    self.retry_at =
                        Some(Instant::now() + if signed_in { EXIT_RETRY } else { AUTH_RETRY });
                    let reason = if signed_in {
                        "实时连接断开了，稍后会重新连接"
                    } else {
                        "slackctl 没有登录 Slack，运行 slackctl auth import-desktop 登录"
                    };
                    let _ = store.set_slack_live(false, Some(reason));
                } else {
                    // 登录正常却一行都没输出就退出，是旧版 slackctl 不认识 listen 命令
                    self.give_up(
                        store,
                        "slackctl 不支持 listen 命令，升级到 0.3.0 以上可以实时接收",
                        notify,
                    );
                }
                *notify = true;
                return false;
            }
        };
        listener.spoke = true;
        match parse(&line) {
            Line::Connected => {
                self.connected = true;
                let _ = store.set_slack_live(true, None);
                self.load_channels();
                *notify = true;
                true
            }
            Line::Message(value) => {
                match self.receive(store, watcher, &value) {
                    Ok(true) => *notify = true,
                    Ok(false) => {}
                    Err(error) => eprintln!("Slack 实时消息没能写入待办：{error:#}"),
                }
                false
            }
            Line::Reaction(value) => {
                match self.reacted(store, &value) {
                    Ok(true) => *notify = true,
                    Ok(false) => {}
                    Err(error) => eprintln!("Slack 表情没能标记待办：{error:#}"),
                }
                false
            }
            Line::AuthError(error) => {
                self.disconnect();
                self.retry_at = Some(Instant::now() + AUTH_RETRY);
                let _ = store.set_slack_live(
                    false,
                    Some(&format!(
                        "Slack 登录失效（{error}），运行 slackctl auth import-desktop 重新登录"
                    )),
                );
                *notify = true;
                false
            }
            Line::ConnectError(error) => {
                self.give_up(
                    store,
                    &format!("这个工作区不允许实时连接（{error}）"),
                    notify,
                );
                false
            }
            Line::Other => false,
        }
    }

    fn disconnect(&mut self) {
        self.listener = None;
        self.connected = false;
    }

    fn give_up(&mut self, store: &Store, reason: &str, notify: &mut bool) {
        self.disconnect();
        self.unsupported = true;
        let _ = store.set_slack_live(false, Some(reason));
        *notify = true;
    }

    /// 连上时取一次；之后只在遇到不认识的频道时刷新，最多一分钟一次
    fn load_channels(&mut self) {
        if self
            .channels_at
            .is_some_and(|at| at.elapsed() < CHANNELS_REFRESH)
        {
            return;
        }
        self.channels_at = Some(Instant::now());
        if let Some(names) = Slack::detect().and_then(|slack| slack.channel_names().ok()) {
            self.channels = names;
        }
    }

    /// 会话在等的回复不一定 @我（产品常在频道里直接回），所以要在筛掉闲聊之前先看一遍
    fn follow(&mut self, store: &Store, watcher: &mut Watcher, value: &Value) -> Result<()> {
        if value["from_self"].as_bool() == Some(true) || store.slack_follows()?.is_empty() {
            return Ok(());
        }
        let Some(message) = slack_follow::incoming(value) else {
            return Ok(());
        };
        let slack = Slack::detect().ok_or_else(|| anyhow!("没有找到 slackctl 命令"))?;
        if self.identity.is_none() {
            self.identity = Some(slack.identity()?);
        }
        let identity = self.identity.as_ref().expect("identity was just set");
        let channels = &self.channels;
        slack_follow::observe(
            store,
            &message,
            identity,
            now_seconds() as i64 * 1000,
            |channel| slack_follow::place(channels, channel),
            |user| name(&slack, &mut watcher.people, user),
        )?;
        Ok(())
    }

    fn backfill_follows(&mut self, store: &Store, watcher: &mut Watcher) -> Result<()> {
        if store.slack_follows()?.is_empty() {
            return Ok(());
        }
        let slack = Slack::detect().ok_or_else(|| anyhow!("没有找到 slackctl 命令"))?;
        if self.identity.is_none() {
            self.identity = Some(slack.identity()?);
        }
        let identity = self.identity.as_ref().expect("identity was just set");
        slack_follow::backfill(store, &slack, identity, |user| {
            name(&slack, &mut watcher.people, user)
        })?;
        Ok(())
    }

    /// 只认我自己给消息点的表情；别人点的和给文件点的都不管
    fn reacted(&mut self, store: &Store, value: &Value) -> Result<bool> {
        let item = &value["item"];
        let (Some(user), Some(channel), Some(ts)) = (
            value["user"].as_str(),
            item["channel"].as_str(),
            item["ts"].as_str(),
        ) else {
            return Ok(false);
        };
        if item["type"].as_str() != Some("message") {
            return Ok(false);
        }
        if self.identity.is_none() {
            let slack = Slack::detect().ok_or_else(|| anyhow!("没有找到 slackctl 命令"))?;
            self.identity = Some(slack.identity()?);
        }
        if self.identity.as_ref().is_none_or(|me| me.id != user) {
            return Ok(false);
        }
        react(store, channel, ts, now_seconds())
    }

    fn receive(&mut self, store: &Store, watcher: &mut Watcher, value: &Value) -> Result<bool> {
        let channel = value["channel"].as_str().unwrap_or_default();
        if !channel.starts_with('D') && !self.channels.contains_key(channel) {
            self.load_channels();
        }
        if let Err(error) = self.follow(store, watcher, value) {
            eprintln!("没能记下会话在等的 Slack 回复：{error:#}");
        }
        // 频道里的闲聊占绝大多数，先筛掉，免得每条都去查身份和发送人
        if !wanted(value, &self.channels) {
            return Ok(false);
        }
        let slack = Slack::detect().ok_or_else(|| anyhow!("没有找到 slackctl 命令"))?;
        if self.identity.is_none() {
            self.identity = Some(slack.identity()?);
        }
        let identity = self.identity.as_ref().expect("identity was just set");
        let Some(hit) = live_hit(value, identity, &self.channels) else {
            return Ok(false);
        };
        apply(&slack, store, now_seconds(), &mut watcher.people, vec![hit])
    }
}

/// listen 的输出：标准输出的一行，或者 stderr 里说连接断了
enum Output {
    Line(String),
    Dropped,
}

struct Listener {
    child: Child,
    lines: mpsc::Receiver<Output>,
    /// 输出过至少一行；一行都没有就退出说明 slackctl 不认识这个命令
    spoke: bool,
}

impl Listener {
    /// 不加 --mentions-or-dms：自己在频道讨论串里的回复也要收到，才能实时把被回复过的待办移走；表情事件默认不输出，要用 --types 点名
    fn start() -> Result<Self> {
        let program =
            find_executable("slackctl").ok_or_else(|| anyhow!("没有找到 slackctl 命令"))?;
        let mut child = Command::new(program)
            .args(["listen", "--types", "message,reaction_added"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("读不到 listen 的输出"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("读不到 listen 的诊断输出"))?;
        let (sender, lines) = mpsc::channel();
        let diagnostics = sender.clone();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(Output::Line(line)).is_err() {
                    break;
                }
            }
        });
        // 照常写进 fayd.log；掉线只在这里有记录，标准输出要等重连成功才有 _reconnected
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                eprintln!("{line}");
                if (line.contains("connection closed:") || line.contains("rtm.connect failed:"))
                    && diagnostics.send(Output::Dropped).is_err()
                {
                    break;
                }
            }
        });
        *RUNNING.lock().unwrap() = Some(child.id());
        Ok(Self {
            child,
            lines,
            spoke: false,
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let mut running = RUNNING.lock().unwrap();
        if *running == Some(self.child.id()) {
            *running = None;
        }
    }
}

#[derive(Debug, PartialEq)]
enum Line {
    Connected,
    Message(Value),
    Reaction(Value),
    AuthError(String),
    ConnectError(String),
    Other,
}

/// listen 每行一个 JSON；以下划线开头的类型是 slackctl 自己的连接状态
fn parse(line: &str) -> Line {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Line::Other;
    };
    let error = || value["error"].as_str().unwrap_or("未知原因").to_string();
    match value["type"].as_str() {
        Some("_connected" | "_reconnected") => Line::Connected,
        Some("_auth_error") => Line::AuthError(error()),
        Some("_connect_error") => Line::ConnectError(error()),
        Some("message") => Line::Message(value),
        Some("reaction_added") => Line::Reaction(value),
        _ => Line::Other,
    }
}

/// 发送人的名字；查过的记在 people 里，查不到用 ID
fn name(slack: &Slack, people: &mut HashMap<String, SlackUser>, user: &str) -> String {
    if !people.contains_key(user)
        && let Some(found) = slack.user(user)
    {
        people.insert(user.to_string(), found);
    }
    people
        .get(user)
        .map_or_else(|| user.to_string(), |found| found.name.clone())
}

/// @我、私信和自己发的消息才有用：前两种进待办，自己发的用来把回复过的待办移走
fn wanted(value: &Value, channels: &HashMap<String, String>) -> bool {
    ["from_self", "is_mention", "is_dm"]
        .iter()
        .any(|key| value[*key].as_bool() == Some(true))
        || group_message(value, channels)
}

/// slackctl 只把 D 开头的频道标成私信，群私信要靠频道名 `mpdm-` 认出来
fn group_message(value: &Value, channels: &HashMap<String, String>) -> bool {
    value["channel"]
        .as_str()
        .and_then(|channel| channels.get(channel))
        .is_some_and(|name| name.starts_with("mpdm-"))
}

fn live_hit(value: &Value, me: &SlackIdentity, channels: &HashMap<String, String>) -> Option<Hit> {
    if !wanted(value, channels) {
        return None;
    }
    let channel = value["channel"].as_str()?;
    let ts = value["ts"].as_str()?;
    let root = value["thread_ts"]
        .as_str()
        .filter(|root| !root.is_empty())
        .unwrap_or(ts)
        .to_string();
    let mut permalink = format!("{}archives/{channel}/p{}", me.url, ts.replace('.', ""));
    if root != ts {
        permalink.push_str(&format!("?thread_ts={root}&cid={channel}"));
    }
    classify(
        Found {
            channel,
            channel_name: channels.get(channel).map_or("", String::as_str),
            ts,
            root,
            user: value["user"].as_str().unwrap_or_default(),
            user_name: None,
            bot: value["bot_id"].as_str().is_some_and(|id| !id.is_empty()),
            text: value["text"].as_str().unwrap_or_default(),
            permalink,
        },
        &me.id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{integrations::slack_todos::Source, tracker::command::fake::ScriptedRunner};
    use serde_json::json;
    use std::sync::Arc;

    fn me() -> SlackIdentity {
        SlackIdentity {
            id: "UME".into(),
            url: "https://x.slack.com/".into(),
        }
    }

    #[test]
    fn connection_lines_and_errors_are_recognised() {
        assert_eq!(
            parse(r#"{"type":"_connected","via":"rtm.connect"}"#),
            Line::Connected
        );
        assert_eq!(parse(r#"{"type":"_reconnected"}"#), Line::Connected);
        assert_eq!(
            parse(r#"{"type":"_connect_error","error":"enterprise_is_restricted"}"#),
            Line::ConnectError("enterprise_is_restricted".into())
        );
        assert_eq!(
            parse(r#"{"type":"_auth_error","error":"invalid_auth"}"#),
            Line::AuthError("invalid_auth".into())
        );
        assert_eq!(parse("not json"), Line::Other);
        assert_eq!(parse(r#"{"type":"reaction_removed"}"#), Line::Other);
    }

    #[test]
    fn only_mentions_direct_messages_and_my_own_messages_are_kept() {
        let channels = HashMap::from([("C1".to_string(), "dev".to_string())]);
        let chatter =
            json!({"type":"message","channel":"C1","ts":"1.000001","user":"UA","text":"hi"});
        assert!(live_hit(&chatter, &me(), &channels).is_none());
        let mention = json!({"type":"message","channel":"C1","ts":"2.000001","thread_ts":"1.000001","user":"UA","text":"<@UME> 看下","is_mention":true});
        let hit = live_hit(&mention, &me(), &channels).unwrap();
        assert_eq!(hit.key, "C1:1.000001");
        assert_eq!(hit.place, "#dev");
        assert_eq!(
            hit.message.permalink,
            "https://x.slack.com/archives/C1/p2000001?thread_ts=1.000001&cid=C1"
        );
        assert_eq!(hit.message.text, "@我 看下");
        let mine = json!({"type":"message","channel":"C1","ts":"3.000001","thread_ts":"1.000001","user":"UME","text":"好","from_self":true});
        assert!(live_hit(&mine, &me(), &channels).unwrap().mine);
        let groups = HashMap::from([("G1".to_string(), "mpdm-a--b-1".to_string())]);
        let group =
            json!({"type":"message","channel":"G1","ts":"5.000001","user":"UA","text":"大家看下"});
        let group = live_hit(&group, &me(), &groups).unwrap();
        assert_eq!((group.key.as_str(), group.place.as_str()), ("G1", "群私信"));
        let bot = json!({"type":"message","channel":"D9","ts":"4.000001","user":"UB","bot_id":"B1","text":"审批","is_dm":true});
        let bot = live_hit(&bot, &me(), &channels).unwrap();
        assert_eq!((bot.key.as_str(), bot.app), ("D9", true));
    }

    #[test]
    fn a_live_mention_becomes_a_todo_and_my_live_reply_handles_it() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let runner = Arc::new(
            ScriptedRunner::default().on(&["user", "get", "UA"], r#"{"real_name":"Alice"}"#),
        );
        let slack = Slack::new("/bin/slackctl".into(), runner);
        let channels = HashMap::from([("C1".to_string(), "dev".to_string())]);
        let mut people = HashMap::new();
        let mention = json!({"channel":"C1","ts":"2.000001","user":"UA","text":"<@UME> 看下","is_mention":true});
        let hits = vec![live_hit(&mention, &me(), &channels).unwrap()];
        assert!(apply(&slack, &store, 10, &mut people, hits).unwrap());
        let todos = store.slack_todos().unwrap();
        assert_eq!(
            (
                todos[0].messages[0].author.as_str(),
                todos[0].source,
                todos[0].open()
            ),
            ("Alice", Source::Mention, true)
        );
        let reply = json!({"channel":"C1","ts":"3.000001","thread_ts":"2.000001","user":"UME","text":"好","from_self":true});
        let hits = vec![live_hit(&reply, &me(), &channels).unwrap()];
        assert!(apply(&slack, &store, 11, &mut people, hits).unwrap());
        assert!(!store.slack_todos().unwrap()[0].open());
    }

    #[test]
    fn my_reaction_on_a_todo_message_handles_it_but_others_reactions_do_not() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let runner = Arc::new(
            ScriptedRunner::default().on(&["user", "get", "UA"], r#"{"real_name":"Alice"}"#),
        );
        let slack = Slack::new("/bin/slackctl".into(), runner);
        let channels = HashMap::from([("C1".to_string(), "dev".to_string())]);
        let mention = json!({"channel":"C1","ts":"2.000001","thread_ts":"1.000001","user":"UA","text":"<@UME> 看下","is_mention":true});
        let hits = vec![live_hit(&mention, &me(), &channels).unwrap()];
        apply(&slack, &store, 10, &mut HashMap::new(), hits).unwrap();
        let mut live = Live {
            identity: Some(me()),
            ..Live::default()
        };
        let reaction = |user: &str, ts: &str| {
            let line = json!({"type":"reaction_added","user":user,"reaction":"+1","item":{"type":"message","channel":"C1","ts":ts}});
            match parse(&line.to_string()) {
                Line::Reaction(value) => value,
                other => panic!("expected a reaction, got {other:?}"),
            }
        };
        assert!(!live.reacted(&store, &reaction("UB", "2.000001")).unwrap());
        assert!(!live.reacted(&store, &reaction("UME", "9.000001")).unwrap());
        assert!(store.slack_todos().unwrap()[0].open());
        assert!(live.reacted(&store, &reaction("UME", "2.000001")).unwrap());
        assert!(!store.slack_todos().unwrap()[0].open());
    }
}
