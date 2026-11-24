//! Meegle (Lark Project) through the official `meegle` CLI, which runs as the signed-in user.
use super::{
    Created, ItemDetail, ItemRef, Person, Tracker, TrackerKind, WorkItem, WriteMode, WriteOutcome,
    command::{Runner, SystemRunner, find_executable},
};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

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

    /// `site` is the team's own Meegle address from settings. `None` when the CLI is not installed;
    /// sign-in problems surface on the first call instead.
    pub fn detect(site: &str) -> Option<Self> {
        find_executable("meegle")
            .map(|program| Self::new(program, Arc::new(SystemRunner::default()), site))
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
        let found = self
            .call(&[
                "workitem",
                "get",
                "--work-item-id",
                &reference.id,
                "--project-key",
                &reference.space,
            ])
            // 已删除的单 CLI 报 WorkItemNotFound，其他失败原样返回
            .map_err(|error| {
                if format!("{error:#}").contains("WorkItemNotFound") {
                    anyhow::Error::new(super::ItemNotFound)
                        .context(format!("Meegle 工作项 {} 已经被删除", reference.id))
                } else {
                    error
                }
            })?;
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
            // 需求（story）走完节点流是 end，缺陷（issue）的状态流关闭是 CLOSED
            finished: matches!(
                text(&attribute["work_item_status"]["key"])
                    .to_ascii_lowercase()
                    .as_str(),
                "end" | "closed"
            ),
        })
    }

    fn resolve_url(&self, url: &str) -> Result<Option<ItemRef>> {
        // The CLI is signed in to one tenant; a simple_name from another host may name an unrelated space.
        let own_host = self.host.split("://").last().unwrap_or(&self.host);
        let Some(parsed) =
            parse_url(url).filter(|parsed| parsed.host.eq_ignore_ascii_case(own_host))
        else {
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

    fn create_from_template(
        &self,
        template: &ItemRef,
        title: &str,
        description: &str,
        roles: &[String],
        mode: WriteMode,
    ) -> Result<Created> {
        if title.trim().is_empty() {
            bail!("需求标题不能为空");
        }
        let found = self
            .call(&[
                "workitem",
                "get",
                "--work-item-id",
                &template.id,
                "--project-key",
                &template.space,
                "--fields",
                "_all",
            ])
            .context("读取需求模板失败")?;
        let attribute = &found["work_item_attribute"];
        let template_id = id_text(&attribute["template"]["id"])
            .context("需求模板缺少流程模板 ID，无法照它建单")?;
        let type_key =
            id_text(&attribute["work_item_type"]["key"]).context("需求模板缺少工作项类型")?;
        let role_keys = template_role_keys(attribute, roles)?;
        let space = self.space(&template.space)?;
        let mut warnings = Vec::new();
        // The sprint is optional for the API; a lookup problem must not block creating the item.
        let sprint = match self.upcoming_sprint(&space.simple_name) {
            Ok(Some(sprint)) => Some(sprint),
            Ok(None) => {
                warnings.push("没找到今天及以后的迭代，规划迭代没填。".to_string());
                None
            }
            Err(error) => {
                warnings.push(format!("查询迭代失败，规划迭代没填：{error:#}"));
                None
            }
        };
        let mut fields = vec![
            field("template", template_id),
            field("name", title.trim().to_string()),
            field("description", description.trim().to_string()),
        ];
        if let Some(sprint) = sprint {
            fields.push(field("planning_sprint", format!("[{sprint}]")));
        }
        for entry in found["work_item_fields"].as_array().into_iter().flatten() {
            let key = text(&entry["key"]);
            let copyable = key.starts_with("field_") || key == "tags" || key == "priority";
            if copyable && let Some(value) = option_value(&entry["value"]) {
                fields.push(field(&key, value));
            }
        }
        let mut args = vec![
            "workitem".to_string(),
            "create".into(),
            "--project-key".into(),
            space.key.clone(),
            "--work-item-type".into(),
            type_key.clone(),
            "--params".into(),
            serde_json::json!({ "fields": fields }).to_string(),
        ];
        if mode == WriteMode::DryRun {
            args.push("--dry-run".into());
        }
        if mode == WriteMode::DryRun {
            let response = self.call(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
            return Ok(Created {
                item: None,
                warnings,
                response,
            });
        }
        // From here on the server may already hold the item. A timeout or an unreadable answer is
        // "uncertain", never "failed": telling the user it failed invites a duplicate.
        let mut owned = args.clone();
        owned.extend(["--format".into(), "json".into()]);
        let out = match self.runner.run(&self.program, &owned) {
            Ok(out) => out,
            Err(error) if format!("{error:#}").contains("没有返回") => {
                return Err(CreateUncertain(format!("{error:#}")).into());
            }
            Err(error) => return Err(missing_fields_hint(error)),
        };
        let response: Value = serde_json::from_str(&out)
            .map_err(|_| CreateUncertain(out.chars().take(500).collect()))?;
        let id = id_text(&response["work_item_id"])
            .or_else(|| id_text(&response["data"]["work_item_id"]))
            .ok_or_else(|| CreateUncertain(response.to_string()))?;
        if role_keys.is_empty() {
            warnings
                .push("没有指定角色，需求单上的角色都是空的，请在 Meegle 上按需求补上。".into());
        } else if let Err(error) = self.assign_self(&space.key, &id, &role_keys) {
            warnings.push(format!("单已建好，但设置角色失败：{error:#}"));
        }
        // A custom type's raw key makes a URL that 404s, so no URL beats a wrong one.
        let type_name = self.type_name(&space.key, &type_key).ok();
        Ok(Created {
            item: Some(WorkItem {
                reference: ItemRef::new(TrackerKind::Meegle, space.key.clone(), id.clone()),
                title: title.trim().to_string(),
                space_name: non_empty(space.name.clone()),
                url: type_name
                    .as_ref()
                    .map(|name| self.url(&space.simple_name, name, &id)),
                kind: type_name.or(Some(type_key)),
                stage: None,
                due: None,
            }),
            warnings,
            response,
        })
    }
}

impl Meegle {
    /// The nearest iteration named `YYYY.MM.DD` on or after today; `None` when the space has none.
    fn upcoming_sprint(&self, simple_name: &str) -> Result<Option<String>> {
        let found = self
            .call(&[
                "workitem",
                "query",
                "--project-key",
                simple_name,
                "--mql",
                &format!("SELECT work_item_id, name FROM {simple_name}.sprint"),
                "--auto-paginate",
            ])
            .context("查询迭代失败")?;
        let today = today_dotted();
        let mut sprints: Vec<(String, String)> = found["data"]
            .as_object()
            .into_iter()
            .flat_map(|groups| groups.values())
            .flat_map(|rows| rows.as_array().cloned().unwrap_or_default())
            .filter_map(|row| {
                let fields = row["moql_field_list"].as_array()?.clone();
                let get = |key: &str| {
                    fields
                        .iter()
                        .find(|f| f["key"] == key)
                        .map(|f| f["value"].clone())
                };
                let id = id_text(&get("work_item_id")?["long_value"])?;
                let name = text(&get("name")?["string_value"]);
                Some((name, id))
            })
            .filter(|(name, _)| is_dotted_date(name) && name.as_str() >= today.as_str())
            .collect();
        sprints.sort();
        Ok(sprints.into_iter().next().map(|(_, id)| id))
    }

    fn assign_self(&self, project_key: &str, id: &str, roles: &[String]) -> Result<()> {
        let me = self.call(&["user", "me"])?;
        let user_key = id_text(&me["user_key"]).context("读不到当前登录用户")?;
        let operations: Vec<Value> = roles
            .iter()
            .map(|role| serde_json::json!({ "op": "add", "role_key": role, "user_keys": [user_key] }))
            .collect();
        let params = serde_json::json!({ "role_operate": operations }).to_string();
        self.call(&[
            "workitem",
            "update",
            "--project-key",
            project_key,
            "--work-item-id",
            id,
            "--params",
            &params,
        ])?;
        Ok(())
    }
}

/// Meegle rejects a create when the space made a field required after the template was written.
/// Point the user at the template instead of leaving them a JSON error dump.
fn missing_fields_hint(error: anyhow::Error) -> anyhow::Error {
    let text = format!("{error:#}");
    if !text.contains("ErrFieldRequired") {
        return error;
    }
    let detail = text
        .split("message=")
        .nth(1)
        .and_then(|rest| rest.split(",retriable").next())
        .map(|detail| detail.replace("{field_name}({field_key}) ", ""))
        .unwrap_or_else(|| text.clone());
    anyhow::anyhow!(
        "需求模板缺少 Meegle 现在要求必填的字段，没有建单。请先在模板单上补齐后再试：{detail}"
    )
}

fn field(key: &str, value: String) -> Value {
    serde_json::json!({ "field_key": key, "field_value": value })
}

/// Read format → write format. Single choice `{"label","value"}` becomes the bare option id;
/// multi choice becomes a JSON string `[{"option_id": …}]`. Anything else is not a choice.
fn option_value(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) if map.contains_key("label") => {
            map.get("value").map(text).and_then(non_empty)
        }
        Value::Array(items) if !items.is_empty() => {
            let ids = items
                .iter()
                .map(|item| item.get("label").and(non_empty(text(&item["value"]))))
                .collect::<Option<Vec<_>>>()?;
            Some(
                Value::Array(
                    ids.into_iter()
                        .map(|id| serde_json::json!({ "option_id": id }))
                        .collect(),
                )
                .to_string(),
            )
        }
        _ => None,
    }
}

fn is_dotted_date(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'.'
        && bytes[7] == b'.'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

/// Today in local time as `YYYY.MM.DD`. Local, not UTC: in Beijing the UTC date lags until 08:00.
fn today_dotted() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = (secs + local_offset_secs(secs)).div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}.{month:02}.{day:02}")
}

fn local_offset_secs(at: i64) -> i64 {
    let time = at as libc::time_t;
    // SAFETY: localtime_r only writes into the zeroed tm we own.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff
}

/// Howard Hinnant's days-to-civil algorithm for the proleptic Gregorian calendar.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The create request reached Meegle but its outcome is unknown (timeout, unreadable answer).
/// The item may exist; callers must not offer a blind retry.
#[derive(Debug)]
pub struct CreateUncertain(pub String);

impl std::fmt::Display for CreateUncertain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "建单请求已发到 Meegle，但没能确认结果。单可能已经建好，请先去 Meegle 确认，不要直接重试。返回内容：{}",
            self.0
        )
    }
}

impl std::error::Error for CreateUncertain {}

#[derive(Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub host: String,
    pub simple_name: String,
    pub type_name: String,
    pub id: String,
}

/// `https://<site>/<space>/<type>/detail/<id>` on any host; callers check the host is the configured site.
pub fn parse_url(url: &str) -> Option<ParsedUrl> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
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

/// What the user typed as the site, e.g. a work item link copied from the browser, reduced to `https://host`.
pub fn site_origin(input: &str) -> Option<String> {
    let rest = input.trim().strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    let valid = host.contains('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.:".contains(&b));
    valid.then(|| format!("https://{host}"))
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

/// Maps the requested role names (or keys) onto the template's role keys, case-insensitively.
fn template_role_keys(attribute: &Value, wanted: &[String]) -> Result<Vec<String>> {
    let available: Vec<(String, String)> = attribute["role_members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|role| Some((id_text(&role["key"])?, text(&role["name"]))))
        .collect();
    let mut keys = Vec::new();
    let mut unknown = Vec::new();
    for name in wanted.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        match available
            .iter()
            .find(|(key, label)| key.eq_ignore_ascii_case(name) || label.eq_ignore_ascii_case(name))
        {
            Some((key, _)) if !keys.contains(key) => keys.push(key.clone()),
            Some(_) => {}
            None => unknown.push(name.to_string()),
        }
    }
    if !unknown.is_empty() {
        let names: Vec<&str> = available.iter().map(|(_, label)| label.as_str()).collect();
        bail!(
            "需求模板里没有这些角色：{}。可选的角色：{}",
            unknown.join("、"),
            names.join("、")
        );
    }
    Ok(keys)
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
            "https://meegle.example.com",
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
    fn the_site_setting_accepts_a_pasted_link_and_rejects_non_https() {
        assert_eq!(
            site_origin(" https://Meegle.Example.com/demo/story/detail/1?x=1 ").as_deref(),
            Some("https://meegle.example.com")
        );
        assert_eq!(
            site_origin("https://meegle.example.com").as_deref(),
            Some("https://meegle.example.com")
        );
        assert_eq!(site_origin("http://meegle.example.com"), None);
        assert_eq!(site_origin("meegle.example.com"), None);
        assert_eq!(site_origin("https://localhost"), None);
    }

    #[test]
    fn resolve_url_ignores_other_tenants() {
        let (tracker, runner) = meegle(ScriptedRunner::default().on(&["project", "search"], SPACE));
        assert_eq!(
            tracker
                .resolve_url("https://other.example.com/demo/story/detail/1")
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

    const TEMPLATE: &str = r#"{
        "work_item_attribute":{"work_item_name":"需求模板","template":{"id":9001},"work_item_type":{"key":"story"},
            "role_members":[{"key":"role_pm","name":"Product Manager","members":[{"name":"Bob"}]},{"key":"role_dev","name":"Developer"}]},
        "work_item_fields":[
            {"key":"priority","value":{"label":"P1","value":"1"}},
            {"key":"tags","value":[{"label":"Iteration","value":"opt_tag"}]},
            {"key":"field_platform","value":[{"label":"Web","value":"opt_web"}]},
            {"key":"field_flag","value":{"label":"No","value":"opt_no"}},
            {"key":"field_note","value":"Requirement template note"},
            {"key":"planning_sprint","value":[{"id":9002,"name":"2026.07.27"}]},
            {"key":"current_status_operator","value":[{"key":"1","name":"Bob"}]},
            {"key":"start_time","value":{"iso_time":"2026-06-23T02:20:24Z"}},
            {"key":"field_extra","value":null}
        ]}"#;
    const SPRINTS: &str = r#"{"data":{"1":[
        {"moql_field_list":[{"key":"work_item_id","value":{"long_value":1}},{"key":"name","value":{"string_value":"2000.01.01"}}]},
        {"moql_field_list":[{"key":"work_item_id","value":{"long_value":3}},{"key":"name","value":{"string_value":"2999.12.31"}}]},
        {"moql_field_list":[{"key":"work_item_id","value":{"long_value":2}},{"key":"name","value":{"string_value":"2999.01.05"}}]},
        {"moql_field_list":[{"key":"work_item_id","value":{"long_value":4}},{"key":"name","value":{"string_value":"Q3 冲刺"}}]}
    ]}}"#;

    fn created_fields(runner: &ScriptedRunner) -> Vec<Value> {
        let call = runner
            .calls()
            .into_iter()
            .find(|c| c[0] == "workitem" && c[1] == "create")
            .expect("create call");
        let params = &call[call.iter().position(|a| a == "--params").unwrap() + 1];
        serde_json::from_str::<Value>(params).unwrap()["fields"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn field_value(fields: &[Value], key: &str) -> Option<String> {
        fields
            .iter()
            .find(|f| f["field_key"] == key)
            .map(|f| text(&f["field_value"]))
    }

    #[test]
    fn create_from_template_copies_choices_not_text_and_takes_only_the_requested_roles() {
        let (tracker, runner) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], TEMPLATE)
                .on(&["project", "search"], SPACE)
                .on(&["workitem", "query"], SPRINTS)
                .on(&["workitem", "create"], r#"{"work_item_id":99}"#)
                .on(&["meta-types"], TYPES)
                .on(&["user", "me"], r#"{"user_key":"me-key"}"#)
                .on(&["workitem", "update"], "{}"),
        );
        let created = tracker
            .create_from_template(
                &ItemRef::new(TrackerKind::Meegle, "p_demo", "1001"),
                "  上传失败提示  ",
                "背景：没有提示",
                &["developer".to_string()],
                WriteMode::Execute,
            )
            .unwrap();
        let item = created.item.unwrap();
        assert_eq!(item.reference.key(), "meegle:p_demo:99");
        assert_eq!(item.title, "上传失败提示");
        assert_eq!(
            item.url.as_deref(),
            Some("https://meegle.example.com/demo/story/detail/99")
        );
        assert!(created.warnings.is_empty());

        let fields = created_fields(&runner);
        assert_eq!(field_value(&fields, "template").as_deref(), Some("9001"));
        assert_eq!(
            field_value(&fields, "name").as_deref(),
            Some("上传失败提示")
        );
        assert_eq!(
            field_value(&fields, "description").as_deref(),
            Some("背景：没有提示")
        );
        assert_eq!(field_value(&fields, "priority").as_deref(), Some("1"));
        assert_eq!(
            field_value(&fields, "field_flag").as_deref(),
            Some("opt_no")
        );
        assert_eq!(
            field_value(&fields, "tags").as_deref(),
            Some(r#"[{"option_id":"opt_tag"}]"#)
        );
        // The nearest future iteration replaces the template's stale one.
        assert_eq!(
            field_value(&fields, "planning_sprint").as_deref(),
            Some("[2]")
        );
        for skipped in [
            "field_note",
            "current_status_operator",
            "start_time",
            "field_extra",
        ] {
            assert_eq!(
                field_value(&fields, skipped),
                None,
                "{skipped} must not be copied"
            );
        }

        // The creator takes the requested role, not the one the template happens to staff.
        let update = runner
            .calls()
            .into_iter()
            .find(|c| c[1] == "update")
            .unwrap();
        let params = &update[update.iter().position(|a| a == "--params").unwrap() + 1];
        assert!(params.contains("role_dev") && params.contains("me-key"));
        assert!(!params.contains("role_pm"));
    }

    #[test]
    fn create_from_template_dry_run_stops_before_writing_roles() {
        let (tracker, runner) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], TEMPLATE)
                .on(&["project", "search"], SPACE)
                .on(&["workitem", "query"], SPRINTS)
                .on(&["workitem", "create", "--dry-run"], r#"{"dry_run":true}"#),
        );
        let created = tracker
            .create_from_template(
                &ItemRef::new(TrackerKind::Meegle, "p_demo", "1"),
                "t",
                "",
                &["Developer".to_string()],
                WriteMode::DryRun,
            )
            .unwrap();
        assert_eq!(created.item, None);
        assert!(
            runner
                .calls()
                .iter()
                .all(|c| c[1] != "update" && c[0] != "user")
        );
    }

    #[test]
    fn role_failure_after_creation_is_a_warning_not_an_error() {
        let (tracker, _) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], TEMPLATE)
                .on(&["project", "search"], SPACE)
                .on(&["workitem", "query"], SPRINTS)
                .on(&["workitem", "create"], r#"{"data":{"work_item_id":"7"}}"#)
                .on(&["meta-types"], TYPES)
                .fail(&["user", "me"], "未登录"),
        );
        let created = tracker
            .create_from_template(
                &ItemRef::new(TrackerKind::Meegle, "p_demo", "1"),
                "t",
                "",
                &["Developer".to_string()],
                WriteMode::Execute,
            )
            .unwrap();
        assert_eq!(created.item.unwrap().reference.id, "7");
        assert_eq!(created.warnings.len(), 1);
        assert!(created.warnings[0].contains("未登录"));
    }

    #[test]
    fn an_unknown_role_fails_before_the_item_is_created_and_lists_the_choices() {
        let (tracker, runner) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], TEMPLATE)
                .on(&["project", "search"], SPACE),
        );
        let error = tracker
            .create_from_template(
                &ItemRef::new(TrackerKind::Meegle, "p_demo", "1"),
                "t",
                "",
                &["后端".to_string()],
                WriteMode::Execute,
            )
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("后端") && error.contains("Product Manager、Developer"),
            "{error}"
        );
        assert!(runner.calls().iter().all(|c| c[1] != "create"));
    }

    #[test]
    fn creating_without_roles_assigns_nobody_and_says_so() {
        let (tracker, runner) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], TEMPLATE)
                .on(&["project", "search"], SPACE)
                .on(&["workitem", "query"], SPRINTS)
                .on(&["workitem", "create"], r#"{"work_item_id":99}"#)
                .on(&["meta-types"], TYPES),
        );
        let created = tracker
            .create_from_template(
                &ItemRef::new(TrackerKind::Meegle, "p_demo", "1"),
                "t",
                "",
                &[],
                WriteMode::Execute,
            )
            .unwrap();
        assert!(
            created.warnings[0].contains("没有指定角色"),
            "{:?}",
            created.warnings
        );
        assert!(
            runner
                .calls()
                .iter()
                .all(|c| c[1] != "update" && c[0] != "user")
        );
    }

    #[test]
    fn a_template_missing_required_fields_explains_what_to_fix() {
        let (tracker, _) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], TEMPLATE)
                .on(&["project", "search"], SPACE)
                .on(&["workitem", "query"], SPRINTS)
                .fail(
                    &["workitem", "create"],
                    r#"{"error":{"message":"error=ErrFieldRequired,message={field_name}({field_key}) 必填,是否对外发布(field_release) 必填,retriable=false"}}"#,
                ),
        );
        let error = tracker
            .create_from_template(
                &ItemRef::new(TrackerKind::Meegle, "p_demo", "1"),
                "t",
                "",
                &[],
                WriteMode::Execute,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("请先在模板单上补齐"), "{error}");
        assert!(
            error.contains("是否对外发布(field_release) 必填"),
            "{error}"
        );
        assert!(!error.contains("retriable"), "{error}");
    }

    fn create_with(runner: ScriptedRunner) -> Result<Created> {
        let (tracker, _) = meegle(runner);
        tracker.create_from_template(
            &ItemRef::new(TrackerKind::Meegle, "p_demo", "1"),
            "t",
            "",
            &["Developer".to_string()],
            WriteMode::Execute,
        )
    }

    #[test]
    fn an_unreadable_create_answer_is_uncertain_not_failed() {
        for answer in ["not json", r#"{"data":{"work_item":{"id":7}}}"#] {
            let error = create_with(
                ScriptedRunner::default()
                    .on(&["workitem", "get"], TEMPLATE)
                    .on(&["project", "search"], SPACE)
                    .on(&["workitem", "query"], SPRINTS)
                    .on(&["workitem", "create"], answer),
            )
            .unwrap_err();
            assert!(
                error.downcast_ref::<CreateUncertain>().is_some(),
                "{answer}: {error}"
            );
            assert!(error.to_string().contains("不要直接重试"));
        }
        let error = create_with(
            ScriptedRunner::default()
                .on(&["workitem", "get"], TEMPLATE)
                .on(&["project", "search"], SPACE)
                .on(&["workitem", "query"], SPRINTS)
                .fail(&["workitem", "create"], "meegle 超过 60 秒没有返回"),
        )
        .unwrap_err();
        assert!(error.downcast_ref::<CreateUncertain>().is_some(), "{error}");
    }

    #[test]
    fn a_failed_sprint_lookup_still_creates_with_a_warning() {
        let created = create_with(
            ScriptedRunner::default()
                .on(&["workitem", "get"], TEMPLATE)
                .on(&["project", "search"], SPACE)
                .fail(&["workitem", "query"], "no sprint type")
                .on(&["workitem", "create"], r#"{"work_item_id":5}"#)
                .on(&["meta-types"], TYPES)
                .on(&["user", "me"], r#"{"user_key":"k"}"#)
                .on(&["workitem", "update"], "{}"),
        )
        .unwrap();
        assert_eq!(created.item.unwrap().reference.id, "5");
        assert_eq!(created.warnings.len(), 1);
        assert!(created.warnings[0].contains("规划迭代没填"));
    }

    #[test]
    fn civil_dates_match_known_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_748), (2026, 10, 22));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert!(is_dotted_date(&today_dotted()));
    }

    #[test]
    fn parses_work_item_urls() {
        assert_eq!(
            parse_url("https://meegle.example.com/demo/story/detail/1002?tab=1#c"),
            Some(ParsedUrl {
                host: "meegle.example.com".into(),
                simple_name: "demo".into(),
                type_name: "story".into(),
                id: "1002".into()
            })
        );
        assert!(parse_url("https://other.example.com/x/issue/detail/1").is_some());
        assert_eq!(
            parse_url("https://meegle.example.com/demo/story/detail/abc"),
            None
        );
        assert_eq!(
            parse_url("https://meegle.example.com/demo/storyView/x"),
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
            Some("https://meegle.example.com/demo/story/detail/1002")
        );
        assert_eq!(
            todos[1].url.as_deref(),
            Some("https://meegle.example.com/demo/pro/detail/1003")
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
        assert!(!detail.finished);
        assert_eq!(detail.description, "背景：没有提示");
        assert_eq!(detail.people.len(), 1);
        assert_eq!(detail.people[0].role, "Product Manager");
        assert_eq!(
            detail.item.url.as_deref(),
            Some("https://meegle.example.com/demo/story/detail/1002")
        );
    }

    #[test]
    fn a_closed_item_reads_as_finished_with_its_status_as_the_stage() {
        const CLOSED: &str = r#"{
            "work_item_attribute":{"work_item_name":"对话输入框自动补全加 Tab 按键提示","work_item_type":{"key":"story","name":"Requirement"},"work_item_status":{"key":"end","name":"Closed"},"role_members":[]},
            "work_item_fields":[]
        }"#;
        let (tracker, _) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], CLOSED)
                .on(&["project", "search"], SPACE)
                .on(&["meta-types"], TYPES),
        );
        let detail = tracker
            .item(&ItemRef::new(TrackerKind::Meegle, "p_demo", "1004"))
            .unwrap();
        assert!(detail.finished);
        assert_eq!(detail.item.stage.as_deref(), Some("Closed"));
        let defect = r#"{"work_item_attribute":{"work_item_name":"缺陷","work_item_type":{"key":"issue","name":"Defect"},"work_item_status":{"key":"CLOSED","name":"Closed"},"role_members":[]},"work_item_fields":[]}"#;
        let (tracker, _) = meegle(
            ScriptedRunner::default()
                .on(&["workitem", "get"], defect)
                .on(&["project", "search"], SPACE)
                .on(&["meta-types"], TYPES),
        );
        let detail = tracker
            .item(&ItemRef::new(TrackerKind::Meegle, "p_demo", "1005"))
            .unwrap();
        assert!(detail.finished, "a closed defect is finished too");
    }

    #[test]
    fn a_deleted_item_is_reported_as_not_found_and_other_failures_are_not() {
        let (tracker, _) = meegle(ScriptedRunner::default().fail(
            &["workitem", "get"],
            r#"meegle 执行失败（exit status: 1）：{"data":null,"error":{"code":"SERVER_CALL_FAILED","message":"error=WorkItemNotFound,message=work item 24844628 was not found."}}"#,
        ));
        let error = tracker
            .item(&ItemRef::new(TrackerKind::Meegle, "p_demo", "24844628"))
            .unwrap_err();
        assert!(super::super::is_not_found(&error));
        let (tracker, _) = meegle(
            ScriptedRunner::default().fail(&["workitem", "get"], "meegle 超过 30 秒没有返回"),
        );
        let error = tracker
            .item(&ItemRef::new(TrackerKind::Meegle, "p_demo", "1"))
            .unwrap_err();
        assert!(!super::super::is_not_found(&error));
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
            Some("https://meegle.example.com/demo/pro/detail/1003")
        );
    }

    #[test]
    fn resolve_url_canonicalizes_the_space_key() {
        let (tracker, _) = meegle(ScriptedRunner::default().on(&["project", "search"], SPACE));
        let resolved = tracker
            .resolve_url("https://meegle.example.com/demo/story/detail/1002")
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
