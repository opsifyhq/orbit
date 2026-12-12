//! What a reviewer is shown of a proposed Git change (#659).
//!
//! The worker builds this from the two objects a [`GitProposal`] names and uploads it
//! before it asks for the approval. It is stored apart from the approval and bound to the
//! proposal by its digest, so the proposal itself stays free of file content. The record
//! is a view for people: nothing downstream trusts it, and the approval still names only
//! object IDs. It may contain repository content, so it is never copied into events,
//! audit entries, logs or the approvals list.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::proposal::{valid_oid, BoundProposal, GitProposal, Proposal};

/// Files listed with content. A pull request with more changed files lists the first
/// ones and counts the rest in `files_omitted`.
pub const MAX_FILES: usize = 300;
/// Largest blob the worker reads to build a patch.
pub const MAX_BLOB_BYTES: u64 = 1024 * 1024;
/// Largest patch kept for one file.
pub const MAX_PATCH_BYTES: usize = 96 * 1024;
/// Patch text kept for the whole change.
pub const MAX_TOTAL_PATCH_BYTES: usize = 640 * 1024;
/// Serialised size the API accepts.
pub const MAX_EVIDENCE_BYTES: usize = 1024 * 1024;
/// What replaces a credential the worker holds when it appears in a patch.
pub const REDACTION_MARK: &str = "[credential removed by ORBIT]";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
}

/// What the entry is, read from Git's file mode and the content itself. Attributes in the
/// repository (`binary`, `-diff`, `linguist-generated`) are not consulted: the agent can
/// write them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Text,
    Binary,
    Symlink,
    Submodule,
    /// Too large to read, so text or binary is unknown.
    Unread,
}

/// Why a file has no patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Withheld {
    /// Not valid UTF-8 text.
    Binary,
    /// The file or its patch is over the per-file limit.
    TooLarge,
    /// The change as a whole is over the total limit.
    Budget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewFile {
    pub path: String,
    pub change: FileChange,
    pub kind: FileKind,
    /// Git file modes, such as `100644` or `100755`. A changed mode is a permission change.
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    /// Blob IDs, or commit IDs for a submodule.
    pub old_id: Option<String>,
    pub new_id: Option<String>,
    pub old_bytes: Option<u64>,
    pub new_bytes: Option<u64>,
    /// Line counts from the content itself. Absent when the content was not read as text.
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    /// For an added file: a file removed by this change with exactly the same content,
    /// which is how a rename or move appears here.
    pub same_content_as: Option<String>,
    /// Unified diff with three lines of context, without a file header.
    pub patch: Option<String>,
    pub withheld: Option<Withheld>,
    /// A credential held by the worker was replaced in `patch`.
    #[serde(default)]
    pub redacted: bool,
}

impl ReviewFile {
    /// True when the entry shows everything this file contributes to the change.
    pub fn complete(&self) -> bool {
        if self.redacted {
            return false;
        }
        // Removing a file, moving a submodule pointer and changing only a mode are fully
        // described by the path, the modes and the IDs.
        self.patch.is_some()
            || self.change == FileChange::Deleted
            || self.pointer_only()
            || (self.old_id.is_some() && self.old_id == self.new_id)
    }

    /// A submodule pointer on every side that exists. A submodule replaced by a file (or
    /// the reverse) has content that the IDs alone do not show.
    fn pointer_only(&self) -> bool {
        self.kind == FileKind::Submodule
            && [&self.old_mode, &self.new_mode]
                .into_iter()
                .flatten()
                .all(|mode| mode == "160000")
    }

    fn well_formed(&self) -> bool {
        let id = |v: &Option<String>| v.as_ref().is_none_or(|s| valid_oid(s));
        let mode = |v: &Option<String>| {
            v.as_ref()
                .is_none_or(|s| s.len() == 6 && s.bytes().all(|c| c.is_ascii_digit()))
        };
        !self.path.is_empty()
            && self.path.len() <= 512
            && !self.path.chars().any(char::is_control)
            && id(&self.old_id)
            && id(&self.new_id)
            && mode(&self.old_mode)
            && mode(&self.new_mode)
            && self.old_id.is_some() == (self.change != FileChange::Added)
            && self.new_id.is_some() == (self.change != FileChange::Deleted)
            && self
                .patch
                .as_ref()
                .is_none_or(|p| p.len() <= MAX_PATCH_BYTES && self.withheld.is_none())
            && (!self.redacted || self.patch.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewEvidence {
    pub version: u8,
    /// Digest of the proposal this was built for.
    pub digest: String,
    /// The commit the change is compared with.
    pub base: String,
    /// The reviewed object: the staged tree of a commit, else the head commit.
    pub target: String,
    pub files: Vec<ReviewFile>,
    /// Changed files beyond [`MAX_FILES`], not listed.
    #[serde(default)]
    pub files_omitted: u32,
}

impl ReviewEvidence {
    /// The object a reviewer confirms for this proposal.
    pub fn target_of(p: &GitProposal) -> &str {
        if p.operation == "repo.commit" {
            &p.tree
        } else {
            &p.head
        }
    }

    /// True when this record describes exactly the change the proposal names. A commit
    /// or push proposal lists its paths, and the two lists must be the same.
    pub fn valid_for(&self, p: &GitProposal) -> bool {
        self.describes(&p.digest(), p, p.operation == "pulls.create")
    }

    /// [`Self::valid_for`] for a proposal of either version. A version 2 record is
    /// bound to the digest of the whole proposal, with its instance, project id and
    /// attempt.
    pub fn valid_for_proposal(&self, p: &Proposal) -> bool {
        self.describes(&p.digest(), p.git(), p.opens_change_request())
    }

    fn describes(&self, digest: &str, p: &GitProposal, change_request: bool) -> bool {
        let mut seen: Vec<&str> = self.files.iter().map(|f| f.path.as_str()).collect();
        seen.sort_unstable();
        let unique = seen.windows(2).all(|w| w[0] != w[1]);
        let mut listed: Vec<&str> = p.paths.iter().map(String::as_str).collect();
        listed.sort_unstable();
        self.version == 1
            && self.digest == digest
            && self.base == p.base_sha
            && self.target == Self::target_of(p)
            && self.files.len() <= MAX_FILES
            && unique
            && self.files.iter().all(ReviewFile::well_formed)
            && self
                .files
                .iter()
                .filter_map(|f| f.patch.as_ref())
                .map(String::len)
                .sum::<usize>()
                <= MAX_TOTAL_PATCH_BYTES
            && (change_request || (self.files_omitted == 0 && seen == listed))
    }

    /// True when every changed file is listed and shown completely.
    pub fn complete(&self) -> bool {
        self.files_omitted == 0 && self.files.iter().all(ReviewFile::complete)
    }
}

/// What the worker uploads: the proposal it is about to ask approval for and the evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewUpload {
    pub proposal: GitProposal,
    pub evidence: ReviewEvidence,
}

/// The upload for a version 2 proposal (#697).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoundReviewUpload {
    pub proposal: BoundProposal,
    pub evidence: ReviewEvidence,
}

/// What the review evidence endpoint accepts: an upload of either version.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AnyReviewUpload {
    V1(ReviewUpload),
    V2(BoundReviewUpload),
}

impl AnyReviewUpload {
    pub fn new(proposal: &Proposal, evidence: ReviewEvidence) -> Self {
        match proposal {
            Proposal::V1(p) => Self::V1(ReviewUpload {
                proposal: p.clone(),
                evidence,
            }),
            Proposal::V2(p) => Self::V2(BoundReviewUpload {
                proposal: p.clone(),
                evidence,
            }),
        }
    }

    pub fn proposal(&self) -> Proposal {
        match self {
            Self::V1(upload) => Proposal::V1(upload.proposal.clone()),
            Self::V2(upload) => Proposal::V2(upload.proposal.clone()),
        }
    }

    pub fn evidence(&self) -> &ReviewEvidence {
        match self {
            Self::V1(upload) => &upload.evidence,
            Self::V2(upload) => &upload.evidence,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn proposal(operation: &str, paths: &[&str]) -> GitProposal {
        GitProposal {
            version: 1,
            operation: operation.into(),
            connection_id: Uuid::nil(),
            repository: "acme/app".into(),
            base: "main".into(),
            base_sha: "a".repeat(40),
            branch: "orbit/1".into(),
            head: "b".repeat(40),
            tree: "c".repeat(40),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            arguments_hash: "d".repeat(64),
            policy_hash: "e".repeat(64),
            dispatched_at: chrono::Utc::now(),
        }
    }

    fn file(path: &str) -> ReviewFile {
        ReviewFile {
            path: path.into(),
            change: FileChange::Modified,
            kind: FileKind::Text,
            old_mode: Some("100644".into()),
            new_mode: Some("100644".into()),
            old_id: Some("1".repeat(40)),
            new_id: Some("2".repeat(40)),
            old_bytes: Some(4),
            new_bytes: Some(5),
            additions: Some(1),
            deletions: Some(1),
            same_content_as: None,
            patch: Some("@@ -1 +1 @@\n-a\n+b\n".into()),
            withheld: None,
            redacted: false,
        }
    }

    fn evidence(p: &GitProposal, files: Vec<ReviewFile>) -> ReviewEvidence {
        ReviewEvidence {
            version: 1,
            digest: p.digest(),
            base: p.base_sha.clone(),
            target: ReviewEvidence::target_of(p).into(),
            files,
            files_omitted: 0,
        }
    }

    #[test]
    fn evidence_must_describe_the_proposal_it_names() {
        let push = proposal("repo.push", &["a.txt", "b.txt"]);
        let good = evidence(&push, vec![file("b.txt"), file("a.txt")]);
        assert!(good.valid_for(&push) && good.complete());
        // Another proposal, even one differing only in its branch, has another digest.
        let mut other = push.clone();
        other.branch = "orbit/2".into();
        assert!(!good.valid_for(&other));
        // A push is reviewed by its commit, a commit by its staged tree.
        let commit = proposal("repo.commit", &["a.txt", "b.txt"]);
        let mut wrong = evidence(&commit, vec![file("a.txt"), file("b.txt")]);
        assert_eq!(wrong.target, commit.tree);
        wrong.target = commit.head.clone();
        assert!(!wrong.valid_for(&commit));
        // A missing, extra or repeated path is another change.
        assert!(!evidence(&push, vec![file("a.txt")]).valid_for(&push));
        assert!(
            !evidence(&push, vec![file("a.txt"), file("b.txt"), file("c.txt")]).valid_for(&push)
        );
        assert!(!evidence(&push, vec![file("a.txt"), file("a.txt")]).valid_for(&push));
        let mut omitted = good.clone();
        omitted.files_omitted = 1;
        assert!(!omitted.valid_for(&push));
        // A pull request proposal lists no paths and may leave files out, visibly.
        let pull = proposal("pulls.create", &[]);
        let mut partial = evidence(&pull, vec![file("a.txt")]);
        partial.files_omitted = 3;
        assert!(partial.valid_for(&pull) && !partial.complete());
    }

    #[test]
    fn version_two_evidence_is_bound_to_the_project_and_attempt() {
        use crate::proposal::{BoundProposal, Proposal};
        let mut change = proposal("repo.push", &["a.txt"]);
        change.version = 2;
        change.repository = "acme/platform/app".into();
        let bound = BoundProposal {
            version: 2,
            instance: orbit_domain::work::CodeHost::from_api_base(
                orbit_domain::work::CodeHostKind::Gitlab,
                "https://gitlab.example/api/v4",
            )
            .unwrap(),
            repository_id: 4711,
            attempt_digest: Some("d".repeat(64)),
            change: change.clone(),
        };
        let reviewed = Proposal::V2(bound.clone());
        let mut record = evidence(&change, vec![file("a.txt")]);
        // The record of the Git change alone is not evidence for the bound proposal.
        assert!(!record.valid_for_proposal(&reviewed));
        record.digest = bound.digest();
        assert!(record.valid_for_proposal(&reviewed));
        // The same change in another project, or for another attempt, is another review.
        for other in [
            BoundProposal {
                repository_id: 4712,
                ..bound.clone()
            },
            BoundProposal {
                attempt_digest: Some("e".repeat(64)),
                ..bound.clone()
            },
        ] {
            assert!(!record.valid_for_proposal(&Proposal::V2(other)));
        }
        // A merge request may leave files out, visibly; a push may not.
        let mut merge = bound.clone();
        merge.change.operation = "merge_requests.create".into();
        merge.change.paths.clear();
        let mut partial = evidence(&merge.change, vec![file("a.txt")]);
        partial.digest = merge.digest();
        partial.files_omitted = 2;
        assert!(partial.valid_for_proposal(&Proposal::V2(merge)) && !partial.complete());
        // The upload carries its version: either shape is read back as it was sent.
        let upload = AnyReviewUpload::new(&reviewed, record.clone());
        let read: AnyReviewUpload =
            serde_json::from_value(serde_json::to_value(&upload).unwrap()).unwrap();
        assert_eq!(read.proposal(), reviewed);
        let v1 = proposal("repo.push", &["a.txt"]);
        let upload = AnyReviewUpload::new(
            &Proposal::V1(v1.clone()),
            evidence(&v1, vec![file("a.txt")]),
        );
        let read: AnyReviewUpload =
            serde_json::from_value(serde_json::to_value(&upload).unwrap()).unwrap();
        assert_eq!(read.proposal(), Proposal::V1(v1));
    }

    #[test]
    fn only_fully_shown_files_count_as_complete() {
        assert!(file("a").complete());
        let mut binary = file("a");
        (binary.kind, binary.patch, binary.withheld) =
            (FileKind::Binary, None, Some(Withheld::Binary));
        assert!(!binary.complete() && binary.well_formed());
        let mut removed = binary.clone();
        (removed.change, removed.new_id, removed.new_mode) = (FileChange::Deleted, None, None);
        assert!(removed.complete() && removed.well_formed());
        let mut mode_only = binary.clone();
        mode_only.new_id = mode_only.old_id.clone();
        mode_only.new_mode = Some("100755".into());
        assert!(mode_only.complete());
        // A submodule pointer needs no content; a submodule turned into a file does.
        let mut pointer = binary.clone();
        (pointer.kind, pointer.withheld) = (FileKind::Submodule, None);
        (pointer.old_mode, pointer.new_mode) = (Some("160000".into()), Some("160000".into()));
        assert!(pointer.complete());
        pointer.new_mode = Some("100644".into());
        assert!(!pointer.complete());
        let mut redacted = file("a");
        redacted.redacted = true;
        assert!(!redacted.complete());
        // A patch and a reason for its absence contradict each other.
        let mut both = file("a");
        both.withheld = Some(Withheld::TooLarge);
        assert!(!both.well_formed());
        let mut added = file("a");
        added.change = FileChange::Added;
        assert!(!added.well_formed());
    }
}
