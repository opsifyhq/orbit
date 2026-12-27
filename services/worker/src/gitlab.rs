//! GitLab connector invoked through the ORBIT tool broker.
//!
//! Supports project issues, group issue boards, merge requests, pipelines and the
//! project-scoped git workflow. Credentials stay in the worker.

use orbit_contracts::CallError;
use serde_json::{json, Value};

use orbit_security::body::BodyError;

#[derive(Clone)]
pub struct GitLabClientConfig {
    pub base_url: String,
    pub token: Option<String>,
    pub allowed_projects: Vec<String>,
    pub default_project: Option<String>,
    pub group_id: Option<String>,
    pub allowed_groups: Vec<String>,
}

/// Names the credential it holds, never its value (AGENTS.md rule 4).
impl std::fmt::Debug for GitLabClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitLabClientConfig")
            .field("base_url", &self.base_url)
            .field("token", &self.token.as_ref().map(|_| "[redacted]"))
            .field("allowed_projects", &self.allowed_projects)
            .field("default_project", &self.default_project)
            .field("group_id", &self.group_id)
            .field("allowed_groups", &self.allowed_groups)
            .finish()
    }
}

/// The entries of an allowlist, as [`normalize_path`] writes a name to compare it with
/// them. The connector tools, the checkout and the push all read a list through this.
pub(crate) fn path_list(config: &Value, key: &str) -> Vec<String> {
    config
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(normalize_path)
                .filter(|value| !value.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn normalize_path(value: &str) -> String {
    value.trim().trim_matches('/').to_lowercase()
}

/// Whether an allowlist holds a project by its id. Which path that is, only the instance
/// can say.
pub(crate) fn holds_an_id(allowed: &[String]) -> bool {
    allowed
        .iter()
        .any(|entry| entry.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a call names a project itself. A null is no name.
pub(crate) fn names_project(args: &Value) -> bool {
    !(args["project"].is_null() && args["projectId"].is_null())
}

impl GitLabClientConfig {
    pub fn from_connection(config: &Value, token: Option<String>) -> Self {
        let allowed_projects = path_list(config, "allowedProjects");
        Self {
            base_url: config
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("https://gitlab.com/api/v4")
                .trim_end_matches('/')
                .to_string(),
            token,
            allowed_projects,
            default_project: config
                .get("defaultProject")
                .and_then(Value::as_str)
                .map(str::to_string),
            group_id: config
                .get("groupId")
                .and_then(Value::as_str)
                .map(str::to_string),
            allowed_groups: path_list(config, "allowedGroups"),
        }
    }

    fn token(&self, capability: &str) -> Result<&str, String> {
        self.token.as_deref().ok_or_else(|| {
            format!("GitLab capability '{capability}' requires a token on the connection")
        })
    }

    /// Whether a project the instance resolved, by id and canonical path, is inside
    /// the connection's allowlist.
    pub(crate) fn allows(&self, id: u64, path: &str) -> bool {
        self.allowed_projects.is_empty()
            || self
                .allowed_projects
                .iter()
                .any(|allowed| *allowed == normalize_path(path) || *allowed == id.to_string())
    }

    /// The project a call names, else the connection's default. The default stands in only
    /// for a call that names no project at all, never for a name that cannot be read.
    fn named(&self, args: &Value) -> Result<String, String> {
        let keys: &[&str] = if names_project(args) {
            &["project", "projectId"]
        } else {
            &["repository"]
        };
        let mut named: Option<String> = None;
        for key in keys {
            let name = match &args[*key] {
                Value::Null => continue,
                Value::String(name) => name.clone(),
                Value::Number(id) if id.is_u64() => id.to_string(),
                _ => return Err(format!("{key} must be a GitLab project path or id")),
            };
            if named
                .as_ref()
                .is_some_and(|other| normalize_path(other) != normalize_path(&name))
            {
                return Err("project and projectId name different projects".into());
            }
            named = Some(name);
        }
        let project = named
            .or_else(|| self.default_project.clone())
            .ok_or_else(|| "project is required (or set config.defaultProject)".to_string())?
            .trim()
            .trim_matches('/')
            .to_string();
        if project.is_empty() || project.chars().any(char::is_whitespace) {
            return Err("project must be a GitLab project path or id".into());
        }
        Ok(project)
    }

    pub(crate) fn project(&self, args: &Value) -> Result<String, String> {
        let project = self.named(args)?;
        if !self.allowed_projects.is_empty()
            && !self.allowed_projects.contains(&normalize_path(&project))
        {
            return Err(format!(
                "project {project} is not in the connection's allowedProjects"
            ));
        }
        Ok(project)
    }

    /// [`Self::project`] for a caller that resolves the project on the instance and then
    /// asks [`Self::allows`]: where the list holds an id, a path is refused there.
    pub(crate) fn project_to_resolve(&self, args: &Value) -> Result<String, String> {
        if holds_an_id(&self.allowed_projects) {
            self.named(args)
        } else {
            self.project(args)
        }
    }

    /// Resolves the group for a group tool. Only `config.groupId` and the optional
    /// `config.allowedGroups` list may be used: a token usually reaches far more groups
    /// than the connection is configured for.
    fn group(&self, args: &Value) -> Result<String, String> {
        let group = args
            .get("group")
            .and_then(Value::as_str)
            .or(self.group_id.as_deref())
            .ok_or_else(|| "group is required (or set config.groupId)".to_string())?
            .trim()
            .trim_matches('/')
            .to_string();
        if group.is_empty() || group.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("group must be a GitLab group path or id".into());
        }
        let wanted = group.to_lowercase();
        let allowed = self
            .group_id
            .as_deref()
            .map(normalize_path)
            .into_iter()
            .chain(self.allowed_groups.iter().cloned())
            .any(|item| item == wanted);
        if !allowed {
            return Err(format!(
                "group {group} is not the connection's groupId or in its allowedGroups"
            ));
        }
        Ok(group)
    }

    /// Whether a project returned by the API may be shown. Without `allowedProjects`, every
    /// project the token reaches is allowed, as for the project tools.
    fn project_visible(&self, project: &Value) -> bool {
        if self.allowed_projects.is_empty() {
            return true;
        }
        let path = project
            .get("path_with_namespace")
            .and_then(Value::as_str)
            .map(normalize_path);
        let id = project.get("id").map(|id| match id {
            Value::String(id) => id.clone(),
            other => other.to_string(),
        });
        self.allowed_projects
            .iter()
            .any(|allowed| Some(allowed) == path.as_ref() || Some(allowed) == id.as_ref())
    }
}

pub(crate) fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn iid(args: &Value) -> Result<u64, String> {
    args.get("iid")
        .or_else(|| args.get("number"))
        .and_then(Value::as_u64)
        .ok_or_else(|| "issue/merge request iid is required".to_string())
}

/// Items on one page of a list, on both code hosts.
pub(crate) const PAGE_SIZE: usize = 20;

/// The `page` argument of a list; the first page without one.
pub(crate) fn page_number(args: &Value) -> Result<u64, String> {
    match args.get("page") {
        None | Some(Value::Null) => Ok(1),
        Some(page) => page
            .as_u64()
            .filter(|page| *page > 0)
            .ok_or_else(|| "page must be a whole number from 1".to_string()),
    }
}

/// The end of a list's query for the `page` argument.
pub(crate) fn page_query(args: &Value) -> Result<String, String> {
    Ok(match page_number(args)? {
        1 => String::new(),
        page => format!("&page={page}"),
    })
}

/// Send a request to a code host and read its answer, a refusal's as well. From here a
/// write may have reached the host: no plain message may leave with `?`.
pub(crate) async fn send(
    service: &str,
    request: reqwest::RequestBuilder,
) -> Result<(reqwest::StatusCode, Value), CallError> {
    let response = request.send().await.map_err(|error| {
        CallError::unanswered(
            orbit_security::never_sent(&error),
            format!("{service} request failed: {error}"),
        )
    })?;
    let status = response.status();
    match orbit_security::body::json(response).await {
        Ok(body) => Ok((status, body)),
        Err(error) if status.is_success() || matches!(error, BodyError::TooLarge) => {
            Err(CallError::answered(
                status.as_u16(),
                format!("{service} returned {status}, but {error}"),
            ))
        }
        Err(_) => Ok((
            status,
            json!({ "message": format!("empty {service} response") }),
        )),
    }
}

/// The answer of a list tool. `more`: this page was full, so there can be another one.
pub(crate) fn listed(key: &str, items: Vec<Value>, more: bool) -> Value {
    let mut result = json!({ "count": items.len(), key: items });
    if more {
        result["more"] = json!(true);
    }
    result
}

fn query_string(args: &Value, defaults: &[(&str, &str)]) -> String {
    let mut values = defaults
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect::<Vec<_>>();
    for key in ["state", "labels", "search", "ref", "scope"] {
        if let Some(value) = args.get(key).and_then(Value::as_str) {
            if !value.is_empty() {
                values.retain(|(existing, _)| existing != key);
                values.push((key.to_string(), value.to_string()));
            }
        }
    }
    values
        .into_iter()
        .map(|(key, value)| format!("{key}={}", encode(&value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Keep the HTTP status for approval revalidation. Never retain the URL or body.
#[derive(Debug)]
pub(crate) enum ReviewError {
    Refused(reqwest::StatusCode),
    /// Not sent.
    Other(String),
    /// Sent, without an answer that can be read.
    Unanswered(String),
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(status) => write!(f, "GitLab API returned {status}"),
            Self::Other(message) | Self::Unanswered(message) => f.write_str(message),
        }
    }
}

impl From<ReviewError> for CallError {
    fn from(error: ReviewError) -> Self {
        let message = error.to_string();
        match error {
            ReviewError::Refused(status) => Self::answered(status.as_u16(), message),
            ReviewError::Other(_) => message.into(),
            ReviewError::Unanswered(_) => Self::unknown(message),
        }
    }
}

impl From<String> for ReviewError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

/// One request to the instance, with the connection's token. The body of a refusal
/// is not passed on: it can quote the request.
async fn call(
    client: &orbit_security::GuardedHttp,
    config: &GitLabClientConfig,
    method: reqwest::Method,
    url: String,
    body: Option<&Value>,
) -> Result<Value, ReviewError> {
    let mut request = client
        .request(method, url)
        .header("PRIVATE-TOKEN", config.token("review")?);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.map_err(|error| {
        let message = "GitLab request failed".to_string();
        if orbit_security::never_sent(&error) {
            ReviewError::Other(message)
        } else {
            ReviewError::Unanswered(message)
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(ReviewError::Refused(status));
    }
    orbit_security::body::json(response)
        .await
        .map_err(|error| match error {
            orbit_security::body::BodyError::TooLarge => {
                ReviewError::Unanswered(format!("GitLab: {error}"))
            }
            _ => ReviewError::Unanswered("unreadable GitLab response".into()),
        })
}

/// The project a path or id names on this instance: its id and its canonical path.
pub(crate) async fn resolve_project(
    client: &orbit_security::GuardedHttp,
    config: &GitLabClientConfig,
    reference: &str,
) -> Result<(u64, String), ReviewError> {
    let url = format!("{}/projects/{}", config.base_url, encode(reference));
    let project = call(client, config, reqwest::Method::GET, url, None).await?;
    match (
        project["id"].as_u64(),
        project["path_with_namespace"].as_str(),
    ) {
        (Some(id), Some(path)) if id > 0 && !path.is_empty() => Ok((id, path.to_owned())),
        _ => Err(ReviewError::Other(
            "GitLab did not identify the project".into(),
        )),
    }
}

/// The commit a branch of a project points at, read by project id.
pub(crate) async fn branch_head(
    client: &orbit_security::GuardedHttp,
    config: &GitLabClientConfig,
    project: u64,
    branch: &str,
) -> Result<String, ReviewError> {
    let url = format!(
        "{}/projects/{project}/repository/branches/{}",
        config.base_url,
        encode(branch)
    );
    let found = call(client, config, reqwest::Method::GET, url, None).await?;
    match (found["name"].as_str(), found["commit"]["id"].as_str()) {
        (Some(name), Some(id)) if name == branch && orbit_contracts::proposal::valid_oid(id) => {
            Ok(id.to_owned())
        }
        _ => Err(ReviewError::Other(
            "GitLab did not identify the branch".into(),
        )),
    }
}

/// The source and target branch of a merge request call. Either spelling of a name
/// is accepted; two spellings that disagree are refused. The broker writes the target
/// into a call that names none, so none is guessed here.
pub(crate) fn merge_request_branches(args: &Value) -> Result<(String, String), String> {
    let one = |a: &str, b: &str| match (args[a].as_str(), args[b].as_str()) {
        (Some(x), Some(y)) if x != y => Err(format!("{a} and {b} name different branches")),
        (x, y) => Ok(x.or(y)),
    };
    let source = one("sourceBranch", "source_branch")?
        .ok_or_else(|| "source branch is required".to_string())?;
    let target = one("targetBranch", "target_branch")?
        .ok_or_else(|| "target branch is required".to_string())?;
    Ok((source.to_owned(), target.to_owned()))
}

/// The title a merge request is opened with. GitLab has no draft field: the title marks
/// a draft, so one that is asked for is written there, once.
pub(crate) fn merge_request_title(args: &Value) -> Result<String, String> {
    let title = args["title"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "merge request title is required".to_string())?;
    let draft = match &args["draft"] {
        Value::Null => false,
        Value::Bool(draft) => *draft,
        _ => return Err("draft must be true or false".into()),
    };
    let start = title.trim_start().to_lowercase();
    let marked = ["draft:", "[draft]", "(draft)"]
        .iter()
        .any(|mark| start.starts_with(mark));
    Ok(match draft && !marked {
        true => format!("Draft: {title}"),
        false => title.to_owned(),
    })
}

/// One merge request to open: the project by id and both branches with the commits
/// they pointed at when the request was reviewed (#697) or recorded (#698).
pub(crate) struct MergeTarget<'a> {
    pub repository_id: u64,
    pub repository: &'a str,
    pub branch: &'a str,
    pub base: &'a str,
    pub head: &'a str,
    pub base_sha: &'a str,
}

/// Open exactly this merge request: the project by id, both branches where they were
/// seen, and the result confirmed against the instance. A merge request that cannot
/// be confirmed is reported as unconfirmed, with its reference, never as created.
pub(crate) async fn exact_merge_request(
    client: &orbit_security::GuardedHttp,
    config: &GitLabClientConfig,
    args: &Value,
    change: &MergeTarget<'_>,
) -> Result<Value, CallError> {
    let stale = "merge request target changed or could not be verified";
    let id = change.repository_id;
    // The project is the reviewed one, by id. A project argument must still name it.
    let named = match names_project(args) {
        true => config.project_to_resolve(args)?,
        false => id.to_string(),
    };
    let title = merge_request_title(args)?;
    if merge_request_branches(args)? != (change.branch.to_owned(), change.base.to_owned())
        || resolve_project(client, config, &named)
            .await
            .map_err(|_| stale)?
            != (id, change.repository.to_owned())
        || !config.allows(id, change.repository)
        || branch_head(client, config, id, change.base)
            .await
            .map_err(|_| stale)?
            != change.base_sha
        || branch_head(client, config, id, change.branch)
            .await
            .map_err(|_| stale)?
            != change.head
    {
        return Err(stale.into());
    }
    let mut payload = json!({
        "title": title,
        "source_branch": change.branch,
        "target_branch": change.base,
    });
    if let Some(description) = args
        .get("description")
        .or_else(|| args.get("body"))
        .and_then(Value::as_str)
    {
        payload["description"] = json!(description);
    }
    // Addressed by id: a path that is re-pointed after the review cannot redirect it.
    let base = &config.base_url;
    let mut mr = call(
        client,
        config,
        reqwest::Method::POST,
        format!("{base}/projects/{id}/merge_requests"),
        Some(&payload),
    )
    .await?;
    let reference = match mr["iid"].as_u64() {
        Some(iid) => format!("!{iid}"),
        None => "the merge request".to_owned(),
    };
    let unconfirmed = |what: &str| {
        CallError::unknown(format!(
            "unconfirmed GitLab merge request identity: {reference} was created, but {what}"
        ))
    };
    // The head commit is not always known in the answer to the create call.
    for _ in 0..3 {
        if mr["sha"].is_string() {
            break;
        }
        let Some(iid) = mr["iid"].as_u64() else { break };
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        mr = call(
            client,
            config,
            reqwest::Method::GET,
            format!("{base}/projects/{id}/merge_requests/{iid}"),
            None,
        )
        .await
        .map_err(|_| unconfirmed("it could not be read back"))?;
    }
    let same_project = ["project_id", "source_project_id", "target_project_id"]
        .into_iter()
        .all(|key| mr[key].as_u64() == Some(id));
    // `diff_refs` is filled in later; when it is there, its head must agree.
    let diff_head = mr["diff_refs"]["head_sha"].as_str();
    if !same_project
        || mr["source_branch"] != change.branch
        || mr["target_branch"] != change.base
        || mr["sha"] != change.head
        || diff_head.is_some_and(|head| head != change.head)
    {
        return Err(unconfirmed("it is not the reviewed change"));
    }
    // Both branches are read again: a branch that moved while the merge request was
    // opened makes it a request for something nobody reviewed.
    for (branch, expected) in [(change.base, change.base_sha), (change.branch, change.head)] {
        let head = branch_head(client, config, id, branch)
            .await
            .map_err(|_| unconfirmed("its branches could not be read back"))?;
        if head != expected {
            return Err(unconfirmed("a branch moved while it was opened"));
        }
    }
    let mut result = summarize_mr(&mr);
    result["sha"] = json!(change.head);
    result["baseSha"] = json!(change.base_sha);
    result["projectId"] = json!(id);
    result["project"] = json!(change.repository);
    // The projects the instance itself names, for the write receipt (#698).
    result["sourceProjectId"] = mr["source_project_id"].clone();
    result["targetProjectId"] = mr["target_project_id"].clone();
    Ok(result)
}

pub async fn invoke(
    client: &orbit_security::GuardedHttp,
    config: &GitLabClientConfig,
    capability: &str,
    args: &Value,
) -> Result<Value, CallError> {
    let token = config.token(capability)?;
    let base = &config.base_url;
    let (method, url, body) = match capability {
        "projects.list" => (
            reqwest::Method::GET,
            format!(
                "{base}/projects?membership=true&per_page={PAGE_SIZE}{}",
                page_query(args)?
            ),
            None,
        ),
        "group_issues.list" => {
            let group = config.group(args)?;
            (
                reqwest::Method::GET,
                format!(
                    "{base}/groups/{}/issues?{}{}",
                    encode(&group),
                    query_string(args, &[("state", "opened"), ("per_page", "20")]),
                    page_query(args)?
                ),
                None,
            )
        }
        "boards.list" => {
            let group = config.group(args)?;
            (
                reqwest::Method::GET,
                format!(
                    "{base}/groups/{}/boards?per_page={PAGE_SIZE}{}",
                    encode(&group),
                    page_query(args)?
                ),
                None,
            )
        }
        "issues.list" => {
            let project = config.project(args)?;
            (
                reqwest::Method::GET,
                format!(
                    "{base}/projects/{}/issues?{}{}",
                    encode(&project),
                    query_string(args, &[("state", "opened"), ("per_page", "20")]),
                    page_query(args)?
                ),
                None,
            )
        }
        "issues.get" => {
            let project = config.project(args)?;
            (
                reqwest::Method::GET,
                format!("{base}/projects/{}/issues/{}", encode(&project), iid(args)?),
                None,
            )
        }
        "issues.create" => {
            let project = config.project(args)?;
            let mut payload = json!({
                "title": args
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| "issue title is required".to_string())?,
            });
            for key in ["description", "confidential"] {
                if let Some(value) = args.get(key) {
                    payload[key] = value.clone();
                }
            }
            if let Some(labels) = args.get("labels") {
                payload["labels"] = match labels {
                    Value::Array(items) => json!(items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(",")),
                    value => value.clone(),
                };
            }
            (
                reqwest::Method::POST,
                format!("{base}/projects/{}/issues", encode(&project)),
                Some(payload),
            )
        }
        "issues.update" => {
            let project = config.project(args)?;
            let mut payload = serde_json::Map::new();
            for key in ["title", "description", "state_event"] {
                if let Some(value) = args.get(key) {
                    payload.insert(key.into(), value.clone());
                }
            }
            if let Some(labels) = args.get("labels") {
                payload.insert(
                    "labels".into(),
                    match labels {
                        Value::Array(items) => json!(items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(",")),
                        value => value.clone(),
                    },
                );
            }
            if let Some(assignee) = args.get("assigneeIds") {
                payload.insert("assignee_ids".into(), assignee.clone());
            }
            (
                reqwest::Method::PUT,
                format!("{base}/projects/{}/issues/{}", encode(&project), iid(args)?),
                Some(Value::Object(payload)),
            )
        }
        "issues.comment" => {
            let project = config.project(args)?;
            (
                reqwest::Method::POST,
                format!(
                    "{base}/projects/{}/issues/{}/notes",
                    encode(&project),
                    iid(args)?
                ),
                Some(json!({
                    "body": args
                        .get("body")
                        .and_then(Value::as_str)
                        .filter(|value| !value.trim().is_empty())
                        .ok_or_else(|| "comment body is required".to_string())?,
                })),
            )
        }
        "merge_requests.list" => {
            let project = config.project(args)?;
            (
                reqwest::Method::GET,
                format!(
                    "{base}/projects/{}/merge_requests?{}{}",
                    encode(&project),
                    query_string(args, &[("state", "opened"), ("per_page", "20")]),
                    page_query(args)?
                ),
                None,
            )
        }
        "merge_requests.get" => {
            let project = config.project(args)?;
            (
                reqwest::Method::GET,
                format!(
                    "{base}/projects/{}/merge_requests/{}",
                    encode(&project),
                    iid(args)?
                ),
                None,
            )
        }
        "merge_requests.comment" => {
            let project = config.project(args)?;
            (
                reqwest::Method::POST,
                format!(
                    "{base}/projects/{}/merge_requests/{}/notes",
                    encode(&project),
                    iid(args)?
                ),
                Some(json!({
                    "body": args
                        .get("body")
                        .and_then(Value::as_str)
                        .filter(|value| !value.trim().is_empty())
                        .ok_or_else(|| "comment body is required".to_string())?,
                })),
            )
        }
        "merge_requests.approve" => {
            let project = config.project(args)?;
            (
                reqwest::Method::POST,
                format!(
                    "{base}/projects/{}/merge_requests/{}/approve",
                    encode(&project),
                    iid(args)?
                ),
                Some(json!({})),
            )
        }
        "merge_requests.merge" => {
            let project = config.project(args)?;
            let mut payload = json!({});
            if let Some(sha) = args.get("sha") {
                payload["sha"] = sha.clone();
            }
            if let Some(message) = args
                .get("mergeCommitMessage")
                .or_else(|| args.get("merge_commit_message"))
                .and_then(Value::as_str)
            {
                payload["merge_commit_message"] = json!(message);
            }
            (
                reqwest::Method::PUT,
                format!(
                    "{base}/projects/{}/merge_requests/{}/merge",
                    encode(&project),
                    iid(args)?
                ),
                Some(payload),
            )
        }
        "pipelines.status" => {
            let project = config.project(args)?;
            let mut query = vec![("per_page", "1".to_string())];
            if let Some(reference) = args
                .get("ref")
                .or_else(|| args.get("branch"))
                .and_then(Value::as_str)
            {
                query.push(("ref", reference.to_string()));
            }
            let query = query
                .into_iter()
                .map(|(key, value)| format!("{key}={}", encode(&value)))
                .collect::<Vec<_>>()
                .join("&");
            (
                reqwest::Method::GET,
                format!("{base}/projects/{}/pipelines?{query}", encode(&project)),
                None,
            )
        }
        other => return Err(format!("unsupported GitLab capability: {other}").into()),
    };

    let mut request = client.request(method, url).header("PRIVATE-TOKEN", token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let (status, body) = send("GitLab", request).await?;
    if !status.is_success() {
        let message = body
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| body.get("error").and_then(Value::as_str))
            .unwrap_or("GitLab API error");
        if status == reqwest::StatusCode::FORBIDDEN {
            return Err(format!(
                "GitLab API returned 403 Forbidden: {message}. The token needs the 'api' \
                 scope and at least Reporter access to the project (Developer for notes on \
                 protected merge requests); a read_api token cannot write."
            )
            .into());
        }
        return Err(CallError::answered(
            status.as_u16(),
            format!("GitLab API returned {status}: {message}"),
        ));
    }

    if capability.ends_with(".list") {
        let Some(page) = body.as_array() else {
            return Err(CallError::answered(
                status.as_u16(),
                format!("GitLab returned {status}, but the answer is not a list"),
            ));
        };
        let (key, summarize): (_, fn(&Value) -> Value) = match capability {
            "projects.list" => ("projects", summarize_project),
            "merge_requests.list" => ("mergeRequests", summarize_mr),
            "boards.list" => ("boards", summarize_board),
            _ => ("issues", summarize_issue),
        };
        let items = page
            .iter()
            .filter(|item| capability != "projects.list" || config.project_visible(item))
            .map(summarize)
            .collect();
        return Ok(listed(key, items, page.len() >= PAGE_SIZE));
    }

    Ok(match capability {
        "merge_requests.get" | "merge_requests.merge" => summarize_mr(&body),
        "merge_requests.approve" | "merge_requests.comment" => body,
        "pipelines.status" => match body.as_array().map(|items| items.first()) {
            Some(None) => {
                json!({ "status": "none", "message": "no pipeline for this project or ref" })
            }
            Some(Some(latest)) => summarize_pipeline(latest),
            None => summarize_pipeline(&body),
        },
        _ => summarize_issue(&body),
    })
}

fn summarize_board(board: &Value) -> Value {
    json!({
        "id": board.get("id"),
        "name": board.get("name"),
        "group": board.get("group").and_then(|group| group.get("full_path")),
    })
}

fn summarize_project(project: &Value) -> Value {
    json!({
        "id": project.get("id"),
        "path": project.get("path_with_namespace"),
        "name": project.get("name"),
        "url": project.get("web_url"),
        "defaultBranch": project.get("default_branch"),
    })
}

fn summarize_issue(issue: &Value) -> Value {
    json!({
        "id": issue.get("id"),
        "iid": issue.get("iid"),
        "title": issue.get("title"),
        "state": issue.get("state"),
        "description": issue.get("description").and_then(Value::as_str).map(|value| value.chars().take(4000).collect::<String>()),
        "url": issue.get("web_url"),
        "projectId": issue.get("project_id"),
        "references": issue.get("references"),
        "labels": issue.get("labels"),
        "author": issue.get("author").and_then(|value| value.get("username")),
        "assignees": issue.get("assignees").and_then(Value::as_array).map(|items| items.iter().filter_map(|value| value.get("username").and_then(Value::as_str)).collect::<Vec<_>>()).unwrap_or_default(),
        "createdAt": issue.get("created_at"),
        "updatedAt": issue.get("updated_at"),
    })
}

fn summarize_mr(mr: &Value) -> Value {
    json!({
        "id": mr.get("id"),
        "iid": mr.get("iid"),
        "title": mr.get("title"),
        "state": mr.get("state"),
        "draft": mr.get("draft"),
        "description": mr.get("description").and_then(Value::as_str).map(|value| value.chars().take(4000).collect::<String>()),
        "url": mr.get("web_url"),
        "sha": mr.get("sha"),
        "sourceBranch": mr.get("source_branch"),
        "targetBranch": mr.get("target_branch"),
        "author": mr.get("author").and_then(|value| value.get("username")),
        "mergeStatus": mr.get("detailed_merge_status").or_else(|| mr.get("merge_status")),
        "createdAt": mr.get("created_at"),
        "updatedAt": mr.get("updated_at"),
    })
}

fn summarize_pipeline(pipeline: &Value) -> Value {
    json!({
        "id": pipeline.get("id"),
        "iid": pipeline.get("iid"),
        "status": pipeline.get("status"),
        "ref": pipeline.get("ref"),
        "sha": pipeline.get("sha"),
        "url": pipeline.get("web_url"),
        "createdAt": pipeline.get("created_at"),
        "updatedAt": pipeline.get("updated_at"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Debug` names the credential, never its value (AGENTS.md rule 4).
    #[test]
    fn debug_output_omits_the_token() {
        let config = GitLabClientConfig::from_connection(
            &json!({"defaultProject": "acme/app"}),
            Some("glpat-secret-value".into()),
        );
        let printed = format!("{config:?}");
        assert!(!printed.contains("glpat-secret-value"), "{printed}");
        assert!(printed.contains("[redacted]") && printed.contains("acme/app"));
        let printed = format!(
            "{:?}",
            GitLabClientConfig::from_connection(&json!({}), None)
        );
        assert!(printed.contains("token: None"), "{printed}");
    }

    #[test]
    fn encodes_project_paths() {
        assert_eq!(encode("group/app"), "group%2Fapp");
    }

    #[test]
    fn validates_allowed_projects() {
        let config = GitLabClientConfig {
            base_url: "https://gitlab.com/api/v4".into(),
            token: Some("t".into()),
            allowed_projects: vec!["group/app".into()],
            default_project: None,
            group_id: None,
            allowed_groups: vec![],
        };
        assert!(config.project(&json!({"project":"group/app"})).is_ok());
        assert!(config.project(&json!({"project":"group/other"})).is_err());
    }

    /// The default project is for a call that names none. A name that cannot be read, or
    /// two that disagree, is refused.
    #[test]
    fn the_default_project_stands_in_only_for_a_missing_name() {
        let config = connection(json!({ "defaultProject": "acme/app" }));
        for (args, project) in [
            (json!({}), Some("acme/app")),
            (
                json!({"project": null, "projectId": null}),
                Some("acme/app"),
            ),
            (json!({"project": 123}), Some("123")),
            (json!({"projectId": "/acme/other/"}), Some("acme/other")),
            (json!({"project": 123, "projectId": "123"}), Some("123")),
            (json!({"repository": "acme/other"}), Some("acme/other")),
            (json!({"project": 1, "projectId": 2}), None),
            (json!({"project": ["acme/app"]}), None),
            (json!({"project": -1}), None),
            (json!({"project": ""}), None),
        ] {
            assert_eq!(config.project(&args).ok().as_deref(), project, "{args}");
        }
    }

    /// A path and an id in the list are the same project only on the instance's word:
    /// without it, only a caller that asks the instance next gets past.
    #[test]
    fn a_path_is_not_taken_for_an_id_in_the_list() {
        let config = connection(json!({ "allowedProjects": ["42"] }));
        let args = json!({"project": "acme/app"});
        assert!(config.project(&args).is_err());
        assert!(config.project_to_resolve(&args).is_ok());
        assert!(config.allows(42, "acme/app") && !config.allows(43, "acme/app"));
        let paths = connection(json!({ "allowedProjects": ["/Acme/App/"] }));
        assert!(paths.project(&args).is_ok());
        assert!(paths
            .project_to_resolve(&json!({"project": "acme/x"}))
            .is_err());
    }

    #[test]
    fn a_draft_is_marked_once_in_the_title() {
        for (args, title) in [
            (json!({"title": "Fix"}), Some("Fix")),
            (json!({"title": "Fix", "draft": false}), Some("Fix")),
            (json!({"title": "Fix", "draft": null}), Some("Fix")),
            (json!({"title": "Fix", "draft": true}), Some("Draft: Fix")),
            (
                json!({"title": "draft: Fix", "draft": true}),
                Some("draft: Fix"),
            ),
            (
                json!({"title": "[Draft] Fix", "draft": true}),
                Some("[Draft] Fix"),
            ),
            (
                json!({"title": "Drafting rules", "draft": true}),
                Some("Draft: Drafting rules"),
            ),
            (json!({"title": "Fix", "draft": "yes"}), None),
            (json!({"title": " ", "draft": true}), None),
        ] {
            assert_eq!(merge_request_title(&args).ok().as_deref(), title, "{args}");
        }
    }

    /// What an agent needs to review a merge request and to merge exactly that commit.
    #[test]
    fn a_merge_request_shows_its_description_and_head_commit() {
        let shown = summarize_mr(&json!({"iid": 7, "sha": "abc", "description": "é".repeat(5000)}));
        assert_eq!(shown["sha"], "abc");
        assert_eq!(shown["description"].as_str().unwrap().chars().count(), 4000);
    }

    /// No pipeline is an answer of its own, not a pipeline of nulls.
    #[tokio::test]
    async fn a_project_without_a_pipeline_says_so() {
        let app = axum::Router::new().fallback(|uri: axum::http::Uri| async move {
            match uri.query().unwrap_or("").contains("ref=main") {
                true => axum::Json(json!([{"id": 9, "status": "success"}])),
                false => axum::Json(json!([])),
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api/v4", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let config = connection(json!({ "baseUrl": url }));
        let http = crate::broker::local_http();
        for (args, status) in [
            (json!({"project": "group/app"}), "none"),
            (json!({"project": "group/app", "ref": "main"}), "success"),
        ] {
            let answer = invoke(&http, &config, "pipelines.status", &args)
                .await
                .unwrap();
            assert_eq!(answer["status"], status, "{answer}");
        }
    }

    fn connection(config: Value) -> GitLabClientConfig {
        GitLabClientConfig::from_connection(&config, Some("t".into()))
    }

    #[test]
    fn group_tools_are_limited_to_configured_groups() {
        let config = connection(json!({
            "groupId": "Platform",
            "allowedGroups": ["platform/infra", "/tools/"]
        }));
        assert_eq!(config.group(&json!({})).unwrap(), "Platform");
        assert!(config.group(&json!({"group": "platform"})).is_ok());
        assert!(config.group(&json!({"group": "platform/infra"})).is_ok());
        assert!(config.group(&json!({"group": "tools"})).is_ok());
        assert!(config.group(&json!({"group": "other"})).is_err());
        assert!(config
            .group(&json!({"group": "platform/infra/../x"}))
            .is_err());
        assert!(config.group(&json!({"group": "12345"})).is_err());

        let unconfigured = connection(json!({}));
        assert!(unconfigured.group(&json!({})).is_err());
        assert!(unconfigured.group(&json!({"group": "anything"})).is_err());
    }

    #[tokio::test]
    async fn group_tools_reject_other_groups_before_any_request() {
        // Port 9 (discard) is never contacted: the call must fail on the allowlist.
        let config = connection(json!({ "baseUrl": "http://127.0.0.1:9", "groupId": "platform" }));
        let client = crate::broker::local_http();
        for capability in ["group_issues.list", "boards.list"] {
            let error = invoke(&client, &config, capability, &json!({"group": "finance"}))
                .await
                .unwrap_err();
            assert!(
                error.message.contains("not the connection's groupId"),
                "{error}"
            );
        }
    }

    /// A response is read up to a bound. An answer past it is an error that says so,
    /// not an "empty response" taken for a result.
    #[tokio::test]
    async fn an_oversized_answer_is_refused_by_size() {
        let app = axum::Router::new().fallback(|| async { " ".repeat(9 * 1024 * 1024) });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = crate::broker::local_http();
        let config = connection(json!({ "baseUrl": format!("{url}/api/v4") }));
        let error = invoke(
            &http,
            &config,
            "issues.list",
            &json!({"project": "group/app"}),
        )
        .await
        .unwrap_err();
        assert!(error.message.contains("larger than"), "{error}");
        let github = crate::github::GitHubClientConfig::from_connection(
            &json!({ "baseUrl": url }),
            Some("fixture".into()),
        );
        let error = crate::github::invoke(
            &http,
            &github,
            "issues.list",
            &json!({"owner": "acme", "repo": "app"}),
        )
        .await
        .unwrap_err();
        assert!(error.message.contains("larger than"), "{error}");
    }

    /// The 403 hint reads as one sentence, without the indentation of the source.
    #[tokio::test]
    async fn a_forbidden_answer_names_the_scope_in_plain_text() {
        let app = axum::Router::new().fallback(|| async {
            (
                reqwest::StatusCode::FORBIDDEN,
                axum::Json(json!({"message": "403 Forbidden"})),
            )
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api/v4", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let config = connection(json!({ "baseUrl": url }));
        let error = invoke(
            &crate::broker::local_http(),
            &config,
            "issues.list",
            &json!({"project": "group/app"}),
        )
        .await
        .unwrap_err();
        assert!(error.message.contains("needs the 'api' scope"), "{error}");
        assert!(!error.message.contains("  "), "{error}");
    }

    #[test]
    fn project_listing_honours_allowed_projects() {
        let config = connection(json!({ "allowedProjects": ["Group/App", "42"] }));
        assert!(config.project_visible(&json!({"id": 1, "path_with_namespace": "group/app"})));
        assert!(config.project_visible(&json!({"id": 42, "path_with_namespace": "group/x"})));
        assert!(!config.project_visible(&json!({"id": 7, "path_with_namespace": "group/secret"})));
        let open = connection(json!({}));
        assert!(open.project_visible(&json!({"id": 7, "path_with_namespace": "group/secret"})));
    }
}
