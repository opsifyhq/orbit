//! A deterministic, read-only result for Start work. No model or CLI invocation.
use orbit_contracts::{
    connector_decision, GitlabIssueLookup, HarnessError, HarnessErrorKind, IssueLookup,
};
use orbit_domain::{
    AgentSpec, AutonomyLevel, CapabilityEffect, GrantedCapability, PolicyDecision, ToolCall,
    ToolPolicyRule,
};
use serde_json::{json, Value};
use uuid::Uuid;

fn invalid(message: &str) -> HarnessError {
    HarnessError::new(HarnessErrorKind::InvalidConfig, message)
}

fn allowed(
    spec: &AgentSpec,
    grants: &[GrantedCapability],
    rules: &[ToolPolicyRule],
    target: &IssueLookup,
    name: &str,
    args: &Value,
) -> bool {
    allowed_on(
        "github",
        spec,
        grants,
        rules,
        target.connection_id,
        name,
        args,
    )
}

/// The one shape this guide accepts, on either code host: an Observe agent whose
/// only binding is that code host's connection with `issues.get` and nothing else,
/// and a policy that allows the read without approval.
fn allowed_on(
    connector: &str,
    spec: &AgentSpec,
    grants: &[GrantedCapability],
    rules: &[ToolPolicyRule],
    connection_id: Uuid,
    name: &str,
    args: &Value,
) -> bool {
    let [binding] = spec.connectors.as_slice() else {
        return false;
    };
    let [grant] = grants else {
        return false;
    };
    if spec.autonomy.level != 1
        || binding.connector != connector
        || binding.connection_id != Some(connection_id)
        || binding.capabilities != ["issues.get"]
        || grant.connection_id != connection_id
        || grant.connector != connector
        || grant.capability != "issues.get"
        || grant.effect != CapabilityEffect::Read
    {
        return false;
    }
    let call = ToolCall {
        tool: format!("{connector}_issues_get"),
        capability: Some("issues.get".into()),
        effect: Some(CapabilityEffect::Read),
        connection: Some(name.into()),
        arguments: args.clone(),
        cwd: None,
    };
    connector_decision(
        AutonomyLevel::OBSERVE,
        spec.autonomy.approval_mode,
        grants,
        rules,
        &call,
    )
    .decision
        == PolicyDecision::Allow
}

pub async fn read(
    client: &crate::client::WorkerClient,
    execution_id: Uuid,
    spec: &AgentSpec,
    grants: &[GrantedCapability],
    rules: &[ToolPolicyRule],
    payload: &Value,
) -> Result<Value, HarnessError> {
    let target: IssueLookup =
        serde_json::from_value(payload.clone()).map_err(|_| invalid("Invalid issue target"))?;
    if spec.connectors.len() != 1 || spec.connectors[0].connection_id != Some(target.connection_id)
    {
        return Err(invalid("Select the agent's bound GitHub connection"));
    }
    let row = client
        .connection(execution_id, target.connection_id)
        .await
        .map_err(|_| invalid("GitHub connection unavailable"))?;
    let conn = row.connection;
    let args = json!({"owner":target.owner,"repo":target.repo,"number":target.number});
    if row.connector.slug != "github"
        || !conn.is_usable()
        || !allowed(spec, grants, rules, &target, &conn.name, &args)
    {
        return Err(invalid("This guide requires an allowed issues.get read on an Observe agent with no other grants"));
    }
    let config = crate::github::GitHubClientConfig::from_connection(
        &conn.config,
        row.credential.map(|c| c.value),
    );
    let http = orbit_security::GuardedHttp::new(
        std::time::Duration::from_secs(15),
        orbit_security::OutboundPolicy::from_env(),
    );
    let issue = crate::github::invoke(&http, &config, "issues.get", &args)
        .await
        .map_err(|_| invalid("Check GitHub issue number, repository scope and read access"))?;
    if !matches_github(&issue, &target.owner, &target.repo, &args["number"]) {
        return Err(invalid("GitHub returned no matching issue"));
    }
    Ok(
        json!({"repository":format!("{}/{}",target.owner,target.repo),"number":target.number,
        "title":issue["title"].as_str().unwrap_or_default().chars().take(512).collect::<String>(),
        "state":issue["state"].as_str(),"comments":issue["comments"].as_u64()}),
    )
}

/// Whether what GitHub returned is issue `number` of `owner/repo`: its number, a title,
/// and a web address whose path is that issue's (a pull request is at `/pull/N`). The
/// host is not compared: GitHub Enterprise links with its own name, which need not be
/// the address the API is reached at, and the answer came from the connection's
/// instance anyway.
fn matches_github(issue: &Value, owner: &str, repo: &str, number: &Value) -> bool {
    let path = format!("/{owner}/{repo}/issues/{number}");
    issue["number"] == *number
        && issue["title"].is_string()
        && issue["url"]
            .as_str()
            .and_then(|url| reqwest::Url::parse(url).ok())
            .is_some_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.path().eq_ignore_ascii_case(&path)
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
}

/// The GitLab guide (#703): the same read-only path as GitHub's, against the
/// connection's own instance. The project must be inside the connection's
/// `allowedProjects`, and the issue GitLab returns must be that project's.
pub async fn read_gitlab(
    client: &crate::client::WorkerClient,
    execution_id: Uuid,
    spec: &AgentSpec,
    grants: &[GrantedCapability],
    rules: &[ToolPolicyRule],
    payload: &Value,
) -> Result<Value, HarnessError> {
    let target: GitlabIssueLookup =
        serde_json::from_value(payload.clone()).map_err(|_| invalid("Invalid issue target"))?;
    if spec.connectors.len() != 1 || spec.connectors[0].connection_id != Some(target.connection_id)
    {
        return Err(invalid("Select the agent's bound GitLab connection"));
    }
    let row = client
        .connection(execution_id, target.connection_id)
        .await
        .map_err(|_| invalid("GitLab connection unavailable"))?;
    let conn = row.connection;
    let args = json!({"project": target.project, "iid": target.number});
    if row.connector.slug != "gitlab"
        || !conn.is_usable()
        || !allowed_on(
            "gitlab",
            spec,
            grants,
            rules,
            target.connection_id,
            &conn.name,
            &args,
        )
    {
        return Err(invalid("This guide requires an allowed issues.get read on an Observe agent with no other grants"));
    }
    // The connection names its instance. Without a `baseUrl` the public gitlab.com
    // would be asked, with the credential of what is more often another instance.
    if !conn.config["baseUrl"]
        .as_str()
        .is_some_and(|url| !url.trim().is_empty())
    {
        return Err(invalid(
            "Set the API URL of your GitLab instance on the connection (baseUrl)",
        ));
    }
    let config = crate::gitlab::GitLabClientConfig::from_connection(
        &conn.config,
        row.credential.map(|c| c.value),
    );
    let http = orbit_security::GuardedHttp::new(
        std::time::Duration::from_secs(15),
        orbit_security::OutboundPolicy::from_env(),
    );
    let issue = crate::gitlab::invoke(&http, &config, "issues.get", &args)
        .await
        .map_err(|_| invalid("Check GitLab issue number, project scope and read access"))?;
    // The instance's web address: the clone root when set, else the API root
    // without its `/api/v4`.
    let root = conn.config["cloneBaseUrl"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| config.base_url.trim_end_matches("/api/v4").to_owned());
    if !matches_gitlab(&issue, &root, &target.project, target.number.get()) {
        return Err(invalid("GitLab returned no matching issue"));
    }
    Ok(json!({
        "project": target.project.trim_matches('/'),
        "number": target.number,
        "title": issue["title"].as_str().unwrap_or_default().chars().take(512).collect::<String>(),
        "state": issue["state"].as_str(),
        "url": issue["url"].as_str(),
    }))
}

/// Whether what GitLab returned is issue `number` of `project`: its number, a title,
/// and the project's own reference to it (`group/project#7`, `references.full`).
/// The reference does not depend on which address the instance is reached at, so it
/// holds when the API is asked at an internal address and links use the external
/// one. An answer without a reference (GitLab before 12.10) is accepted only when
/// its web address is exactly that issue below the instance's web root; a suffix
/// would not do, `sub/app` is not `group/sub/app`.
fn matches_gitlab(issue: &Value, root: &str, project: &str, number: u32) -> bool {
    let project = project.trim_matches('/');
    if issue["iid"].as_u64() != Some(u64::from(number)) || !issue["title"].is_string() {
        return false;
    }
    match issue["references"]["full"].as_str() {
        Some(reference) => reference.eq_ignore_ascii_case(&format!("{project}#{number}")),
        None => {
            let expected = format!("{}/{project}/-/issues/{number}", root.trim_end_matches('/'));
            issue["url"]
                .as_str()
                .is_some_and(|url| url.eq_ignore_ascii_case(&expected))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub Enterprise answers with its own web address, which can also differ from
    /// the API host. The issue is recognised by its repository and number on any
    /// instance; a pull request or another repository's issue is not it.
    #[test]
    fn a_github_issue_is_recognised_on_any_instance() {
        let number = json!(7);
        let issue = |url: &str| json!({"number": 7, "title": "T", "url": url});
        for url in [
            "https://github.com/acme/app/issues/7",
            "https://github.com/Acme/App/issues/7",
            "https://ghe.example.test/acme/app/issues/7",
            "http://127.0.0.1:8080/acme/app/issues/7",
        ] {
            assert!(matches_github(&issue(url), "acme", "app", &number), "{url}");
        }
        for url in [
            "https://github.com/acme/app/pull/7",
            "https://ghe.example.test/acme/other/issues/7",
            "https://ghe.example.test/acme/app/issues/8",
            "https://ghe.example.test/x/acme/app/issues/7",
            "https://ghe.example.test/acme/app/issues/7/extra",
            "ftp://ghe.example.test/acme/app/issues/7",
            "not a url",
        ] {
            assert!(
                !matches_github(&issue(url), "acme", "app", &number),
                "{url}"
            );
        }
        let mut other = issue("https://github.com/acme/app/issues/7");
        other["number"] = json!(8);
        assert!(!matches_github(&other, "acme", "app", &number));
        let untitled = json!({"number": 7, "url": "https://github.com/acme/app/issues/7"});
        assert!(!matches_github(&untitled, "acme", "app", &number));
    }

    #[test]
    fn a_gitlab_read_needs_the_same_exact_binding_and_a_matching_issue() {
        let id = Uuid::now_v7();
        let spec = |connector: &str, capabilities: &[&str], level: u8| -> AgentSpec {
            serde_json::from_value(json!({
                "model":{"management":"harness"},"instructions":{"system":"read"},
                "connectors":[{"connector":connector,"connectionId":id,"capabilities":capabilities}],
                "autonomy":{"level":level},"resources":{"timeoutSeconds":30,"maxConcurrentExecutions":1}
            }))
            .unwrap()
        };
        let grants = [GrantedCapability {
            connection_id: id,
            connector: "gitlab".into(),
            capability: "issues.get".into(),
            effect: CapabilityEffect::Read,
        }];
        let check = |s: &AgentSpec| allowed_on("gitlab", s, &grants, &[], id, "test", &json!({}));
        assert!(check(&spec("gitlab", &["issues.get"], 1)));
        // A GitHub binding, a write capability and a higher autonomy are all refused.
        assert!(!check(&spec("github", &["issues.get"], 1)));
        assert!(!check(&spec(
            "gitlab",
            &["issues.get", "issues.comment"],
            1
        )));
        assert!(!check(&spec("gitlab", &["issues.get"], 3)));
        // A GitHub grant does not open the GitLab guide.
        let github = [GrantedCapability {
            connector: "github".into(),
            ..grants[0].clone()
        }];
        assert!(!allowed_on(
            "gitlab",
            &spec("gitlab", &["issues.get"], 1),
            &github,
            &[],
            id,
            "test",
            &json!({})
        ));

        let issue = json!({"iid": 7, "title": "T", "url": "https://gitlab.example/Group/Sub/App/-/issues/7"});
        let root = "https://gitlab.example/";
        assert!(matches_gitlab(&issue, root, "group/sub/app", 7));
        assert!(matches_gitlab(&issue, root, "/group/sub/app/", 7));
        // Another project's issue with the same number, another number, another
        // instance, and an answer without a title.
        assert!(!matches_gitlab(&issue, root, "group/app", 7));
        assert!(!matches_gitlab(&issue, root, "sub/app", 7));
        assert!(!matches_gitlab(&issue, root, "group/sub/app", 17));
        assert!(!matches_gitlab(
            &issue,
            "https://other.example",
            "group/sub/app",
            7
        ));
        let untitled = json!({"iid": 7, "url": issue["url"]});
        assert!(!matches_gitlab(&untitled, root, "group/sub/app", 7));
        // The project's own reference decides when GitLab sends one, whatever host
        // the link names: an instance reached at an internal address answers with
        // links to its external one.
        let external = json!({"iid": 7, "title": "T",
            "url": "https://gitlab.public.example/group/sub/app/-/issues/7",
            "references": {"short": "#7", "relative": "#7", "full": "Group/Sub/App#7"}});
        let internal = "http://gitlab.internal:8080";
        assert!(matches_gitlab(&external, internal, "group/sub/app", 7));
        assert!(!matches_gitlab(&external, internal, "sub/app", 7));
        assert!(!matches_gitlab(&external, internal, "group/sub/app", 17));
        // A reference to another project is not outvoted by a matching address.
        let other = json!({"iid": 7, "title": "T", "url": issue["url"],
            "references": {"full": "group/other#7"}});
        assert!(!matches_gitlab(&other, root, "group/sub/app", 7));
        // An instance below a path keeps that path in its root.
        let below = json!({"iid": 7, "title": "T", "url": "https://host.example/gitlab/group/app/-/issues/7"});
        assert!(matches_gitlab(
            &below,
            "https://host.example/gitlab",
            "group/app",
            7
        ));
        assert!(!matches_gitlab(
            &below,
            "https://host.example",
            "group/app",
            7
        ));
        // The payload is strict: nothing but the three fields.
        assert!(serde_json::from_value::<GitlabIssueLookup>(
            json!({"connectionId": id, "project": "group/app", "number": 7, "owner": "x"})
        )
        .is_err());
    }
    #[test]
    fn exact_read_only_binding_is_required() {
        let id = Uuid::now_v7();
        let target: IssueLookup = serde_json::from_value(
            json!({"owner":"sample","repo":"docs","number":1,"connectionId":id}),
        )
        .unwrap();
        let mut spec: AgentSpec = serde_json::from_value(json!({
            "model":{"management":"harness"},"instructions":{"system":"read"},
            "connectors":[{"connector":"github","connectionId":id,"capabilities":["issues.get"]}],
            "autonomy":{"level":1},"resources":{"timeoutSeconds":30,"maxConcurrentExecutions":1}
        }))
        .unwrap();
        let grants = [GrantedCapability {
            connection_id: id,
            connector: "github".into(),
            capability: "issues.get".into(),
            effect: CapabilityEffect::Read,
        }];
        let check = |s: &AgentSpec| allowed(s, &grants, &[], &target, "test", &json!({}));
        assert!(check(&spec));
        use orbit_domain::{ToolPolicyAction, ToolPolicyMatcher};
        for action in [ToolPolicyAction::Deny, ToolPolicyAction::RequireApproval] {
            let rule = ToolPolicyRule {
                id: Uuid::now_v7(),
                name: "test".into(),
                priority: 10,
                enabled: true,
                action,
                matcher: ToolPolicyMatcher {
                    capability: Some("issues.get".into()),
                    ..Default::default()
                },
                reason: None,
                impact: None,
            };
            assert!(!allowed(
                &spec,
                &grants,
                &[rule],
                &target,
                "test",
                &json!({})
            ));
        }
        spec.connectors[0].capabilities.push("pulls.create".into());
        assert!(!check(&spec));
        assert!(!allowed(&spec, &[], &[], &target, "test", &json!({})));
    }
}
