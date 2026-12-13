//! Run input owned by the control plane. See ADR 0019.
use orbit_domain::completion::GithubCompletionPolicy;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// V1 targets the source repository via the frozen connection. The enclosing run
/// identifies the attempt. No fields here are supplied by the harness or broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GithubCompletionSnapshot {
    pub connection_id: Uuid,
    pub repository: String,
    pub issue: u64,
    pub policy: GithubCompletionPolicy,
}

impl GithubCompletionSnapshot {
    pub fn capture(
        connection_id: Uuid,
        repository: &str,
        key: &str,
        item_repository: Option<&str>,
        policy: &GithubCompletionPolicy,
    ) -> Result<Self, &'static str> {
        policy.validate()?;
        let invalid = "completion policy requires a matching GitHub owner/repo#number";
        let (source, number) = key.rsplit_once('#').ok_or(invalid)?;
        let issue = number.parse::<u64>().map_err(|_| invalid)?;
        let repository = repository.trim();
        if issue == 0
            || issue.to_string() != number
            || !source.eq_ignore_ascii_case(repository)
            || item_repository.is_some_and(|r| !r.eq_ignore_ascii_case(repository))
            || repository.split('/').count() != 2
            || repository.split('/').any(|s| {
                matches!(s, "" | "." | "..")
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
        {
            return Err(invalid);
        }
        Ok(Self {
            connection_id,
            repository: repository.to_owned(),
            issue,
            policy: policy.clone(),
        })
    }

    /// Missing on legacy runs. A corrupt or unsupported snapshot is never a legacy run.
    pub fn from_run_input(input: &serde_json::Value) -> Result<Option<Self>, &'static str> {
        // A work contract (ADR 0023) is a record this build does not run. A run that
        // carries one is refused by every reader, so none reads it as legacy.
        if input.get(crate::work_contract::RUN_INPUT_KEY).is_some() {
            return Err(crate::work_contract::NOT_RUN);
        }
        let Some(value) = input.get("completionSnapshot") else {
            return Ok(None);
        };
        let stored: Self =
            serde_json::from_value(value.clone()).map_err(|_| "invalid completion snapshot")?;
        let key = input
            .get("externalKey")
            .and_then(|v| v.as_str())
            .ok_or("missing source issue")?;
        let expected = Self::capture(
            stored.connection_id,
            &stored.repository,
            key,
            None,
            &stored.policy,
        )?;
        if stored != expected {
            return Err("inconsistent completion snapshot");
        }
        Ok(Some(stored))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replay_uses_only_the_frozen_snapshot() {
        let policy = json!({"version":"v1","goal":{"kind":"read_only"}});
        let mut input =
            json!({"externalKey":"Acme/app#12", "payload":{"completionSnapshot":policy}});
        assert_eq!(GithubCompletionSnapshot::from_run_input(&input), Ok(None));
        let capture = |key, repo| {
            GithubCompletionSnapshot::capture(
                Uuid::nil(),
                "acme/app",
                key,
                Some(repo),
                &serde_json::from_value(policy.clone()).unwrap(),
            )
        };
        for key in ["acme/app#0", "acme/app#01", "acme/app", "other/app#12"] {
            assert!(capture(key, "acme/app").is_err());
        }
        assert!(capture("acme/app#12", "other/app").is_err());
        let snapshot = capture("acme/app#12", "acme/app").unwrap();
        input["completionSnapshot"] =
            json!({"connectionId":Uuid::nil(),"repository":"acme/app","issue":12,"policy":policy});
        assert_eq!(
            GithubCompletionSnapshot::from_run_input(&input),
            Ok(Some(snapshot))
        );
        input["completionSnapshot"]["issue"] = json!(11);
        assert!(GithubCompletionSnapshot::from_run_input(&input).is_err());
        input["completionSnapshot"]["issue"] = json!(12);
        input["completionSnapshot"]["policy"]["version"] = json!("v2");
        assert!(GithubCompletionSnapshot::from_run_input(&input).is_err());
        input["completionSnapshot"] = json!(null);
        assert!(GithubCompletionSnapshot::from_run_input(&input).is_err());
    }
}
