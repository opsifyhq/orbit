//! Recovering a queue item whose last attempt wrote to GitHub (#663, ADR 0019).
//!
//! One rule decides which actions apply and says why the others do not. The API
//! enforces it on every route that starts work and returns it to the web app, so both
//! always agree.
use serde::{Deserialize, Serialize};

/// Why new work on an item is held back until an operator resolves the last attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryHold {
    /// The last attempt wrote to GitHub and did not complete. Another attempt could
    /// push over that work or open a second pull request.
    WriteAttempted,
    /// A write was sent and its result is not known.
    WriteUnconfirmed,
}

impl RecoveryHold {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WriteAttempted => "write_attempted",
            Self::WriteUnconfirmed => "write_unconfirmed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "write_attempted" => Some(Self::WriteAttempted),
            "write_unconfirmed" => Some(Self::WriteUnconfirmed),
            _ => None,
        }
    }

    /// The hold a finished attempt leaves. A completed delivery and an attempt that
    /// never wrote leave none.
    pub fn after(completed: bool, writes: usize, unconfirmed: usize) -> Option<Self> {
        if completed || writes == 0 {
            None
        } else if unconfirmed > 0 {
            Some(Self::WriteUnconfirmed)
        } else {
            Some(Self::WriteAttempted)
        }
    }

    /// The message of a refused start, the same on every route.
    pub fn refusal(self) -> &'static str {
        match self {
            Self::WriteAttempted => {
                "the last attempt wrote to GitHub and did not complete; resolve it in the \
                 item's recovery view before starting new work"
            }
            Self::WriteUnconfirmed => {
                "a GitHub write of the last attempt has no confirmed result; resolve it in \
                 the item's recovery view before starting new work"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    /// Read GitHub again. Changes nothing.
    Refresh,
    /// Write the outstanding issue comment and labels. Starts no work.
    Sync,
    /// Accept the pull request that exists as this task's delivery.
    Reconcile,
    /// Record that GitHub holds nothing of the last attempt, which allows new work.
    ResolveAbsence,
    /// Start a run for the item now.
    Run,
    /// Queue another attempt. Uses one of the item's attempts.
    Retry,
    /// Queue the item again without using an attempt.
    Requeue,
}

/// Whether an action applies, and why or why not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionState {
    pub action: RecoveryAction,
    pub allowed: bool,
    /// What the action does when allowed, or why it does not apply.
    pub detail: String,
}

/// What the rule looks at.
#[derive(Debug, Clone, Copy)]
pub struct RecoveryFacts<'a> {
    /// The queue item's status.
    pub status: &'a str,
    pub attempts: i32,
    pub max_attempts: i32,
    pub hold: Option<RecoveryHold>,
    /// The item has an attempt to look at.
    pub has_run: bool,
    /// An execution of the last attempt is still stopping.
    pub previous_run_live: bool,
    /// A comment or label operation is not synchronized.
    pub sync_outstanding: bool,
    /// The last attempt can be compared with GitHub: it ran under a completion
    /// policy and its connection still exists and is still shared with the team.
    pub verifiable: bool,
    /// The attempt belongs to a provider whose remote this rule can compare: today
    /// a GitHub item under a completion policy. Without it Refresh, Reconcile and
    /// ResolveAbsence are not listed at all, so a GitLab or generic item is never
    /// offered a GitHub action (#702 adds GitLab).
    pub remote_recovery: bool,
}

pub fn actions(facts: &RecoveryFacts<'_>) -> Vec<ActionState> {
    use RecoveryAction::*;
    let state = |action, refused: Option<String>, does: String| ActionState {
        action,
        allowed: refused.is_none(),
        detail: refused.unwrap_or(does),
    };
    let unverifiable = || {
        "GitHub cannot be read for this attempt: it ran without a completion policy, or its \
         connection was removed or is no longer shared with the team."
            .to_string()
    };
    let no_attempt = || "The item has no finished attempt.".to_string();
    let running = facts.status == "running";
    // What blocks every start of new work.
    let blocked = if running {
        Some("The item is running. Cancel it first.".to_string())
    } else if facts.previous_run_live {
        Some("The previous attempt is still stopping.".to_string())
    } else {
        facts.hold.map(|hold| match hold {
            RecoveryHold::WriteAttempted => {
                "The last attempt wrote to GitHub and did not complete. Reconcile the pull \
                 request or confirm that nothing is there first."
                    .to_string()
            }
            RecoveryHold::WriteUnconfirmed => {
                "A write of the last attempt has no confirmed result. Reconcile the pull \
                 request or confirm that nothing is there first."
                    .to_string()
            }
        })
    };
    let resolve = || {
        if facts.hold.is_none() {
            Some("Nothing of the last attempt is unresolved.".to_string())
        } else if running || facts.previous_run_live {
            blocked.clone()
        } else if !facts.verifiable {
            Some(unverifiable())
        } else {
            None
        }
    };
    let mut listed = vec![
        state(
            Refresh,
            if !facts.has_run || running {
                Some(no_attempt())
            } else if !facts.verifiable {
                Some(unverifiable())
            } else {
                None
            },
            "Reads GitHub again and updates what is shown here. Changes nothing.".into(),
        ),
        state(
            Sync,
            (!facts.sync_outstanding)
                .then(|| "The issue's comment and labels need nothing.".to_string()),
            "Writes the missing issue comment and labels. Starts no run and uses no attempt."
                .into(),
        ),
        state(
            Reconcile,
            resolve(),
            "Reads GitHub and, when the attempt's pull request is there with the authorized \
             commit and its checks, accepts it as this task's delivery. Starts no run."
                .into(),
        ),
        state(
            ResolveAbsence,
            resolve(),
            "Reads GitHub and, when the attempt's branch is gone and no pull request of it \
             is open or merged, records that. New work is allowed afterwards."
                .into(),
        ),
        state(
            Run,
            blocked.clone().or_else(|| {
                (!matches!(facts.status, "pending" | "failed"))
                    .then(|| "Only pending or failed items can be started.".to_string())
            }),
            "Starts a new run for this item now.".into(),
        ),
        state(
            Retry,
            blocked.clone().or_else(|| {
                if !matches!(facts.status, "failed" | "cancelled") {
                    Some("Only failed or cancelled items can be retried.".to_string())
                } else if facts.attempts >= facts.max_attempts {
                    Some(format!(
                        "All {} retries are used. Requeue does not count retries.",
                        facts.max_attempts
                    ))
                } else {
                    None
                }
            }),
            format!(
                "Queues the item for a new run and counts one retry ({} of {} used so far). \
                 The new run pushes its own branch and opens its own pull request.",
                facts.attempts, facts.max_attempts
            ),
        ),
        state(
            Requeue,
            blocked.or_else(|| {
                (!matches!(facts.status, "pending" | "failed" | "cancelled"))
                    .then(|| "Only pending, failed or cancelled items can be requeued.".to_string())
            }),
            format!(
                "Queues the item for a new run without counting a retry ({} of {} used).",
                facts.attempts, facts.max_attempts
            ),
        ),
    ];
    if !facts.remote_recovery {
        listed.retain(|state| !matches!(state.action, Refresh | Reconcile | ResolveAbsence));
    }
    listed
}

/// Whether one action applies, with the refusal as the error.
pub fn check(facts: &RecoveryFacts<'_>, action: RecoveryAction) -> Result<(), String> {
    let Some(state) = actions(facts)
        .into_iter()
        .find(|state| state.action == action)
    else {
        return Err(
            "This action exists only for GitHub items that ran under a completion policy."
                .to_string(),
        );
    };
    if state.allowed {
        Ok(())
    } else {
        Err(state.detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RecoveryAction::*;

    fn facts(status: &'static str) -> RecoveryFacts<'static> {
        RecoveryFacts {
            status,
            attempts: 1,
            max_attempts: 3,
            hold: None,
            has_run: true,
            previous_run_live: false,
            sync_outstanding: false,
            verifiable: true,
            remote_recovery: true,
        }
    }

    /// The matrix #702 reuses: for another provider, or none, the remote actions do
    /// not exist, whatever else is true, and the start rules are unchanged.
    #[test]
    fn remote_actions_exist_only_for_a_comparable_provider() {
        for status in ["pending", "running", "failed", "cancelled", "succeeded"] {
            for hold in [
                None,
                Some(RecoveryHold::WriteAttempted),
                Some(RecoveryHold::WriteUnconfirmed),
            ] {
                for verifiable in [false, true] {
                    let with = RecoveryFacts {
                        hold,
                        verifiable,
                        ..facts(status)
                    };
                    let without = RecoveryFacts {
                        remote_recovery: false,
                        ..with
                    };
                    let listed: Vec<_> = actions(&without).into_iter().map(|s| s.action).collect();
                    assert_eq!(listed, vec![Sync, Run, Retry, Requeue]);
                    for action in [Refresh, Reconcile, ResolveAbsence] {
                        assert!(check(&without, action)
                            .unwrap_err()
                            .contains("only for GitHub"));
                    }
                    for action in [Sync, Run, Retry, Requeue] {
                        assert_eq!(check(&without, action), check(&with, action));
                    }
                }
            }
        }
    }

    fn allowed(facts: &RecoveryFacts<'_>) -> Vec<RecoveryAction> {
        actions(facts)
            .into_iter()
            .filter(|state| state.allowed)
            .map(|state| state.action)
            .collect()
    }

    #[test]
    fn a_hold_leaves_only_reading_and_resolving() {
        for hold in [RecoveryHold::WriteAttempted, RecoveryHold::WriteUnconfirmed] {
            for status in ["failed", "cancelled", "pending"] {
                let held = RecoveryFacts {
                    hold: Some(hold),
                    sync_outstanding: true,
                    ..facts(status)
                };
                assert_eq!(
                    allowed(&held),
                    vec![Refresh, Sync, Reconcile, ResolveAbsence],
                    "{status}"
                );
                for start in [Run, Retry, Requeue] {
                    assert!(check(&held, start).unwrap_err().contains("first"));
                }
            }
        }
    }

    #[test]
    fn without_a_hold_the_earlier_rules_apply() {
        assert_eq!(
            allowed(&facts("failed")),
            vec![Refresh, Run, Retry, Requeue]
        );
        assert_eq!(allowed(&facts("cancelled")), vec![Refresh, Retry, Requeue]);
        assert_eq!(
            allowed(&RecoveryFacts {
                has_run: false,
                ..facts("pending")
            }),
            vec![Run, Requeue]
        );
        assert_eq!(allowed(&facts("succeeded")), vec![Refresh]);
        let used = RecoveryFacts {
            attempts: 3,
            ..facts("failed")
        };
        assert_eq!(allowed(&used), vec![Refresh, Run, Requeue]);
        assert!(check(&used, Retry).unwrap_err().contains("All 3 retries"));
        let retry = actions(&facts("failed"))
            .into_iter()
            .find(|s| s.action == Retry)
            .unwrap();
        assert!(retry.detail.contains("1 of 3 used"));
    }

    #[test]
    fn running_live_and_unverifiable_attempts_refuse_with_a_reason() {
        let running = RecoveryFacts {
            hold: Some(RecoveryHold::WriteAttempted),
            ..facts("running")
        };
        assert_eq!(allowed(&running), vec![]);
        let live = RecoveryFacts {
            previous_run_live: true,
            ..facts("cancelled")
        };
        assert_eq!(allowed(&live), vec![Refresh]);
        // A removed connection: nothing can be verified, so nothing is resolved and
        // nothing starts. Only an issue repair, if any, would remain.
        let gone = RecoveryFacts {
            hold: Some(RecoveryHold::WriteUnconfirmed),
            verifiable: false,
            ..facts("failed")
        };
        assert_eq!(allowed(&gone), vec![]);
        assert!(check(&gone, Reconcile)
            .unwrap_err()
            .contains("cannot be read"));
    }

    #[test]
    fn only_an_incomplete_attempt_that_wrote_leaves_a_hold() {
        assert_eq!(RecoveryHold::after(true, 3, 1), None);
        assert_eq!(RecoveryHold::after(false, 0, 0), None);
        assert_eq!(
            RecoveryHold::after(false, 2, 0),
            Some(RecoveryHold::WriteAttempted)
        );
        assert_eq!(
            RecoveryHold::after(false, 2, 1),
            Some(RecoveryHold::WriteUnconfirmed)
        );
        for hold in [RecoveryHold::WriteAttempted, RecoveryHold::WriteUnconfirmed] {
            assert_eq!(RecoveryHold::parse(hold.as_str()), Some(hold));
        }
    }
}
