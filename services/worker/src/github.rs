//! Minimal GitHub REST connector invoked only through the ORBIT tool broker.
//!
//! Read operations may work without a credential (public rate limits); write operations
//! require a token. Credentials never leave the worker.

use orbit_contracts::CallError;
use serde_json::{json, Value};

use crate::gitlab::{
    encode, listed, normalize_path, page_number, page_query, path_list, send, PAGE_SIZE,
};

#[derive(Clone)]
pub struct GitHubClientConfig {
    pub base_url: String,
    pub token: Option<String>,
    pub allowed_repositories: Vec<String>,
    pub default_repository: Option<String>,
}

/// Names the credential it holds, never its value (AGENTS.md rule 4).
impl std::fmt::Debug for GitHubClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubClientConfig")
            .field("base_url", &self.base_url)
            .field("token", &self.token.as_ref().map(|_| "[redacted]"))
            .field("allowed_repositories", &self.allowed_repositories)
            .field("default_repository", &self.default_repository)
            .finish()
    }
}

impl GitHubClientConfig {
    pub fn from_connection(config: &Value, token: Option<String>) -> Self {
        Self {
            base_url: config
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("https://api.github.com")
                .trim_end_matches('/')
                .to_string(),
            token,
            allowed_repositories: path_list(config, "allowedRepositories"),
            default_repository: config
                .get("defaultRepository")
                .and_then(Value::as_str)
                .map(str::to_string),
        }
    }

    /// The repository a call names, as `owner` and `repo` or as `repository`, else the
    /// connection's default. The default stands in only for a call that names no
    /// repository at all, never for a name that is incomplete.
    pub(crate) fn repo(&self, args: &Value) -> Result<(String, String), String> {
        let text = |key: &str| match &args[key] {
            Value::Null => Ok(None),
            Value::String(name) => Ok(Some(name.as_str())),
            _ => Err(format!("{key} must be text")),
        };
        let pair = match (text("owner")?, text("repo")?) {
            (Some(owner), Some(repo)) => Some(format!("{owner}/{repo}")),
            (None, None) => None,
            _ => return Err("give both owner and repo, or repository as owner/repo".into()),
        };
        let combined = match (pair, text("repository")?) {
            (Some(pair), Some(name)) if !pair.eq_ignore_ascii_case(name) => {
                return Err("owner/repo and repository name different repositories".into())
            }
            (Some(pair), _) => pair,
            (None, Some(name)) => name.to_owned(),
            (None, None) => self.default_repository.clone().ok_or_else(|| {
                "owner and repo are required (or set config.defaultRepository)".to_string()
            })?,
        };
        let (owner, repo) = combined
            .split_once('/')
            .ok_or_else(|| "repository must be in owner/repo form".to_string())?;
        validate_segment(owner, "owner")?;
        validate_segment(repo, "repo")?;
        if !self.allowed_repositories.is_empty()
            && !self
                .allowed_repositories
                .contains(&normalize_path(&format!("{owner}/{repo}")))
        {
            return Err(format!(
                "repository {owner}/{repo} is not in the connection's allowedRepositories allowlist"
            ));
        }
        Ok((owner.to_string(), repo.to_string()))
    }

    pub fn confirmed_pull_url<'a>(&self, args: &Value, result: &'a Value) -> Option<&'a str> {
        let (owner, repo) = self.repo(args).ok()?;
        let url = result.get("url")?.as_str()?;
        let number = result.get("number")?.as_u64()?;
        if !url.ends_with(&format!("/{number}")) {
            return None;
        }
        orbit_contracts::github_pull_url_on(&self.base_url, &format!("{owner}/{repo}"), url)
    }

    fn requires_token(&self, capability: &str) -> Result<&str, String> {
        self.token.as_deref().ok_or_else(|| {
            format!(
                "GitHub capability '{capability}' requires a credential; add a token to the connection"
            )
        })
    }
}

fn validate_segment(value: &str, field: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 100
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!("invalid GitHub {field}"));
    }
    Ok(())
}

/// Validates a git ref (commit SHA, branch or tag name) before it becomes part of a
/// request path. The character set is URL-safe, so a valid ref needs no encoding, and the
/// rules follow `git check-ref-format`: no `..`, no empty, `.`-leading or `.lock`
/// components, and no leading or trailing `/`. `?`, `#` and `%` are refused so a ref can
/// neither cut off the fixed path suffix nor smuggle an encoded segment.
fn validate_ref(value: &str) -> Result<(), String> {
    let invalid = || Err(format!("invalid git ref '{value}'"));
    if value.is_empty()
        || value.len() > 255
        || value == "@"
        || value.contains("..")
        || value.ends_with('.')
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '+' | '@'))
    {
        return invalid();
    }
    for component in value.split('/') {
        if component.is_empty() || component.starts_with('.') || component.ends_with(".lock") {
            return invalid();
        }
    }
    Ok(())
}

/// Accepts the `state` filter values GitHub defines for issue and pull request lists.
fn list_state(args: &Value) -> Result<&str, String> {
    match args.get("state").and_then(Value::as_str) {
        None => Ok("open"),
        Some(state @ ("open" | "closed" | "all")) => Ok(state),
        Some(other) => Err(format!(
            "invalid state '{other}'; expected open, closed or all"
        )),
    }
}

fn number(args: &Value) -> Result<u64, String> {
    args.get("number")
        .and_then(Value::as_u64)
        .ok_or_else(|| "issue number is required".to_string())
}

/// GitHub creates PRs from mutable branch names. Read both refs before asking
/// and again immediately before POST. Never use text reported by a harness.
pub(crate) async fn branch(
    client: &orbit_security::GuardedHttp,
    config: &GitHubClientConfig,
    repository: &str,
    name: &str,
) -> anyhow::Result<(String, String)> {
    use orbit_contracts::proposal::{branch_name, valid_oid};
    anyhow::ensure!(branch_name(name), "invalid GitHub branch");
    let mut url = reqwest::Url::parse(&format!("{}/repos/{repository}/branches", config.base_url))?;
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("invalid GitHub host"))?
        .push(name);
    let response = client
        .request(reqwest::Method::GET, url)
        .bearer_auth(
            config
                .token
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("missing credential"))?,
        )
        .header(reqwest::header::USER_AGENT, "orbit-agent-platform")
        .send()
        .await?
        .error_for_status()?;
    let data: Value = orbit_security::body::json(response).await?;
    let sha = data["commit"]["sha"].as_str().unwrap_or_default();
    let tree = data
        .pointer("/commit/commit/tree/sha")
        .and_then(Value::as_str)
        .unwrap_or_default();
    anyhow::ensure!(
        data["name"] == name && valid_oid(sha) && valid_oid(tree),
        "unverified branch"
    );
    Ok((sha.into(), tree.into()))
}

pub(crate) async fn reviewed_pull(
    client: &orbit_security::GuardedHttp,
    config: &GitHubClientConfig,
    args: &Value,
    p: &orbit_contracts::proposal::GitProposal,
) -> Result<Value, CallError> {
    let stale = "PR target changed or could not be verified";
    let (owner, repo) = config.repo(args)?;
    if format!("{owner}/{repo}") != p.repository
        || !matches!(
            p.operation.as_str(),
            "pulls.create" | orbit_contracts::proposal::DELIVER
        )
        || args["head"] != p.branch
        || args["base"] != p.base
        || branch(client, config, &p.repository, &p.base)
            .await
            .map_err(|_| stale)?
            .0
            != p.base_sha
        || branch(client, config, &p.repository, &p.branch)
            .await
            .map_err(|_| stale)?
            != (p.head.clone(), p.tree.clone())
    {
        return Err(stale.into());
    }
    let result = invoke(client, config, "pulls.create", args).await?;
    // GitHub answers in the repository's own casing; names are case-insensitive.
    let same_repository = |key: &str| {
        result[key]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(&p.repository))
    };
    if result["headSha"] != p.head
        || result["baseSha"] != p.base_sha
        || result["head"] != p.branch
        || result["base"] != p.base
        || !same_repository("headRepository")
        || !same_repository("baseRepository")
    {
        return Err(CallError::unknown("unconfirmed GitHub PR identity"));
    }
    Ok(result)
}

pub async fn invoke(
    client: &orbit_security::GuardedHttp,
    config: &GitHubClientConfig,
    capability: &str,
    args: &Value,
) -> Result<Value, CallError> {
    let (owner, repo) = config.repo(args)?;
    let url = request_url(config, capability, &owner, &repo, args)?;

    let mut request = match capability {
        "issues.list" | "issues.get" | "pulls.list" | "pulls.get" | "checks.list" => {
            client.request(reqwest::Method::GET, url)
        }
        "issues.comment" | "issues.create" | "pulls.create" => {
            client.request(reqwest::Method::POST, url)
        }
        "issues.update" => client.request(reqwest::Method::PATCH, url),
        other => return Err(format!("unsupported GitHub capability: {other}").into()),
    };
    if let Some(token) = &config.token {
        request = request.bearer_auth(token);
    } else if matches!(
        capability,
        "issues.comment" | "issues.create" | "issues.update" | "pulls.create"
    ) {
        // Public reads are allowed (anonymous GitHub rate limits); writes are not.
        config.requires_token(capability)?;
    }
    request = request
        .header(reqwest::header::USER_AGENT, "orbit-agent-platform")
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");

    match capability {
        "issues.comment" => {
            let body = args
                .get("body")
                .and_then(Value::as_str)
                .filter(|b| !b.trim().is_empty())
                .ok_or_else(|| "comment body is required".to_string())?;
            request = request.json(&json!({ "body": body }));
        }
        "issues.create" => {
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .filter(|t| !t.trim().is_empty())
                .ok_or_else(|| "issue title is required".to_string())?;
            let mut payload = json!({ "title": title });
            if let Some(body) = args.get("body").and_then(Value::as_str) {
                payload["body"] = json!(body);
            }
            if let Some(labels) = args.get("labels").and_then(Value::as_array) {
                let labels: Vec<String> = labels
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                if !labels.is_empty() {
                    payload["labels"] = json!(labels);
                }
            }
            request = request.json(&payload);
        }
        "issues.update" => {
            let mut payload = serde_json::Map::new();
            for key in ["title", "body", "state"] {
                if let Some(value) = args.get(key).and_then(Value::as_str) {
                    payload.insert(key.into(), json!(value));
                }
            }
            for key in ["labels", "assignees"] {
                if let Some(values) = args.get(key).and_then(Value::as_array) {
                    payload.insert(
                        key.into(),
                        json!(values.iter().filter_map(Value::as_str).collect::<Vec<_>>()),
                    );
                }
            }
            request = request.json(&Value::Object(payload));
        }
        "pulls.create" => {
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| "pull request title is required".to_string())?;
            let head = args
                .get("head")
                .and_then(Value::as_str)
                .ok_or_else(|| "pull request head branch is required".to_string())?;
            // The broker fills in a base the call left out; no default is guessed here.
            let base = args
                .get("base")
                .and_then(Value::as_str)
                .ok_or_else(|| "pull request base branch is required".to_string())?;
            let mut payload = json!({ "title": title, "head": head, "base": base });
            for key in ["body", "draft"] {
                if let Some(value) = args.get(key) {
                    if !value.is_null() {
                        payload[key] = value.clone();
                    }
                }
            }
            request = request.json(&payload);
        }
        _ => {}
    }

    let (status, body) = send("GitHub", request).await?;
    if !status.is_success() {
        let message = body
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("GitHub API error");
        return Err(CallError::answered(
            status.as_u16(),
            format!("GitHub API returned {status}: {message}"),
        ));
    }

    if capability.ends_with(".list") {
        let page = match capability {
            "checks.list" => body.get("check_runs").unwrap_or(&Value::Null),
            _ => &body,
        };
        let Some(page) = page.as_array() else {
            return Err(CallError::answered(
                status.as_u16(),
                format!("GitHub returned {status}, but the answer is not a list"),
            ));
        };
        let (key, summarize): (_, fn(&Value) -> Value) = match capability {
            "pulls.list" => ("pullRequests", summarize_pull),
            "checks.list" => ("checks", summarize_check),
            _ => ("issues", summarize_issue),
        };
        let items = page
            .iter()
            // GitHub lists pull requests as issues too.
            .filter(|item| capability != "issues.list" || item.get("pull_request").is_none())
            .map(summarize)
            .collect();
        let more = match body.get("total_count").and_then(Value::as_u64) {
            Some(total) => total > page_number(args)?.saturating_mul(PAGE_SIZE as u64),
            None => page.len() >= PAGE_SIZE,
        };
        let mut result = listed(key, items, more);
        result["repository"] = json!(format!("{owner}/{repo}"));
        return Ok(result);
    }

    Ok(match capability {
        "pulls.get" | "pulls.create" => summarize_pull(&body),
        _ => summarize_issue(&body),
    })
}

fn request_url(
    config: &GitHubClientConfig,
    capability: &str,
    owner: &str,
    repo: &str,
    args: &Value,
) -> Result<String, String> {
    let base = &config.base_url;
    Ok(match capability {
        "issues.list" => {
            let state = list_state(args)?;
            let labels = args.get("labels").and_then(Value::as_str).unwrap_or("");
            let labels: Vec<String> = labels
                .split(',')
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .map(encode)
                .collect();
            let labels = match labels.is_empty() {
                true => String::new(),
                false => format!("&labels={}", labels.join(",")),
            };
            format!(
                "{base}/repos/{owner}/{repo}/issues?state={state}&per_page={PAGE_SIZE}{labels}{}",
                page_query(args)?
            )
        }
        "issues.get" => format!("{base}/repos/{owner}/{repo}/issues/{}", number(args)?),
        "issues.comment" => format!(
            "{base}/repos/{owner}/{repo}/issues/{}/comments",
            number(args)?
        ),
        "issues.create" => format!("{base}/repos/{owner}/{repo}/issues"),
        "issues.update" => format!("{base}/repos/{owner}/{repo}/issues/{}", number(args)?),
        "pulls.list" => {
            let state = list_state(args)?;
            format!(
                "{base}/repos/{owner}/{repo}/pulls?state={state}&per_page={PAGE_SIZE}{}",
                page_query(args)?
            )
        }
        "pulls.get" => format!("{base}/repos/{owner}/{repo}/pulls/{}", number(args)?),
        "pulls.create" => format!("{base}/repos/{owner}/{repo}/pulls"),
        "checks.list" => {
            let reference = args
                .get("ref")
                .and_then(Value::as_str)
                .ok_or_else(|| "check ref (commit or branch) is required".to_string())?;
            validate_ref(reference)?;
            format!(
                "{base}/repos/{owner}/{repo}/commits/{reference}/check-runs?per_page={PAGE_SIZE}{}",
                page_query(args)?
            )
        }
        other => return Err(format!("unsupported GitHub capability: {other}")),
    })
}

fn summarize_check(check: &Value) -> Value {
    json!({
        "id": check.get("id"),
        "name": check.get("name"),
        "status": check.get("status"),
        "conclusion": check.get("conclusion"),
        "detailsUrl": check.get("details_url"),
        "startedAt": check.get("started_at"),
        "completedAt": check.get("completed_at"),
    })
}

fn summarize_pull(pull: &Value) -> Value {
    json!({
        "id": pull.get("id"),
        "number": pull.get("number"),
        "title": pull.get("title"),
        "state": pull.get("state"),
        "draft": pull.get("draft"),
        "body": pull.get("body").and_then(Value::as_str).map(|b| b.chars().take(4000).collect::<String>()),
        "url": pull.get("html_url"),
        "head": pull.get("head").and_then(|h| h.get("ref")),
        "headSha":pull.pointer("/head/sha"),
        "baseSha":pull.pointer("/base/sha"),
        "headRepository":pull.pointer("/head/repo/full_name"),
        "baseRepository":pull.pointer("/base/repo/full_name"),
        "base": pull.get("base").and_then(|b| b.get("ref")),
        "author": pull.get("user").and_then(|u| u.get("login")),
        "mergeable": pull.get("mergeable"),
        "createdAt": pull.get("created_at"),
        "updatedAt": pull.get("updated_at"),
    })
}

fn summarize_issue(issue: &Value) -> Value {
    json!({
        "id": issue.get("id"),
        "number": issue.get("number"),
        "title": issue.get("title"),
        "state": issue.get("state"),
        "body": issue.get("body").and_then(Value::as_str).map(|b| b.chars().take(4000).collect::<String>()),
        "url": issue.get("html_url"),
        "author": issue.get("user").and_then(|u| u.get("login")),
        "labels": issue.get("labels").and_then(Value::as_array).map(|labels| {
            labels.iter().filter_map(|l| l.get("name").and_then(Value::as_str)).collect::<Vec<_>>()
        }).unwrap_or_default(),
        "comments": issue.get("comments"),
        "createdAt": issue.get("created_at"),
        "updatedAt": issue.get("updated_at"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Debug` names the credential, never its value (AGENTS.md rule 4).
    #[test]
    fn debug_output_omits_the_token() {
        let config = GitHubClientConfig::from_connection(
            &json!({"defaultRepository": "acme/app"}),
            Some("ghp-secret-value".into()),
        );
        let printed = format!("{config:?}");
        assert!(!printed.contains("ghp-secret-value"), "{printed}");
        assert!(printed.contains("[redacted]") && printed.contains("acme/app"));
        let printed = format!(
            "{:?}",
            GitHubClientConfig::from_connection(&json!({}), None)
        );
        assert!(printed.contains("token: None"), "{printed}");
    }

    #[test]
    fn repo_allowlist_and_validation() {
        let config = GitHubClientConfig {
            base_url: "https://api.github.com".into(),
            token: Some("t".into()),
            allowed_repositories: vec!["acme/orbit".into()],
            default_repository: None,
        };
        assert!(config.repo(&json!({"owner":"acme","repo":"orbit"})).is_ok());
        assert!(config
            .repo(&json!({"owner":"acme","repo":"other"}))
            .is_err());
        assert!(config.repo(&json!({"owner":"../","repo":"orbit"})).is_err());
        assert!(config.repo(&json!({})).is_err());
    }

    /// The default repository is for a call that names none. An incomplete name, or two
    /// that disagree, is refused: a person would approve another target than is written.
    #[test]
    fn the_default_repository_stands_in_only_for_a_missing_name() {
        let config = GitHubClientConfig::from_connection(
            &json!({ "defaultRepository": "acme/app", "allowedRepositories": [" /Acme/App/ ", "acme/other"] }),
            None,
        );
        for (args, repository) in [
            (json!({}), Some("acme/app")),
            (
                json!({"owner": null, "repo": null, "repository": null}),
                Some("acme/app"),
            ),
            (
                json!({"owner": "acme", "repo": "other"}),
                Some("acme/other"),
            ),
            (json!({"repository": "acme/other"}), Some("acme/other")),
            (
                json!({"owner": "acme", "repo": "other", "repository": "Acme/Other"}),
                Some("acme/other"),
            ),
            (json!({"repo": "other"}), None),
            (json!({"owner": "acme"}), None),
            (json!({"repository": "other"}), None),
            (json!({"repo": "app", "repository": "acme/app"}), None),
            (
                json!({"owner": "acme", "repo": "other", "repository": "acme/app"}),
                None,
            ),
            (json!({"owner": "acme", "repo": 5}), None),
            (json!({"repository": "mallory/app"}), None),
        ] {
            let found = config.repo(&args).ok().map(|(o, r)| format!("{o}/{r}"));
            assert_eq!(found.as_deref(), repository, "{args}");
        }
    }

    #[test]
    fn only_a_matching_github_response_supplies_a_receipt_link() {
        let config = GitHubClientConfig {
            base_url: "https://api.github.com".into(),
            token: None,
            allowed_repositories: vec!["acme/app".into()],
            default_repository: Some("acme/app".into()),
        };
        let valid = "https://github.com/Acme/app/pull/42";
        for url in [
            valid,
            "https://github.com/other/app/pull/42",
            "https://github.com/acme/app/pull/43",
            "https://user@github.com/acme/app/pull/42",
            "https://github.com/acme/app/pull/42?token=fixture",
            "https://example.org/acme/app/pull/42",
        ] {
            let result = summarize_pull(&json!({"number":42,"html_url":url,"body":valid}));
            assert_eq!(
                config.confirmed_pull_url(&json!({}), &result),
                (url == valid).then_some(valid)
            );
        }
    }

    /// A GitHub Enterprise Server connection confirms the links of its own instance, and
    /// only those: a github.com link is foreign there, as an Enterprise link is to
    /// github.com.
    #[test]
    fn an_enterprise_connection_confirms_its_own_pull_links() {
        let config = GitHubClientConfig {
            base_url: "https://ghe.example.test/api/v3".into(),
            token: None,
            allowed_repositories: vec!["acme/app".into()],
            default_repository: Some("acme/app".into()),
        };
        let ghe = "https://ghe.example.test/acme/app/pull/42";
        for url in [
            ghe,
            "https://github.com/acme/app/pull/42",
            "https://ghe.example.test/acme/other/pull/42",
            "https://ghe.example.test/acme/app/pull/42?token=fixture",
        ] {
            let result = summarize_pull(&json!({"number":42,"html_url":url}));
            assert_eq!(
                config.confirmed_pull_url(&json!({}), &result),
                (url == ghe).then_some(ghe),
                "{url}"
            );
        }
    }

    #[test]
    fn writes_require_token() {
        let config = GitHubClientConfig {
            base_url: "https://api.github.com".into(),
            token: None,
            allowed_repositories: vec![],
            default_repository: Some("acme/orbit".into()),
        };
        assert!(config.requires_token("issues.comment").is_err());
        // Reads may be anonymous; the write path is what requires a credential.
        assert!(config.token.is_none());
    }

    #[test]
    fn builds_expected_urls() {
        let config = GitHubClientConfig {
            base_url: "https://api.github.com".into(),
            token: None,
            allowed_repositories: vec![],
            default_repository: Some("acme/orbit".into()),
        };
        assert_eq!(
            request_url(
                &config,
                "issues.get",
                "acme",
                "orbit",
                &json!({"number": 42})
            )
            .unwrap(),
            "https://api.github.com/repos/acme/orbit/issues/42"
        );
        assert_eq!(
            request_url(&config, "issues.list", "acme", "orbit", &json!({})).unwrap(),
            "https://api.github.com/repos/acme/orbit/issues?state=open&per_page=20"
        );
        assert_eq!(
            request_url(
                &config,
                "pulls.create",
                "acme",
                "orbit",
                &json!({"title": "x", "head": "feature"})
            )
            .unwrap(),
            "https://api.github.com/repos/acme/orbit/pulls"
        );
        assert_eq!(
            request_url(
                &config,
                "checks.list",
                "acme",
                "orbit",
                &json!({"ref": "feature"})
            )
            .unwrap(),
            "https://api.github.com/repos/acme/orbit/commits/feature/check-runs?per_page=20"
        );
        assert_eq!(
            request_url(
                &config,
                "pulls.list",
                "acme",
                "orbit",
                &json!({"state": "closed"})
            )
            .unwrap(),
            "https://api.github.com/repos/acme/orbit/pulls?state=closed&per_page=20"
        );
    }

    fn config() -> GitHubClientConfig {
        GitHubClientConfig {
            base_url: "https://api.github.com".into(),
            token: None,
            allowed_repositories: vec!["acme/orbit".into()],
            default_repository: Some("acme/orbit".into()),
        }
    }

    #[test]
    fn check_refs_cannot_leave_the_repository() {
        let config = config();
        for reference in [
            "../../../orgs/acme/members",
            "main/../../other",
            "x?per_page=100#",
            "x#fragment",
            "%2e%2e/other",
            "/main",
            "main/",
            "feature//x",
            "feature/.hidden",
            "main.lock",
            "with space",
            "tab\tname",
            "new\nline",
            "",
            "@",
            "main.",
        ] {
            assert!(
                request_url(
                    &config,
                    "checks.list",
                    "acme",
                    "orbit",
                    &json!({"ref": reference})
                )
                .is_err(),
                "ref {reference:?} must be rejected"
            );
        }
        for reference in [
            "main",
            "feature/login-form",
            "v1.2.3",
            "release/2026.11",
            "0123456789abcdef0123456789abcdef01234567",
            "user@fix+1",
        ] {
            let url = request_url(
                &config,
                "checks.list",
                "acme",
                "orbit",
                &json!({"ref": reference}),
            )
            .unwrap_or_else(|error| panic!("ref {reference:?} must be accepted: {error}"));
            let parsed = reqwest::Url::parse(&url).unwrap();
            assert_eq!(parsed.host_str(), Some("api.github.com"));
            assert_eq!(
                parsed.path(),
                format!("/repos/acme/orbit/commits/{reference}/check-runs")
            );
            assert_eq!(parsed.query(), Some("per_page=20"));
        }
    }

    #[test]
    fn label_filters_reach_github_as_they_are() {
        for (labels, query) in [
            ("kind/bug,type: bug", "&labels=kind%2Fbug,type%3A%20bug"),
            ("bug, c++", "&labels=bug,c%2B%2B"),
            ("a&state=closed#", "&labels=a%26state%3Dclosed%23"),
            (" , ", ""),
        ] {
            let args = json!({ "labels": labels });
            assert_eq!(
                request_url(&config(), "issues.list", "acme", "orbit", &args).unwrap(),
                format!(
                    "https://api.github.com/repos/acme/orbit/issues?state=open&per_page=20{query}"
                )
            );
        }
    }

    #[test]
    fn list_state_is_validated() {
        let config = config();
        for capability in ["issues.list", "pulls.list"] {
            for state in ["open&per_page=100", "closed#", "merged", "all/../x"] {
                assert!(
                    request_url(
                        &config,
                        capability,
                        "acme",
                        "orbit",
                        &json!({"state": state})
                    )
                    .is_err(),
                    "{capability} state {state:?} must be rejected"
                );
            }
            let url = request_url(
                &config,
                capability,
                "acme",
                "orbit",
                &json!({"state": "all"}),
            )
            .unwrap();
            assert!(url.contains("state=all&per_page=20"), "{url}");
        }
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[tokio::test]
    async fn reviewed_pull_rejects_moved_refs_and_conflicting_targets_before_post() {
        let posts = Arc::new(AtomicUsize::new(0));
        let writes = posts.clone();
        let server=axum::Router::new()
            .route("/repos/acme/app/branches/{name}",axum::routing::get(|axum::extract::Path(name):axum::extract::Path<String>|async move{
                let sha=if name=="main"{"a"}else{"b"};
                axum::Json(json!({"name":name,"commit":{"sha":sha.repeat(40),"commit":{"tree":{"sha":"c".repeat(40)}}}}))
            }))
            .route("/repos/acme/app/pulls",axum::routing::post(move ||{
                let n=writes.fetch_add(1,Ordering::SeqCst);
                async move{
                    axum::Json(json!({"number":12,"html_url":"https://github.com/acme/app/pull/12",
                    "head":{"ref":"orbit/12","sha":if n==0{"b".repeat(40)}else{"e".repeat(40)},"repo":{"full_name":"acme/app"}},
                    "base":{"ref":"main","sha":"a".repeat(40),"repo":{"full_name":"acme/app"}}}))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let config = GitHubClientConfig::from_connection(
            &json!({"baseUrl":format!("http://{base}")}),
            Some("fixture".to_string()),
        );
        let http = crate::broker::local_http();
        let args =
            json!({"owner":"acme","repo":"app","head":"orbit/12","base":"main","title":"fixture"});
        let p = orbit_contracts::proposal::GitProposal {
            version: 1,
            operation: "pulls.create".into(),
            connection_id: uuid::Uuid::now_v7(),
            repository: "acme/app".into(),
            branch: "orbit/12".into(),
            base: "main".into(),
            base_sha: "a".repeat(40),
            head: "b".repeat(40),
            tree: "c".repeat(40),
            paths: vec![],
            arguments_hash: orbit_domain::canonical_checksum(&args),
            policy_hash: "d".repeat(64),
            dispatched_at: chrono::Utc::now(),
        };
        for key in ["head", "base", "repo"] {
            let mut other = args.clone();
            other[key] = json!("changed");
            assert!(reviewed_pull(&http, &config, &other, &p).await.is_err());
        }
        let mut moved = p.clone();
        moved.head = "d".repeat(40);
        assert!(reviewed_pull(&http, &config, &args, &moved).await.is_err());
        moved = p.clone();
        moved.base_sha = "d".repeat(40);
        assert!(reviewed_pull(&http, &config, &args, &moved).await.is_err());
        // A commit proposal never opens a pull request.
        moved = p.clone();
        moved.operation = "repo.commit".into();
        assert!(reviewed_pull(&http, &config, &args, &moved).await.is_err());
        assert_eq!(posts.load(Ordering::SeqCst), 0);
        // #672: the proposal of a combined delivery opens its pull request, for the
        // same commit and branches.
        let mut delivery = p.clone();
        delivery.operation = orbit_contracts::proposal::DELIVER.into();
        let pr = reviewed_pull(&http, &config, &args, &delivery)
            .await
            .unwrap();
        assert_eq!(pr["number"], 12);
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        // A server-side race must never be reported as a verified write, nor as no write.
        // The second answer of the stand-in names another head commit.
        let raced = reviewed_pull(&http, &config, &args, &p).await.unwrap_err();
        assert_eq!(raced.outcome, orbit_contracts::CallOutcome::Unknown);
        assert_eq!(posts.load(Ordering::SeqCst), 2);
    }

    /// GitHub names a repository in its own casing. A connection or argument that spells
    /// it otherwise is the same repository, not an unconfirmed pull request.
    #[tokio::test]
    async fn reviewed_pull_accepts_githubs_casing_of_the_repository() {
        let server=axum::Router::new()
            .route("/repos/acme/app/branches/{name}",axum::routing::get(|axum::extract::Path(name):axum::extract::Path<String>|async move{
                let sha=if name=="main"{"a"}else{"b"};
                axum::Json(json!({"name":name,"commit":{"sha":sha.repeat(40),"commit":{"tree":{"sha":"c".repeat(40)}}}}))
            }))
            .route("/repos/acme/app/pulls",axum::routing::post(||async{
                axum::Json(json!({"number":12,"html_url":"https://github.com/Acme/App/pull/12",
                "head":{"ref":"orbit/12","sha":"b".repeat(40),"repo":{"full_name":"Acme/App"}},
                "base":{"ref":"main","sha":"a".repeat(40),"repo":{"full_name":"Acme/App"}}}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let config = GitHubClientConfig::from_connection(
            &json!({"baseUrl":format!("http://{base}")}),
            Some("fixture".to_string()),
        );
        let args =
            json!({"owner":"acme","repo":"app","head":"orbit/12","base":"main","title":"fixture"});
        let p = orbit_contracts::proposal::GitProposal {
            version: 1,
            operation: "pulls.create".into(),
            connection_id: uuid::Uuid::now_v7(),
            repository: "acme/app".into(),
            branch: "orbit/12".into(),
            base: "main".into(),
            base_sha: "a".repeat(40),
            head: "b".repeat(40),
            tree: "c".repeat(40),
            paths: vec![],
            arguments_hash: orbit_domain::canonical_checksum(&args),
            policy_hash: "d".repeat(64),
            dispatched_at: chrono::Utc::now(),
        };
        let pr = reviewed_pull(&crate::broker::local_http(), &config, &args, &p)
            .await
            .unwrap();
        assert_eq!(pr["number"], 12);
    }
}
