use super::*;
use crate::tracker::{
    Created, ItemDetail, ItemRef, Tracker, WorkItem, WriteOutcome, meegle::parse_url,
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct FakeMeegle {
    created: Mutex<Vec<(ItemRef, String)>>,
    roles: Mutex<Vec<Vec<String>>>,
    comments: Mutex<Vec<(ItemRef, String)>>,
}

fn work_item(id: &str, title: &str) -> WorkItem {
    WorkItem {
        reference: ItemRef::new(TrackerKind::Meegle, "p_demo", id),
        title: title.into(),
        space_name: None,
        kind: Some("story".into()),
        stage: None,
        due: None,
        url: Some(format!("https://meegle.example.com/demo/story/detail/{id}")),
    }
}

impl Tracker for FakeMeegle {
    fn kind(&self) -> TrackerKind {
        TrackerKind::Meegle
    }
    fn my_todos(&self) -> Result<Vec<WorkItem>> {
        Ok(vec![work_item("1", "待办一")])
    }
    fn item(&self, reference: &ItemRef) -> Result<ItemDetail> {
        Ok(ItemDetail {
            item: work_item(&reference.id, "已有需求"),
            description: "背景：已有".into(),
            people: vec![],
            finished: false,
        })
    }
    fn resolve_url(&self, url: &str) -> Result<Option<ItemRef>> {
        Ok(parse_url(url).map(|p| ItemRef::new(TrackerKind::Meegle, "p_demo", p.id)))
    }
    fn comment(
        &self,
        reference: &ItemRef,
        markdown: &str,
        mode: WriteMode,
    ) -> Result<WriteOutcome> {
        self.comments
            .lock()
            .unwrap()
            .push((reference.clone(), markdown.into()));
        Ok(WriteOutcome {
            executed: mode == WriteMode::Execute,
            response: json!({}),
        })
    }
    fn create_from_template(
        &self,
        template: &ItemRef,
        title: &str,
        _: &str,
        roles: &[String],
        _: WriteMode,
    ) -> Result<Created> {
        self.created
            .lock()
            .unwrap()
            .push((template.clone(), title.into()));
        self.roles.lock().unwrap().push(roles.to_vec());
        Ok(Created {
            item: Some(work_item("99", title)),
            warnings: vec![],
            response: json!({}),
        })
    }
}

struct Harness {
    _directory: tempfile::TempDir,
    server: Server,
    meegle: Arc<FakeMeegle>,
    events: PathBuf,
}

fn harness() -> Harness {
    let directory = tempfile::tempdir().unwrap();
    let events = directory.path().join("events.jsonl");
    std::fs::write(&events, "").unwrap();
    let meegle = Arc::new(FakeMeegle::default());
    let server = Server::new(
        Store::open(directory.path()).unwrap(),
        "task-1".into(),
        Some(events.clone()),
        Trackers::new(vec![meegle.clone()]),
        None,
    );
    Harness {
        _directory: directory,
        server,
        meegle,
        events,
    }
}

/// Feeds JSON-RPC lines and returns every reply, in order.
fn exchange(server: &Server, messages: &[Value]) -> Vec<Value> {
    let input = messages
        .iter()
        .map(|m| m.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let mut output = Vec::new();
    server.run(input.as_bytes(), &mut output).unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn call(server: &Server, name: &str, arguments: Value) -> (String, bool) {
    let replies = exchange(
        server,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
        ],
    );
    let result = &replies[0]["result"];
    (
        result["content"][0]["text"].as_str().unwrap().to_string(),
        result["isError"].as_bool().unwrap_or(false),
    )
}

#[test]
fn handshake_lists_tools_and_ignores_notifications() {
    let h = harness();
    let replies = exchange(
        &h.server,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"resources/list"}),
        ],
    );
    assert_eq!(replies.len(), 3, "the notification gets no reply");
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-03-26");
    assert!(
        replies[0]["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("fay_create_requirement")
    );
    let names: Vec<&str> = replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"fay_create_requirement") && names.contains(&"fay_read_slack_thread"));
    assert_eq!(replies[2]["error"]["code"], -32601);
}

#[test]
fn creating_without_a_template_asks_for_one_then_remembers_it() {
    let h = harness();
    let (text, error) = call(
        &h.server,
        "fay_create_requirement",
        json!({"roles":["H5"],"title":"上传失败提示"}),
    );
    assert!(error && text.contains("template_url"), "{text}");
    assert!(h.meegle.created.lock().unwrap().is_empty());

    let template = "https://meegle.example.com/demo/story/detail/1001";
    let (text, error) = call(
        &h.server,
        "fay_create_requirement",
        json!({"roles":["H5"],"title":"上传失败提示","description":"背景","template_url":format!("模板：<{template}>")}),
    );
    assert!(!error, "{text}");
    assert!(text.contains("detail/99"), "{text}");
    assert_eq!(h.meegle.created.lock().unwrap()[0].0.id, "1001");

    let links = h.server.store.links_for_task("task-1").unwrap().links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].source, LinkSource::Created);
    assert_eq!(
        h.server
            .store
            .tracker_template(TrackerKind::Meegle)
            .unwrap()
            .as_deref(),
        Some(template)
    );
    assert!(
        std::fs::read_to_string(&h.events)
            .unwrap()
            .contains("\"links\"")
    );

    // The remembered template is used when the agent does not pass one.
    let (_, error) = call(
        &h.server,
        "fay_create_requirement",
        json!({"roles":["H5"],"title":"第二个"}),
    );
    assert!(!error);
    assert_eq!(h.meegle.created.lock().unwrap().len(), 2);
}

#[test]
fn creating_requires_the_roles_the_agent_analysed_and_passes_them_through() {
    let h = harness();
    let template = "https://meegle.example.com/demo/story/detail/1001";
    for arguments in [
        json!({"title":"没分析角色","template_url":template}),
        json!({"title":"没分析角色","template_url":template,"roles":[" "]}),
    ] {
        let (text, error) = call(&h.server, "fay_create_requirement", arguments);
        assert!(error && text.contains("roles"), "{text}");
    }
    assert!(h.meegle.created.lock().unwrap().is_empty());

    let (text, error) = call(
        &h.server,
        "fay_create_requirement",
        json!({"title":"只改前端","template_url":template,"roles":["Product Manager"," H5 "]}),
    );
    assert!(!error, "{text}");
    assert_eq!(
        h.meegle.roles.lock().unwrap()[0],
        vec!["Product Manager".to_string(), "H5".to_string()]
    );
}

#[test]
fn a_requirement_filed_from_slack_keeps_the_thread_and_a_wrong_link_files_nothing() {
    let h = harness();
    let template = "https://meegle.example.com/demo/story/detail/1001";
    let (text, error) = call(
        &h.server,
        "fay_create_requirement",
        json!({"roles":["H5"],"title":"从 Slack 来的","template_url":template,"slack_url":"https://example.com/not-slack"}),
    );
    assert!(error && text.contains("slack_url"), "{text}");
    assert!(h.meegle.created.lock().unwrap().is_empty());

    let thread = "https://x.slack.com/archives/C0123456789/p1792580000280199";
    let (text, error) = call(
        &h.server,
        "fay_create_requirement",
        json!({"roles":["H5"],"title":"从 Slack 来的","template_url":template,"slack_url":thread}),
    );
    assert!(!error, "{text}");
    let links = h.server.store.links_for_task("task-1").unwrap().links;
    assert_eq!(links[0].slack_url.as_deref(), Some(thread));
}

#[test]
fn a_comment_without_a_url_goes_to_the_conversation_requirement() {
    let h = harness();
    let (text, error) = call(
        &h.server,
        "fay_comment_work_item",
        json!({"markdown":"已发布到 canary"}),
    );
    assert!(error && text.contains("url"), "{text}");
    assert!(h.meegle.comments.lock().unwrap().is_empty());

    call(
        &h.server,
        "fay_link_work_item",
        json!({"url":"https://meegle.example.com/demo/story/detail/7"}),
    );
    let (text, error) = call(
        &h.server,
        "fay_comment_work_item",
        json!({"markdown":"优化了基金详情页样式，已发布到 canary"}),
    );
    assert!(!error && text.contains("已有需求"), "{text}");
    let comments = h.meegle.comments.lock().unwrap();
    assert_eq!(comments[0].0.id, "7");
    assert_eq!(comments[0].1, "优化了基金详情页样式，已发布到 canary");
}

#[test]
fn an_unlinked_conversation_is_not_asked_about_a_requirement() {
    let h = harness();
    let (text, _) = call(&h.server, "fay_conversation", json!({}));
    assert!(
        text.contains("不用问用户") && text.contains("Meegle"),
        "{text}"
    );
}

#[test]
fn linking_reads_the_item_and_shows_up_in_the_conversation() {
    let h = harness();
    let (text, error) = call(
        &h.server,
        "fay_link_work_item",
        json!({"url":"https://meegle.example.com/demo/story/detail/7"}),
    );
    assert!(!error && text.contains("已有需求"), "{text}");
    let (text, _) = call(&h.server, "fay_conversation", json!({}));
    assert!(
        text.contains("task-1") && text.contains("已有需求"),
        "{text}"
    );
    let (text, error) = call(
        &h.server,
        "fay_link_work_item",
        json!({"url":"https://example.com"}),
    );
    assert!(error && text.contains("没有识别出"), "{text}");
}

#[test]
fn tool_failures_are_readable_results() {
    let h = harness();
    let (text, error) = call(
        &h.server,
        "fay_read_slack_thread",
        json!({"url":"https://x.slack.com/archives/C1/p1000002"}),
    );
    assert!(error && text.contains("slackctl"), "{text}");
    let (text, error) = call(&h.server, "fay_link_work_item", json!({}));
    assert!(error && text.contains("缺少参数 url"), "{text}");
    let (text, error) = call(&h.server, "no_such_tool", json!({}));
    assert!(error && text.contains("没有这个工具"), "{text}");
}

#[test]
fn the_hint_comes_once_and_again_after_the_context_is_cleared() {
    use crate::session::task::{AgentKind, Task};
    let h = harness();
    let task = Task::new(
        "会话".into(),
        String::new(),
        "/projects/site".into(),
        AgentKind::Claude,
        "claude".into(),
    );
    h.server.store.save(&task).unwrap();
    projects::set_instructions(&h.server.store, Path::new("/projects/site"), "用中文").unwrap();
    let hint = |payload: Value| prompt_hint(h.server.store.root(), task.id(), &payload.to_string());
    let start = |source: &str| json!({"hook_event_name":"SessionStart","source":source});
    let prompt = || json!({"hook_event_name":"UserPromptSubmit","prompt":"开始"});
    assert_eq!(hint(start("resume")), None);
    let first = hint(prompt()).unwrap();
    assert_eq!(
        first["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    assert_eq!(hint(prompt()), None);
    let again = hint(start("compact")).unwrap();
    assert_eq!(again["hookSpecificOutput"]["hookEventName"], "SessionStart");
    assert!(again.to_string().contains("用中文"));
    assert_eq!(hint(prompt()), None);
}

#[test]
fn orchestration_tools_reach_the_daemon_of_this_data_directory() {
    let h = harness();
    let replies = exchange(
        &h.server,
        &[json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})],
    );
    let names: Vec<&str> = replies[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for tool in [
        "fay_spawn",
        "fay_send",
        "fay_wait",
        "fay_read",
        "fay_children",
    ] {
        assert!(names.contains(&tool), "{tool}");
    }
    let (text, failed) = call(&h.server, "fay_children", json!({}));
    assert!(failed && text.contains("连不上 Fay 的后台服务"), "{text}");

    let root = h.server.store.root().to_path_buf();
    std::thread::spawn(move || crate::daemon::serve(&root));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let text = loop {
        let (text, failed) = call(&h.server, "fay_children", json!({}));
        if !failed {
            break text;
        }
        assert!(std::time::Instant::now() < deadline, "{text}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(text, "[]");
    let (text, failed) = call(&h.server, "fay_read", json!({"task_id": "missing"}));
    assert!(failed && text.contains("找不到会话 missing"), "{text}");
}

#[test]
fn conversations_in_a_project_share_its_memory_and_see_each_other() {
    use crate::session::task::{AgentKind, Task};
    let mut h = harness();
    let task = |title: &str, path: &str| {
        Task::new(
            title.into(),
            String::new(),
            path.into(),
            AgentKind::Claude,
            "claude".into(),
        )
    };
    let (text, failed) = call(&h.server, "fay_remember", json!({"text":"接口走 /v2"}));
    assert!(failed && text.contains("不属于任何项目"), "{text}");
    let mine = task("我", "/projects/site");
    let peer = task("改首页", "/projects/site");
    let mut archived = task("归档了", "/projects/site");
    archived.archive(crate::session::task::Closure::Archived);
    let other = task("别的项目", "/projects/api");
    for item in [&mine, &peer, &archived, &other] {
        h.server.store.save(item).unwrap();
    }
    h.server.task_id = mine.id().to_owned();
    let (text, _) = call(&h.server, "fay_conversation", json!({}));
    assert!(
        text.contains("「site」") && text.contains(peer.id()),
        "{text}"
    );
    assert!(
        !text.contains("归档了") && !text.contains("别的项目"),
        "{text}"
    );

    let (text, failed) = call(&h.server, "fay_remember", json!({"text":"接口走 /v2"}));
    assert!(!failed && text.contains("编号 1"), "{text}");
    assert!(
        std::fs::read_to_string(&h.events)
            .unwrap()
            .contains("links")
    );
    let (text, failed) = call(
        &h.server,
        "fay_remember",
        json!({"text":"接口走 /v3","replaces":1}),
    );
    assert!(!failed, "{text}");
    let (text, _) = call(&h.server, "fay_project", json!({}));
    assert!(
        text.contains("[2] 接口走 /v3") && !text.contains("/v2"),
        "{text}"
    );

    // 总管不属于哪个项目，先看有哪些项目，再按路径看全文
    h.server
        .store
        .save_overseer(&crate::workflow::overseer::Overseer::new(
            mine.id(),
            "目标",
            "标准",
            1,
        ))
        .unwrap();
    let (text, _) = call(&h.server, "fay_project", json!({}));
    assert!(
        text.contains("path=/projects/site") && text.contains("1 条记忆"),
        "{text}"
    );
    let (text, _) = call(&h.server, "fay_project", json!({"path":"/projects/site"}));
    assert!(text.contains("接口走 /v3"), "{text}");
    assert!(call(&h.server, "fay_forget", json!({"id":2})).1);
}

#[test]
fn an_overseer_reports_until_the_goal_is_done() {
    let mut h = harness();
    let task = crate::session::task::Task::new(
        "总管".into(),
        String::new(),
        "/project".into(),
        crate::session::task::AgentKind::Claude,
        "claude".into(),
    );
    h.server.store.save(&task).unwrap();
    h.server.task_id = task.id().to_owned();
    let (text, failed) = call(
        &h.server,
        "fay_oversee_report",
        json!({"verdict": "done", "summary": "好了"}),
    );
    assert!(failed && text.contains("不是总管"), "{text}");
    let (text, failed) = call(&h.server, "fay_oversee", json!({"goal": "上线"}));
    assert!(failed && text.contains("acceptance"), "{text}");
    let goal = json!({"goal": "上线", "acceptance": "测试全过"});
    let (text, failed) = call(&h.server, "fay_oversee", goal.clone());
    assert!(failed && text.contains("侧栏最上面的「总管」"), "{text}");
    h.server
        .store
        .save_overseer(&crate::workflow::overseer::Overseer::new(
            task.id(),
            "旧目标",
            "旧标准",
            1,
        ))
        .unwrap();
    let root = h.server.store.root().to_path_buf();
    std::thread::spawn(move || crate::daemon::serve(&root));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let text = loop {
        let (text, failed) = call(&h.server, "fay_oversee", goal.clone());
        if !failed {
            break text;
        }
        assert!(std::time::Instant::now() < deadline, "{text}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(text.contains("fay_sessions"), "{text}");
    let set = |state| {
        h.server
            .store
            .update_overseer(task.id(), |lead| lead.state = state)
            .unwrap();
    };
    set(crate::workflow::overseer::State::Paused);
    let (text, failed) = call(&h.server, "fay_oversee", goal);
    assert!(failed && text.contains("继续推进"), "{text}");
    set(crate::workflow::overseer::State::Active);
    let report = |verdict: &str| {
        call(
            &h.server,
            "fay_oversee_report",
            json!({"verdict": verdict, "summary": "结论"}),
        )
    };
    assert!(report("maybe").1);
    let (text, failed) = report("progressed");
    assert!(!failed && text.contains("会叫醒你"), "{text}");
    let (text, failed) = report("done");
    assert!(!failed && text.contains("告诉用户"), "{text}");
    assert!(
        report("progressed").1,
        "a finished overseer cannot report again"
    );
}
