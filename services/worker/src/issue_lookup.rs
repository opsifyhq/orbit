//! A deterministic, read-only result for Start work. No model or CLI invocation.
use orbit_contracts::{connector_decision, HarnessError, HarnessErrorKind, IssueLookup};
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
    let [binding] = spec.connectors.as_slice() else {
        return false;
    };
    let [grant] = grants else {
        return false;
    };
    if spec.autonomy.level != 1
        || binding.connector != "github"
        || binding.connection_id != Some(target.connection_id)
        || binding.capabilities != ["issues.get"]
        || grant.connection_id != target.connection_id
        || grant.connector != "github"
        || grant.capability != "issues.get"
        || grant.effect != CapabilityEffect::Read
    {
        return false;
    }
    let call = ToolCall {
        tool: "github_issues_get".into(),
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

#[cfg(test)]
mod tests {
    use super::*;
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
