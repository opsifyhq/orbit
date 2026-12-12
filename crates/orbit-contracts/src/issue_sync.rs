//! Synchronizing a finished run's outcome to its source issue (#662, ADR 0019).
//!
//! The delivery result says what the run achieved. This says whether the issue shows
//! it yet. One record per run and operation, so a comment and the labels are retried,
//! reported and repaired independently, and never by running the work again.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncOperation {
    /// The completion comment.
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
    /// The issue shows the expected state: GitHub's answer or a read says so.
    Synchronized,
    /// Automatic retries stopped and nothing was written by the last attempt.
    Failed,
    /// A write was sent and its result could not be established. Look at the issue.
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
    /// GitHub's id of the completion comment, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_id: Option<u64>,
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
