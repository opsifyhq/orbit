//! GitHub write receipts recorded by the broker, and the verification result the
//! control plane derives from them. See ADR 0019.
//!
//! A receipt has two halves joined by `writeId`. The broker stores the intent
//! before any network I/O and the confirmation after GitHub answered. Both carry
//! identities resolved by the worker (binding, checkout, Git objects, the GitHub
//! response). Neither carries text chosen by an agent, credentials or local paths.
use crate::proposal::{branch_name, valid_oid};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const RECEIPT_VERSION: u8 = 1;

fn repository_name(name: &str) -> bool {
    name.split('/').count() == 2
        && name.split('/').all(|s| {
            !matches!(s, "" | "." | "..")
                && s.len() <= 100
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}

/// What the broker is about to write, for one attempt (`dispatchedAt`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GithubWriteIntent {
    pub version: u8,
    pub write_id: Uuid,
    /// `repo.push` or `pulls.create`.
    pub capability: String,
    pub dispatched_at: chrono::DateTime<chrono::Utc>,
    pub connection_id: Uuid,
    /// Actual `owner/name`, resolved from the binding and the checkout.
    pub repository: String,
    /// Destination branch of a push, head branch of a pull request.
    pub branch: String,
    /// Base branch of a pull request. Absent for a push.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Full commit being pushed, or the reviewed head of a pull request. A pull
    /// request created without a review has no known head before GitHub answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    /// Set together when the write needed a decision (#656).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_digest: Option<String>,
}

/// The pull request GitHub returned for a `pulls.create`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PullIdentity {
    pub number: u64,
    /// GitHub's database id, stable across renames and transfers.
    pub id: u64,
    pub base: String,
    pub base_sha: String,
}

/// What GitHub acknowledged for one intent.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GithubWriteConfirmation {
    pub write_id: Uuid,
    pub capability: String,
    pub repository: String,
    pub branch: String,
    /// The commit pushed, or the head of the created pull request.
    pub sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<PullIdentity>,
}

/// One request body for the worker endpoint.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum GithubWriteReceipt {
    Intent(GithubWriteIntent),
    Confirmation(GithubWriteConfirmation),
}

impl GithubWriteIntent {
    pub fn valid(&self) -> bool {
        self.version == RECEIPT_VERSION
            && repository_name(&self.repository)
            && branch_name(&self.branch)
            && self.sha.as_deref().is_none_or(valid_oid)
            && self.approval_id.is_some() == self.proposal_digest.is_some()
            && self
                .proposal_digest
                .as_deref()
                .is_none_or(|d| d.len() == 64 && d.bytes().all(|c| c.is_ascii_hexdigit()))
            && match self.capability.as_str() {
                "repo.push" => self.base.is_none() && self.sha.is_some(),
                "pulls.create" => self
                    .base
                    .as_deref()
                    .is_some_and(|base| branch_name(base) && base != self.branch),
                _ => false,
            }
    }

    /// The reviewed proposal a receipt claims must describe the same write.
    pub fn matches_proposal(&self, p: &crate::proposal::GitProposal) -> bool {
        self.proposal_digest.as_deref() == Some(p.digest().as_str())
            && self.capability == p.operation
            && self.connection_id == p.connection_id
            && self.repository == p.repository
            && self.branch == p.branch
            && self.sha.as_deref() == Some(p.head.as_str())
            && self.dispatched_at == p.dispatched_at
            && (self.capability != "pulls.create" || self.base.as_deref() == Some(p.base.as_str()))
    }
}

impl GithubWriteConfirmation {
    /// A confirmation counts only for the intent it answers. Compare identities,
    /// never only the write id.
    pub fn answers(&self, intent: &GithubWriteIntent) -> bool {
        intent.valid()
            && self.write_id == intent.write_id
            && self.capability == intent.capability
            && self.repository == intent.repository
            && self.branch == intent.branch
            && valid_oid(&self.sha)
            && intent.sha.as_deref().is_none_or(|sha| sha == self.sha)
            && match (&self.pull, intent.base.as_deref()) {
                (None, None) => true,
                (Some(pull), Some(base)) => {
                    pull.number > 0 && pull.id > 0 && pull.base == base && valid_oid(&pull.base_sha)
                }
                _ => false,
            }
    }
}

pub use orbit_domain::delivery::DeliveryVerification;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn push() -> GithubWriteIntent {
        serde_json::from_value(
            json!({"version":1,"writeId":Uuid::nil(),"capability":"repo.push",
            "dispatchedAt":"2026-12-12T10:00:00Z","connectionId":Uuid::nil(),
            "repository":"acme/app","branch":"orbit/issue-12","sha":SHA}),
        )
        .unwrap()
    }

    fn pull() -> GithubWriteIntent {
        GithubWriteIntent {
            capability: "pulls.create".into(),
            base: Some("main".into()),
            sha: None,
            ..push()
        }
    }

    #[test]
    fn intents_name_one_write_and_reject_free_text() {
        assert!(push().valid() && pull().valid());
        let broken: [fn(&mut GithubWriteIntent); 8] = [
            |i| i.version = 2,
            |i| i.capability = "repo.commit".into(),
            |i| i.repository = "https://github.com/acme/app".into(),
            |i| i.branch = "refs/heads/main".into(),
            |i| i.sha = Some("HEAD".into()),
            |i| i.sha = None,
            |i| i.base = Some("main".into()),
            |i| i.approval_id = Some(Uuid::nil()),
        ];
        for change in broken {
            let mut intent = push();
            change(&mut intent);
            assert!(!intent.valid(), "{intent:?}");
        }
        let mut same = pull();
        same.base = Some(same.branch.clone());
        assert!(!same.valid());
        assert!(serde_json::from_value::<GithubWriteIntent>(
            json!({"version":1,"writeId":Uuid::nil(),"capability":"repo.push",
            "dispatchedAt":"2026-12-12T10:00:00Z","connectionId":Uuid::nil(),
            "repository":"acme/app","branch":"b","sha":SHA,"summary":"done"})
        )
        .is_err());
    }

    #[test]
    fn a_confirmation_answers_only_its_own_intent() {
        let pushed = GithubWriteConfirmation {
            write_id: Uuid::nil(),
            capability: "repo.push".into(),
            repository: "acme/app".into(),
            branch: "orbit/issue-12".into(),
            sha: SHA.into(),
            pull: None,
        };
        assert!(pushed.answers(&push()));
        let created = GithubWriteConfirmation {
            capability: "pulls.create".into(),
            pull: Some(PullIdentity {
                number: 7,
                id: 99,
                base: "main".into(),
                base_sha: SHA.into(),
            }),
            ..pushed.clone()
        };
        assert!(created.answers(&pull()));
        assert!(!created.answers(&push()) && !pushed.answers(&pull()));
        let changed: [fn(&mut GithubWriteConfirmation); 6] = [
            |c| c.write_id = Uuid::from_u128(1),
            |c| c.repository = "acme/other".into(),
            |c| c.branch = "orbit/issue-13".into(),
            |c| c.sha = "1".repeat(40),
            |c| c.sha = "short".into(),
            |c| {
                c.pull = Some(PullIdentity {
                    number: 7,
                    id: 99,
                    base: "main".into(),
                    base_sha: SHA.into(),
                })
            },
        ];
        for change in changed {
            let mut confirmation = pushed.clone();
            change(&mut confirmation);
            assert!(!confirmation.answers(&push()), "{confirmation:?}");
        }
        let mut wrong_base = created.clone();
        wrong_base.pull.as_mut().unwrap().base = "release".into();
        assert!(!wrong_base.answers(&pull()));
        let mut reviewed = pull();
        reviewed.sha = Some("1".repeat(40));
        assert!(!created.answers(&reviewed));
    }
}

/// The delivery result of one team run (#658, ADR 0019): the decision the one
/// evaluator made from control-plane records, stored before any label or comment is
/// written and never recomputed once it is final. The run keeps its own status.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryResult {
    pub version: u8,
    pub result: orbit_domain::completion::Delivery,
    pub reason: String,
    pub next_action: orbit_domain::completion::NextAction,
    /// The queue item was released for another automatic attempt.
    pub retry: bool,
    /// How the run itself ended, unchanged by the delivery result.
    pub execution_status: String,
    pub requirements: Vec<orbit_domain::completion::Requirement>,
    /// Identities the decision used: commits, branch, pull request, counts. No
    /// credentials, no agent output.
    pub evidence: serde_json::Value,
    pub decided_at: chrono::DateTime<chrono::Utc>,
}

impl DeliveryResult {
    pub const VERSION: u8 = 1;

    /// Still waiting for a conclusive read of GitHub.
    pub fn pending(&self) -> bool {
        self.result == orbit_domain::completion::Delivery::Pending
    }
}
