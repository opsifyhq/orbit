//! Recovering a queue item whose last attempt wrote to its code host (#663, #702,
//! ADR 0019).
//!
//! One rule decides which actions apply and says why the others do not. The API
//! enforces it on every route that starts work and returns it to the web app, so both
//! always agree. The rule names no provider: it takes the code host as a fact and
//! uses its name and its word for a change request in what it says.
use serde::{Deserialize, Serialize};

use crate::work::CodeHostKind;

/// Why new work on an item is held back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryHold {
    /// The last attempt wrote to the code host and did not complete. Another attempt
    /// could push over that work or open a second change request.
    WriteAttempted,
    /// A write was sent and its result is not known.
    WriteUnconfirmed,
    /// A write was approved and handed to a worker that recorded nothing about it
    /// (a worker from before write receipts). What it wrote, and where, is unknown.
    WriteUnrecorded,
    /// An operator closed the last attempt without a verification by ORBIT. The item
    /// is not started again unless the code host later shows that nothing is there.
    OperatorClosed,
}

impl RecoveryHold {
    pub const ALL: [Self; 4] = [
        Self::WriteAttempted,
        Self::WriteUnconfirmed,
        Self::WriteUnrecorded,
        Self::OperatorClosed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::WriteAttempted => "write_attempted",
            Self::WriteUnconfirmed => "write_unconfirmed",
            Self::WriteUnrecorded => "write_unrecorded",
            Self::OperatorClosed => "operator_closed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|hold| hold.as_str() == value)
    }

    /// The hold a finished attempt leaves. A completed delivery and an attempt that
    /// never wrote leave none. `unrecorded` counts writes that were approved and
    /// handed out without a receipt.
    pub fn after(
        completed: bool,
        writes: usize,
        unconfirmed: usize,
        unrecorded: usize,
    ) -> Option<Self> {
        if completed {
            None
        } else if unconfirmed > 0 {
            Some(Self::WriteUnconfirmed)
        } else if unrecorded > 0 {
            Some(Self::WriteUnrecorded)
        } else if writes > 0 {
            Some(Self::WriteAttempted)
        } else {
            None
        }
    }

    /// The message of a refused start, the same on every route. `host` is the code
    /// host of the held attempt, when it is known.
    pub fn refusal(self, host: Option<CodeHostKind>) -> String {
        let name = host.map(host_name).unwrap_or("the code host");
        match self {
            Self::WriteAttempted => format!(
                "the last attempt wrote to {name} and did not complete; resolve it in the \
                 item's recovery view before starting new work"
            ),
            Self::WriteUnconfirmed => format!(
                "a {} write of the last attempt has no confirmed result; resolve it in \
                 the item's recovery view before starting new work",
                host.map(host_name).unwrap_or("code host")
            ),
            Self::WriteUnrecorded => format!(
                "a write to {name} was approved for the last attempt and its worker \
                 recorded nothing about it; see the item's recovery view"
            ),
            Self::OperatorClosed => format!(
                "an operator closed the last attempt without a verification of what it left \
                 on {name}; the item is not started again (see its recovery view)"
            ),
        }
    }
}

/// The code host's name, as people write it.
pub fn host_name(host: CodeHostKind) -> &'static str {
    match host {
        CodeHostKind::Github => "GitHub",
        CodeHostKind::Gitlab => "GitLab",
    }
}

/// The code host's word for a change request.
pub fn change_request_noun(host: CodeHostKind) -> &'static str {
    match host {
        CodeHostKind::Github => "pull request",
        CodeHostKind::Gitlab => "merge request",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    /// Read the code host again. Changes nothing.
    Refresh,
    /// Write the outstanding issue comment and labels. Starts no work.
    Sync,
    /// Accept the change request that exists as this task's delivery.
    Reconcile,
    /// Record that the code host holds nothing of the last attempt, which allows new
    /// work.
    ResolveAbsence,
    /// Record that the attempt was dealt with outside ORBIT. Verifies nothing, writes
    /// nothing and allows no new work.
    Close,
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
    /// The last attempt can be compared with its code host: it ran under a completion
    /// policy and its connection still exists and is still shared with the team.
    pub verifiable: bool,
    /// The code host whose remote this attempt can be compared with: an attempt
    /// under a completion policy on GitHub or GitLab. Without it Refresh, Reconcile,
    /// ResolveAbsence and Close are not listed at all, and no item is ever offered
    /// another code host's action.
    pub host: Option<CodeHostKind>,
    /// Why no change request of this attempt can be accepted as its delivery,
    /// whatever the code host shows: ORBIT cannot verify a delivery there yet.
    pub cannot_complete: Option<&'a str>,
    /// The caller may close an attempt without verification.
    pub may_close: bool,
    /// A write of the attempt was approved and handed out without any record. What
    /// it wrote is unknown, so no read of the code host can show that nothing is
    /// there, whatever the hold is by now.
    pub unrecorded: bool,
}

pub fn actions(facts: &RecoveryFacts<'_>) -> Vec<ActionState> {
    use RecoveryAction::*;
    let state = |action, refused: Option<String>, does: String| ActionState {
        action,
        allowed: refused.is_none(),
        detail: refused.unwrap_or(does),
    };
    let name = facts.host.map(host_name).unwrap_or("The code host");
    let noun = facts
        .host
        .map(change_request_noun)
        .unwrap_or("change request");
    let unverifiable = || {
        format!(
            "{name} cannot be read for this attempt: it ran without a completion policy, or its \
             connection was removed or is no longer shared with the team."
        )
    };
    let no_attempt = || "The item has no finished attempt.".to_string();
    let running = facts.status == "running";
    let closed = facts.hold == Some(RecoveryHold::OperatorClosed);
    let unrecorded = facts.unrecorded || facts.hold == Some(RecoveryHold::WriteUnrecorded);
    // What blocks every start of new work.
    let blocked = if running {
        Some("The item is running. Cancel it first.".to_string())
    } else if facts.previous_run_live {
        Some("The previous attempt is still stopping.".to_string())
    } else {
        facts.hold.map(|hold| match hold {
            RecoveryHold::WriteAttempted => format!(
                "The last attempt wrote to {name} and did not complete. Reconcile the {noun} \
                 or confirm that nothing is there first."
            ),
            RecoveryHold::WriteUnconfirmed => format!(
                "A write of the last attempt has no confirmed result. Reconcile the {noun} \
                 or confirm that nothing is there first."
            ),
            RecoveryHold::WriteUnrecorded => format!(
                "A write to {name} was approved for the last attempt, and its worker recorded \
                 nothing about it. Look at the repository yourself first, then close the \
                 attempt."
            ),
            RecoveryHold::OperatorClosed => format!(
                "An operator closed the last attempt without a verification. ORBIT does not \
                 start this item again unless {name} shows that nothing of the attempt is \
                 there first."
            ),
        })
    };
    // What refuses every resolution, whatever its kind.
    let unresolved = || {
        if facts.hold.is_none() {
            Some("Nothing of the last attempt is unresolved.".to_string())
        } else if running || facts.previous_run_live {
            blocked.clone()
        } else {
            None
        }
    };
    // The two resolutions that rest on a fresh read of the code host.
    let resolve = || {
        unresolved().or_else(|| {
            if unrecorded {
                Some(format!(
                    "The worker recorded neither a branch nor a {noun} for its write, so there \
                     is nothing ORBIT could look for on {name}."
                ))
            } else if !facts.verifiable {
                Some(unverifiable())
            } else {
                None
            }
        })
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
            format!("Reads {name} again and updates what is shown here. Changes nothing."),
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
            if closed {
                Some("The attempt was closed by an operator.".to_string())
            } else {
                resolve().or_else(|| facts.cannot_complete.map(str::to_owned))
            },
            format!(
                "Reads {name} and, when the attempt's {noun} is there with the authorized \
                 commit and its checks, accepts it as this task's delivery. Starts no run."
            ),
        ),
        state(
            ResolveAbsence,
            resolve(),
            format!(
                "Reads {name} and, when the attempt's branch is gone and no {noun} of it \
                 is open or merged, records that. New work is allowed afterwards."
            ),
        ),
        state(
            Close,
            if closed {
                Some("The attempt was closed by an operator.".to_string())
            } else {
                unresolved().or_else(|| {
                    (!facts.may_close).then(|| {
                        "Closing an attempt without a verification needs manage access to \
                         the team."
                            .to_string()
                    })
                })
            },
            format!(
                "Records that you dealt with what the attempt left on {name} yourself. ORBIT \
                 verifies nothing, writes nothing to {name} and does not start this item \
                 again."
            ),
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
                 The new run pushes its own branch and opens its own {noun}.",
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
    if facts.host.is_none() {
        listed
            .retain(|state| !matches!(state.action, Refresh | Reconcile | ResolveAbsence | Close));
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
            "This action exists only for items that ran under a completion policy on GitHub \
             or GitLab."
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
    use CodeHostKind::{Github, Gitlab};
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
            host: Some(Github),
            cannot_complete: None,
            may_close: true,
            unrecorded: false,
        }
    }

    const WRITES: [RecoveryHold; 2] =
        [RecoveryHold::WriteAttempted, RecoveryHold::WriteUnconfirmed];

    /// For an attempt no code host can be compared with, the remote actions do not
    /// exist, whatever else is true, and the start rules are unchanged.
    #[test]
    fn remote_actions_exist_only_for_a_comparable_code_host() {
        for status in ["pending", "running", "failed", "cancelled", "succeeded"] {
            for hold in [None].into_iter().chain(RecoveryHold::ALL.map(Some)) {
                for verifiable in [false, true] {
                    for host in [Github, Gitlab] {
                        let with = RecoveryFacts {
                            hold,
                            verifiable,
                            host: Some(host),
                            ..facts(status)
                        };
                        let without = RecoveryFacts { host: None, ..with };
                        let listed: Vec<_> =
                            actions(&without).into_iter().map(|s| s.action).collect();
                        assert_eq!(listed, vec![Sync, Run, Retry, Requeue]);
                        for action in [Refresh, Reconcile, ResolveAbsence, Close] {
                            assert!(check(&without, action)
                                .unwrap_err()
                                .contains("only for items that ran under a completion policy"));
                        }
                        for action in [Sync, Run, Retry, Requeue] {
                            assert_eq!(
                                check(&without, action).is_ok(),
                                check(&with, action).is_ok()
                            );
                        }
                    }
                }
            }
        }
    }

    /// Every sentence names the attempt's own code host and its word for a change
    /// request, and never the other's.
    #[test]
    fn an_item_is_never_told_about_another_code_host() {
        for (host, own, other) in [
            (
                Github,
                ["GitHub", "pull request"],
                ["GitLab", "merge request"],
            ),
            (
                Gitlab,
                ["GitLab", "merge request"],
                ["GitHub", "pull request"],
            ),
        ] {
            for status in ["pending", "running", "failed", "cancelled", "succeeded"] {
                for hold in [None].into_iter().chain(RecoveryHold::ALL.map(Some)) {
                    for (verifiable, live, may_close) in [
                        (true, false, true),
                        (false, false, true),
                        (true, true, false),
                    ] {
                        let facts = RecoveryFacts {
                            hold,
                            verifiable,
                            previous_run_live: live,
                            may_close,
                            host: Some(host),
                            ..facts(status)
                        };
                        let said: Vec<String> = actions(&facts)
                            .into_iter()
                            .map(|state| state.detail)
                            .chain(hold.map(|hold| hold.refusal(Some(host))))
                            .collect();
                        for sentence in &said {
                            for word in other {
                                assert!(!sentence.contains(word), "{host:?}: {sentence}");
                            }
                        }
                        // A held attempt at rest is told about its own code host.
                        if hold.is_some() && status == "failed" && !live {
                            assert!(said.iter().any(|sentence| sentence.contains(own[0])));
                        }
                    }
                }
            }
        }
        // Without a known code host a refusal names none.
        for hold in RecoveryHold::ALL {
            let said = hold.refusal(None);
            assert!(
                !said.contains("GitHub") && !said.contains("GitLab"),
                "{said}"
            );
        }
    }

    /// The wording GitHub items had before #702, unchanged.
    #[test]
    fn github_wording_is_what_it_was() {
        assert_eq!(
            RecoveryHold::WriteAttempted.refusal(Some(Github)),
            "the last attempt wrote to GitHub and did not complete; resolve it in the \
             item's recovery view before starting new work"
        );
        assert_eq!(
            RecoveryHold::WriteUnconfirmed.refusal(Some(Github)),
            "a GitHub write of the last attempt has no confirmed result; resolve it in \
             the item's recovery view before starting new work"
        );
        let held = RecoveryFacts {
            hold: Some(RecoveryHold::WriteAttempted),
            ..facts("failed")
        };
        let detail = |action| {
            actions(&held)
                .into_iter()
                .find(|state| state.action == action)
                .unwrap()
                .detail
        };
        assert_eq!(
            detail(Run),
            "The last attempt wrote to GitHub and did not complete. Reconcile the pull \
             request or confirm that nothing is there first."
        );
        assert_eq!(
            detail(Reconcile),
            "Reads GitHub and, when the attempt's pull request is there with the authorized \
             commit and its checks, accepts it as this task's delivery. Starts no run."
        );
        assert_eq!(
            detail(ResolveAbsence),
            "Reads GitHub and, when the attempt's branch is gone and no pull request of it \
             is open or merged, records that. New work is allowed afterwards."
        );
        assert_eq!(
            detail(Refresh),
            "Reads GitHub again and updates what is shown here. Changes nothing."
        );
        let gone = RecoveryFacts {
            verifiable: false,
            ..held
        };
        assert_eq!(
            check(&gone, Reconcile).unwrap_err(),
            "GitHub cannot be read for this attempt: it ran without a completion policy, or its \
             connection was removed or is no longer shared with the team."
        );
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
        for host in [Github, Gitlab] {
            for hold in WRITES {
                for status in ["failed", "cancelled", "pending"] {
                    let held = RecoveryFacts {
                        hold: Some(hold),
                        sync_outstanding: true,
                        host: Some(host),
                        ..facts(status)
                    };
                    assert_eq!(
                        allowed(&held),
                        vec![Refresh, Sync, Reconcile, ResolveAbsence, Close],
                        "{status}"
                    );
                    for start in [Run, Retry, Requeue] {
                        assert!(check(&held, start).unwrap_err().contains("first"));
                    }
                }
            }
        }
    }

    /// Where ORBIT cannot verify a delivery, no change request is accepted as one.
    /// Reading, the issue repair, a verified absence and closing remain.
    #[test]
    fn nothing_is_accepted_as_a_delivery_where_none_can_be_verified() {
        let reason = "ORBIT cannot verify a delivery on GitLab yet.";
        let held = RecoveryFacts {
            hold: Some(RecoveryHold::WriteAttempted),
            host: Some(Gitlab),
            cannot_complete: Some(reason),
            ..facts("failed")
        };
        assert_eq!(allowed(&held), vec![Refresh, ResolveAbsence, Close]);
        assert_eq!(check(&held, Reconcile).unwrap_err(), reason);
    }

    /// A write nobody recorded cannot be looked for. Only a person can say what
    /// became of it, and that starts nothing.
    #[test]
    fn an_unrecorded_write_can_only_be_closed_by_a_person() {
        for host in [Github, Gitlab] {
            let held = RecoveryFacts {
                hold: Some(RecoveryHold::WriteUnrecorded),
                host: Some(host),
                ..facts("failed")
            };
            assert_eq!(allowed(&held), vec![Refresh, Close]);
            for action in [Reconcile, ResolveAbsence] {
                assert!(check(&held, action)
                    .unwrap_err()
                    .contains("nothing ORBIT could look for"));
            }
            for start in [Run, Retry, Requeue] {
                assert!(check(&held, start)
                    .unwrap_err()
                    .contains("recorded nothing about it"));
            }
            // Closing it does not make the write known: no absence can follow.
            let closed = RecoveryFacts {
                hold: Some(RecoveryHold::OperatorClosed),
                unrecorded: true,
                ..held
            };
            assert_eq!(allowed(&closed), vec![Refresh]);
            assert!(check(&closed, ResolveAbsence)
                .unwrap_err()
                .contains("nothing ORBIT could look for"));
        }
    }

    /// Closing verifies nothing, so it opens nothing: every start stays refused. Only
    /// a verified absence allows new work afterwards.
    #[test]
    fn a_closed_attempt_starts_nothing_without_a_verified_absence() {
        for host in [Github, Gitlab] {
            for status in ["failed", "cancelled", "pending"] {
                let closed = RecoveryFacts {
                    hold: Some(RecoveryHold::OperatorClosed),
                    sync_outstanding: true,
                    host: Some(host),
                    ..facts(status)
                };
                assert_eq!(allowed(&closed), vec![Refresh, Sync, ResolveAbsence]);
                for start in [Run, Retry, Requeue] {
                    assert!(check(&closed, start)
                        .unwrap_err()
                        .contains("does not start this item again"));
                }
                for action in [Reconcile, Close] {
                    assert!(check(&closed, action)
                        .unwrap_err()
                        .contains("closed by an operator"));
                }
                // With nothing to read, nothing is left to do.
                let unreadable = RecoveryFacts {
                    verifiable: false,
                    sync_outstanding: false,
                    ..closed
                };
                assert_eq!(allowed(&unreadable), vec![]);
            }
        }
    }

    /// Closing needs no readable code host: it is the one action left when the
    /// connection is gone. It needs the right to close, and an attempt at rest.
    #[test]
    fn closing_needs_the_right_and_an_attempt_at_rest() {
        let gone = RecoveryFacts {
            hold: Some(RecoveryHold::WriteUnconfirmed),
            verifiable: false,
            ..facts("failed")
        };
        assert_eq!(allowed(&gone), vec![Close]);
        let without = RecoveryFacts {
            may_close: false,
            ..gone
        };
        assert_eq!(allowed(&without), vec![]);
        assert!(check(&without, Close)
            .unwrap_err()
            .contains("manage access"));
        for facts in [
            RecoveryFacts {
                hold: Some(RecoveryHold::WriteAttempted),
                ..facts("running")
            },
            RecoveryFacts {
                hold: Some(RecoveryHold::WriteAttempted),
                previous_run_live: true,
                ..facts("cancelled")
            },
            facts("failed"),
        ] {
            assert!(check(&facts, Close).is_err());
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
        // A removed connection: nothing can be verified, so nothing is resolved from
        // a read and nothing starts.
        let gone = RecoveryFacts {
            hold: Some(RecoveryHold::WriteUnconfirmed),
            verifiable: false,
            may_close: false,
            ..facts("failed")
        };
        assert_eq!(allowed(&gone), vec![]);
        assert!(check(&gone, Reconcile)
            .unwrap_err()
            .contains("cannot be read"));
    }

    #[test]
    fn only_an_incomplete_attempt_that_wrote_leaves_a_hold() {
        assert_eq!(RecoveryHold::after(true, 3, 1, 1), None);
        assert_eq!(RecoveryHold::after(false, 0, 0, 0), None);
        assert_eq!(
            RecoveryHold::after(false, 2, 0, 0),
            Some(RecoveryHold::WriteAttempted)
        );
        assert_eq!(
            RecoveryHold::after(false, 2, 1, 0),
            Some(RecoveryHold::WriteUnconfirmed)
        );
        // Nothing recorded at all, or something recorded next to it: unknown either way.
        assert_eq!(
            RecoveryHold::after(false, 0, 0, 1),
            Some(RecoveryHold::WriteUnrecorded)
        );
        assert_eq!(
            RecoveryHold::after(false, 2, 0, 1),
            Some(RecoveryHold::WriteUnrecorded)
        );
        for hold in RecoveryHold::ALL {
            assert_eq!(RecoveryHold::parse(hold.as_str()), Some(hold));
        }
        assert_eq!(RecoveryHold::parse("other"), None);
    }
}
