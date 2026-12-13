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
    let http = orbit_security::guarded_client(std::time::Duration::from_secs(15));
    let issue = crate::github::invoke(&http, &config, "issues.get", &args)
        .await
        .map_err(|_| invalid("Check GitHub issue number, repository scope and read access"))?;
    let source = format!(
        "https://github.com/{}/{}/issues/{}",
        target.owner, target.repo, target.number
    );
    if issue["number"] != args["number"]
        || !issue["title"].is_string()
        || !issue["url"]
            .as_str()
            .is_some_and(|url| url.eq_ignore_ascii_case(&source))
    {
        return Err(invalid("GitHub returned no matching issue"));
    }
    Ok(
        json!({"repository":format!("{}/{}",target.owner,target.repo),"number":target.number,
        "title":issue["title"].as_str().unwrap_or_default().chars().take(512).collect::<String>(),
        "state":issue["state"].as_str(),"comments":issue["comments"].as_u64()}),
    )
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
    let config = crate::gitlab::GitLabClientConfig::from_connection(
        &conn.config,
        row.credential.map(|c| c.value),
    );
    let http = orbit_security::guarded_client(std::time::Duration::from_secs(15));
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

/// Whether what GitLab returned is issue `number` of `project` at this instance: its
/// number, a title, and exactly that project's issue address below the instance's
/// web root. A suffix would not do: `sub/app` is not `group/sub/app`.
fn matches_gitlab(issue: &Value, root: &str, project: &str, number: u32) -> bool {
    let expected = format!(
        "{}/{}/-/issues/{number}",
        root.trim_end_matches('/'),
        project.trim_matches('/')
    );
    issue["iid"].as_u64() == Some(u64::from(number))
        && issue["title"].is_string()
        && issue["url"]
            .as_str()
            .is_some_and(|url| url.eq_ignore_ascii_case(&expected))
}

#[cfg(test)]
mod tests {
    use super::*;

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
