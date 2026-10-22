//! Meegle (Lark Project) through the official `meegle` CLI, which runs as the signed-in user.
use super::{
    ItemDetail, ItemRef, Person, Tracker, TrackerKind, WorkItem, WriteMode, WriteOutcome,
    command::{Runner, SystemRunner, find_executable},
};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

const HOSTS: [&str; 3] = ["project.larksuite.com", "project.feishu.cn", "meegle.com"];
const PAGE_SIZE: u64 = 50;
/// Caps a runaway loop, not a real workload: 40 pages is 2000 todos.
const MAX_PAGES: u32 = 40;

#[derive(Clone, Debug)]
struct Space {
    key: String,
    simple_name: String,
    name: String,
}

pub struct Meegle {
    program: PathBuf,
    runner: Arc<dyn Runner>,
    host: String,
    /// Keyed by both project_key and simple_name. `None` is a confirmed miss (the CLI answered and
    /// no space matched); CLI errors are never cached, see `space`.
    spaces: Mutex<HashMap<String, Option<Space>>>,
    /// project_key → (type_key → api_name), e.g. `t_project…` → `pro`.
    type_names: Mutex<HashMap<String, HashMap<String, String>>>,
}

impl Meegle {
    pub fn new(program: PathBuf, runner: Arc<dyn Runner>, host: impl Into<String>) -> Self {
        Self {
            program,
            runner,
            host: host.into(),
            spaces: Mutex::new(HashMap::new()),
            type_names: Mutex::new(HashMap::new()),
        }
    }

    /// `None` when the CLI is not installed. Sign-in problems surface on the first call instead.
    pub fn detect() -> Option<Self> {
        find_executable("meegle").map(|program| {
            Self::new(
                program,
                Arc::new(SystemRunner::default()),
                "https://project.larksuite.com",
            )
        })
    }

    fn call(&self, args: &[&str]) -> Result<Value> {
        let mut owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        owned.extend(["--format".into(), "json".into()]);
        let out = self.runner.run(&self.program, &owned)?;
        serde_json::from_str(&out).with_context(|| {
            format!(
                "meegle {} 返回的不是 JSON：{}",
                args.first().unwrap_or(&""),
                out.chars().take(300).collect::<String>()
            )
        })
    }

    /// Only "the call succeeded and no space matched" is cached. CLI failures (offline, signed out,
    /// timeout) are returned as-is and retried next time, so a blip never hides a space until restart.
    fn space(&self, key_or_simple_name: &str) -> Result<Space> {
        let missing = || format!("Meegle 里找不到空间 {key_or_simple_name}，或你没有访问权限");
        if let Some(cached) = self.spaces.lock().unwrap().get(key_or_simple_name) {
            return cached.clone().with_context(missing);
        }
        let found = self
            .call(&["project", "search", "--project-key", key_or_simple_name])
            .with_context(|| format!("查询 Meegle 空间 {key_or_simple_name} 失败"))?;
        let space = found["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|project| Space {
                key: text(&project["project_key"]),
                simple_name: text(&project["simple_name"]),
                name: text(&project["name"]),
            })
            .find(|space| {
                space.key == key_or_simple_name || space.simple_name == key_or_simple_name
            });
        let mut spaces = self.spaces.lock().unwrap();
        spaces.insert(key_or_simple_name.to_string(), space.clone());
        if let Some(found) = &space {
            spaces.insert(found.key.clone(), space.clone());
            spaces.insert(found.simple_name.clone(), space.clone());
        }
        space.with_context(missing)
    }

    /// Work item URLs use the type's api_name (`story`), while todo lists only carry its type_key.
    fn type_name(&self, project_key: &str, type_key: &str) -> Result<String> {
        if let Some(name) = self
            .type_names
            .lock()
            .unwrap()
            .get(project_key)
            .and_then(|types| types.get(type_key))
        {
            return Ok(name.clone());
        }
        // A miss refetches: the type may have been created after the map was cached.
        let found = self
            .call(&["workitem", "meta-types", "--project-key", project_key])
            .with_context(|| format!("查询空间 {project_key} 的工作项类型失败"))?;
        // The CLI wraps the array as `{"list": [...]}`.
        let types: HashMap<String, String> = found["list"]
            .as_array()
            .or(found.as_array())
            .into_iter()
            .flatten()
            .map(|kind| (text(&kind["type_key"]), text(&kind["api_name"])))
            .filter(|(key, name)| !key.is_empty() && !name.is_empty())
            .collect();
        let name = types.get(type_key).cloned();
        self.type_names
            .lock()
            .unwrap()
            .insert(project_key.to_string(), types);
        name.with_context(|| format!("空间 {project_key} 没有类型 {type_key}"))
    }

    fn url(&self, simple_name: &str, type_name: &str, id: &str) -> String {
        format!("{}/{simple_name}/{type_name}/detail/{id}", self.host)
    }

    /// Best effort: a missing URL must not hide the todo itself. `failed` holds lookups that already
    /// failed during this listing, so one broken space costs one CLI call per refresh, not one per todo.
    fn url_for(
        &self,
        project_key: &str,
        type_key: &str,
        id: &str,
        failed: &mut HashSet<String>,
    ) -> (Option<String>, Option<String>) {
        let type_cache_key = format!("{project_key}/{type_key}");
        let type_name = if failed.contains(&type_cache_key) {
            None
        } else {
            let name = self.type_name(project_key, type_key).ok();
            if name.is_none() {
                failed.insert(type_cache_key);
            }
            name
        };
        let space = if failed.contains(project_key) {
            None
        } else {
            let space = self.space(project_key).ok();
            if space.is_none() {
                failed.insert(project_key.to_string());
            }
            space
        };
        let url = space
            .zip(type_name.as_ref())
            .map(|(space, name)| self.url(&space.simple_name, name, id));
        (url, type_name)
    }

    fn todo_item(&self, entry: &Value, failed: &mut HashSet<String>) -> Option<WorkItem> {
        let info = &entry["work_item_info"];
        let id = id_text(&info["work_item_id"])?;
        let project_key = text(&entry["project_key"]);
        if project_key.is_empty() {
            return None;
        }
        let type_key = text(&info["work_item_type_key"]);
        let (url, type_name) = self.url_for(&project_key, &type_key, &id, failed);
        Some(WorkItem {
            url,
            kind: type_name.or_else(|| non_empty(type_key)),
            space_name: non_empty(text(&entry["project_name"])),
            stage: non_empty(text(&entry["node_info"]["node_name"])),
            due: non_empty(text(&entry["schedule"]["end_time"])),
            title: text(&info["work_item_name"]),
            reference: ItemRef::new(TrackerKind::Meegle, project_key, id),
        })
    }
}

impl Tracker for Meegle {
    fn kind(&self) -> TrackerKind {
        TrackerKind::Meegle
    }

    fn my_todos(&self) -> Result<Vec<WorkItem>> {
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let mut failed = HashSet::new();
        let mut previous: Option<Vec<Value>> = None;
        for page in 1..=MAX_PAGES {
            let page_text = page.to_string();
            let found = self.call(&[
                "mywork",
                "todo",
                "--action",
                "todo",
                "--todo-scope",
                "all",
                "--page-num",
                &page_text,
            ])?;
            let entries = found["list"].as_array().cloned().unwrap_or_default();
            if entries.is_empty() {
                return Ok(items);
            }
            // Deduplication would hide a CLI that ignores --page-num, turning this into 40 slow calls.
            if previous.as_ref() == Some(&entries) {
                bail!("Meegle 待办分页没有前进（第 {page} 页和上一页相同）");
            }
            for entry in &entries {
                // One work item can appear once per pending node or subtask; list it once.
                if let Some(item) = self.todo_item(entry, &mut failed)
                    && seen.insert(item.reference.clone())
                {
                    items.push(item);
                }
            }
            let last_page = match found["total"].as_u64() {
                Some(total) => u64::from(page) * PAGE_SIZE >= total,
                // Without a total, a short page is the only end signal.
                None => (entries.len() as u64) < PAGE_SIZE,
            };
            if last_page {
                return Ok(items);
            }
            previous = Some(entries);
        }
        bail!("Meegle 待办超过 {MAX_PAGES} 页，已停止读取，列表不完整")
    }

    fn item(&self, reference: &ItemRef) -> Result<ItemDetail> {
        if reference.tracker != TrackerKind::Meegle {
            bail!("不是 Meegle 工作项：{}", reference.key());
        }
        let found = self.call(&[
            "workitem",
            "get",
            "--work-item-id",
            &reference.id,
            "--project-key",
            &reference.space,
        ])?;
        let attribute = &found["work_item_attribute"];
        let space = self.space(&reference.space).ok();
        // For custom types the detail call returns the type_key; URLs and todos use the api_name.
        let type_key = text(&attribute["work_item_type"]["key"]);
        let type_name = space
            .as_ref()
            .and_then(|space| self.type_name(&space.key, &type_key).ok())
            .unwrap_or(type_key);
        let nodes: Vec<String> = found["work_item_current_node"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|node| non_empty(text(&node["name"])))
            .collect();
        let stage = if nodes.is_empty() {
            non_empty(text(&attribute["work_item_status"]["name"]))
        } else {
            Some(nodes.join("、"))
        };
        let description = found["work_item_fields"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|field| field["key"] == "description")
            .map(|field| text(&field["value"]))
            .unwrap_or_default();
        let people = attribute["role_members"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|role| {
                let role_name = text(&role["name"]);
                role["members"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(move |member| Person {
                        role: role_name.clone(),
                        name: text(&member["name"]),
                        email: non_empty(text(&member["email"])),
                    })
            })
            .collect();
        Ok(ItemDetail {
            item: WorkItem {
                reference: reference.clone(),
                title: text(&attribute["work_item_name"]),
                url: space
                    .as_ref()
                    .filter(|_| !type_name.is_empty())
                    .map(|space| self.url(&space.simple_name, &type_name, &reference.id)),
                space_name: space.map(|space| space.name),
                kind: non_empty(type_name),
                stage,
                due: None,
            },
            description,
            people,
        })
    }

    fn resolve_url(&self, url: &str) -> Result<Option<ItemRef>> {
        // The CLI is signed in to one tenant; a simple_name from another host may name an unrelated space.
        let own_host = self.host.split("://").last().unwrap_or(&self.host);
        let Some(parsed) = parse_url(url).filter(|parsed| parsed.host == own_host) else {
            return Ok(None);
        };
        let space = self.space(&parsed.simple_name)?;
        Ok(Some(ItemRef::new(
            TrackerKind::Meegle,
            space.key,
            parsed.id,
        )))
    }

    fn comment(
        &self,
        reference: &ItemRef,
        markdown: &str,
        mode: WriteMode,
    ) -> Result<WriteOutcome> {
        let mut args = vec![
            "comment",
            "add",
            "--project-key",
            &reference.space,
            "--work-item-id",
            &reference.id,
            "--content",
            markdown,
        ];
        if mode == WriteMode::DryRun {
            args.push("--dry-run");
        }
        Ok(WriteOutcome {
            executed: mode == WriteMode::Execute,
            response: self.call(&args)?,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub host: String,
    pub simple_name: String,
    pub type_name: String,
    pub id: String,
}

/// `https://project.larksuite.com/<space>/<type>/detail/<id>`, tolerating query strings and fragments.
pub fn parse_url(url: &str) -> Option<ParsedUrl> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    if !HOSTS.contains(&host) {
        return None;
    }
    let path = path.split(['?', '#']).next()?;
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match parts.as_slice() {
        [space, kind, "detail", id] if id.bytes().all(|b| b.is_ascii_digit()) => Some(ParsedUrl {
            host: host.to_string(),
            simple_name: space.to_string(),
            type_name: kind.to_string(),
            id: id.to_string(),
        }),
        _ => None,
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

fn id_text(value: &Value) -> Option<String> {
    non_empty(text(value))
}

fn non_empty(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::command::fake::ScriptedRunner;

    const SPACE: &str =
        r#"{"projects":[{"name":"Demo Space","project_key":"p_demo","simple_name":"demo"}]}"#;
    const TYPES: &str = r#"{"list":[{"api_name":"story","name":"Requirement","type_key":"story"},{"api_name":"pro","name":"Project","type_key":"t_project"}]}"#;
    const PAGE_1: &str = r#"{"total":3,"list":[
        {"project_key":"p_demo","project_name":"Demo Space","node_info":{"node_name":"PRD 产出"},"schedule":{"end_time":"2026-11-01"},"work_item_info":{"work_item_id":1002,"work_item_name":"上传失败提示","work_item_type_key":"story"}},
        {"project_key":"p_demo","project_name":"Demo Space","node_info":{"node_name":""},"schedule":{},"work_item_info":{"work_item_id":1002,"work_item_name":"上传失败提示","work_item_type_key":"story"}},
        {"project_key":"p_demo","project_name":"Demo Space","node_info":{"node_name":""},"schedule":{"end_time":""},"work_item_info":{"work_item_id":1003,"work_item_name":"新版首页上线","work_item_type_key":"t_project"}}
    ]}"#;
    const DETAIL: &str = r#"{
        "work_item_attribute":{"work_item_name":"上传失败提示","work_item_type":{"key":"story","name":"Requirement"},"work_item_status":{"name":"PRD in progress"},
            "role_members":[{"key":"role_pm","name":"Product Manager","members":[{"name":"Alice","email":"alice@example.com"}]},{"key":"role_qa","name":"QA"}]},
        "work_item_current_node":[{"id":"doing","name":"PRD 产出"}],
        "work_item_fields":[{"key":"priority","value":{"label":"P1"}},{"key":"description","value":"背景：没有提示"}]
    }"#;

    fn meegle(runner: ScriptedRunner) -> (Meegle, Arc<ScriptedRunner>) {
        let runner = Arc::new(runner);
        let tracker = Meegle::new(
            "/usr/bin/meegle".into(),
            runner.clone(),
            "https://project.larksuite.com",
        );
        (tracker, runner)
    }

    #[test]
    fn cli_failures_are_not_cached_but_missing_spaces_are() {
        let (tracker, _) =
            meegle(ScriptedRunner::default().fail(&["project", "search"], "network down"));
        let error = format!("{:#}", tracker.space("p_demo").unwrap_err());
        assert!(
            error.contains("network down"),
            "the real cause is reported: {error}"
        );
        assert!(tracker.spaces.lock().unwrap().get("p_demo").is_none());

        let (tracker, runner) =
            meegle(ScriptedRunner::default().on(&["project", "search"], r#"{"projects":[]}"#));
        assert!(tracker.space("gone").is_err());
        assert!(tracker.space("gone").is_err());
        assert_eq!(runner.calls().len(), 1, "a confirmed miss is cached");
    }

    #[test]
    fn resolve_url_ignores_other_tenants() {
        let (tracker, runner) = meegle(ScriptedRunner::default().on(&["project", "search"], SPACE));
        assert_eq!(
            tracker
                .resolve_url("https://project.feishu.cn/demo/story/detail/1")
                .unwrap(),
            None
        );
        assert!(runner.calls().is_empty());
    }

    #[test]
    fn paging_without_total_stops_on_a_short_page_and_rejects_a_stuck_cursor() {
        let page = r#"{"list":[{"project_key":"p_demo","work_item_info":{"work_item_id":1,"work_item_name":"a","work_item_type_key":"story"}}]}"#;
        let (tracker, runner) = meegle(
            ScriptedRunner::default()
                .on(&["mywork"], page)
                .on(&["project", "search"], SPACE)
                .on(&["meta-types"], TYPES),
        );
        assert_eq!(tracker.my_todos().unwrap().len(), 1);
        assert_eq!(
            runner.calls().iter().filter(|c| c[0] == "mywork").count(),
            1
        );

        let full = format!(
            r#"{{"total":500,"list":[{}]}}"#,
            (0..50)
                .map(|i| format!(r#"{{"project_key":"p_demo","work_item_info":{{"work_item_id":{i},"work_item_name":"t","work_item_type_key":"story"}}}}"#))
                .collect::<Vec<_>>()
                .join(",")
        );
        let (tracker, _) = meegle(
            ScriptedRunner::default()
                .on(&["mywork"], &full)
                .on(&["project", "search"], SPACE)
                .on(&["meta-types"], TYPES),
        );
        let error = tracker.my_todos().unwrap_err().to_string();
        assert!(error.contains("分页没有前进"), "{error}");
    }

    #[test]
    fn parses_work_item_urls() {
        assert_eq!(
            parse_url("https://project.larksuite.com/demo/story/detail/1002?tab=1#c"),
            Some(ParsedUrl {
                host: "project.larksuite.com".into(),
                simple_name: "demo".into(),
                type_name: "story".into(),
                id: "1002".into()
            })
        );
        assert!(parse_url("https://project.feishu.cn/x/issue/detail/1").is_some());
        assert_eq!(parse_url("https://example.com/demo/story/detail/1"), None);
        assert_eq!(
            parse_url("https://project.larksuite.com/demo/story/detail/abc"),
            None
        );
        assert_eq!(
            parse_url("https://project.larksuite.com/demo/storyView/x"),
            None
        );
    }

    #[test]
    fn todos_dedupe_items_and_build_urls() {
        let (tracker, runner) = meegle(
            ScriptedRunner::default()
                .on(&["mywork", "--page-num", "1"], PAGE_1)
                .on(&["project", "search"], SPACE)
                .on(&["meta-types"], TYPES),
        );
        let todos = tracker.my_todos().unwrap();
        assert_eq!(todos.len(), 2);
        assert_eq!(todos[0].reference.key(), "meegle:p_demo:1002");
        assert_eq!(todos[0].stage.as_deref(), Some("PRD 产出"));
        assert_eq!(todos[0].due.as_deref(), Some("2026-11-01"));
        assert_eq!(
            todos[0].url.as_deref(),
            Some("https://project.larksuite.com/demo/story/detail/1002")
        );
        assert_eq!(
            todos[1].url.as_deref(),
            Some("https://project.larksuite.com/demo/pro/detail/1003")
        );
        assert_eq!(todos[1].due, None);
        // Space and type metadata are fetched once and cached.
        let calls = runner.calls();
        assert_eq!(calls.iter().filter(|c| c[0] == "project").count(), 1);
        assert_eq!(calls.iter().filter(|c| c[1] == "meta-types").count(), 1);
        assert!(
            calls
                .iter()
                .all(|c| c.ends_with(&["--format".into(), "json".into()]))
        );
    }

    #[test]
    fn todos_page_until_total_is_reached() {
        let full_page = format!(
            r#"{{"total":51,"list":[{}]}}"#,
            (0..50)
                .map(|i| format!(r#"{{"project_key":"p_demo","work_item_info":{{"work_item_id":{i},"work_item_name":"t{i}","work_item_type_key":"story"}}}}"#))
                .collect::<Vec<_>>()
                .join(",")
        );
        let last_page = r#"{"total":51,"list":[{"project_key":"p_demo","work_item_info":{"work_item_id":99,"work_item_name":"last","work_item_type_key":"story"}}]}"#;
        let (tracker, runner) = meegle(
            ScriptedRunner::default()
                .on(&["mywork", "--page-num", "1"], &full_page)
                .on(&["mywork", "--page-num", "2"], last_page)
                .on(&["project", "search"], SPACE)
                .on(&["meta-types"], TYPES),
        );
        assert_eq!(tracker.my_todos().unwrap().len(), 51);
        assert_eq!(
            runner.calls().iter().filter(|c| c[0] == "mywork").count(),
            2
        );
    }

    #[test]
    fn missing_metadata_keeps_the_todo_without_a_url() {
        let (tracker, runner) = meegle(
            ScriptedRunner::default()
                .on(&["mywork"], PAGE_1)
                .fail(&["project", "search"], "no permission")
                .on(&["meta-types"], TYPES),
        );
        let todos = tracker.my_todos().unwrap();
        assert_eq!(todos.len(), 2);
        assert!(todos.iter().all(|todo| todo.url.is_none()));
        // The failed lookup is remembered instead of repeated for every todo in that space.
        assert_eq!(
            runner.calls().iter().filter(|c| c[0] == "project").count(),
            1
        );
    }

    #[test]
    fn item_reads_description_people_and_stage() {
        let (tracker, _) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], DETAIL)
                .on(&["project", "search"], SPACE)
                .on(&["meta-types"], TYPES),
        );
        let detail = tracker
            .item(&ItemRef::new(TrackerKind::Meegle, "p_demo", "1002"))
            .unwrap();
        assert_eq!(detail.item.title, "上传失败提示");
        assert_eq!(detail.item.stage.as_deref(), Some("PRD 产出"));
        assert_eq!(detail.description, "背景：没有提示");
        assert_eq!(detail.people.len(), 1);
        assert_eq!(detail.people[0].role, "Product Manager");
        assert_eq!(
            detail.item.url.as_deref(),
            Some("https://project.larksuite.com/demo/story/detail/1002")
        );
    }

    #[test]
    fn detail_urls_match_todo_urls_for_custom_types() {
        let custom = DETAIL.replace(
            r#""key":"story","name":"Requirement""#,
            r#""key":"t_project","name":"Project""#,
        );
        let (tracker, _) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], &custom)
                .on(&["project", "search"], SPACE)
                .on(&["meta-types"], TYPES),
        );
        let detail = tracker
            .item(&ItemRef::new(TrackerKind::Meegle, "p_demo", "1003"))
            .unwrap();
        assert_eq!(
            detail.item.url.as_deref(),
            Some("https://project.larksuite.com/demo/pro/detail/1003")
        );
    }

    #[test]
    fn resolve_url_canonicalizes_the_space_key() {
        let (tracker, _) = meegle(ScriptedRunner::default().on(&["project", "search"], SPACE));
        let resolved = tracker
            .resolve_url("https://project.larksuite.com/demo/story/detail/1002")
            .unwrap();
        assert_eq!(
            resolved,
            Some(ItemRef::new(TrackerKind::Meegle, "p_demo", "1002"))
        );
        assert_eq!(tracker.resolve_url("https://example.com/a").unwrap(), None);
    }

    #[test]
    fn comment_dry_run_is_explicit() {
        let (tracker, runner) =
            meegle(ScriptedRunner::default().on(&["comment"], r#"{"dry_run":true}"#));
        let reference = ItemRef::new(TrackerKind::Meegle, "p_demo", "1");
        let outcome = tracker
            .comment(&reference, "hi", WriteMode::DryRun)
            .unwrap();
        assert!(!outcome.executed);
        assert!(runner.calls()[0].contains(&"--dry-run".to_string()));

        let (tracker, runner) =
            meegle(ScriptedRunner::default().on(&["comment"], r#"{"comment_id":"9"}"#));
        let outcome = tracker
            .comment(&reference, "hi", WriteMode::Execute)
            .unwrap();
        assert!(outcome.executed);
        assert!(!runner.calls()[0].contains(&"--dry-run".to_string()));
    }
}
