//! Synchronizing a finished run's outcome to its source issue (#662, #701, ADR 0019).
//!
//! The delivery result says what the run achieved. This says whether the issue shows
//! it yet. One record per run and operation, so a comment and the labels are retried,
//! reported and repaired independently, and never by running the work again. The
//! rules here are the same for every code host; the requests are the adapter's.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncOperation {
    /// The completion comment: an issue comment on GitHub, a note on GitLab.
    Comment,
    /// Claim, done, failed and ready labels.
    Labels,
}

impl SyncOperation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::Labels => "labels",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
    /// Not written yet, or a retry is scheduled.
    Pending,
    /// The issue shows the expected state: the code host's answer or a read says so.
    Synchronized,
    /// Automatic retries stopped and nothing was written by the last attempt.
    Failed,
    /// A write was sent and its result could not be established, or the issue shows
    /// this run's marker in a comment ORBIT cannot take for its own. Look at the issue.
    NeedsReview,
}

impl SyncState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Synchronized => "synchronized",
            Self::Failed => "failed",
            Self::NeedsReview => "needs_review",
        }
    }

    /// The state to show for several operations: the one that most needs attention.
    pub fn worst(states: impl IntoIterator<Item = Self>) -> Option<Self> {
        let rank = |s: &Self| match s {
            Self::NeedsReview => 3,
            Self::Failed => 2,
            Self::Pending => 1,
            Self::Synchronized => 0,
        };
        states.into_iter().max_by_key(rank)
    }
}

/// One operation's progress, as the API returns it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IssueSync {
    pub team_run_id: Uuid,
    pub operation: SyncOperation,
    /// The outcome being shown: `done`, `failed`, `retry` or `cancelled`.
    pub outcome: String,
    pub repository: String,
    pub issue: u64,
    pub state: SyncState,
    pub attempts: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_at: Option<DateTime<Utc>>,
    /// Next automatic attempt. Absent once synchronized or when retries stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_attempt_at: Option<DateTime<Utc>>,
    /// Why the last attempt did not finish. Fixed wording and an HTTP status only:
    /// never a response body, a token or a URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The code host's id of the completion comment, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_id: Option<u64>,
    /// Set while the operation waits for a person because of what the issue shows,
    /// not because a write is in doubt. Nothing is written until it is retried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<MarkerHold>,
    pub updated_at: DateTime<Utc>,
}

/// Automatic attempts after the first, in minutes. Then an operator decides.
pub const SYNC_BACKOFF_MINUTES: [i64; 4] = [1, 5, 30, 120];

/// Hidden line that identifies ORBIT's completion comment for one run. The token is
/// random and stored only in the database until the comment is posted, so a comment
/// written beforehand cannot pass for it.
pub fn comment_marker(token: Uuid) -> String {
    format!("<!-- orbit-completion:{token} -->")
}

/// The token of a marker found in a comment body.
pub fn marker_in(body: &str) -> impl Iterator<Item = Uuid> + '_ {
    body.split("<!-- orbit-completion:")
        .skip(1)
        .filter_map(|rest| rest.split_once(" -->")?.0.parse().ok())
}

/// A comment on the issue whose body carries the run's marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkedComment {
    pub remote_id: u64,
    /// The code host's id of the account that wrote it.
    pub author_id: Option<u64>,
}

/// The accounts the comment's write requests went out as, as far as ORBIT recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Writers<'a> {
    /// A request was sent before accounts were recorded (before #701). The marker
    /// alone decides, as it did then.
    Unrecorded,
    /// `unknown`: at least one request went out with a credential whose account the
    /// code host did not reveal.
    Recorded { ids: &'a [u64], unknown: bool },
}

/// Why a marked comment is not taken for ORBIT's own.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MarkerHold {
    /// More than one comment by ORBIT's writer carries the marker.
    #[serde(rename = "duplicate_comment")]
    Duplicate,
    /// Only other authors' comments carry the marker.
    #[serde(rename = "foreign_marker")]
    ForeignAuthor,
    /// A comment carries the marker and ORBIT cannot tell who it posted as.
    UnknownWriter,
}

impl MarkerHold {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Duplicate => "duplicate_comment",
            Self::ForeignAuthor => "foreign_marker",
            Self::UnknownWriter => "unknown_writer",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Duplicate, Self::ForeignAuthor, Self::UnknownWriter]
            .into_iter()
            .find(|hold| hold.as_str() == value)
    }

    /// Fixed wording for the operator. No name, id or text from the issue.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Duplicate => "The completion comment is on the issue more than once. Remove the extra one, then update the issue.",
            Self::ForeignAuthor => "A comment by another author carries this run's marker, and ORBIT's own comment is not on the issue. Remove that comment or the marker in it, then update the issue.",
            Self::UnknownWriter => "A comment carries this run's marker, but the connection's credential does not show which account it posts as, so ORBIT cannot tell whether the comment is its own. If it is, nothing is missing. To have ORBIT post it again, remove that comment, then update the issue.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerFinding {
    /// No comment carries the marker: nothing of this operation is on the issue.
    Absent,
    /// ORBIT's comment. `copies` counts other authors' comments that repeat the marker.
    Ours { remote_id: u64, copies: usize },
    /// Not posted again and not accepted: a person looks at the issue.
    Hold(MarkerHold),
}

/// Decide whether the issue shows ORBIT's completion comment (#701).
///
/// The marker says which run a comment is for. It does not say who wrote it: once
/// the comment exists, anyone who can read the issue can copy the marker. So a marked
/// comment counts only when its author is an account ORBIT sent the comment as. A
/// copy next to ORBIT's own comment changes nothing. A marker without ORBIT's comment
/// is held, never answered with a second comment.
pub fn classify_marked(found: &[MarkedComment], writers: Writers<'_>) -> MarkerFinding {
    let (ids, unknown) = match writers {
        Writers::Unrecorded => {
            return match found {
                [] => MarkerFinding::Absent,
                [only] => MarkerFinding::Ours {
                    remote_id: only.remote_id,
                    copies: 0,
                },
                _ => MarkerFinding::Hold(MarkerHold::Duplicate),
            }
        }
        Writers::Recorded { ids, unknown } => (ids, unknown),
    };
    let ours: Vec<&MarkedComment> = found
        .iter()
        .filter(|comment| comment.author_id.is_some_and(|id| ids.contains(&id)))
        .collect();
    match ours.as_slice() {
        [only] => MarkerFinding::Ours {
            remote_id: only.remote_id,
            copies: found.len() - 1,
        },
        [] if found.is_empty() => MarkerFinding::Absent,
        [] if unknown => MarkerFinding::Hold(MarkerHold::UnknownWriter),
        [] => MarkerFinding::Hold(MarkerHold::ForeignAuthor),
        _ => MarkerFinding::Hold(MarkerHold::Duplicate),
    }
}

/// The line of a completion comment that names the verified change request. `!` is
/// GitLab's reference to a merge request; `#` there would link an issue.
pub fn change_request_line(gitlab: bool, number: u64) -> String {
    if gitlab {
        format!("Merge request !{number}")
    } else {
        format!("Pull request #{number}")
    }
}

/// Labels to add and to remove for an outcome. Only labels the work source owns are
/// ever named, so labels a person added stay.
pub fn label_plan(
    outcome: &str,
    claim: &str,
    done: &str,
    failed: &str,
    ready: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut owned: Vec<String> = [claim, done, failed]
        .iter()
        .map(|s| s.to_string())
        .collect();
    owned.extend(ready.iter().cloned());
    let add: Vec<String> = match outcome {
        "done" => vec![done.to_string()],
        "failed" | "cancelled" => vec![failed.to_string()],
        "retry" => ready.to_vec(),
        _ => vec![],
    };
    let mut remove: Vec<String> = owned.into_iter().filter(|l| !add.contains(l)).collect();
    remove.sort();
    remove.dedup();
    (add, remove)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_round_trips_and_ignores_other_text() {
        let token = Uuid::now_v7();
        let body = format!("Done.\n\n{}\n", comment_marker(token));
        assert_eq!(marker_in(&body).collect::<Vec<_>>(), vec![token]);
        assert_eq!(marker_in("<!-- orbit-completion:not-a-uuid -->").count(), 0);
        assert_eq!(marker_in("no marker").count(), 0);
    }

    #[test]
    fn a_marked_comment_counts_only_from_a_recorded_writer() {
        let by = |remote_id, author_id| MarkedComment {
            remote_id,
            author_id,
        };
        let known = Writers::Recorded {
            ids: &[7, 9],
            unknown: false,
        };
        let hidden = Writers::Recorded {
            ids: &[],
            unknown: true,
        };
        use MarkerFinding::*;
        assert_eq!(classify_marked(&[], known), Absent);
        assert_eq!(classify_marked(&[], hidden), Absent);
        assert_eq!(
            classify_marked(&[by(1, Some(7))], known),
            Ours {
                remote_id: 1,
                copies: 0
            }
        );
        // An earlier credential's account still counts after a rotation.
        assert_eq!(
            classify_marked(&[by(1, Some(9))], known),
            Ours {
                remote_id: 1,
                copies: 0
            }
        );
        // A copy next to the original changes nothing.
        assert_eq!(
            classify_marked(&[by(4, Some(3)), by(1, Some(7)), by(5, None)], known),
            Ours {
                remote_id: 1,
                copies: 2
            }
        );
        // A copy alone is not the comment, whoever wrote it.
        for copy in [by(4, Some(3)), by(4, None)] {
            assert_eq!(
                classify_marked(&[copy], known),
                Hold(MarkerHold::ForeignAuthor)
            );
            assert_eq!(
                classify_marked(&[copy], hidden),
                Hold(MarkerHold::UnknownWriter)
            );
        }
        // Never sent anything, and the marker is on the issue.
        assert_eq!(
            classify_marked(
                &[by(4, Some(3))],
                Writers::Recorded {
                    ids: &[],
                    unknown: false
                }
            ),
            Hold(MarkerHold::ForeignAuthor)
        );
        assert_eq!(
            classify_marked(&[by(1, Some(7)), by(2, Some(7))], known),
            Hold(MarkerHold::Duplicate)
        );
        // A request sent before accounts were recorded keeps the earlier rule.
        assert_eq!(
            classify_marked(&[by(4, Some(3))], Writers::Unrecorded),
            Ours {
                remote_id: 4,
                copies: 0
            }
        );
        assert_eq!(
            classify_marked(&[by(4, None), by(5, None)], Writers::Unrecorded),
            Hold(MarkerHold::Duplicate)
        );
        assert_eq!(classify_marked(&[], Writers::Unrecorded), Absent);
        for hold in [
            MarkerHold::Duplicate,
            MarkerHold::ForeignAuthor,
            MarkerHold::UnknownWriter,
        ] {
            assert!(!hold.reason().contains("http"));
            assert_eq!(MarkerHold::parse(hold.as_str()), Some(hold));
            assert_eq!(
                serde_json::to_value(hold).unwrap(),
                serde_json::json!(hold.as_str())
            );
        }
    }

    #[test]
    fn a_change_request_is_named_in_the_code_hosts_own_form() {
        assert_eq!(change_request_line(false, 12), "Pull request #12");
        assert_eq!(change_request_line(true, 12), "Merge request !12");
    }

    #[test]
    fn label_plan_names_only_owned_labels() {
        let ready = vec!["agent-ready".to_string()];
        let plan = |outcome| label_plan(outcome, "claim", "done", "failed", &ready);
        assert_eq!(
            plan("done"),
            (
                vec!["done".into()],
                vec!["agent-ready".into(), "claim".into(), "failed".into()]
            )
        );
        assert_eq!(plan("cancelled").0, vec!["failed".to_string()]);
        assert_eq!(
            plan("retry"),
            (
                ready.clone(),
                vec!["claim".into(), "done".into(), "failed".into()]
            )
        );
        assert!(plan("done").1.iter().all(|l| l != "bug"));
    }

    #[test]
    fn the_state_that_needs_attention_most_wins() {
        use SyncState::*;
        assert_eq!(SyncState::worst([Synchronized, Pending]), Some(Pending));
        assert_eq!(
            SyncState::worst([Failed, NeedsReview, Pending]),
            Some(NeedsReview)
        );
        assert_eq!(SyncState::worst([]), None);
    }
}
