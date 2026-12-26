//! Intended delivery on a code host, independent of harness state and issue synchronization.
use crate::work::CodeHostKind;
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

/// A branch name ORBIT writes to or compares with, without a `refs/` prefix. A policy, a
/// proposal and a receipt follow this one rule, so a saved policy can be completed.
pub fn branch_name(name: &str) -> bool {
    name.len() <= 200
        && !name.starts_with('-')
        && !name.starts_with("refs/")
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

/// The expected result of a task, named without a code host. A version 1 GitHub
/// policy and a version 2 binding (ADR 0020) both read as one of these, and the one
/// evaluator below judges nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalRef<'a> {
    ReadOnly,
    /// A change request (pull request or merge request) into `base_branch` from a
    /// branch under `head_prefix`, with these checks passing on its head, that closes
    /// the issue.
    TestedChange {
        base_branch: &'a str,
        head_prefix: &'a str,
        required_checks: &'a [String],
    },
}

impl GithubCompletionPolicy {
    /// The goal of this policy, as the evaluator reads it.
    pub fn goal(&self) -> GoalRef<'_> {
        match self {
            Self::V1 {
                goal: GithubGoal::ReadOnly {},
            } => GoalRef::ReadOnly,
            Self::V1 {
                goal:
                    GithubGoal::TestedPullRequest {
                        base_branch,
                        head_prefix,
                        required_checks,
                    },
            } => GoalRef::TestedChange {
                base_branch,
                head_prefix,
                required_checks,
            },
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        self.goal().validate()
    }
}

impl GoalRef<'_> {
    pub fn validate(&self) -> Result<(), &'static str> {
        let Self::TestedChange {
            base_branch,
            head_prefix,
            required_checks,
        } = *self
        else {
            return Ok(());
        };
        if !branch_name(base_branch)
            || !head_prefix.strip_suffix('/').is_some_and(branch_name)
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
    pub approved_head: Option<&'a str>,
    pub approved_sha: Option<&'a str>,
    pub pushed_sha: Option<&'a str>,
    pub checks: Vec<CheckReceipt<'a>>,
    pub pull: Option<ConfirmedPull<'a>>,
    /// GitHub has not been read conclusively yet and another read is scheduled.
    /// Without a confirmed pull request the result stays pending instead of failing.
    pub remote_unread: bool,
    /// Why no pull request is confirmed, in the verifier's words.
    pub pull_note: Option<&'a str>,
}

/// The delivery result of one attempt, separate from how its execution ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Pending,
    Incomplete,
    Partial,
    ValidationFailed,
    Rejected,
    Cancelled,
    Uncertain,
    Completed,
    /// The run finished, and the platform cannot verify its delivery on this code
    /// host yet (ADR 0020, #695). Never produced for a version 1 GitHub run. It is
    /// not a failure of the work and not a completion: a person looks at the remote.
    Unverified,
}

impl Delivery {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Incomplete => "incomplete",
            Self::Partial => "partial",
            Self::ValidationFailed => "validation_failed",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Uncertain => "uncertain",
            Self::Completed => "completed",
            Self::Unverified => "unverified",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(value.to_owned())).ok()
    }

    /// The run did not deliver what it had to, or only a part.
    pub fn falls_short(self) -> bool {
        matches!(self, Self::Incomplete | Self::Partial)
    }

    /// The same work may be started again automatically only when nothing was delivered
    /// and no write was even attempted. A rejection, a cancellation, an uncertain write
    /// and anything that reached GitHub wait for a person.
    pub fn may_retry(self, write_attempted: bool) -> bool {
        self == Self::Incomplete && !write_attempted
    }

    /// What an operator can safely do next. Data only; nothing acts on it. Once a
    /// write reached GitHub, the answer is never to simply start the work again.
    pub fn next_action(self, write_observed: bool) -> NextAction {
        match self {
            Self::Completed => NextAction::None,
            Self::Pending => NextAction::Wait,
            Self::Uncertain => NextAction::ReconcileWrites,
            Self::ValidationFailed => NextAction::ReviewChecks,
            Self::Partial | Self::Unverified => NextAction::InspectRemote,
            _ if write_observed => NextAction::InspectRemote,
            Self::Rejected => NextAction::ReviewRejection,
            Self::Incomplete | Self::Cancelled => NextAction::Requeue,
        }
    }
}

/// A safe next step for a person, named so every surface words it the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NextAction {
    /// Nothing to do.
    None,
    /// The result is not final yet; ORBIT is still reading GitHub.
    Wait,
    /// Nothing reached GitHub. Requeue the item when the cause is fixed.
    Requeue,
    /// Something reached GitHub. Look at the branch and pull requests before any retry.
    InspectRemote,
    /// A required check failed on the approved revision.
    ReviewChecks,
    /// A reviewer refused a required action. Decide whether the task should run again.
    ReviewRejection,
    /// A write has no confirmed result. Reconcile GitHub before anything is repeated.
    ReconcileWrites,
}

impl NextAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Wait => "wait",
            Self::Requeue => "requeue",
            Self::InspectRemote => "inspect_remote",
            Self::ReviewChecks => "review_checks",
            Self::ReviewRejection => "review_rejection",
            Self::ReconcileWrites => "reconcile_writes",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequirementState {
    Satisfied,
    Failed,
    Missing,
    /// Not evaluated, because an earlier requirement already decided the result.
    NotChecked,
}

/// One requirement of the policy and the evidence that satisfied or failed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Requirement {
    /// Stable name: `execution`, `answer`, `no_task_writes`, `write_accounting`,
    /// `approved_revision`, `check:<id>`, `push`, `pull_request`, `issue_link`.
    pub id: String,
    pub state: RequirementState,
    /// The identities compared, in words. Never agent output.
    pub detail: String,
}

/// The decision for one attempt: the result, why, and each requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assessment {
    pub delivery: Delivery,
    pub reason: String,
    pub requirements: Vec<Requirement>,
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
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
        self.evaluate(repository, issue, status, facts).delivery
    }

    /// The one evaluator (#658): the same decision as [`Self::assess`], with the reason
    /// and one entry per requirement. Finalization and replay both call this with facts
    /// read from control-plane records.
    pub fn evaluate(
        &self,
        repository: &str,
        issue: u64,
        status: ExecutionStatus,
        facts: &DeliveryEvidence<'_>,
    ) -> Assessment {
        evaluate_goal(
            CodeHostKind::Github,
            self.goal(),
            repository,
            issue,
            status,
            facts,
        )
    }
}

/// The one evaluator, for either code host (#695). `host` only chooses the words
/// ("GitHub" and "pull request", or "GitLab" and "merge request"); every rule is the
/// same. What a code host's adapter does not guarantee is not this function's
/// concern: [`cap`] lowers the result afterwards.
pub fn evaluate_goal(
    host: CodeHostKind,
    goal: GoalRef<'_>,
    repository: &str,
    issue: u64,
    status: ExecutionStatus,
    facts: &DeliveryEvidence<'_>,
) -> Assessment {
    {
        use Delivery::*;
        use RequirementState::*;
        let (host, change) = match host {
            CodeHostKind::Github => ("GitHub", "pull request"),
            CodeHostKind::Gitlab => ("GitLab", "merge request"),
        };
        let unconfirmed = format!("A {host} write has no confirmed result.");
        let no_write = format!("No {host} write was recorded.");
        let wrote = format!("A read-only task wrote to {host}.");
        let no_change = format!("No verified {change} by this attempt.");
        let mut requirements: Vec<Requirement> = Vec::new();
        let mut note = |id: &str, state: RequirementState, detail: String| {
            requirements.push(Requirement {
                id: id.into(),
                state,
                detail,
            })
        };
        let changed = facts.write_observed || facts.pushed_sha.is_some() || facts.pull.is_some();
        let shortfall = if changed { Partial } else { Incomplete };
        let (delivery, reason): (Delivery, String) = 'decide: {
            if facts.uncertain_write {
                note("write_accounting", Failed, unconfirmed.clone());
                break 'decide (Uncertain, unconfirmed.clone());
            }
            if status == ExecutionStatus::Cancelled {
                note("execution", Failed, "The run was cancelled.".into());
                break 'decide (Cancelled, "The run was cancelled.".into());
            }
            if facts.required_rejected || status == ExecutionStatus::Rejected {
                note(
                    "execution",
                    Failed,
                    "A reviewer rejected a required action.".into(),
                );
                break 'decide (
                    Rejected,
                    "A reviewer rejected an action this task requires.".into(),
                );
            }
            if !status.is_terminal() {
                note("execution", Missing, "The run has not finished.".into());
                break 'decide (Pending, "The run has not finished.".into());
            }
            if goal.validate().is_err() {
                break 'decide (shortfall, "The completion policy is invalid.".into());
            }
            if status != ExecutionStatus::Succeeded {
                let text = format!("The run ended as {}.", status.as_str());
                note("execution", Failed, text.clone());
                break 'decide (shortfall, text);
            }
            note("execution", Satisfied, "The run finished.".into());
            // An optional refusal alone has no bearing on the required evidence.
            match goal {
                GoalRef::ReadOnly => {
                    let checks = [
                        (
                            "answer",
                            facts.result_recorded,
                            "A final answer is stored.",
                            "No final answer was stored.",
                        ),
                        (
                            "no_task_writes",
                            !changed,
                            no_write.as_str(),
                            wrote.as_str(),
                        ),
                        (
                            "write_accounting",
                            facts.writes_accounted_for,
                            "Every recorded write is accounted for.",
                            "The worker's writes are not fully accounted for.",
                        ),
                    ];
                    let mut failed = None;
                    for (id, ok, yes, no) in checks {
                        note(
                            id,
                            if ok { Satisfied } else { Failed },
                            (if ok { yes } else { no }).into(),
                        );
                        if !ok && failed.is_none() {
                            failed = Some(no);
                        }
                    }
                    match failed {
                        None => (
                            Completed,
                            "A final answer is stored and nothing was written.".into(),
                        ),
                        Some(reason) => (shortfall, reason.into()),
                    }
                }
                GoalRef::TestedChange {
                    base_branch,
                    head_prefix,
                    required_checks,
                } => {
                    let sha = facts.approved_sha.filter(|sha| {
                        sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())
                    });
                    let Some(sha) = sha else {
                        note(
                            "approved_revision",
                            Missing,
                            "No authorized commit was pushed.".into(),
                        );
                        for id in required_checks {
                            note(&format!("check:{id}"), NotChecked, String::new());
                        }
                        note("pull_request", NotChecked, String::new());
                        break 'decide (
                            shortfall,
                            "No authorized commit was pushed for this task.".into(),
                        );
                    };
                    note(
                        "approved_revision",
                        Satisfied,
                        format!("Commit {}.", short(sha)),
                    );
                    let mut missing: Option<&str> = None;
                    let mut failing: Option<&str> = None;
                    for id in required_checks {
                        let on_sha: Vec<_> = facts
                            .checks
                            .iter()
                            .filter(|c| c.id == id && c.sha == sha)
                            .collect();
                        let state = if on_sha.iter().any(|c| !c.passed) {
                            failing.get_or_insert(id);
                            Failed
                        } else if on_sha.is_empty() {
                            missing.get_or_insert(id);
                            Missing
                        } else {
                            Satisfied
                        };
                        let detail = match state {
                            Satisfied => format!("Passed on {}.", short(sha)),
                            Failed => format!("Failed on {}.", short(sha)),
                            _ => format!("No passing result for {}.", short(sha)),
                        };
                        note(&format!("check:{id}"), state, detail);
                    }
                    if let Some(id) = failing {
                        note("pull_request", NotChecked, String::new());
                        break 'decide (
                            ValidationFailed,
                            format!("Required check {id} failed on the approved commit."),
                        );
                    }
                    let Some(pr) = &facts.pull else {
                        let why = facts.pull_note.unwrap_or(no_change.as_str());
                        note("pull_request", Missing, why.into());
                        if facts.remote_unread {
                            break 'decide (
                                Pending,
                                format!("{why} ORBIT reads {host} again before deciding."),
                            );
                        }
                        break 'decide (
                            shortfall,
                            if facts.pushed_sha.is_some() {
                                format!("A branch was pushed, but no {change} was verified. {why}")
                            } else {
                                why.into()
                            },
                        );
                    };
                    // In the order the reference decision checks them; the first failure
                    // is the reason, and every one is recorded.
                    let rules: [(&str, bool, String); 9] = [
                        (
                            "checks",
                            missing.is_none(),
                            format!(
                                "Required check {} has no passing result on the approved commit.",
                                missing.unwrap_or_default()
                            ),
                        ),
                        (
                            "write_accounting",
                            facts.writes_accounted_for,
                            "The worker's writes are not fully accounted for.".into(),
                        ),
                        (
                            "pull_request",
                            facts.approved_head == Some(pr.head),
                            format!("The {change} head is not the branch that was authorized."),
                        ),
                        (
                            "push",
                            facts.pushed_sha == Some(sha),
                            "The pushed commit is not the authorized commit.".into(),
                        ),
                        (
                            "pull_request",
                            pr.sha == sha,
                            format!("The {change} head is not at the authorized commit."),
                        ),
                        (
                            "pull_request",
                            pr.repository.eq_ignore_ascii_case(repository),
                            format!("The {change} is in another repository."),
                        ),
                        (
                            "issue_link",
                            issue != 0 && pr.linked_issue == issue,
                            format!("The {change} does not close this issue."),
                        ),
                        (
                            "pull_request",
                            pr.base == base_branch,
                            format!("The {change} targets another base branch."),
                        ),
                        (
                            "pull_request",
                            branch_name(pr.head) && pr.head.starts_with(head_prefix),
                            format!("The {change} head is outside the allowed branch prefix."),
                        ),
                    ];
                    let failed = rules
                        .iter()
                        .find(|(_, ok, _)| !ok)
                        .map(|(_, _, why)| why.clone());
                    for id in ["write_accounting", "push", "pull_request", "issue_link"] {
                        let broken = rules.iter().find(|(rule, ok, _)| *rule == id && !ok);
                        note(
                            id,
                            if broken.is_some() { Failed } else { Satisfied },
                            match (broken, id) {
                                (Some((_, _, why)), _) => why.clone(),
                                (None, "push") => format!("Pushed {}.", short(sha)),
                                (None, "pull_request") => {
                                    format!("{} into {} at {}.", pr.head, pr.base, short(pr.sha))
                                }
                                (None, "issue_link") => format!("Closes #{issue}."),
                                (None, _) => "Every recorded write is confirmed.".into(),
                            },
                        );
                    }
                    match failed {
                        Some(reason) => (shortfall, reason),
                        None => (
                            Completed,
                            format!("All required checks passed on the pushed commit and the {change} is verified."),
                        ),
                    }
                }
            }
        };
        Assessment {
            delivery,
            reason,
            requirements,
        }
    }
}

/// Lower a result to what the code host's adapter and the worker guarantee (ADR 0020).
///
/// With nothing missing the assessment is returned as it is. Otherwise a
/// `guarantees` requirement names what is missing, and a result that every recorded
/// requirement would complete is `unverified`: evidence the platform has not proven
/// it can gather on this code host cannot earn a verified completion. A run that
/// finished and is `incomplete` only for want of evidence is `unverified` too, so
/// the operator reads why and not which record was absent. Every other result keeps
/// its own state and reason.
pub fn cap(
    mut assessment: Assessment,
    missing: &[crate::guarantees::MissingGuarantee],
) -> Assessment {
    if missing.is_empty() {
        return assessment;
    }
    // Words for a person. The identifiers are in the evidence of the stored result.
    let names: Vec<String> = missing
        .iter()
        .map(|m| m.guarantee.as_str().replace('_', " "))
        .collect();
    assessment.requirements.push(Requirement {
        id: "guarantees".into(),
        state: RequirementState::Missing,
        detail: format!(
            "Not guaranteed for this code host yet: {}.",
            names.join(", ")
        ),
    });
    let finished = assessment
        .requirements
        .iter()
        .any(|r| r.id == "execution" && r.state == RequirementState::Satisfied);
    if assessment.delivery == Delivery::Completed
        || (assessment.delivery == Delivery::Incomplete && finished)
    {
        assessment.delivery = Delivery::Unverified;
        assessment.reason =
            "The run finished, but its delivery cannot be verified on this code host yet.".into();
    }
    assessment
}

impl Delivery {
    /// The next step for a result that was capped by [`cap`]. Nothing proves that no
    /// write reached the code host, so the answer is never to start the work again.
    pub fn next_action_unproven(self) -> NextAction {
        match self.next_action(false) {
            NextAction::Requeue => NextAction::InspectRemote,
            other => other,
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
            ("baseBranch", json!("refs/heads/main")),
            ("baseBranch", json!("b".repeat(201))),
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

    /// #695: one evaluator for both code hosts. The rules and requirement states are
    /// the same; only the words differ. What GitLab's adapter does not guarantee yet
    /// lowers the result afterwards and is listed.
    #[test]
    fn the_same_evidence_is_judged_the_same_on_either_code_host() {
        use crate::guarantees::{
            adapter_guarantees, negotiate, required, ContractVersion, GoalKind, Guarantee,
            GuaranteeSet, WorkerGuarantees,
        };
        use crate::work::CodeHostKind::{Github, Gitlab};
        let checks = vec!["unit".to_string(), "build".to_string()];
        let goal = GoalRef::TestedChange {
            base_branch: "main",
            head_prefix: "orbit/",
            required_checks: &checks,
        };
        let policy: GithubCompletionPolicy = serde_json::from_value(change()).unwrap();
        assert_eq!(policy.goal(), goal);
        let run = |host, repository| {
            evaluate_goal(
                host,
                goal,
                repository,
                12,
                ExecutionStatus::Succeeded,
                &proven(),
            )
        };
        let github = run(Github, "acme/app");
        // The version 1 entry point is the same decision, word for word.
        assert_eq!(
            github,
            policy.evaluate("acme/app", 12, ExecutionStatus::Succeeded, &proven())
        );
        assert_eq!(github.delivery, Delivery::Completed);
        let gitlab = run(Gitlab, "acme/app");
        assert_eq!(gitlab.delivery, Delivery::Completed);
        assert!(gitlab.reason.contains("merge request is verified"));
        let states = |a: &Assessment| -> Vec<(String, RequirementState)> {
            a.requirements
                .iter()
                .map(|r| (r.id.clone(), r.state))
                .collect()
        };
        assert_eq!(states(&github), states(&gitlab));
        // Another project with the same number is another repository on GitLab too.
        let other = run(Gitlab, "acme/platform/app");
        assert_eq!(other.delivery, Delivery::Partial);
        assert_eq!(other.reason, "The merge request is in another repository.");
        let unconfirmed = evaluate_goal(
            Gitlab,
            GoalRef::ReadOnly,
            "acme/app",
            12,
            ExecutionStatus::Succeeded,
            &DeliveryEvidence {
                uncertain_write: true,
                ..Default::default()
            },
        );
        assert_eq!(unconfirmed.delivery, Delivery::Uncertain);
        assert_eq!(
            unconfirmed.reason,
            "A GitLab write has no confirmed result."
        );

        // The cap. A current worker for the code host, and what each adapter declares.
        let worker = |host: crate::work::CodeHostKind| WorkerGuarantees::of_this_build([host]);
        let missing = |host, version, provided: &GuaranteeSet| {
            negotiate(
                host,
                &required(version, GoalKind::TestedChange),
                provided,
                Some(&worker(host)),
            )
            .err()
            .map(|refusal| refusal.missing)
            .unwrap_or_default()
        };
        // GitHub, version 1: nothing is missing and the result is untouched.
        let none = missing(Github, ContractVersion::V1, &adapter_guarantees(Github));
        assert!(none.is_empty());
        assert_eq!(cap(github.clone(), &none), github);
        // GitLab declares nothing yet: complete evidence still cannot complete.
        let short = missing(Gitlab, ContractVersion::V2, &adapter_guarantees(Gitlab));
        assert!(!short.is_empty());
        let capped = cap(gitlab.clone(), &short);
        assert_eq!(capped.delivery, Delivery::Unverified);
        // Never started again on its own, with or without an observed write.
        assert!(!capped.delivery.may_retry(false));
        assert_eq!(
            capped.delivery.next_action(false),
            NextAction::InspectRemote
        );
        assert!(
            capped.reason.contains("cannot be verified"),
            "{}",
            capped.reason
        );
        let listed = capped.requirements.last().unwrap();
        assert_eq!(
            (listed.id.as_str(), listed.state),
            ("guarantees", RequirementState::Missing)
        );
        for name in ["frozen policy", "remote verification", "stable identity"] {
            assert!(listed.detail.contains(name), "{}", listed.detail);
        }
        assert!(
            !listed.detail.contains("check receipts"),
            "{}",
            listed.detail
        );
        // Nothing is started again on a result nobody can prove.
        assert_eq!(
            capped.delivery.next_action_unproven(),
            NextAction::InspectRemote
        );
        assert_eq!(
            Delivery::Rejected.next_action_unproven(),
            NextAction::ReviewRejection
        );
        // A result that is already short keeps its own state and reason.
        let short_already = cap(other.clone(), &short);
        assert_eq!(
            (short_already.delivery, &short_already.reason),
            (Delivery::Partial, &other.reason)
        );
        assert_eq!(
            short_already.requirements.len(),
            other.requirements.len() + 1
        );
        // A run that finished and has no evidence either way reads the same.
        let unproven = cap(
            evaluate_goal(
                Gitlab,
                GoalRef::ReadOnly,
                "acme/app",
                12,
                ExecutionStatus::Succeeded,
                &DeliveryEvidence {
                    result_recorded: true,
                    ..Default::default()
                },
            ),
            &short,
        );
        assert_eq!(unproven.delivery, Delivery::Unverified);
        assert!(unproven.reason.contains("cannot be verified"));
        // A run that failed keeps the reason it failed with.
        let failed = cap(
            evaluate_goal(
                Gitlab,
                GoalRef::ReadOnly,
                "acme/app",
                12,
                ExecutionStatus::Failed,
                &DeliveryEvidence::default(),
            ),
            &short,
        );
        assert_eq!(failed.reason, "The run ended as failed.");
        assert_eq!(failed.delivery, Delivery::Incomplete);
        assert_eq!(
            failed.delivery.next_action_unproven(),
            NextAction::InspectRemote
        );
        // The rule itself is not about GitLab: an adapter that guaranteed everything
        // would complete. Only a test can say so; `adapter_guarantees` does not.
        let all = GuaranteeSet::of(Guarantee::ALL);
        let none = missing(Gitlab, ContractVersion::V2, &all);
        assert!(none.is_empty());
        assert_eq!(cap(gitlab.clone(), &none).delivery, Delivery::Completed);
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

    /// #658: the reason and the per-requirement record come from the same pass as the
    /// result, and nothing short of every proof reports success.
    #[test]
    fn evaluation_names_the_requirement_that_decided() {
        use ExecutionStatus as Exit;
        use RequirementState::*;
        let policy: GithubCompletionPolicy = serde_json::from_value(change()).unwrap();
        let state = |a: &Assessment, id: &str| {
            a.requirements
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.state)
                .unwrap_or_else(|| panic!("{id} missing in {a:?}"))
        };
        let run = |facts: &DeliveryEvidence<'_>| {
            let a = policy.evaluate("acme/app", 12, Exit::Succeeded, facts);
            assert_eq!(
                a.delivery,
                policy.assess("acme/app", 12, Exit::Succeeded, facts)
            );
            assert!(!a.reason.is_empty());
            a
        };
        let done = run(&proven());
        assert_eq!(done.delivery, Delivery::Completed);
        assert!(
            done.requirements.iter().all(|r| r.state == Satisfied),
            "{done:?}"
        );
        for id in [
            "execution",
            "approved_revision",
            "check:unit",
            "check:build",
            "push",
            "pull_request",
            "issue_link",
            "write_accounting",
        ] {
            assert_eq!(state(&done, id), Satisfied);
        }

        let mut facts = proven();
        facts.checks.remove(1);
        let a = run(&facts);
        assert_eq!(
            (a.delivery, state(&a, "check:build")),
            (Delivery::Partial, Missing)
        );
        assert!(a.reason.contains("build"), "{}", a.reason);

        let mut facts = proven();
        facts.checks[0].passed = false;
        let a = run(&facts);
        assert_eq!(
            (a.delivery, state(&a, "check:unit")),
            (Delivery::ValidationFailed, Failed)
        );
        assert_eq!(state(&a, "pull_request"), NotChecked);

        let mut facts = proven();
        facts.pull.as_mut().unwrap().linked_issue = 13;
        let a = run(&facts);
        assert_eq!(
            (a.delivery, state(&a, "issue_link")),
            (Delivery::Partial, Failed)
        );
        assert_eq!(state(&a, "pull_request"), Satisfied);

        let mut facts = proven();
        facts.pull.as_mut().unwrap().sha = "f123456789abcdef0123456789abcdef01234567";
        let a = run(&facts);
        assert_eq!(
            (a.delivery, state(&a, "pull_request")),
            (Delivery::Partial, Failed)
        );

        // No confirmed pull request: pending while a read is still scheduled, a
        // shortfall with the verifier's reason once it is not.
        let mut facts = proven();
        facts.pull = None;
        facts.pull_note = Some("The pull request closes another issue.");
        facts.remote_unread = true;
        assert_eq!(run(&facts).delivery, Delivery::Pending);
        facts.remote_unread = false;
        let a = run(&facts);
        assert_eq!(
            (a.delivery, state(&a, "pull_request")),
            (Delivery::Partial, Missing)
        );
        assert!(a.reason.contains("closes another issue"));

        let mut facts = proven();
        facts.uncertain_write = true;
        let a = policy.evaluate("acme/app", 12, Exit::Cancelled, &facts);
        assert_eq!(
            (a.delivery, state(&a, "write_accounting")),
            (Delivery::Uncertain, Failed)
        );
    }

    #[test]
    fn a_result_that_falls_short_shows_the_error_of_the_run() {
        use Delivery::*;
        for (result, short) in [
            (Incomplete, true),
            (Partial, true),
            (Completed, false),
            (Uncertain, false),
            (ValidationFailed, false),
            (Rejected, false),
            (Cancelled, false),
        ] {
            assert_eq!(result.falls_short(), short, "{result:?}");
        }
    }

    #[test]
    fn only_work_that_never_wrote_is_retried_and_every_result_has_a_next_step() {
        use Delivery::*;
        for d in [
            Pending,
            Incomplete,
            Partial,
            ValidationFailed,
            Rejected,
            Cancelled,
            Uncertain,
            Completed,
        ] {
            assert_eq!(Delivery::parse(d.as_str()), Some(d));
            assert_eq!(d.may_retry(false), d == Incomplete);
            assert!(!d.may_retry(true));
            for wrote in [false, true] {
                assert_eq!(d.next_action(wrote) == NextAction::None, d == Completed);
                // Starting again is only ever offered when nothing reached GitHub.
                assert!(
                    !(wrote && d.next_action(wrote) == NextAction::Requeue),
                    "{d:?}"
                );
            }
        }
        assert_eq!(Uncertain.next_action(true), NextAction::ReconcileWrites);
        assert_eq!(Partial.next_action(false).as_str(), "inspect_remote");
        assert_eq!(Cancelled.next_action(false), NextAction::Requeue);
        assert_eq!(Cancelled.next_action(true), NextAction::InspectRemote);
        assert_eq!(Rejected.next_action(true), NextAction::InspectRemote);
        assert_eq!(Rejected.next_action(false), NextAction::ReviewRejection);
    }
}
