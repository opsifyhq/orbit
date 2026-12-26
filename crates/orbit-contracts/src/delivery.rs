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

    /// The reviewed proposal a receipt claims must describe the same write. A combined
    /// proposal ([`crate::proposal::DELIVER`]) describes two: its push and its pull request.
    pub fn matches_proposal(&self, p: &crate::proposal::GitProposal) -> bool {
        self.proposal_digest.as_deref() == Some(p.digest().as_str())
            && (self.capability == p.operation || p.operation == crate::proposal::DELIVER)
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

/// Version 2 write receipts (#698, ADR 0020): the same two halves as above, for a
/// repository named by its instance and stable id, and for one attempt when the run
/// is held to a delivery binding. Version 1 receipts are not edited; a write to
/// GitLab is recorded only in this form.
pub const BOUND_RECEIPT_VERSION: u8 = 2;

/// What the broker is about to write, for one dispatch.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BoundWriteIntent {
    pub version: u8,
    pub write_id: Uuid,
    /// `repo.push` or the code host's change request operation.
    pub capability: String,
    pub dispatched_at: chrono::DateTime<chrono::Utc>,
    pub connection_id: Uuid,
    pub instance: orbit_domain::work::CodeHost,
    /// The provider's stable id of the repository, resolved before the write.
    pub repository_id: u64,
    /// Its path at that moment. A name for people; the id is the identity.
    pub repository: String,
    /// The attempt the run is held to. Absent for a run without a delivery binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_digest: Option<String>,
    /// Destination branch of a push, source branch of a change request.
    pub branch: String,
    /// Target branch of a change request. Absent for a push.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// The commit being pushed, or the head of the source branch as the code host
    /// reported it before the change request was asked for. Always known.
    pub sha: String,
    /// Set together when the write needed a decision (#697).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_digest: Option<String>,
}

/// The change request the code host returned.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ChangeRequestIdentity {
    /// Number inside the repository (GitLab: the IID).
    pub number: u64,
    /// The provider's global id.
    pub id: u64,
    pub base: String,
    pub base_sha: String,
    /// The repositories the code host names as source and target, by id.
    pub source_repository_id: u64,
    pub target_repository_id: u64,
}

/// What the code host acknowledged for one intent, read back by repository id.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BoundWriteConfirmation {
    pub write_id: Uuid,
    pub capability: String,
    pub repository_id: u64,
    pub branch: String,
    /// The head of the branch after the push, or of the created change request.
    pub sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_request: Option<ChangeRequestIdentity>,
}

/// One request body for the worker endpoint.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum BoundWriteReceipt {
    Intent(BoundWriteIntent),
    Confirmation(BoundWriteConfirmation),
}

fn hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl BoundWriteIntent {
    /// Whether this intent opens a change request (and is not a push).
    pub fn opens_change_request(&self) -> bool {
        self.capability == crate::proposal::host_names(self.instance.kind).1
    }

    pub fn valid(&self) -> bool {
        self.version == BOUND_RECEIPT_VERSION
            && orbit_domain::work::RepositoryRef::new(
                self.instance.clone(),
                Some(self.repository_id),
                &self.repository,
            )
            .is_ok_and(|named| named.path == self.repository)
            && branch_name(&self.branch)
            && valid_oid(&self.sha)
            && self.attempt_digest.as_deref().is_none_or(hex64)
            && self.approval_id.is_some() == self.proposal_digest.is_some()
            && self.proposal_digest.as_deref().is_none_or(hex64)
            && if self.opens_change_request() {
                self.base
                    .as_deref()
                    .is_some_and(|base| branch_name(base) && base != self.branch)
            } else {
                self.capability == "repo.push" && self.base.is_none()
            }
    }

    /// The reviewed proposal a receipt claims must describe the same write. A combined
    /// proposal ([`crate::proposal::DELIVER`]) describes two: its push and its change
    /// request.
    pub fn matches_proposal(&self, p: &crate::proposal::BoundProposal) -> bool {
        let change = &p.change;
        self.proposal_digest.as_deref() == Some(p.digest().as_str())
            && (self.capability == change.operation || change.operation == crate::proposal::DELIVER)
            && self.connection_id == change.connection_id
            && self.instance == p.instance
            && self.repository_id == p.repository_id
            && self.repository == change.repository
            && self.attempt_digest == p.attempt_digest
            && self.branch == change.branch
            && self.sha == change.head
            && self.dispatched_at == change.dispatched_at
            && (!self.opens_change_request() || self.base.as_deref() == Some(change.base.as_str()))
    }
}

impl BoundWriteConfirmation {
    /// A confirmation counts only for the intent it answers: the same repository by
    /// id, branch and commit, and for a change request both of its repositories.
    pub fn answers(&self, intent: &BoundWriteIntent) -> bool {
        intent.valid()
            && self.write_id == intent.write_id
            && self.capability == intent.capability
            && self.repository_id == intent.repository_id
            && self.branch == intent.branch
            && self.sha == intent.sha
            && match (&self.change_request, intent.base.as_deref()) {
                (None, None) => true,
                (Some(change), Some(base)) => {
                    change.number > 0
                        && change.id > 0
                        && change.base == base
                        && valid_oid(&change.base_sha)
                        && change.source_repository_id == intent.repository_id
                        && change.target_repository_id == intent.repository_id
                }
                _ => false,
            }
    }
}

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

    fn gitlab() -> orbit_domain::work::CodeHost {
        orbit_domain::work::CodeHost::from_api_base(
            orbit_domain::work::CodeHostKind::Gitlab,
            "https://gitlab.example.com/api/v4",
        )
        .unwrap()
    }

    fn bound_push() -> BoundWriteIntent {
        BoundWriteIntent {
            version: BOUND_RECEIPT_VERSION,
            write_id: Uuid::nil(),
            capability: "repo.push".into(),
            dispatched_at: "2026-12-12T10:00:00Z".parse().unwrap(),
            connection_id: Uuid::nil(),
            instance: gitlab(),
            repository_id: 4711,
            repository: "acme/platform/app".into(),
            attempt_digest: Some("a".repeat(64)),
            branch: "orbit/issue-12".into(),
            base: None,
            sha: SHA.into(),
            approval_id: None,
            proposal_digest: None,
        }
    }

    fn bound_merge() -> BoundWriteIntent {
        BoundWriteIntent {
            capability: "merge_requests.create".into(),
            base: Some("main".into()),
            ..bound_push()
        }
    }

    /// #698: a version 2 intent names one write to one project on one instance, by
    /// id, and always the commit. Its wire form is pinned.
    #[test]
    fn bound_intents_name_the_project_by_id_and_always_a_commit() {
        assert!(bound_push().valid() && bound_merge().valid());
        assert_eq!(
            serde_json::to_value(bound_merge()).unwrap(),
            json!({"version":2,"writeId":Uuid::nil(),"capability":"merge_requests.create",
                "dispatchedAt":"2026-12-12T10:00:00Z","connectionId":Uuid::nil(),
                "instance":{"kind":"gitlab","origin":"https://gitlab.example.com"},
                "repositoryId":4711,"repository":"acme/platform/app",
                "attemptDigest":"a".repeat(64),"branch":"orbit/issue-12","base":"main","sha":SHA})
        );
        let broken: [fn(&mut BoundWriteIntent); 12] = [
            |i| i.version = 1,
            |i| i.capability = "repo.commit".into(),
            // The change request operation of another code host.
            |i| i.capability = "pulls.create".into(),
            |i| i.repository_id = 0,
            |i| i.repository = "https://gitlab.example.com/acme/app".into(),
            |i| i.repository = "app".into(),
            |i| i.branch = "refs/heads/main".into(),
            |i| i.sha = "HEAD".into(),
            |i| i.base = Some("main".into()),
            |i| i.attempt_digest = Some("run-7".into()),
            |i| i.approval_id = Some(Uuid::nil()),
            |i| i.proposal_digest = Some("A".repeat(64)),
        ];
        for change in broken {
            let mut intent = bound_push();
            change(&mut intent);
            assert!(!intent.valid(), "{intent:?}");
        }
        let mut same = bound_merge();
        same.base = Some(same.branch.clone());
        assert!(!same.valid());
        let mut no_base = bound_merge();
        no_base.base = None;
        assert!(!no_base.valid());
        // Free text and version 1 bodies are refused by the type.
        let mut extra = serde_json::to_value(bound_push()).unwrap();
        extra["summary"] = json!("done");
        assert!(serde_json::from_value::<BoundWriteIntent>(extra).is_err());
        assert!(
            serde_json::from_value::<BoundWriteIntent>(serde_json::to_value(push()).unwrap())
                .is_err()
        );
        assert!(serde_json::from_value::<GithubWriteIntent>(
            serde_json::to_value(bound_push()).unwrap()
        )
        .is_err());
    }

    /// #698: a confirmation answers its intent only for the same project id, branch
    /// and commit, and a merge request only when both of its projects are that one.
    #[test]
    fn a_bound_confirmation_answers_one_project_branch_and_commit() {
        let pushed = BoundWriteConfirmation {
            write_id: Uuid::nil(),
            capability: "repo.push".into(),
            repository_id: 4711,
            branch: "orbit/issue-12".into(),
            sha: SHA.into(),
            change_request: None,
        };
        assert!(pushed.answers(&bound_push()));
        let identity = ChangeRequestIdentity {
            number: 7,
            id: 9007,
            base: "main".into(),
            base_sha: "1".repeat(40),
            source_repository_id: 4711,
            target_repository_id: 4711,
        };
        let created = BoundWriteConfirmation {
            capability: "merge_requests.create".into(),
            change_request: Some(identity.clone()),
            ..pushed.clone()
        };
        assert!(created.answers(&bound_merge()));
        assert!(!created.answers(&bound_push()) && !pushed.answers(&bound_merge()));
        let changed: [fn(&mut BoundWriteConfirmation); 5] = [
            |c| c.write_id = Uuid::from_u128(1),
            // The same path under another id is another project.
            |c| c.repository_id = 4712,
            |c| c.branch = "orbit/issue-13".into(),
            |c| c.sha = "1".repeat(40),
            |c| c.sha = "short".into(),
        ];
        for change in changed {
            let mut confirmation = pushed.clone();
            change(&mut confirmation);
            assert!(!confirmation.answers(&bound_push()), "{confirmation:?}");
        }
        let identities: [fn(&mut ChangeRequestIdentity); 6] = [
            |c| c.number = 0,
            |c| c.id = 0,
            |c| c.base = "release".into(),
            |c| c.base_sha = "moved".into(),
            // A merge request from a fork, or into another project.
            |c| c.source_repository_id = 9000,
            |c| c.target_repository_id = 4712,
        ];
        for change in identities {
            let mut other = created.clone();
            change(other.change_request.as_mut().unwrap());
            assert!(!other.answers(&bound_merge()), "{other:?}");
        }
    }

    /// #698: a receipt that claims a review must describe that proposal exactly.
    #[test]
    fn a_bound_intent_matches_only_its_own_proposal() {
        use crate::proposal::{BoundProposal, GitProposal};
        let proposal = BoundProposal {
            version: 2,
            instance: gitlab(),
            repository_id: 4711,
            attempt_digest: Some("a".repeat(64)),
            change: GitProposal {
                version: 2,
                operation: "merge_requests.create".into(),
                connection_id: Uuid::nil(),
                repository: "acme/platform/app".into(),
                base: "main".into(),
                branch: "orbit/issue-12".into(),
                head: SHA.into(),
                tree: "2".repeat(40),
                base_sha: "1".repeat(40),
                paths: vec![],
                dispatched_at: "2026-12-12T10:00:00Z".parse().unwrap(),
                arguments_hash: "b".repeat(64),
                policy_hash: "c".repeat(64),
            },
        };
        let reviewed = BoundWriteIntent {
            approval_id: Some(Uuid::nil()),
            proposal_digest: Some(proposal.digest()),
            ..bound_merge()
        };
        assert!(reviewed.valid() && reviewed.matches_proposal(&proposal));
        let changed: [fn(&mut BoundWriteIntent); 8] = [
            |i| i.repository_id = 4712,
            |i| i.repository = "acme/platform/other".into(),
            |i| i.instance.origin = "https://gitlab.com".into(),
            |i| i.attempt_digest = None,
            |i| i.branch = "orbit/issue-13".into(),
            |i| i.base = Some("release".into()),
            |i| i.sha = "3".repeat(40),
            |i| i.connection_id = Uuid::from_u128(1),
        ];
        for change in changed {
            let mut intent = reviewed.clone();
            change(&mut intent);
            assert!(!intent.matches_proposal(&proposal), "{intent:?}");
        }
        // The digest of the Git change alone is not the proposal's.
        let mut unbound = reviewed.clone();
        unbound.proposal_digest = Some(proposal.change.digest());
        assert!(!unbound.matches_proposal(&proposal));
    }

    /// #672: one combined proposal covers its push and its change request, each for the
    /// commit, the branch and the base it names, and nothing else.
    #[test]
    fn a_combined_proposal_covers_its_push_and_its_change_request() {
        use crate::proposal::{BoundProposal, GitProposal, DELIVER};
        let change = GitProposal {
            version: 1,
            operation: DELIVER.into(),
            connection_id: Uuid::nil(),
            repository: "acme/app".into(),
            base: "main".into(),
            branch: "orbit/issue-12".into(),
            head: SHA.into(),
            tree: "2".repeat(40),
            base_sha: "1".repeat(40),
            paths: vec!["README.md".into()],
            dispatched_at: "2026-12-12T10:00:00Z".parse().unwrap(),
            arguments_hash: "b".repeat(64),
            policy_hash: "c".repeat(64),
        };
        let reviewed = |intent: GithubWriteIntent| GithubWriteIntent {
            approval_id: Some(Uuid::nil()),
            proposal_digest: Some(change.digest()),
            sha: Some(SHA.into()),
            ..intent
        };
        for intent in [reviewed(push()), reviewed(pull())] {
            assert!(
                intent.valid() && intent.matches_proposal(&change),
                "{intent:?}"
            );
            let changed: [fn(&mut GithubWriteIntent); 3] = [
                |i| i.branch = "orbit/issue-13".into(),
                |i| i.sha = Some("3".repeat(40)),
                |i| i.repository = "acme/other".into(),
            ];
            for other in changed {
                let mut intent = intent.clone();
                other(&mut intent);
                assert!(!intent.matches_proposal(&change), "{intent:?}");
            }
        }
        let mut other_base = reviewed(pull());
        other_base.base = Some("release".into());
        assert!(!other_base.matches_proposal(&change));

        let bound = BoundProposal {
            version: 2,
            instance: gitlab(),
            repository_id: 4711,
            attempt_digest: Some("a".repeat(64)),
            change: GitProposal {
                version: 2,
                repository: "acme/platform/app".into(),
                ..change.clone()
            },
        };
        let reviewed = |intent: BoundWriteIntent| BoundWriteIntent {
            approval_id: Some(Uuid::nil()),
            proposal_digest: Some(bound.digest()),
            ..intent
        };
        for intent in [reviewed(bound_push()), reviewed(bound_merge())] {
            assert!(
                intent.valid() && intent.matches_proposal(&bound),
                "{intent:?}"
            );
            let mut moved = intent.clone();
            moved.sha = "3".repeat(40);
            assert!(!moved.matches_proposal(&bound));
        }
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
