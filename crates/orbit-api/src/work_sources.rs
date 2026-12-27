//! Agent Team work sources: configuration, validation and a small read/write
//! connector client used by the control plane dispatcher and close-the-loop watcher.
//!
//! This intentionally mirrors the worker connector surface but stays in `orbit-api`
//! because issue discovery and queue bookkeeping are control-plane responsibilities.
//! Credentials are read from the encrypted store per invocation and are never logged.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_domain::ValidationIssue;
use orbit_security::body::BodyError;

fn default_claim_label() -> String {
    "agent-in-progress".into()
}

fn default_done_label() -> String {
    "agent-done".into()
}

fn default_failed_label() -> String {
    "agent-failed".into()
}

fn default_max_items() -> i64 {
    5
}

fn default_max_attempts() -> i64 {
    1
}

fn default_poll_seconds() -> i64 {
    60
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkSourceDefinition {
    pub provider: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub connection_id: Option<Uuid>,

    // GitHub target.
    /// What a run from this source has to deliver to count as done. Frozen into the run
    /// at its start, it decides the delivery result, the issue's labels and whether the
    /// item is tried again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_policy: Option<orbit_domain::completion::GithubCompletionPolicy>,
    /// Also run required GitHub checks on the initial checkout, before the harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_baseline: Option<bool>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default = "default_claim_label")]
    pub claim_label: String,
    #[serde(default = "default_done_label")]
    pub done_label: String,
    #[serde(default = "default_failed_label")]
    pub failed_label: String,
    #[serde(default = "default_max_items")]
    pub max_items: i64,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: i64,
    #[serde(default = "default_poll_seconds")]
    pub poll_seconds: i64,
    #[serde(default)]
    pub auto_run: bool,

    // GitLab target.
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub board_id: Option<i64>,
}

impl Default for WorkSourceDefinition {
    fn default() -> Self {
        Self {
            provider: "github".into(),
            enabled: false,
            completion_policy: None,
            check_baseline: None,
            connection_id: None,
            repository: None,
            labels: vec![],
            claim_label: default_claim_label(),
            done_label: default_done_label(),
            failed_label: default_failed_label(),
            max_items: default_max_items(),
            max_attempts: default_max_attempts(),
            poll_seconds: default_poll_seconds(),
            auto_run: false,
            group_id: None,
            project: None,
            board_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepositorySpec {
    pub connection_id: Option<Uuid>,
    pub repository: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub branch: Option<String>,
}

/// Why this source cannot be polled as configured, when the listing would cover more
/// than the operator selected. Checked when the team is saved and again before every
/// poll, so a definition stored before the check existed is not polled either.
pub fn unsupported_selection(source: &WorkSourceDefinition) -> Option<&'static str> {
    // Only GitLab has boards. A GitHub source never read the field, so a value left
    // behind by switching providers in the form must not stop a working team.
    if source.provider == "gitlab" && source.board_id.is_some() {
        return Some(
            "boardId is not supported: the issue listing is not narrowed to a board, so \
             issues outside it would be claimed. Remove boardId and select issues with labels",
        );
    }
    None
}

pub fn validate_work_source(source: &WorkSourceDefinition) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    if !matches!(source.provider.as_str(), "github" | "gitlab") {
        issues.push(ValidationIssue::new(
            "workSource.provider",
            "provider must be github or gitlab",
        ));
    }
    if let Some(policy) = &source.completion_policy {
        if let Err(message) = policy.validate() {
            issues.push(ValidationIssue::new("workSource.completionPolicy", message));
        }
    }
    if !source.enabled {
        return issues;
    }
    if source.connection_id.is_none() {
        issues.push(ValidationIssue::new(
            "workSource.connectionId",
            "an enabled work source requires a connection",
        ));
    }
    if let Some(reason) = unsupported_selection(source) {
        issues.push(ValidationIssue::new("workSource.boardId", reason));
    }
    match source.provider.as_str() {
        "github" => {
            if source
                .repository
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .is_none()
            {
                issues.push(ValidationIssue::new(
                    "workSource.repository",
                    "GitHub work source requires repository (owner/repo)",
                ));
            } else if let Some(repository) = source
                .repository
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                if github_repo_segments(repository).is_err() {
                    issues.push(ValidationIssue::new(
                        "workSource.repository",
                        "repository must be owner/repo",
                    ));
                }
            }
        }
        "gitlab" => {
            let has_project = source
                .project
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .is_some();
            let has_group = source
                .group_id
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .is_some();
            if !has_project && !has_group {
                issues.push(ValidationIssue::new(
                    "workSource",
                    "GitLab work source requires project or groupId",
                ));
            }
        }
        _ => {}
    }
    if !(1..=100).contains(&source.max_items) {
        issues.push(ValidationIssue::new(
            "workSource.maxItems",
            "maxItems must be between 1 and 100",
        ));
    }
    if !(1..=10).contains(&source.max_attempts) {
        issues.push(ValidationIssue::new(
            "workSource.maxAttempts",
            "maxAttempts must be between 1 and 10",
        ));
    }
    if source.poll_seconds < 5 {
        issues.push(ValidationIssue::new(
            "workSource.pollSeconds",
            "pollSeconds must be at least 5",
        ));
    }
    issues
}

/// Whether `name` is a repository name the worker checks out (its
/// `git::valid_repository_name`): `owner/repo`, or a GitLab project path with
/// subgroups (`group/subgroup/project`), each segment a plain name. The connector is
/// not known here, so a GitHub name with more than two segments is refused only at
/// checkout.
pub(crate) fn checkout_repository_name(name: &str) -> bool {
    let segments: Vec<&str> = name.split('/').collect();
    segments.len() >= 2
        && !name.starts_with('-')
        && segments.iter().all(|segment| {
            !segment.is_empty()
                && !matches!(*segment, "." | "..")
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

pub fn validate_repositories(repositories: &[RepositorySpec]) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (index, repository) in repositories.iter().enumerate() {
        // The name is stored and sent to the worker as given, so it is checked untrimmed.
        let name = repository.repository.as_str();
        if !checkout_repository_name(name) {
            issues.push(ValidationIssue::new(
                "repositories.repository",
                format!("repository {} must be owner/repo", index + 1),
            ));
        }
        // An empty path means the default directory (see `shared_directories`), as it
        // does for the worker; a path that is given must pass the worker's checkout rules
        // (`git::validate_repo_path`), so a team it would refuse is refused when saved.
        let path = repository.path.as_str();
        if !path.is_empty()
            && (path.starts_with('\\')
                || path.contains(':')
                || path
                    .split('/')
                    .any(|segment| segment.is_empty() || segment == "." || segment == ".."))
        {
            issues.push(ValidationIssue::new(
                "repositories.path",
                format!("repository {} has an unsafe workspace path", index + 1),
            ));
        }
        if !seen.insert(name.to_lowercase()) {
            issues.push(ValidationIssue::new(
                "repositories.repository",
                format!("duplicate repository '{name}'"),
            ));
        }
    }
    issues.extend(shared_directories(repositories));
    issues
}

/// Every repository of a workspace needs a directory of its own: the worker refuses
/// two in one directory, or one inside the other, when it checks them out. As there,
/// a repository without a path uses the last segment of its name, and directories are
/// compared by path component without case.
fn shared_directories(repositories: &[RepositorySpec]) -> Vec<ValidationIssue> {
    if repositories.len() < 2 {
        // A single repository is checked out at the workspace root.
        return Vec::new();
    }
    let directory = |repository: &RepositorySpec| -> Vec<String> {
        let path = if repository.path.is_empty() {
            repository
                .repository
                .split('/')
                .next_back()
                .unwrap_or_default()
        } else {
            repository.path.as_str()
        };
        path.split('/')
            .filter(|part| !part.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let directories: Vec<Vec<String>> = repositories.iter().map(directory).collect();
    let mut issues = Vec::new();
    for (index, first) in directories.iter().enumerate() {
        for (other, second) in directories.iter().enumerate().skip(index + 1) {
            let (a, b) = (
                &repositories[index].repository,
                &repositories[other].repository,
            );
            // Reported above: a name or path that leaves no directory (such as `acme/`),
            // or the same repository twice.
            if first.is_empty() || second.is_empty() || a.trim().eq_ignore_ascii_case(b.trim()) {
                continue;
            }
            if first.starts_with(second) || second.starts_with(first) {
                let shared = if first.len() <= second.len() {
                    first
                } else {
                    second
                };
                issues.push(ValidationIssue::new(
                    "repositories.path",
                    format!(
                        "repositories {} and {} would use the same workspace directory ({}); \
                         give one of them its own path",
                        a.trim(),
                        b.trim(),
                        shared.join("/")
                    ),
                ));
            }
        }
    }
    issues
}

#[derive(Debug, Clone)]
pub struct ExternalIssue {
    pub key: String,
    pub repository: Option<String>,
    pub project: Option<String>,
    pub number: u64,
    pub title: String,
    pub labels: Vec<String>,
    pub url: Option<String>,
    /// The issue is closed at the source. Listings only return open issues.
    pub closed: bool,
    /// The provider's stable id of the repository the issue belongs to, when the
    /// record carries it: GitLab's `project_id`. GitHub's issue records do not, so the
    /// dispatcher reads the repository once per poll (#700).
    pub repository_id: Option<u64>,
}

fn text_of<'a>(item: &'a serde_json::Value, name: &str) -> Option<&'a str> {
    item.get(name).and_then(serde_json::Value::as_str)
}

fn labels_of<'a>(
    item: &'a serde_json::Value,
    name: impl Fn(&'a serde_json::Value) -> Option<&'a str>,
) -> Vec<String> {
    let labels = item.get("labels").and_then(serde_json::Value::as_array);
    labels
        .into_iter()
        .flatten()
        .filter_map(name)
        .map(str::to_string)
        .collect()
}

/// An issue as GitHub's API returns it, in a listing or alone.
fn github_issue(item: &serde_json::Value, repository: &str, number: u64) -> ExternalIssue {
    ExternalIssue {
        key: format!("{repository}#{number}"),
        repository: Some(repository.to_string()),
        project: None,
        number,
        title: text_of(item, "title").unwrap_or_default().to_string(),
        labels: labels_of(item, |label| text_of(label, "name")),
        url: text_of(item, "html_url").map(str::to_string),
        closed: text_of(item, "state") == Some("closed"),
        repository_id: None,
    }
}

/// An issue as GitLab's API returns it, in a listing or alone.
fn gitlab_issue(item: &serde_json::Value, project: &str, iid: u64) -> ExternalIssue {
    ExternalIssue {
        key: format!("{project}#{iid}"),
        repository: Some(project.to_string()),
        project: Some(project.to_string()),
        number: iid,
        title: text_of(item, "title").unwrap_or_default().to_string(),
        labels: labels_of(item, serde_json::Value::as_str),
        url: text_of(item, "web_url").map(str::to_string),
        closed: text_of(item, "state") == Some("closed"),
        repository_id: item.get("project_id").and_then(serde_json::Value::as_u64),
    }
}

/// The provider received the request and refused it (a 4xx answer): nothing was
/// changed. Any other failure of a write leaves its outcome unknown (#661).
#[derive(Debug)]
pub struct ProviderRefusal(pub String);

impl std::fmt::Display for ProviderRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProviderRefusal {}

/// `owner/repo`: two non-empty segments with no whitespace and none of the characters
/// that would end the path of a request URL (`?`, `#`) or add a segment (`/`).
pub(crate) fn github_repo_segments(repository: &str) -> anyhow::Result<(&str, &str)> {
    let invalid = || anyhow::anyhow!("repository must be owner/repo");
    let (owner, repo) = repository.split_once('/').ok_or_else(invalid)?;
    let segment_ok = |segment: &str| {
        !segment.is_empty()
            && !segment
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '%'))
    };
    if segment_ok(owner) && segment_ok(repo) {
        Ok((owner, repo))
    } else {
        Err(invalid())
    }
}

/// The GitHub request that lists a source's open issues. Every part is percent-encoded,
/// so a label such as `c#` or `c++` is sent as written (#438).
fn github_issues_url(
    base_url: &str,
    source: &WorkSourceDefinition,
    page: u32,
) -> anyhow::Result<String> {
    let repository = source
        .repository
        .as_deref()
        .map(str::trim)
        .ok_or_else(|| anyhow::anyhow!("GitHub work source has no repository"))?;
    let (owner, repo) = github_repo_segments(repository)?;
    let mut url = format!(
        "{}/repos/{}/{}/issues?state=open&sort=created&direction=asc&per_page={}&page={}",
        base_url.trim_end_matches('/'),
        encode_segment(owner),
        encode_segment(repo),
        SCAN_PAGE_SIZE,
        page.max(1)
    );
    if !source.labels.is_empty() {
        url.push_str("&labels=");
        url.push_str(
            &source
                .labels
                .iter()
                .map(|label| encode_segment(label))
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    Ok(url)
}

/// Percent-encode everything but RFC 3986 unreserved characters (one path segment or
/// one query value). Used for GitLab and GitHub requests alike.
pub(crate) fn encode_segment(value: &str) -> String {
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

fn labels_to_string(labels: &[String]) -> String {
    labels.join(",")
}

/// The headers of a request to `provider`. GitHub refuses a request without a
/// User-Agent, also one without a credential (a public repository).
fn with_auth(
    request: reqwest::RequestBuilder,
    token: Option<&str>,
    provider: &str,
) -> reqwest::RequestBuilder {
    if provider == "gitlab" {
        return match token {
            Some(token) => request.header("PRIVATE-TOKEN", token),
            None => request,
        };
    }
    let request = request
        .header(reqwest::header::USER_AGENT, "orbit-agent-platform")
        .header(reqwest::header::ACCEPT, "application/vnd.github+json");
    match token {
        Some(token) => request.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}")),
        None => request,
    }
}

pub(crate) async fn http_json(
    client: &orbit_security::GuardedHttp,
    method: reqwest::Method,
    url: &str,
    token: Option<&str>,
    body: Option<serde_json::Value>,
    provider: &str,
) -> anyhow::Result<serde_json::Value> {
    let mut request = with_auth(client.request(method, url), token, provider);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request
        .send()
        .await
        .map_err(|error| anyhow::anyhow!("connector request failed: {error}"))?;
    let status = response.status();
    let throttled = is_throttled(status, response.headers());
    let payload: serde_json::Value = match orbit_security::body::json(response).await {
        Err(error @ BodyError::TooLarge) if status.is_success() => {
            anyhow::bail!("connector request failed: {error}")
        }
        payload => payload.unwrap_or_else(|_| serde_json::json!({ "message": "empty response" })),
    };
    if !status.is_success() {
        let message = payload
            .get("message")
            .or_else(|| payload.get("error"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("connector API error");
        let text = format!("connector returned {status}: {message}");
        // A timeout or a rate limit says nothing about whether a write is allowed.
        if status.is_client_error() && status.as_u16() != 408 && !throttled {
            return Err(anyhow::Error::new(ProviderRefusal(text)));
        }
        anyhow::bail!(text);
    }
    Ok(payload)
}

/// The group of a GitLab source: its id or path, without the spaces and slashes a person
/// may type around it.
fn group_of(source: &WorkSourceDefinition) -> Option<&str> {
    source
        .group_id
        .as_deref()
        .map(|group| group.trim().trim_matches('/').trim())
        .filter(|group| !group.is_empty())
}

/// Whether a GitLab group work source covers `project` (#384). A group given by path
/// covers the projects under that path. A group given by numeric id cannot be matched
/// without an API call, so only `lenient` callers (items already in the queue, which the
/// dispatcher discovered in that group) accept its projects; the connection's
/// `allowedProjects` still applies to every write.
pub(crate) fn group_includes_project(
    source: &WorkSourceDefinition,
    project: &str,
    lenient: bool,
) -> bool {
    if source.provider != "gitlab"
        || source
            .project
            .as_deref()
            .is_some_and(|project| !project.trim().is_empty())
    {
        return false;
    }
    let Some(group) = group_of(source) else {
        return false;
    };
    if group.chars().all(|c| c.is_ascii_digit()) {
        return lenient;
    }
    let project = project.trim().trim_matches('/').to_ascii_lowercase();
    project.starts_with(&format!("{}/", group.to_ascii_lowercase()))
}

/// Whether a work source may write back to `target` (a GitHub `owner/repo` or a GitLab
/// project path or id): it must be the source's own repository or project (or, for a
/// GitLab group source, a project of that group), and it must be in the connection's
/// `allowedRepositories` / `allowedProjects` when that list is set, the rule the worker
/// applies to checkouts (#384).
pub(crate) fn work_source_allows_target(
    source: &WorkSourceDefinition,
    connection_config: &serde_json::Value,
    target: &str,
) -> bool {
    let target = target.trim();
    if target.is_empty() {
        return false;
    }
    let same = |candidate: &Option<String>| {
        candidate
            .as_deref()
            .is_some_and(|candidate| candidate.trim().eq_ignore_ascii_case(target))
    };
    let in_source = match source.provider.as_str() {
        "github" => same(&source.repository),
        "gitlab" => same(&source.project) || group_includes_project(source, target, true),
        _ => false,
    };
    in_source && connection_allows_target(connection_config, target)
}

/// A group metadata read must stay inside the connection's explicit group scope.
pub(crate) fn connection_allows_group(config: &serde_json::Value, group: &str) -> bool {
    config["groupId"]
        .as_str()
        .into_iter()
        .chain(
            config["allowedGroups"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str),
        )
        .any(|allowed| allowed.trim().trim_matches('/').eq_ignore_ascii_case(group))
}

/// The connection allowlist rule shared with the worker (`allowedRepositories`, or
/// `allowedProjects` for GitLab): an empty or missing list allows every target.
pub(crate) fn connection_allows_target(
    connection_config: &serde_json::Value,
    target: &str,
) -> bool {
    let list = connection_config
        .get("allowedRepositories")
        .and_then(serde_json::Value::as_array)
        .filter(|list| !list.is_empty())
        .or_else(|| {
            connection_config
                .get("allowedProjects")
                .and_then(serde_json::Value::as_array)
        });
    let name = |text: &str| text.trim().trim_matches('/').to_ascii_lowercase();
    match list {
        Some(list) if !list.is_empty() => list
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(|allowed| name(allowed) == name(target)),
        _ => true,
    }
}

/// A work-source write was refused because its target is outside the source or the
/// connection allowlist (#384). Not retried: the target never becomes valid by waiting.
#[derive(Debug)]
pub(crate) struct WorkSourceTargetRefused {
    pub target: String,
}

impl std::fmt::Display for WorkSourceTargetRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "'{}' is not the work source's repository or is not allowed by its connection",
            self.target
        )
    }
}

impl std::error::Error for WorkSourceTargetRefused {}

/// The team's owner can no longer use the connection its work source names (#322).
#[derive(Debug)]
pub(crate) struct WorkSourceAccessLost {
    pub connection: String,
}

impl std::fmt::Display for WorkSourceAccessLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the team's owner can no longer use work source connection '{}'",
            self.connection
        )
    }
}

impl std::error::Error for WorkSourceAccessLost {}

/// Load a work source's connection for background polling and outcome writes, which run
/// without a caller. The team's owner stands in for the caller: the credential is only
/// used while that user may still use the connection, the same stored-identity rule run
/// paths follow (#140, #193). Teams without an owner keep platform authority.
pub(crate) async fn work_source_connection(
    state: &crate::state::AppState,
    team: &orbit_store::AgentTeam,
    connection_id: Uuid,
) -> anyhow::Result<orbit_store::Connection> {
    let connection = state
        .store
        .get_connection(team.org_id, connection_id)
        .await?;
    if let Some(owner) = team.owner_user_id {
        let access = crate::access::AccessScope::load_for_user(state, team.org_id, owner)
            .await
            .map_err(|error| {
                anyhow::anyhow!("could not load the team owner's access: {}", error.message)
            })?;
        if !access.can_use(
            connection.owner_user_id,
            connection.owner_team_id,
            &connection.visibility,
        ) {
            return Err(WorkSourceAccessLost {
                connection: connection.name.clone(),
            }
            .into());
        }
    }
    Ok(connection)
}

/// Records requested per page while scanning a source. Independent of `maxItems`,
/// which only limits how many issues one poll dispatches (#660).
pub const SCAN_PAGE_SIZE: usize = 50;

/// One page of a source's open issues, oldest first.
#[derive(Debug, Default)]
pub struct IssuePage {
    /// Issues on this page. Pull requests are inspected but never returned.
    pub issues: Vec<ExternalIssue>,
    /// Every record on the page, pull requests included, to detect a repeated page.
    pub records: Vec<String>,
    /// Fewer records than requested: the source has no further page.
    pub last: bool,
    /// Records that do not say which project they belong to. They are never queued:
    /// an issue number alone would be shared by every project of a group.
    pub unidentified: usize,
}

/// Why a page could not be read. Neither case is retried within the same poll.
#[derive(Debug)]
pub enum PageError {
    /// The provider asked to slow down (429, or a rate limit answered as 403), with
    /// the seconds it asked to wait when it said so.
    Throttled(Option<u64>),
    Failed(String),
}

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Throttled(Some(seconds)) => {
                write!(
                    f,
                    "throttled by the provider: retry after {seconds} seconds"
                )
            }
            Self::Throttled(None) => f.write_str("throttled by the provider"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

/// Whether an answer is a rate limit, which passes. GitHub also says it with a 403, told
/// from a refusal by its headers.
fn is_throttled(status: reqwest::StatusCode, headers: &reqwest::header::HeaderMap) -> bool {
    let remaining = headers
        .get("x-ratelimit-remaining")
        .or_else(|| headers.get("ratelimit-remaining"));
    status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || (status == reqwest::StatusCode::FORBIDDEN
            && (headers.contains_key("retry-after")
                || remaining.is_some_and(|remaining| remaining.as_bytes() == b"0")))
}

async fn fetch_page(
    client: &orbit_security::GuardedHttp,
    url: &str,
    token: Option<&str>,
    provider: &str,
) -> Result<Vec<serde_json::Value>, PageError> {
    let response = with_auth(client.request(reqwest::Method::GET, url), token, provider)
        .send()
        .await
        .map_err(|error| PageError::Failed(format!("connector request failed: {error}")))?;
    let status = response.status();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let retry_after = header("retry-after");
    let throttled = is_throttled(status, response.headers());
    let payload = orbit_security::body::json(response).await;
    if throttled {
        return Err(PageError::Throttled(
            retry_after.and_then(|seconds| seconds.trim().parse().ok()),
        ));
    }
    let payload: serde_json::Value = match payload {
        Err(error @ BodyError::TooLarge) if status.is_success() => {
            return Err(PageError::Failed(format!(
                "connector request failed: {error}"
            )))
        }
        payload => payload.unwrap_or(serde_json::Value::Null),
    };
    if !status.is_success() {
        let message = payload
            .get("message")
            .or_else(|| payload.get("error"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("connector API error");
        return Err(PageError::Failed(format!(
            "connector returned {status}: {message}"
        )));
    }
    payload
        .as_array()
        .cloned()
        .ok_or_else(|| PageError::Failed("connector returned an unexpected answer".into()))
}

/// Page `page` (from 1) of the source's open issues carrying its labels, oldest first.
pub async fn github_issue_page(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    source: &WorkSourceDefinition,
    page: u32,
) -> Result<IssuePage, PageError> {
    let url = github_issues_url(base_url, source, page)
        .map_err(|error| PageError::Failed(error.to_string()))?;
    let repository = source.repository.as_deref().unwrap_or_default().trim();
    let items = fetch_page(client, &url, token, "github").await?;
    let mut result = IssuePage {
        last: items.len() < SCAN_PAGE_SIZE,
        ..Default::default()
    };
    for item in items {
        let Some(number) = item.get("number").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let key = format!("{repository}#{number}");
        result.records.push(key.clone());
        // The issues endpoint also returns pull requests that carry the labels.
        if item.get("pull_request").is_some() {
            continue;
        }
        result.issues.push(github_issue(&item, repository, number));
    }
    Ok(result)
}

fn gitlab_issues_url(
    base_url: &str,
    source: &WorkSourceDefinition,
    page: u32,
) -> anyhow::Result<(String, Option<String>)> {
    let base = base_url.trim_end_matches('/');
    let labels = labels_to_string(&source.labels);
    let query = format!(
        "issues?state=opened&order_by=created_at&sort=asc&per_page={SCAN_PAGE_SIZE}&page={}{}",
        page.max(1),
        if labels.is_empty() {
            String::new()
        } else {
            format!("&labels={}", encode_segment(&labels))
        }
    );
    if let Some(project) = source
        .project
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Ok((
            format!("{base}/projects/{}/{query}", encode_segment(project)),
            Some(project.to_string()),
        ));
    }
    let group = group_of(source)
        .ok_or_else(|| anyhow::anyhow!("GitLab work source has no groupId or project"))?;
    Ok((
        format!("{base}/groups/{}/{query}", encode_segment(group)),
        None,
    ))
}

/// Page `page` (from 1) of the source's opened issues carrying its labels, oldest first.
pub async fn gitlab_issue_page(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    source: &WorkSourceDefinition,
    page: u32,
) -> Result<IssuePage, PageError> {
    let (url, default_project) = gitlab_issues_url(base_url, source, page)
        .map_err(|error| PageError::Failed(error.to_string()))?;
    let items = fetch_page(client, &url, token, "gitlab").await?;
    let mut result = IssuePage {
        last: items.len() < SCAN_PAGE_SIZE,
        ..Default::default()
    };
    for item in items {
        let Some(iid) = item.get("iid").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let project = default_project.clone().or_else(|| {
            item.get("references")
                .and_then(|references| references.get("full"))
                .and_then(serde_json::Value::as_str)
                .and_then(|reference| reference.split('#').next())
                .map(str::trim)
                .filter(|project| !project.is_empty())
                .map(str::to_string)
        });
        let Some(project) = project else {
            // A group listing without the project reference: the IID alone repeats in
            // every project, so this record cannot be owned. Count it for the
            // repeated-page check under its global id and leave it out.
            let id = item.get("id").and_then(serde_json::Value::as_u64);
            result
                .records
                .push(format!("?{}#{iid}", id.unwrap_or_default()));
            result.unidentified += 1;
            continue;
        };
        let issue = gitlab_issue(&item, &project, iid);
        result.records.push(issue.key.clone());
        result.issues.push(issue);
    }
    Ok(result)
}

pub async fn get_github_issue(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    repository: &str,
    number: u64,
) -> anyhow::Result<ExternalIssue> {
    let (owner, repo) = github_repo_segments(repository)?;
    let url = format!(
        "{}/repos/{owner}/{repo}/issues/{number}",
        base_url.trim_end_matches('/')
    );
    let item = http_json(client, reqwest::Method::GET, &url, token, None, "github").await?;
    Ok(github_issue(&item, repository, number))
}

/// A GitLab project as the instance knows it now: its id, which survives a rename or
/// a transfer, and its full path. `project` is a path or an id.
pub async fn get_gitlab_project(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    project: &str,
) -> anyhow::Result<(u64, String)> {
    let url = format!(
        "{}/projects/{}",
        base_url.trim_end_matches('/'),
        encode_segment(project)
    );
    let item = http_json(client, reqwest::Method::GET, &url, token, None, "gitlab").await?;
    let id = item.get("id").and_then(serde_json::Value::as_u64);
    let path = item
        .get("path_with_namespace")
        .and_then(serde_json::Value::as_str);
    match (id, path) {
        (Some(id), Some(path)) if id > 0 && !path.is_empty() => Ok((id, path.to_string())),
        _ => anyhow::bail!("the project record has no id or no path"),
    }
}

pub async fn get_gitlab_issue(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    project: &str,
    iid: u64,
) -> anyhow::Result<ExternalIssue> {
    let url = format!(
        "{}/projects/{}/issues/{iid}",
        base_url.trim_end_matches('/'),
        encode_segment(project)
    );
    let item = http_json(client, reqwest::Method::GET, &url, token, None, "gitlab").await?;
    Ok(gitlab_issue(&item, project, iid))
}

/// GitHub's database id of a repository. It survives a rename and a transfer, and a
/// repository recreated under the same name gets another one.
pub async fn get_github_repository_id(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    repository: &str,
) -> anyhow::Result<u64> {
    let (owner, repo) = github_repo_segments(repository)?;
    let url = format!("{}/repos/{owner}/{repo}", base_url.trim_end_matches('/'));
    let item = http_json(client, reqwest::Method::GET, &url, token, None, "github").await?;
    item.get("id")
        .and_then(serde_json::Value::as_u64)
        .filter(|id| *id > 0)
        .ok_or_else(|| anyhow::anyhow!("GitHub did not return the repository's id"))
}

/// The key one owner of an issue is recorded under (#700), whatever connection or
/// credential reached it: organization, instance, the repository's stable id and the
/// issue. `Err` says why the work cannot be named that firmly.
pub fn owner_key(
    org_id: uuid::Uuid,
    provider: &str,
    base_url: &str,
    repository_id: Option<u64>,
    issue: u64,
) -> Result<String, String> {
    use orbit_domain::work::{ownership_key, CodeHost, CodeHostKind};
    let kind = CodeHostKind::parse(provider).ok_or("the provider is not a code host")?;
    let id = repository_id
        .filter(|id| *id > 0)
        .ok_or("the source did not say which repository id the issue belongs to")?;
    if issue == 0 {
        return Err("an issue number starts at 1".into());
    }
    let instance = CodeHost::from_api_base(kind, base_url)?;
    Ok(ownership_key(org_id, &instance, id, issue))
}

/// Add and remove labels of a GitHub issue by name (#700). The list is never written
/// as a whole, so a label somebody adds between ORBIT's read and its write stays.
///
/// Labels are added first. A refusal of that first request means nothing changed and
/// is returned as a [`ProviderRefusal`]. Once a request succeeded, a later failure is
/// returned as an unknown outcome even when GitHub refused it: the issue is then
/// partly changed, and only a read says how. A label that is already gone (404 on its
/// removal) counts as removed.
pub async fn change_github_labels(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    repository: &str,
    number: u64,
    change: &orbit_contracts::source_claim::LabelChange,
) -> anyhow::Result<()> {
    let (owner, repo) = github_repo_segments(repository)?;
    let issue = format!(
        "{}/repos/{owner}/{repo}/issues/{number}/labels",
        base_url.trim_end_matches('/')
    );
    let mut changed = false;
    if !change.add.is_empty() {
        http_json(
            client,
            reqwest::Method::POST,
            &issue,
            token,
            Some(serde_json::json!({ "labels": change.add })),
            "github",
        )
        .await?;
        changed = true;
    }
    for label in &change.remove {
        let url = format!("{issue}/{}", encode_segment(label));
        let request = with_auth(
            client.request(reqwest::Method::DELETE, &url),
            token,
            "github",
        );
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => anyhow::bail!("connector request failed: {error}"),
        };
        let status = response.status();
        let throttled = is_throttled(status, response.headers());
        if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
            changed |= status.is_success();
            continue;
        }
        let text = format!("connector returned {status} for the removal of a label");
        if !changed && status.is_client_error() && status.as_u16() != 408 && !throttled {
            return Err(anyhow::Error::new(ProviderRefusal(text)));
        }
        anyhow::bail!(text);
    }
    Ok(())
}

pub async fn comment_github(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    repository: &str,
    number: u64,
    body: &str,
) -> anyhow::Result<()> {
    let (owner, repo) = github_repo_segments(repository)?;
    let url = format!(
        "{}/repos/{owner}/{repo}/issues/{number}/comments",
        base_url.trim_end_matches('/')
    );
    http_json(
        client,
        reqwest::Method::POST,
        &url,
        token,
        Some(serde_json::json!({ "body": body })),
        "github",
    )
    .await?;
    Ok(())
}

pub async fn update_gitlab_labels(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    project: &str,
    iid: u64,
    add: &[String],
    remove: &[String],
) -> anyhow::Result<()> {
    if add.is_empty() && remove.is_empty() {
        return Ok(());
    }
    let url = format!(
        "{}/projects/{}/issues/{iid}",
        base_url.trim_end_matches('/'),
        encode_segment(project)
    );
    let mut body = serde_json::Map::new();
    if !add.is_empty() {
        body.insert(
            "add_labels".into(),
            serde_json::json!(labels_to_string(add)),
        );
    }
    if !remove.is_empty() {
        body.insert(
            "remove_labels".into(),
            serde_json::json!(labels_to_string(remove)),
        );
    }
    http_json(
        client,
        reqwest::Method::PUT,
        &url,
        token,
        Some(serde_json::Value::Object(body)),
        "gitlab",
    )
    .await?;
    Ok(())
}

pub async fn comment_gitlab(
    client: &orbit_security::GuardedHttp,
    base_url: &str,
    token: Option<&str>,
    project: &str,
    iid: u64,
    body: &str,
) -> anyhow::Result<()> {
    let url = format!(
        "{}/projects/{}/issues/{iid}/notes",
        base_url.trim_end_matches('/'),
        encode_segment(project)
    );
    http_json(
        client,
        reqwest::Method::POST,
        &url,
        token,
        Some(serde_json::json!({ "body": body })),
        "gitlab",
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A code host's answer larger than ORBIT reads is an error that says so, not an issue
    /// or a page without content.
    #[tokio::test]
    async fn an_oversized_answer_is_an_error() {
        let base = crate::test_server::oversized().await;
        let client = orbit_security::GuardedHttp::new(
            std::time::Duration::from_secs(20),
            orbit_security::OutboundPolicy::new(true, "127.0.0.1"),
        );
        let item = http_json(&client, reqwest::Method::GET, &base, None, None, "github").await;
        let error = item.unwrap_err().to_string();
        assert!(error.contains("larger than 8 MiB"), "{error}");
        let page = fetch_page(&client, &base, None, "github").await;
        let error = page.unwrap_err().to_string();
        assert!(error.contains("larger than 8 MiB"), "{error}");
    }

    #[test]
    fn github_request_encodes_labels_and_repository() {
        let source = WorkSourceDefinition {
            provider: "github".into(),
            repository: Some("acme/app".into()),
            labels: vec!["c#".into(), "good first issue".into(), "c++".into()],
            max_items: 10,
            ..WorkSourceDefinition::default()
        };
        assert_eq!(
            github_issues_url("https://api.github.com/", &source, 3).unwrap(),
            "https://api.github.com/repos/acme/app/issues?state=open&sort=created\
             &direction=asc&per_page=50&page=3&labels=c%23,good%20first%20issue,c%2B%2B"
        );
        // The page size does not follow `maxItems`, and GitLab is listed the same way.
        let gitlab = WorkSourceDefinition {
            provider: "gitlab".into(),
            project: Some("acme/app".into()),
            labels: vec!["ready".into()],
            max_items: 1,
            ..WorkSourceDefinition::default()
        };
        assert_eq!(
            gitlab_issues_url("https://gitlab.com/api/v4", &gitlab, 0)
                .unwrap()
                .0,
            "https://gitlab.com/api/v4/projects/acme%2Fapp/issues?state=opened\
             &order_by=created_at&sort=asc&per_page=50&page=1&labels=ready"
        );
    }

    #[test]
    fn github_repository_rejects_url_syntax() {
        for repository in [
            "acme/app?x=1",
            "acme/app#top",
            "acme/a/b",
            "/app",
            "acme/",
            "acme",
        ] {
            let source = WorkSourceDefinition {
                provider: "github".into(),
                enabled: true,
                repository: Some(repository.into()),
                ..WorkSourceDefinition::default()
            };
            assert!(
                validate_work_source(&source)
                    .iter()
                    .any(|issue| issue.path == "workSource.repository"),
                "{repository} should be rejected"
            );
        }
    }

    #[test]
    fn work_source_validation_requires_connection_and_target() {
        let mut source = WorkSourceDefinition {
            provider: "github".into(),
            enabled: true,
            ..Default::default()
        };
        let issues = validate_work_source(&source);
        assert!(issues
            .iter()
            .any(|issue| issue.path == "workSource.connectionId"));
        assert!(issues
            .iter()
            .any(|issue| issue.path == "workSource.repository"));

        source.connection_id = Some(Uuid::now_v7());
        source.repository = Some("acme/orbit".into());
        assert!(validate_work_source(&source).is_empty());
    }

    #[test]
    fn a_board_selection_is_refused_while_the_source_is_enabled() {
        let mut source = WorkSourceDefinition {
            provider: "gitlab".into(),
            enabled: true,
            connection_id: Some(Uuid::now_v7()),
            project: Some("acme/platform/api".into()),
            board_id: Some(3),
            ..Default::default()
        };
        let issues = validate_work_source(&source);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].path, "workSource.boardId");
        assert!(unsupported_selection(&source).is_some());
        // A source that is switched off is not polled, so it may keep the value until
        // its owner removes it.
        source.enabled = false;
        assert!(validate_work_source(&source).is_empty());
        source.enabled = true;
        source.board_id = None;
        assert!(validate_work_source(&source).is_empty());
        assert!(unsupported_selection(&source).is_none());
        // GitHub has no boards and never read the field: a stale value changes nothing.
        let github = WorkSourceDefinition {
            provider: "github".into(),
            enabled: true,
            connection_id: Some(Uuid::now_v7()),
            repository: Some("acme/app".into()),
            board_id: Some(3),
            ..Default::default()
        };
        assert!(validate_work_source(&github).is_empty());
        assert!(unsupported_selection(&github).is_none());
    }

    /// The worker refuses two repositories in one workspace directory, or one inside
    /// the other, at checkout (`git::ensure_separate_directories`). Saving says so first.
    #[test]
    fn repositories_need_separate_workspace_directories() {
        let spec = |repository: &str, path: &str| RepositorySpec {
            connection_id: None,
            repository: repository.into(),
            path: path.into(),
            primary: false,
            branch: None,
        };
        let refused = |repositories: &[RepositorySpec]| {
            validate_repositories(repositories)
                .iter()
                .any(|issue| issue.message.contains("same workspace directory"))
        };
        // The same directory under two names, compared without case.
        assert!(refused(&[
            spec("acme/web", "web"),
            spec("partner/web", "Web")
        ]));
        // One checkout inside the other.
        assert!(refused(&[
            spec("acme/web", "apps"),
            spec("acme/api", "apps/api")
        ]));
        // A repository without a path uses its last name segment, as the worker does.
        assert!(refused(&[spec("acme/web", ""), spec("partner/web", "web")]));
        // Separate directories, including one whose name only starts like another's.
        assert!(validate_repositories(&[
            spec("acme/web", "web"),
            spec("acme/webapp", "webapp"),
            spec("partner/web", "partner/web"),
        ])
        .is_empty());
    }

    /// The team form sends an empty path for a repository whose path field was left
    /// blank, and a request may leave it out. Either means the default directory the
    /// worker uses: the workspace root for a single repository, otherwise the last
    /// segment of the repository's name.
    #[test]
    fn repositories_without_a_path_use_the_default_directory() {
        let without_path: Vec<RepositorySpec> = serde_json::from_value(serde_json::json!([
            { "repository": "acme/web", "path": "", "primary": true, "connectionId": null },
            { "repository": "acme/api" }
        ]))
        .unwrap();
        assert!(validate_repositories(&without_path[..1]).is_empty());
        assert!(validate_repositories(&without_path).is_empty());
        // A path that is given must still stay inside the workspace.
        // These are the paths the worker refuses at checkout (`git::validate_repo_path`).
        for unsafe_path in [
            "/abs",
            "\\share\\lib",
            "C:/lib",
            "lib:x",
            "lib/",
            "a//b",
            "./lib",
            "../escape",
            "lib/../..",
        ] {
            let mut repositories = without_path.clone();
            repositories[1].path = unsafe_path.into();
            assert!(
                validate_repositories(&repositories)
                    .iter()
                    .any(|issue| issue.message.contains("unsafe workspace path")),
                "{unsafe_path} was accepted"
            );
        }
    }

    /// A repository name must be one the worker checks out (`git::valid_repository_name`):
    /// `owner/repo`, or a GitLab project path with subgroups, each segment a plain name.
    /// `acme/` used to pass because it contains a slash, and its default directory is
    /// empty, so the workspace directory check skipped it as well.
    #[test]
    fn repository_names_are_what_the_worker_checks_out() {
        let spec = |repository: &str| RepositorySpec {
            connection_id: None,
            repository: repository.into(),
            path: String::new(),
            primary: false,
            branch: None,
        };
        let refused = |repository: &str| {
            validate_repositories(&[spec(repository), spec("partner/web")])
                .iter()
                .any(|issue| {
                    issue.path == "repositories.repository" && issue.message.contains("owner/repo")
                })
        };
        for name in [
            "acme/",
            "/app",
            "acme//app",
            "acme",
            "",
            " acme/app",
            "acme/app ",
            "acme/../app",
            "acme/./app",
            "-acme/app",
            "acme/app?x=1",
            "acme/app name",
        ] {
            assert!(refused(name), "{name:?} was accepted");
        }
        for name in [
            "acme/app",
            "acme/app.v2",
            "acme/platform/app",
            "Acme-1/my_app",
        ] {
            assert!(!refused(name), "{name:?} was refused");
        }
    }

    #[test]
    fn repository_paths_cannot_escape() {
        let repositories = vec![RepositorySpec {
            connection_id: None,
            repository: "acme/orbit".into(),
            path: "../escape".into(),
            primary: true,
            branch: None,
        }];
        assert!(!validate_repositories(&repositories).is_empty());
    }

    fn source(provider: &str, value: serde_json::Value) -> WorkSourceDefinition {
        let mut value = value;
        value["provider"] = serde_json::json!(provider);
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn work_source_targets_stay_inside_the_source_and_the_connection_allowlist() {
        let github = source("github", serde_json::json!({ "repository": "Acme/App" }));
        let open = serde_json::json!({});
        assert!(work_source_allows_target(&github, &open, "acme/app"));
        assert!(!work_source_allows_target(&github, &open, "acme/other"));
        assert!(!work_source_allows_target(&github, &open, ""));
        let listed = serde_json::json!({ "allowedRepositories": ["acme/other"] });
        assert!(!work_source_allows_target(&github, &listed, "acme/app"));
        let listed = serde_json::json!({ "allowedRepositories": ["ACME/app"] });
        assert!(work_source_allows_target(&github, &listed, "acme/app"));

        let project = source("gitlab", serde_json::json!({ "project": "group/app" }));
        assert!(work_source_allows_target(&project, &open, "group/app"));
        assert!(!work_source_allows_target(&project, &open, "group/other"));
        let gitlab_listed = serde_json::json!({ "allowedProjects": ["group/other"] });
        assert!(!work_source_allows_target(
            &project,
            &gitlab_listed,
            "group/app"
        ));
    }

    #[test]
    fn gitlab_group_sources_cover_their_own_projects() {
        let by_path = source("gitlab", serde_json::json!({ "groupId": "Acme/Team" }));
        assert!(group_includes_project(&by_path, "acme/team/app", false));
        assert!(group_includes_project(&by_path, "acme/team/sub/app", false));
        assert!(!group_includes_project(&by_path, "acme/teamx/app", false));
        assert!(!group_includes_project(&by_path, "other/app", true));
        // Spaces and slashes around the path are not part of it.
        let padded = source("gitlab", serde_json::json!({ "groupId": " /acme/team/ " }));
        assert_eq!(group_of(&padded), Some("acme/team"));
        assert!(group_includes_project(&padded, "acme/team/app", false));
        // A numeric group cannot be matched by path: only already-stored items pass.
        let by_id = source("gitlab", serde_json::json!({ "groupId": "42" }));
        assert!(!group_includes_project(&by_id, "acme/app", false));
        assert!(group_includes_project(&by_id, "acme/app", true));
        // A project source never widens to a group, and GitHub has no groups.
        let project = source(
            "gitlab",
            serde_json::json!({ "project": "acme/app", "groupId": "acme" }),
        );
        assert!(!group_includes_project(&project, "acme/other", true));
        let github = source("github", serde_json::json!({ "groupId": "acme" }));
        assert!(!group_includes_project(&github, "acme/app", true));
    }

    #[test]
    fn a_used_up_rate_limit_is_told_from_a_refusal() {
        use reqwest::{header::HeaderMap, StatusCode};
        let with = |name: &'static str, value: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert(name, value.parse().unwrap());
            headers
        };
        let forbidden = |headers: &HeaderMap| is_throttled(StatusCode::FORBIDDEN, headers);
        assert!(forbidden(&with("x-ratelimit-remaining", "0")));
        assert!(forbidden(&with("retry-after", "30")));
        assert!(!forbidden(&with("x-ratelimit-remaining", "41")));
        assert!(!forbidden(&HeaderMap::new()));
        assert!(is_throttled(
            StatusCode::TOO_MANY_REQUESTS,
            &HeaderMap::new()
        ));
        assert!(!is_throttled(
            StatusCode::NOT_FOUND,
            &with("x-ratelimit-remaining", "0")
        ));
    }

    #[test]
    fn encodes_gitlab_segments() {
        assert_eq!(encode_segment("group/app"), "group%2Fapp");
    }

    fn local_http() -> orbit_security::GuardedHttp {
        orbit_security::GuardedHttp::new(
            std::time::Duration::from_secs(5),
            orbit_security::OutboundPolicy::new(true, "127.0.0.1"),
        )
    }

    /// Followed as a read, a redirected comment would count as posted: the run then
    /// records it and never posts it again.
    #[tokio::test]
    async fn a_write_to_an_address_that_moved_fails() {
        use axum::{routing::any, Json, Router};
        let app = Router::new()
            .route("/moved", any(|| async { Json(serde_json::json!([])) }))
            .fallback(|| async {
                (
                    axum::http::StatusCode::MOVED_PERMANENTLY,
                    [("location", "/moved")],
                )
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = local_http();

        let comment = comment_github(&client, &base, None, "acme/app", 1, "done").await;
        assert!(comment.is_err());
        let note = comment_gitlab(&client, &base, None, "acme/app", 1, "done").await;
        assert!(note.is_err());
        let read = http_json(&client, reqwest::Method::GET, &base, None, None, "github").await;
        assert!(read.is_ok(), "{read:?}");
    }

    /// A stand-in for the GitHub API, which refuses a request without a User-Agent.
    async fn github_requiring_user_agent() -> String {
        async fn answer(request: axum::extract::Request) -> axum::response::Response {
            use axum::response::IntoResponse;
            if !request
                .headers()
                .contains_key(reqwest::header::USER_AGENT.as_str())
            {
                return (
                    axum::http::StatusCode::FORBIDDEN,
                    axum::Json(serde_json::json!({"message": "no User-Agent"})),
                )
                    .into_response();
            }
            match *request.method() {
                axum::http::Method::GET => axum::Json(serde_json::json!([])).into_response(),
                axum::http::Method::DELETE => axum::http::StatusCode::NO_CONTENT.into_response(),
                _ => axum::Json(serde_json::json!({})).into_response(),
            }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().fallback(answer))
                .await
                .unwrap()
        });
        base
    }

    #[tokio::test]
    async fn github_requests_without_a_token_name_their_client() {
        let base = github_requiring_user_agent().await;
        let client = local_http();
        let source = WorkSourceDefinition {
            provider: "github".into(),
            repository: Some("acme/app".into()),
            labels: vec!["ready".into()],
            ..WorkSourceDefinition::default()
        };
        github_issue_page(&client, &base, None, &source, 1)
            .await
            .expect("a public repository is listed without a credential");
        comment_github(&client, &base, None, "acme/app", 1, "done")
            .await
            .expect("the comment request names its client");
        let change = orbit_contracts::source_claim::LabelChange {
            add: vec!["orbit:done".into()],
            remove: vec!["ready".into()],
        };
        change_github_labels(&client, &base, None, "acme/app", 1, &change)
            .await
            .expect("the label requests name their client");
    }
}
