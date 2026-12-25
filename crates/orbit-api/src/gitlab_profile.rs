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
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(crate) const PROFILE: &str = "gitlab-ce-19.6.4-project-v1";

/// How long an observation of the instance and the project counts for a delivery
/// decision. A pending decision is taken again on every pass of the team-run loop
/// (2 s); without this each pass read GitLab twice for every such run. The
/// verification the decision rests on is read again at most every 15 s as well.
const OBSERVATION_TTL: Duration = Duration::from_secs(15);

/// Recent observations, by connection, instance, project and credential.
#[derive(Default)]
struct Recent(Mutex<HashMap<String, (Instant, bool)>>);

impl Recent {
    /// The observation made under `key` within [`OBSERVATION_TTL`] of `now`, or the
    /// result of `observe`. Only a completed observation (`Some`) is kept: a read that
    /// failed does not qualify, and the next decision reads again.
    async fn or_observe(
        &self,
        key: String,
        now: Instant,
        observe: impl std::future::Future<Output = Option<bool>>,
    ) -> bool {
        let fresh = |at: &Instant| now.saturating_duration_since(*at) < OBSERVATION_TTL;
        if let Some((at, seen)) = self.0.lock().ok().and_then(|map| map.get(&key).copied()) {
            if fresh(&at) {
                return seen;
            }
        }
        let Some(seen) = observe.await else {
            return false;
        };
        if let Ok(mut map) = self.0.lock() {
            map.retain(|_, (at, _)| fresh(at));
            map.insert(key, (now, seen));
        }
        seen
    }
}

fn recent() -> &'static Recent {
    static RECENT: OnceLock<Recent> = OnceLock::new();
    RECENT.get_or_init(Recent::default)
}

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

/// Whether the source's project qualifies for the profile, read from GitLab now. Used
/// when an attempt is captured and by readiness.
pub(crate) async fn qualifies(
    connector: &WorkSourceConnector,
    source: &WorkSourceDefinition,
    binding: Option<&DeliveryBinding>,
) -> bool {
    qualify(connector, source, binding, false).await
}

async fn qualify(
    connector: &WorkSourceConnector,
    source: &WorkSourceDefinition,
    binding: Option<&DeliveryBinding>,
    recently: bool,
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
    let target = id
        .map(|id| id.to_string())
        .unwrap_or_else(|| crate::work_sources::encode_gitlab_segment(path));
    let observe = async {
        let read = |url: String| async move {
            let response = connector
                .client
                .request(reqwest::Method::GET, url)
                .header("PRIVATE-TOKEN", token)
                .send()
                .await
                .ok()?;
            if response.status() != reqwest::StatusCode::OK {
                return None;
            }
            orbit_security::body::json::<Value>(response).await.ok()
        };
        // `None`: GitLab could not be read, which says nothing about the project.
        let version = read(format!("{base}/version")).await?;
        let project = read(format!("{base}/projects/{target}")).await?;
        Some(matches_project(&version, &project, path, id))
    };
    if !recently {
        return observe.await.unwrap_or(false);
    }
    // The credential is part of the key: a replaced token is asked again.
    let credential = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(token.as_bytes()))
    };
    let key = format!(
        "{:?}\n{base}\n{target}\n{path}\n{id:?}\n{credential}",
        source.connection_id
    );
    recent().or_observe(key, Instant::now(), observe).await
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
                if qualify(&connector, &source, Some(binding), true).await {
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn recent_observations_are_reused_until_they_expire() {
        let recent = Recent::default();
        let calls = AtomicUsize::new(0);
        let observe = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(true)
        };
        let start = Instant::now();
        assert!(recent.or_observe("a".into(), start, observe()).await);
        let later = start + OBSERVATION_TTL - Duration::from_secs(1);
        assert!(recent.or_observe("a".into(), later, observe()).await);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "one read within the window"
        );
        assert!(recent.or_observe("b".into(), later, observe()).await);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "another key is read");
        assert!(
            recent
                .or_observe("a".into(), start + OBSERVATION_TTL, observe())
                .await
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3, "read again once expired");
        // A read that failed counts as not qualified and is not kept.
        let failed = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            None
        };
        assert!(!recent.or_observe("c".into(), start, failed()).await);
        assert!(recent.or_observe("c".into(), start, observe()).await);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            5,
            "a failed read is not reused"
        );
    }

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
