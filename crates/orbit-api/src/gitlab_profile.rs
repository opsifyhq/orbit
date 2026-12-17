//! Optional live qualification of one GitLab project (ADR 0020).
use crate::{
    state::AppState, team_outcomes::WorkSourceConnector, work_sources::WorkSourceDefinition,
};
use orbit_contracts::binding::{DeliveryBinding, Goal};
use orbit_domain::{
    guarantees::GuaranteeSet,
    work::{CodeHost, CodeHostKind},
};
use orbit_store::TeamRun;
use serde_json::Value;

pub(crate) const PROFILE: &str = "gitlab-ce-19.6.4-project-v1";

fn matches_project(version: &Value, project: &Value, path: &str, id: Option<u64>) -> bool {
    version["version"] == "19.6.4"
        && version["enterprise"] == false
        && project["id"]
            .as_u64()
            .is_some_and(|actual| actual > 0 && id.is_none_or(|id| id == actual))
        && project["path_with_namespace"] == path
        && project["visibility"] == "private"
        && project["default_branch"] == "main"
        && project["issues_enabled"] == true
        && project["merge_requests_enabled"] == true
        && project["autoclose_referenced_issues"] == true
        && project["archived"] == false
        && project["permissions"]["project_access"]["access_level"] == 30
        && project
            .pointer("/permissions/group_access")
            .is_some_and(Value::is_null)
}

pub(crate) async fn qualifies(
    connector: &WorkSourceConnector,
    source: &WorkSourceDefinition,
    binding: Option<&DeliveryBinding>,
) -> bool {
    if !source.enabled
        || source.provider != "gitlab"
        || connector.connection_config["baseUrl"]
            .as_str()
            .is_none_or(|url| url.trim().is_empty())
        || source.group_id.is_some()
        || connector.connection_config["deliveryProfile"] != PROFILE
    {
        return false;
    }
    let (Some(path), Some(token), Some(policy)) = (
        source.project.as_deref(),
        connector.token.as_deref(),
        source.completion_policy.as_ref(),
    ) else {
        return false;
    };
    let Goal::TestedChange {
        base_branch,
        head_prefix,
        required_checks,
    } = Goal::from_v1(policy)
    else {
        return false;
    };
    if base_branch != "main"
        || head_prefix != "orbit/"
        || required_checks != ["node-test-v1"]
        || !crate::work_sources::work_source_allows_target(
            source,
            &connector.connection_config,
            path,
        )
        || path.split('/').any(|p| matches!(p, "" | "." | ".."))
    {
        return false;
    }
    let base = connector.base_url.trim_end_matches('/');
    let id = if let Some(binding) = binding {
        let repo = &binding.work.repository;
        if source.connection_id != Some(binding.connection_id)
            || path != repo.path
            || CodeHost::from_api_base(CodeHostKind::Gitlab, base)
                .ok()
                .as_ref()
                != Some(&repo.instance)
            || repo.id.is_none()
        {
            return false;
        }
        repo.id
    } else {
        None
    };
    let read = |url: String| async move {
        let response = connector
            .client
            .get(url)
            .header("PRIVATE-TOKEN", token)
            .send()
            .await
            .ok()?;
        if response.status() != reqwest::StatusCode::OK {
            return None;
        }
        response.json::<Value>().await.ok()
    };
    let Some(version) = read(format!("{base}/version")).await else {
        return false;
    };
    let target = id
        .map(|id| id.to_string())
        .unwrap_or_else(|| crate::work_sources::encode_gitlab_segment(path));
    let Some(project) = read(format!("{base}/projects/{target}")).await else {
        return false;
    };
    matches_project(&version, &project, path, id)
}

pub(crate) async fn guarantees(
    state: &AppState,
    run: &TeamRun,
    binding: &DeliveryBinding,
) -> GuaranteeSet {
    if run.input["gitlabDeliveryProfile"] == PROFILE {
        if let Some(source) = run
            .input
            .pointer("/definition/workSource")
            .and_then(|v| serde_json::from_value::<WorkSourceDefinition>(v.clone()).ok())
        {
            if let Ok(Some(connector)) =
                crate::team_outcomes::connector_for_work_source(state, run, &source).await
            {
                if qualifies(&connector, &source, Some(binding)).await {
                    return orbit_domain::guarantees::gitlab_ce_19_6_4_project();
                }
            }
        }
    }
    GuaranteeSet::none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn qualification_requires_complete_exact_observations() {
        let version = json!({"version":"19.6.4","enterprise":false});
        let project = json!({"id":42,"path_with_namespace":"acme/widget","visibility":"private",
            "default_branch":"main","issues_enabled":true,"merge_requests_enabled":true,
            "autoclose_referenced_issues":true,"archived":false,
            "permissions":{"project_access":{"access_level":30},"group_access":null}});
        let matches = |v: &Value, p: &Value| matches_project(v, p, "acme/widget", Some(42));
        assert!(matches(&version, &project));
        for v in [
            json!({"version":"19.6.5","enterprise":false}),
            json!({"version":"19.6.4","enterprise":true}),
            json!({"version":"19.6.4"}),
        ] {
            assert!(!matches(&v, &project));
        }
        for key in project.as_object().unwrap().keys() {
            let mut partial = project.clone();
            partial.as_object_mut().unwrap().remove(key);
            assert!(!matches(&version, &partial), "{key}");
        }
        for (key, value) in [
            ("id", json!(43)),
            ("path_with_namespace", json!("acme/moved")),
            ("archived", json!(true)),
            ("autoclose_referenced_issues", json!(false)),
            (
                "permissions",
                json!({"project_access":{"access_level":40},"group_access":null}),
            ),
        ] {
            let mut changed = project.clone();
            changed[key] = value;
            assert!(!matches(&version, &changed), "{key}");
        }
    }
}
