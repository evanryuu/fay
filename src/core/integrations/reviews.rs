//! 用户在 GitLab 和 GitHub 上还没合的 MR / PR：用本机已经登录的 glab、gh 读状态和合并
use crate::{
    session::merge_requests,
    tracker::{
        command::{Runner, find_executable},
        meegle::site_origin,
    },
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    thread,
};

const GITLAB_FIELDS: &str = "fragment F on MergeRequest { iid state title webUrl draft approved conflicts detailedMergeStatus sourceBranch targetBranch
  updatedAt squash description diffHeadSha author { name } project { fullPath } userPermissions { canMerge }
  diffStatsSummary { additions deletions fileCount } headPipeline { status }
  resolvableDiscussionsCount resolvedDiscussionsCount approvedBy { nodes { name } } }";
const GITLAB_LIST: &str = "query { currentUser {
  authoredMergeRequests(state: opened, first: 100, sort: UPDATED_DESC) { nodes { ...F } }
  reviewRequestedMergeRequests(state: opened, first: 100, sort: UPDATED_DESC) { nodes { ...F } } } }";
/// 带上 mergeable，GitLab 才会当场算出能不能合；列表里不带，几十个一起算太慢
const GITLAB_DETAIL: &str = "query($path: ID!, $iid: String!) { project(fullPath: $path) { mergeRequest(iid: $iid) {
  mergeable ...F
  discussions(first: 100) { nodes { resolvable resolved notes(first: 1) { nodes { body url author { name } position { filePath newLine oldLine } } } } }
  headPipeline { jobs(first: 100, retried: false) { nodes { name status allowFailure webPath } } } } } }";
const GITHUB_FIELDS: &str = "fragment F on PullRequest { number state title url isDraft reviewDecision mergeable mergeStateStatus headRefName headRefOid baseRefName
  updatedAt body additions deletions changedFiles author { login }
  repository { nameWithOwner squashMergeAllowed mergeCommitAllowed rebaseMergeAllowed viewerPermission }
  latestReviews(first: 20) { nodes { state author { login } } }
  commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
  reviewThreads(first: 100) { nodes { isResolved } } }";
const GITHUB_LIST: &str = "query {
  mine: search(query: \"is:pr is:open author:@me sort:updated-desc\", type: ISSUE, first: 50) { nodes { ...F } }
  review: search(query: \"is:pr is:open review-requested:@me sort:updated-desc\", type: ISSUE, first: 50) { nodes { ...F } } }";
const GITHUB_DETAIL: &str = "query($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) {
  ...F
  reviewThreads(first: 100) { nodes { isResolved path line comments(first: 1) { nodes { body url author { login } } } } }
  commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) { nodes {
    ... on CheckRun { name status conclusion detailsUrl } ... on StatusContext { context state targetUrl } } } } } } } } } }";

/// 现在卡在哪一步；排在前面的情况优先
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Draft,
    Conflict,
    ChecksFailed,
    ChangesRequested,
    Discussions,
    Rebase,
    ChecksRunning,
    Approval,
    /// 平台还在算能不能合
    Checking,
    /// 平台说不能合，但没有给出上面这些原因
    Blocked,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Checks {
    Passed,
    Failed,
    Running,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Method {
    Squash,
    Merge,
    Rebase,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub url: String,
    pub repository: String,
    pub number: u64,
    pub title: String,
    pub description: String,
    pub author: String,
    /// 自己提的；否则是请我评审的
    pub mine: bool,
    pub state: State,
    pub checks: Option<Checks>,
    pub approvers: Vec<String>,
    pub unresolved: u64,
    pub source: String,
    pub target: String,
    pub additions: u64,
    pub deletions: u64,
    pub files: u64,
    pub updated_at: String,
    /// 合并时带上它，看过之后又有新提交就合不进去
    pub sha: String,
    pub can_merge: bool,
    /// 能用的合并方式，默认的排第一个
    pub methods: Vec<Method>,
}

#[derive(Debug, Serialize)]
pub struct Listing {
    pub items: Vec<Review>,
    /// 读不到的平台和原因，读到的照样显示
    pub errors: Vec<String>,
    /// 都没填时页面提示去填
    pub sites: Sites,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Check {
    pub name: String,
    pub state: Checks,
    pub url: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Discussion {
    pub author: String,
    pub text: String,
    pub url: String,
    /// 文件和行号，例如 src/a.ts:12；整体评论没有
    pub place: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Detail {
    /// 这一条此刻的状态；已经合并或关闭时为空
    pub review: Option<Review>,
    pub checks: Vec<Check>,
    /// 只有没解决的
    pub discussions: Vec<Discussion>,
}

/// 用户在 MR / PR 页填的地址，例如 https://git.example.com
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Sites {
    pub gitlab: Option<String>,
    pub github: Option<String>,
}

impl Sites {
    /// 留空就是不用这个平台；贴一条 MR 链接时只留网站地址
    pub fn parse(gitlab: &str, github: &str) -> Result<Self> {
        let site = |typed: &str, name: &str| match typed.trim() {
            "" => Ok(None),
            typed => site_origin(typed)
                .map(Some)
                .with_context(|| format!("{name} 地址要以 https:// 开头")),
        };
        Ok(Self {
            gitlab: site(gitlab, "GitLab")?,
            github: site(github, "GitHub")?,
        })
    }
}

/// 会阻塞。各平台同时读
pub fn list(runner: &dyn Runner, sites: &Sites) -> Listing {
    collect(
        runner,
        sites,
        find_executable("glab"),
        find_executable("gh"),
    )
}

fn collect(
    runner: &dyn Runner,
    sites: &Sites,
    glab: Option<PathBuf>,
    gh: Option<PathBuf>,
) -> Listing {
    let read = |site: &str, program: Option<PathBuf>, gitlab: bool| {
        let name = if gitlab { "glab" } else { "gh" };
        let program = program
            .with_context(|| format!("没有找到 {name} 命令，请先安装并运行 {name} auth login"))?;
        let host = site.trim_start_matches("https://");
        if gitlab {
            graphql(runner, &program, host, GITLAB_LIST, GITLAB_FIELDS, &[])
                .map(|answer| gitlab_list(&answer))
        } else {
            graphql(runner, &program, host, GITHUB_LIST, GITHUB_FIELDS, &[])
                .map(|answer| github_list(&answer))
        }
    };
    let results: Vec<(&String, Result<Vec<Review>>)> = thread::scope(|scope| {
        let running: Vec<_> = [(&sites.gitlab, glab, true), (&sites.github, gh, false)]
            .into_iter()
            .filter_map(|(site, program, gitlab)| {
                let site = site.as_ref()?;
                Some((site, scope.spawn(move || read(site, program, gitlab))))
            })
            .collect();
        running
            .into_iter()
            .map(|(site, job)| (site, job.join().expect("读取 MR 的线程出错")))
            .collect()
    });
    let mut listing = Listing {
        items: vec![],
        errors: vec![],
        sites: sites.clone(),
    };
    for (site, result) in results {
        match result {
            Ok(items) => {
                for item in items {
                    if !listing.items.iter().any(|known| known.url == item.url) {
                        listing.items.push(item);
                    }
                }
            }
            Err(error) => listing.errors.push(format!("{site} 读不到：{error:#}")),
        }
    }
    listing
        .items
        .sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    listing
}

/// 会阻塞
pub fn detail(runner: &dyn Runner, url: &str, mine: bool) -> Result<Detail> {
    let place = Place::of(url)?;
    if place.gitlab {
        let answer = graphql(
            runner,
            &place.program,
            place.host,
            GITLAB_DETAIL,
            GITLAB_FIELDS,
            &[
                format!("path={}", place.repository),
                format!("iid={}", place.number),
            ],
        )?;
        Ok(gitlab_detail(&answer, place.host, mine))
    } else {
        let (owner, name) = place
            .repository
            .split_once('/')
            .context("看不懂这个 PR 链接")?;
        let answer = graphql(
            runner,
            &place.program,
            place.host,
            GITHUB_DETAIL,
            GITHUB_FIELDS,
            &[
                format!("owner={owner}"),
                format!("name={name}"),
                format!("number={}", place.number),
            ],
        )?;
        Ok(github_detail(&answer, mine))
    }
}

/// 会阻塞。sha 是用户看到的那个提交，之后又推了新提交就会被平台拒绝
pub fn merge(runner: &dyn Runner, url: &str, sha: &str, method: &str) -> Result<()> {
    ensure!(!sha.is_empty(), "还不知道要合并的是哪个提交，刷新后再试");
    let place = Place::of(url)?;
    let (path, options) = if place.gitlab {
        let squash = match method {
            "squash" => true,
            "merge" => false,
            _ => bail!("GitLab 不支持这种合并方式"),
        };
        (
            format!(
                "projects/{}/merge_requests/{}/merge",
                place.repository.replace('/', "%2F"),
                place.number
            ),
            format!("squash={squash}"),
        )
    } else {
        ensure!(
            ["squash", "merge", "rebase"].contains(&method),
            "GitHub 不支持这种合并方式"
        );
        (
            format!("repos/{}/pulls/{}/merge", place.repository, place.number),
            format!("merge_method={method}"),
        )
    };
    runner
        .run(
            &place.program,
            &arguments(&[
                "api",
                "--hostname",
                place.host,
                "--method",
                "PUT",
                &path,
                "-f",
                &format!("sha={sha}"),
                if place.gitlab { "-F" } else { "-f" },
                &options,
            ]),
        )
        .map(drop)
}

struct Place<'a> {
    host: &'a str,
    repository: &'a str,
    number: u64,
    gitlab: bool,
    program: PathBuf,
}

impl<'a> Place<'a> {
    fn of(url: &'a str) -> Result<Self> {
        let (link, repository, number) =
            merge_requests::parse(url).context("看不懂这个 MR / PR 链接")?;
        let host = link
            .trim_start_matches("https://")
            .split('/')
            .next()
            .unwrap_or_default();
        let gitlab = link.contains("/-/merge_requests/");
        let name = if gitlab { "glab" } else { "gh" };
        Ok(Self {
            host,
            repository,
            number,
            gitlab,
            program: find_executable(name).with_context(|| format!("没有找到 {name} 命令"))?,
        })
    }
}

fn arguments(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn graphql(
    runner: &dyn Runner,
    program: &Path,
    host: &str,
    query: &str,
    fields: &str,
    variables: &[String],
) -> Result<Value> {
    let mut args = arguments(&["api", "graphql", "--hostname", host, "-f"]);
    args.push(format!("query={query}\n{fields}"));
    for variable in variables {
        // 只有 GitHub 的编号要按数字传
        let flag = if variable.starts_with("number=") {
            "-F"
        } else {
            "-f"
        };
        args.extend([flag.to_owned(), variable.clone()]);
    }
    let answer: Value =
        serde_json::from_str(&runner.run(program, &args)?).context("返回的内容看不懂")?;
    if let Some(message) = answer["errors"][0]["message"].as_str()
        && answer["data"].is_null()
    {
        bail!("{message}");
    }
    Ok(answer["data"].clone())
}

fn nodes(value: &Value) -> impl Iterator<Item = &Value> {
    value["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|node| node.is_object())
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn gitlab_list(data: &Value) -> Vec<Review> {
    let user = &data["currentUser"];
    let mine = nodes(&user["authoredMergeRequests"]).filter_map(|node| gitlab_review(node, true));
    let others =
        nodes(&user["reviewRequestedMergeRequests"]).filter_map(|node| gitlab_review(node, false));
    mine.chain(others).collect()
}

fn gitlab_review(node: &Value, mine: bool) -> Option<Review> {
    let count = |key: &str| node[key].as_u64().unwrap_or_default();
    let checks = gitlab_status(&node["headPipeline"]["status"]);
    let unresolved =
        count("resolvableDiscussionsCount").saturating_sub(count("resolvedDiscussionsCount"));
    let status = node["detailedMergeStatus"].as_str().unwrap_or_default();
    let state = if node["draft"] == true || status == "DRAFT_STATUS" {
        State::Draft
    } else if node["conflicts"] == true || status == "CONFLICT" {
        State::Conflict
    } else {
        match status {
            "MERGEABLE" => State::Ready,
            // 没过的流水线要自己处理，比等别人批准更急
            _ if checks == Some(Checks::Failed) => State::ChecksFailed,
            "REQUESTED_CHANGES" => State::ChangesRequested,
            "DISCUSSIONS_NOT_RESOLVED" => State::Discussions,
            "NEED_REBASE" => State::Rebase,
            "CI_STILL_RUNNING" => State::ChecksRunning,
            "CI_MUST_PASS" => State::ChecksFailed,
            "NOT_APPROVED" => State::Approval,
            "UNCHECKED" | "CHECKING" | "PREPARING" => State::Checking,
            _ => State::Blocked,
        }
    };
    let squash = node["squash"] == true;
    let changes = &node["diffStatsSummary"];
    Some(Review {
        url: node["webUrl"].as_str()?.to_owned(),
        repository: text(&node["project"]["fullPath"]),
        number: node["iid"].as_str()?.parse().ok()?,
        title: text(&node["title"]),
        description: text(&node["description"]),
        author: text(&node["author"]["name"]),
        mine,
        state,
        checks,
        approvers: nodes(&node["approvedBy"])
            .map(|user| text(&user["name"]))
            .collect(),
        unresolved,
        source: text(&node["sourceBranch"]),
        target: text(&node["targetBranch"]),
        additions: changes["additions"].as_u64().unwrap_or_default(),
        deletions: changes["deletions"].as_u64().unwrap_or_default(),
        files: changes["fileCount"].as_u64().unwrap_or_default(),
        updated_at: text(&node["updatedAt"]),
        sha: text(&node["diffHeadSha"]),
        can_merge: node["userPermissions"]["canMerge"] == true,
        methods: if squash {
            vec![Method::Squash, Method::Merge]
        } else {
            vec![Method::Merge, Method::Squash]
        },
    })
}

fn gitlab_status(status: &Value) -> Option<Checks> {
    match status.as_str()? {
        "SUCCESS" | "MANUAL" => Some(Checks::Passed),
        "FAILED" | "CANCELED" => Some(Checks::Failed),
        "SKIPPED" => None,
        _ => Some(Checks::Running),
    }
}

fn github_list(data: &Value) -> Vec<Review> {
    let mine = nodes(&data["mine"]).filter_map(|node| github_review(node, true));
    let others = nodes(&data["review"]).filter_map(|node| github_review(node, false));
    mine.chain(others).collect()
}

fn github_review(node: &Value, mine: bool) -> Option<Review> {
    let count = |key: &str| node[key].as_u64().unwrap_or_default();
    let rollup = &node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"];
    let checks = rollup.as_str().map(|state| match state {
        "SUCCESS" => Checks::Passed,
        "FAILURE" | "ERROR" => Checks::Failed,
        _ => Checks::Running,
    });
    let unresolved = nodes(&node["reviewThreads"])
        .filter(|thread| thread["isResolved"] == false)
        .count() as u64;
    let state = if node["isDraft"] == true {
        State::Draft
    } else if node["mergeable"] == "CONFLICTING" {
        State::Conflict
    } else if node["reviewDecision"] == "CHANGES_REQUESTED" {
        State::ChangesRequested
    } else {
        match node["mergeStateStatus"].as_str().unwrap_or_default() {
            "CLEAN" | "HAS_HOOKS" | "UNSTABLE" => State::Ready,
            "BEHIND" => State::Rebase,
            "UNKNOWN" => State::Checking,
            _ if checks == Some(Checks::Failed) => State::ChecksFailed,
            _ if checks == Some(Checks::Running) => State::ChecksRunning,
            _ if unresolved > 0 => State::Discussions,
            _ if node["reviewDecision"] == "REVIEW_REQUIRED" => State::Approval,
            _ => State::Blocked,
        }
    };
    let repository = &node["repository"];
    Some(Review {
        url: node["url"].as_str()?.to_owned(),
        repository: text(&repository["nameWithOwner"]),
        number: node["number"].as_u64()?,
        title: text(&node["title"]),
        description: text(&node["body"]),
        author: text(&node["author"]["login"]),
        mine,
        state,
        checks,
        approvers: nodes(&node["latestReviews"])
            .filter(|review| review["state"] == "APPROVED")
            .map(|review| text(&review["author"]["login"]))
            .collect(),
        unresolved,
        source: text(&node["headRefName"]),
        target: text(&node["baseRefName"]),
        additions: count("additions"),
        deletions: count("deletions"),
        files: count("changedFiles"),
        updated_at: text(&node["updatedAt"]),
        sha: text(&node["headRefOid"]),
        can_merge: ["WRITE", "MAINTAIN", "ADMIN"]
            .contains(&repository["viewerPermission"].as_str().unwrap_or_default()),
        methods: [
            ("squashMergeAllowed", Method::Squash),
            ("mergeCommitAllowed", Method::Merge),
            ("rebaseMergeAllowed", Method::Rebase),
        ]
        .into_iter()
        .filter(|(allowed, _)| repository[allowed] == true)
        .map(|(_, method)| method)
        .collect(),
    })
}

fn gitlab_detail(data: &Value, host: &str, mine: bool) -> Detail {
    let request = &data["project"]["mergeRequest"];
    Detail {
        review: gitlab_review(request, mine).filter(|_| request["state"] == "opened"),
        checks: nodes(&request["headPipeline"]["jobs"])
            // 允许失败的任务不影响合并，手动任务没点也不算没过
            .filter(|job| !(job["allowFailure"] == true && job["status"] == "FAILED"))
            .filter_map(|job| {
                Some(Check {
                    name: text(&job["name"]),
                    state: gitlab_status(&job["status"])?,
                    url: job["webPath"]
                        .as_str()
                        .map(|path| format!("https://{host}{path}")),
                })
            })
            .collect(),
        discussions: nodes(&request["discussions"])
            .filter(|thread| thread["resolvable"] == true && thread["resolved"] == false)
            .map(|thread| {
                let note = &thread["notes"]["nodes"][0];
                let position = &note["position"];
                let line = position["newLine"]
                    .as_u64()
                    .or_else(|| position["oldLine"].as_u64());
                Discussion {
                    author: text(&note["author"]["name"]),
                    text: text(&note["body"]),
                    url: text(&note["url"]),
                    place: at(&position["filePath"], line),
                }
            })
            .collect(),
    }
}

fn github_detail(data: &Value, mine: bool) -> Detail {
    let request = &data["repository"]["pullRequest"];
    let rollup = &request["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    Detail {
        review: github_review(request, mine).filter(|_| request["state"] == "OPEN"),
        checks: nodes(&rollup["contexts"])
            .filter_map(|check| {
                let result = check["conclusion"].as_str().or(check["state"].as_str());
                Some(Check {
                    name: text(if check["name"].is_string() {
                        &check["name"]
                    } else {
                        &check["context"]
                    }),
                    state: match result {
                        Some("SUCCESS" | "NEUTRAL") => Checks::Passed,
                        Some("SKIPPED") => return None,
                        None | Some("PENDING" | "EXPECTED") => Checks::Running,
                        Some(_) => Checks::Failed,
                    },
                    url: check["detailsUrl"]
                        .as_str()
                        .or(check["targetUrl"].as_str())
                        .map(str::to_owned),
                })
            })
            .collect(),
        discussions: nodes(&request["reviewThreads"])
            .filter(|thread| thread["isResolved"] == false)
            .map(|thread| {
                let comment = &thread["comments"]["nodes"][0];
                Discussion {
                    author: text(&comment["author"]["login"]),
                    text: text(&comment["body"]),
                    url: text(&comment["url"]),
                    place: at(&thread["path"], thread["line"].as_u64()),
                }
            })
            .collect(),
    }
}

fn at(path: &Value, line: Option<u64>) -> Option<String> {
    let path = path.as_str()?;
    Some(line.map_or(path.to_owned(), |line| format!("{path}:{line}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::command::fake::ScriptedRunner;
    use serde_json::json;

    fn gitlab(fields: Value) -> Value {
        let mut node = json!({"iid": "12", "title": "加邀请入口", "webUrl": "https://git.example.com/web/h5/-/merge_requests/12",
            "draft": false, "conflicts": false, "detailedMergeStatus": "MERGEABLE", "project": {"fullPath": "web/h5"},
            "squash": true, "diffHeadSha": "abc", "userPermissions": {"canMerge": true}, "updatedAt": "2026-12-30T01:00:00Z"});
        for (key, value) in fields.as_object().unwrap() {
            node[key] = value.clone();
        }
        node
    }

    fn github(fields: Value) -> Value {
        let mut node = json!({"number": 7, "title": "x", "url": "https://github.com/me/app/pull/7", "isDraft": false,
            "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "headRefOid": "def", "updatedAt": "2026-12-31T01:00:00Z",
            "repository": {"nameWithOwner": "me/app", "squashMergeAllowed": false, "mergeCommitAllowed": true, "rebaseMergeAllowed": true, "viewerPermission": "ADMIN"}});
        for (key, value) in fields.as_object().unwrap() {
            node[key] = value.clone();
        }
        node
    }

    #[test]
    fn each_request_says_the_one_thing_that_is_holding_it_up() {
        let lab = |fields| gitlab_review(&gitlab(fields), true).unwrap().state;
        assert_eq!(lab(json!({})), State::Ready);
        assert_eq!(
            lab(json!({"detailedMergeStatus": "NOT_APPROVED"})),
            State::Approval
        );
        assert_eq!(
            lab(
                json!({"detailedMergeStatus": "NOT_APPROVED", "headPipeline": {"status": "FAILED"}})
            ),
            State::ChecksFailed
        );
        assert_eq!(
            lab(json!({"detailedMergeStatus": "UNCHECKED", "conflicts": true})),
            State::Conflict
        );
        assert_eq!(lab(json!({"draft": true})), State::Draft);
        assert_eq!(
            lab(json!({"detailedMergeStatus": "SOMETHING_NEW"})),
            State::Blocked
        );
        let hub = |fields| github_review(&github(fields), true).unwrap().state;
        assert_eq!(hub(json!({})), State::Ready);
        assert_eq!(
            hub(json!({"mergeable": "CONFLICTING", "mergeStateStatus": "DIRTY"})),
            State::Conflict
        );
        assert_eq!(
            hub(json!({"mergeStateStatus": "BLOCKED", "reviewDecision": "REVIEW_REQUIRED"})),
            State::Approval
        );
        assert_eq!(
            hub(
                json!({"mergeStateStatus": "BLOCKED", "reviewThreads": {"nodes": [{"isResolved": false}]}})
            ),
            State::Discussions
        );
    }

    #[test]
    fn one_unreachable_host_does_not_hide_the_other() {
        let runner = ScriptedRunner::default()
            .fail(&["git.example.com"], "网络不通")
            .on(
                &["github.com"],
                &json!({"data": {"mine": {"nodes": [github(json!({}))]}, "review": {"nodes": [github(json!({})), {}]}}}).to_string(),
            );
        let listing = collect(
            &runner,
            &Sites::parse(
                "https://git.example.com/web/h5/-/merge_requests/1",
                "https://github.com",
            )
            .unwrap(),
            Some("glab".into()),
            Some("gh".into()),
        );
        assert_eq!(listing.items.len(), 1);
        assert!(listing.items[0].mine);
        assert_eq!(listing.items[0].methods, [Method::Merge, Method::Rebase]);
        assert!(listing.errors[0].contains("git.example.com"));
    }

    #[test]
    fn details_keep_unresolved_discussions_and_checks_that_matter() {
        let detail = gitlab_detail(
            &json!({"project": {"mergeRequest": {
                "headPipeline": {"jobs": {"nodes": [
                    {"name": "lint", "status": "FAILED", "allowFailure": false, "webPath": "/web/h5/-/jobs/1"},
                    {"name": "可选", "status": "FAILED", "allowFailure": true},
                    {"name": "发布", "status": "MANUAL", "allowFailure": true}]}},
                "discussions": {"nodes": [
                    {"resolvable": true, "resolved": false, "notes": {"nodes": [{"body": "这里会报错", "url": "u", "author": {"name": "王"}, "position": {"filePath": "a.ts", "newLine": 9}}]}},
                    {"resolvable": true, "resolved": true, "notes": {"nodes": []}},
                    {"resolvable": false, "resolved": false, "notes": {"nodes": []}}]}}}}),
            "git.example.com",
            true,
        );
        assert_eq!(detail.checks.len(), 2);
        assert_eq!(
            detail.checks[0].url.as_deref(),
            Some("https://git.example.com/web/h5/-/jobs/1")
        );
        assert_eq!(detail.discussions.len(), 1);
        assert_eq!(detail.discussions[0].place.as_deref(), Some("a.ts:9"));
        let detail = github_detail(
            &json!({"repository": {"pullRequest": {
            "reviewThreads": {"nodes": [{"isResolved": false, "path": "b.rs", "line": null, "comments": {"nodes": [{"body": "?", "url": "u", "author": {"login": "li"}}]}}]},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": [
                {"name": "test", "status": "IN_PROGRESS", "conclusion": null}, {"context": "ci", "state": "FAILURE"}, {"name": "skip", "conclusion": "SKIPPED"}]}}}}]}}}}),
            true,
        );
        let states: Vec<_> = detail
            .checks
            .iter()
            .map(|check| (check.name.as_str(), check.state))
            .collect();
        assert_eq!(states, [("test", Checks::Running), ("ci", Checks::Failed)]);
        assert_eq!(detail.discussions[0].place.as_deref(), Some("b.rs"));
    }

    #[test]
    fn only_sites_the_user_filled_in_are_asked() {
        let runner = ScriptedRunner::default();
        let sites = Sites::parse(" ", "").unwrap();
        let listing = collect(&runner, &sites, Some("glab".into()), Some("gh".into()));
        assert!(listing.items.is_empty() && listing.errors.is_empty());
        assert!(runner.calls().is_empty());
        assert!(Sites::parse("git.example.com", "").is_err());
        let sites = Sites::parse("https://git.example.com", "").unwrap();
        let listing = collect(&runner, &sites, None, None);
        assert!(listing.errors[0].contains("glab auth login"));
    }

    #[test]
    fn merging_names_the_commit_the_user_saw() {
        // 只有装了 glab 的机器才走得到这里
        if find_executable("glab").is_none() {
            return;
        }
        let runner = ScriptedRunner::default().on(&["PUT"], "{}");
        let url = "https://git.example.com/web/h5/-/merge_requests/12";
        merge(&runner, url, "abc", "squash").unwrap();
        let call = runner.calls().remove(0);
        for expected in [
            "git.example.com",
            "projects/web%2Fh5/merge_requests/12/merge",
            "sha=abc",
            "squash=true",
        ] {
            assert!(call.iter().any(|arg| arg == expected), "{call:?}");
        }
        assert!(merge(&runner, url, "", "squash").is_err());
        assert!(merge(&runner, "https://example.com", "abc", "squash").is_err());
    }
}
