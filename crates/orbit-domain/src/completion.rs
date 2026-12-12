//! Intended GitHub delivery, independent of harness state and issue synchronization.
use crate::ExecutionStatus;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "version", deny_unknown_fields)]
pub enum GithubCompletionPolicy {
    #[serde(rename = "v1")]
    V1 { goal: GithubGoal },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GithubGoal {
    ReadOnly {},
    TestedPullRequest {
        #[serde(rename = "baseBranch")]
        base_branch: String,
        #[serde(rename = "headPrefix")]
        head_prefix: String,
        #[serde(rename = "requiredChecks")]
        required_checks: Vec<String>,
    },
}

fn valid_branch(name: &str) -> bool {
    name.len() <= 255
        && !name.starts_with('-')
        && name != "HEAD"
        && !name.contains("..")
        && name.split('/').all(|s| {
            !s.is_empty()
                && !s.starts_with('.')
                && !s.ends_with('.')
                && !s.ends_with(".lock")
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

impl GithubCompletionPolicy {
    pub fn validate(&self) -> Result<(), &'static str> {
        let Self::V1 {
            goal:
                GithubGoal::TestedPullRequest {
                    base_branch,
                    head_prefix,
                    required_checks,
                },
        } = self
        else {
            return Ok(());
        };
        if !valid_branch(base_branch)
            || head_prefix.len() >= 255
            || !head_prefix.strip_suffix('/').is_some_and(valid_branch)
            || base_branch.starts_with(head_prefix)
        {
            return Err("use a valid base branch and a disjoint head namespace ending in /");
        }
        let mut seen = BTreeSet::new();
        if required_checks.is_empty()
            || required_checks.len() > 32
            || required_checks.iter().any(|id| {
                id.is_empty()
                    || id.len() > 64
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                    || !seen.insert(id)
            })
        {
            return Err("require 1–32 unique check IDs of 1–64 letters, digits, dots, underscores or hyphens");
        }
        Ok(())
    }
}

/// Only control-plane observations for one attempt. Never deserialize from agent output.
/// A confirmed PR includes its verified issue link and same-repository head.
#[derive(Debug)]
pub struct ConfirmedPull<'a> {
    pub repository: &'a str,
    pub linked_issue: u64,
    pub base: &'a str,
    pub head: &'a str,
    pub sha: &'a str,
}

#[derive(Debug)]
pub struct CheckReceipt<'a> {
    pub id: &'a str,
    pub sha: &'a str,
    pub passed: bool,
}

#[derive(Debug, Default)]
pub struct DeliveryEvidence<'a> {
    pub result_recorded: bool,
    /// Positive confirmation of complete write accounting, even for read-only answers.
    pub writes_accounted_for: bool,
    pub write_observed: bool,
    pub uncertain_write: bool,
    pub required_rejected: bool,
    pub optional_refused: bool,
    pub approved_head: Option<&'a str>,
    pub approved_sha: Option<&'a str>,
    pub pushed_sha: Option<&'a str>,
    pub checks: Vec<CheckReceipt<'a>>,
    pub pull: Option<ConfirmedPull<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Pending,
    Incomplete,
    Partial,
    ValidationFailed,
    Rejected,
    Cancelled,
    Uncertain,
    Completed,
}

impl GithubCompletionPolicy {
    /// Reference decision for ADR 0019. Callers must still retain execution state and
    /// individual receipts, including any external effects after cancellation.
    pub fn assess(
        &self,
        repository: &str,
        issue: u64,
        status: ExecutionStatus,
        facts: &DeliveryEvidence<'_>,
    ) -> Delivery {
        use Delivery::*;
        if facts.uncertain_write {
            return Uncertain;
        }
        if status == ExecutionStatus::Cancelled {
            return Cancelled;
        }
        if facts.required_rejected || status == ExecutionStatus::Rejected {
            return Rejected;
        }
        if !status.is_terminal() {
            return Pending;
        }
        let changed = facts.write_observed || facts.pushed_sha.is_some() || facts.pull.is_some();
        let shortfall = if changed { Partial } else { Incomplete };
        if self.validate().is_err() || status != ExecutionStatus::Succeeded {
            return shortfall;
        }
        // An optional refusal alone has no bearing on the required evidence.
        let Self::V1 { goal } = self;
        match goal {
            GithubGoal::ReadOnly {} => {
                if facts.result_recorded && facts.writes_accounted_for && !changed {
                    Completed
                } else {
                    shortfall
                }
            }
            GithubGoal::TestedPullRequest {
                base_branch,
                head_prefix,
                required_checks,
            } => {
                let Some(sha) = facts.approved_sha else {
                    return shortfall;
                };
                if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return shortfall;
                }
                let mut missing = false;
                for id in required_checks {
                    let mut passed = false;
                    for check in facts.checks.iter().filter(|c| c.id == id && c.sha == sha) {
                        if !check.passed {
                            return ValidationFailed;
                        }
                        passed = true;
                    }
                    missing |= !passed;
                }
                let Some(pr) = &facts.pull else {
                    return shortfall;
                };
                if missing
                    || !facts.writes_accounted_for
                    || facts.approved_head != Some(pr.head)
                    || facts.pushed_sha != Some(sha)
                    || pr.sha != sha
                    || !pr.repository.eq_ignore_ascii_case(repository)
                    || issue == 0
                    || pr.linked_issue != issue
                    || pr.base != base_branch
                    || !valid_branch(pr.head)
                    || !pr.head.starts_with(head_prefix)
                {
                    return shortfall;
                }
                Completed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn change() -> serde_json::Value {
        json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
            "headPrefix":"orbit/", "requiredChecks":["unit","build"]}})
    }

    #[test]
    fn completion_policy_is_strict_and_round_trips() {
        let wire = change();
        let policy: GithubCompletionPolicy = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(policy).unwrap(), wire);
        for bad in [
            json!({"version":"v2","goal":{"kind":"read_only"}}),
            json!({"version":"v1","goal":{"kind":"read_only","override":true}}),
            json!({"version":"v1","goal":{"kind":"tested_pull_request"}}),
            json!({"version":"v1","goal":{"kind":"read_only"},"skipChecks":true}),
        ] {
            assert!(serde_json::from_value::<GithubCompletionPolicy>(bad).is_err());
        }
        for (field, invalid) in [
            ("baseBranch", json!("orbit/target")),
            ("baseBranch", json!("../main")),
            ("headPrefix", json!("orbit")),
            ("headPrefix", json!("*/")),
            ("requiredChecks", json!([])),
            ("requiredChecks", json!(["unit", "unit"])),
            ("requiredChecks", json!(["run something"])),
        ] {
            let mut bad = wire.clone();
            bad["goal"][field] = invalid;
            assert!(serde_json::from_value::<GithubCompletionPolicy>(bad)
                .unwrap()
                .validate()
                .is_err());
        }
    }

    fn proven() -> DeliveryEvidence<'static> {
        DeliveryEvidence {
            approved_head: Some("orbit/task"),
            writes_accounted_for: true,
            approved_sha: Some(SHA),
            pushed_sha: Some(SHA),
            checks: ["unit", "build"]
                .into_iter()
                .map(|id| CheckReceipt {
                    id,
                    sha: SHA,
                    passed: true,
                })
                .collect(),
            pull: Some(ConfirmedPull {
                repository: "acme/app",
                linked_issue: 12,
                base: "main",
                head: "orbit/task",
                sha: SHA,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn completion_decision_table() {
        use Delivery::*;
        use ExecutionStatus as Exit;
        let change: GithubCompletionPolicy = serde_json::from_value(change()).unwrap();
        let read = GithubCompletionPolicy::V1 {
            goal: GithubGoal::ReadOnly {},
        };
        let answer = DeliveryEvidence {
            result_recorded: true,
            writes_accounted_for: true,
            ..Default::default()
        };
        assert_eq!(
            read.assess("acme/app", 12, Exit::Succeeded, &answer),
            Completed
        );
        assert_eq!(
            change.assess("acme/app", 12, Exit::Succeeded, &answer),
            Incomplete
        );
        assert_eq!(
            read.assess("acme/app", 12, Exit::Succeeded, &Default::default()),
            Incomplete
        );
        assert_eq!(
            read.assess(
                "acme/app",
                12,
                Exit::Succeeded,
                &DeliveryEvidence {
                    write_observed: true,
                    ..answer
                }
            ),
            Partial
        );
        for (status, facts, expected) in [
            (Exit::Succeeded, proven(), Completed),
            (
                Exit::Succeeded,
                DeliveryEvidence {
                    optional_refused: true,
                    ..proven()
                },
                Completed,
            ),
            (
                Exit::Succeeded,
                DeliveryEvidence {
                    required_rejected: true,
                    ..proven()
                },
                Rejected,
            ),
            (
                Exit::Succeeded,
                DeliveryEvidence {
                    pull: None,
                    ..proven()
                },
                Partial,
            ),
            (
                Exit::Succeeded,
                DeliveryEvidence {
                    pull: None,
                    pushed_sha: None,
                    ..proven()
                },
                Incomplete,
            ),
            (
                Exit::Succeeded,
                DeliveryEvidence {
                    pushed_sha: Some("other"),
                    ..proven()
                },
                Partial,
            ),
            (
                Exit::Succeeded,
                DeliveryEvidence {
                    approved_sha: None,
                    ..proven()
                },
                Partial,
            ),
            (
                Exit::Succeeded,
                DeliveryEvidence {
                    uncertain_write: true,
                    ..proven()
                },
                Uncertain,
            ),
            (
                Exit::Cancelled,
                DeliveryEvidence {
                    uncertain_write: true,
                    ..proven()
                },
                Uncertain,
            ),
            (Exit::Cancelled, proven(), Cancelled),
            (Exit::Rejected, proven(), Rejected),
            (Exit::Running, proven(), Pending),
            (Exit::Failed, proven(), Partial),
            (Exit::TimedOut, Default::default(), Incomplete),
        ] {
            assert_eq!(
                change.assess("acme/app", 12, status, &facts),
                expected,
                "{status:?} {facts:?}"
            );
        }
        for field in [
            "sha",
            "base",
            "head",
            "other-approved-branch",
            "accounting",
            "repository",
            "link",
            "missing",
            "stale",
            "failed",
        ] {
            let mut evidence = proven();
            let pr = evidence.pull.as_mut().unwrap();
            match field {
                "sha" => pr.sha = "other",
                "base" => pr.base = "dev",
                "head" => {
                    pr.head = "orbit-other/feature";
                    evidence.approved_head = Some(pr.head);
                }
                "other-approved-branch" => pr.head = "orbit/someone-else",
                "accounting" => evidence.writes_accounted_for = false,
                "repository" => pr.repository = "acme/unrelated",
                "link" => pr.linked_issue = 13,
                "missing" => evidence.checks.truncate(1),
                "stale" => evidence.checks[1].sha = "other",
                "failed" => evidence.checks[1].passed = false,
                _ => unreachable!(),
            }
            assert_eq!(
                change.assess("acme/app", 12, Exit::Succeeded, &evidence),
                if field == "failed" {
                    ValidationFailed
                } else {
                    Partial
                },
                "{field}"
            );
        }
    }
}
