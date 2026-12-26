//! Immutable GitHub approval identity. Never include a patch, credentials or local paths.
use orbit_domain::{canonical_checksum, ApprovalMode, ToolPolicyRule};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// One reviewed commit, push and change request (ADR 0034, #672). Its proposal names
/// the commit that will be pushed, built from the staged tree before a person is asked,
/// and its arguments carry the commit message, the branch and the text of the request.
/// One approval covers the three writes; each still stores its own receipt.
pub const DELIVER: &str = "repo.deliver";

/// What a combined call gives beside its repository: a commit message, the branch to
/// push, a title, and the base the broker wrote in. The same names on every code host.
fn delivers_to(args: &Value, p: &GitProposal) -> bool {
    let text = |key: &str| args[key].as_str().is_some_and(|s| !s.trim().is_empty());
    text("message") && text("title") && args["branch"] == p.branch && args["base"] == p.base
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GitProposal {
    pub version: u8,
    pub operation: String,
    pub connection_id: Uuid,
    pub repository: String,
    pub base: String,
    pub base_sha: String,
    pub branch: String,
    pub head: String,
    pub tree: String,
    pub paths: Vec<String>,
    pub arguments_hash: String,
    pub policy_hash: String,
    pub dispatched_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ConsumeProposal {
    pub execution_id: Uuid,
    pub digest: String,
}

pub fn policy_hash(
    version: Uuid,
    level: u8,
    mode: ApprovalMode,
    rules: &[ToolPolicyRule],
    config: &Value,
) -> String {
    canonical_checksum(&(version, level, mode, rules, config))
}

pub fn valid_oid(id: &str) -> bool {
    id.len() == 40
        && id
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
        && id.bytes().any(|c| c != b'0')
}

pub fn branch_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && s != "HEAD"
        && !s.starts_with('-')
        && !s.starts_with("refs/")
        && !s.contains("..")
        && s.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with('.')
                && !part.ends_with(".lock")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}

impl GitProposal {
    pub fn digest(&self) -> String {
        canonical_checksum(self)
    }
    pub fn review_comment(&self) -> String {
        format!(
            "reviewed {}",
            if self.operation == "repo.commit" {
                &self.tree
            } else {
                &self.head
            }
        )
    }
    pub fn valid(&self) -> bool {
        self.version == 1
            && branch_name(&self.base)
            && branch_name(&self.branch)
            && self.repository.split('/').count() == 2
            && self.repository.split('/').all(|s| {
                !matches!(s, "" | "." | "..")
                    && s.len() <= 100
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
            && [&self.head, &self.base_sha, &self.tree]
                .into_iter()
                .all(|s| valid_oid(s))
            && [&self.arguments_hash, &self.policy_hash]
                .into_iter()
                .all(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            && self.paths.len() <= 128
            && self.paths.iter().all(|p| {
                !p.is_empty()
                    && !p.starts_with('/')
                    && p.len() <= 512
                    && !p.chars().any(char::is_control)
                    && !p.split('/').any(|s| s == "..")
            })
            && match self.operation.as_str() {
                "repo.commit" => !self.paths.is_empty(),
                "repo.push" | "pulls.create" => self.base != self.branch,
                DELIVER => self.base != self.branch && !self.paths.is_empty(),
                _ => false,
            }
            && serde_json::to_vec(self).is_ok_and(|bytes| bytes.len() <= 32768)
    }

    /// Missing metadata on pre-upgrade GitHub requests is unsafe to approve.
    pub fn read(action: &Value) -> Result<Option<Self>, &'static str> {
        let op = action["capability"].as_str().unwrap_or_default();
        let targeted = match op {
            "repo.commit" | "repo.push" | DELIVER => {
                action["connector"] != "gitlab" && action["connector"] != "harness"
            }
            "pulls.create" => action["connector"] != "harness",
            _ => false,
        };
        if !targeted {
            return Ok(None);
        }
        let invalid = "GitHub write needs a complete, current review proposal";
        let p: Self = serde_json::from_value(action["proposal"].clone()).map_err(|_| invalid)?;
        let args = &action["arguments"];
        if !p.valid()
            || action["connector"] != "github"
            || p.operation != op
            || !args.is_object()
            || args.get("repository").is_some_and(|r| {
                !r.as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(&p.repository))
            })
            || match op {
                "repo.commit" => !args["message"]
                    .as_str()
                    .is_some_and(|m| !m.trim().is_empty()),
                "repo.push" => args["branch"] != p.branch,
                DELIVER => !delivers_to(args, &p),
                "pulls.create" => {
                    args["head"] != p.branch
                        || args["base"].as_str().unwrap_or("main") != p.base
                        || !args["title"].as_str().is_some_and(|s| !s.trim().is_empty())
                        || match (args["owner"].as_str(), args["repo"].as_str()) {
                            (Some(o), Some(r)) => {
                                !format!("{o}/{r}").eq_ignore_ascii_case(&p.repository)
                            }
                            (None, None) => false,
                            _ => true,
                        }
                }
                _ => true,
            }
            || action["connectionId"] != p.connection_id.to_string()
            || action["argumentsTruncated"] != false
            || !serde_json::to_vec(args).is_ok_and(|bytes| bytes.len() <= 65536)
            || p.arguments_hash != canonical_checksum(args)
            || action["proposalDigest"] != p.digest()
            || action.get("consumedAt").is_some()
        {
            return Err(invalid);
        }
        Ok(Some(p))
    }
}

/// The contract version of [`BoundProposal`].
pub const BOUND_PROPOSAL_VERSION: u8 = 2;

/// A version 2 approval identity (ADR 0020, #697): the Git change of a version 1
/// proposal, for a repository named by its instance and stable id, and for a run
/// held to a delivery binding also for one attempt.
///
/// `change` has the fields of [`GitProposal`] with `version: 2`, so it never reads as
/// a version 1 proposal. Its `repository` is the canonical path the instance gave
/// when the worker resolved the project, and its `operation` is the connector's own
/// name (`repo.commit`, `repo.push`, `merge_requests.create` on GitLab, or
/// [`DELIVER`]).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BoundProposal {
    pub version: u8,
    pub instance: orbit_domain::work::CodeHost,
    pub repository_id: u64,
    /// The digest of the attempt this change is proposed for. `None` for a run that
    /// is not held to a delivery binding.
    pub attempt_digest: Option<String>,
    pub change: GitProposal,
}

/// The connector and the name of its change request operation on one kind of host.
pub(crate) fn host_names(kind: orbit_domain::work::CodeHostKind) -> (&'static str, &'static str) {
    match kind {
        orbit_domain::work::CodeHostKind::Github => ("github", "pulls.create"),
        orbit_domain::work::CodeHostKind::Gitlab => ("gitlab", "merge_requests.create"),
    }
}

impl BoundProposal {
    pub fn digest(&self) -> String {
        canonical_checksum(self)
    }

    pub fn valid(&self) -> bool {
        let c = &self.change;
        let hex64 = |s: &str| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit());
        let (_, change_request) = host_names(self.instance.kind);
        self.version == BOUND_PROPOSAL_VERSION
            && c.version == BOUND_PROPOSAL_VERSION
            && self.repository_id > 0
            && orbit_domain::work::RepositoryRef::new(
                self.instance.clone(),
                Some(self.repository_id),
                &c.repository,
            )
            .is_ok_and(|r| r.path == c.repository)
            && self.attempt_digest.as_deref().is_none_or(hex64)
            && branch_name(&c.base)
            && branch_name(&c.branch)
            && [&c.head, &c.base_sha, &c.tree]
                .into_iter()
                .all(|s| valid_oid(s))
            && hex64(&c.arguments_hash)
            && hex64(&c.policy_hash)
            && c.paths.len() <= 128
            && c.paths.iter().all(|p| {
                !p.is_empty()
                    && !p.starts_with('/')
                    && p.len() <= 512
                    && !p.chars().any(char::is_control)
                    && !p.split('/').any(|s| s == "..")
            })
            && match c.operation.as_str() {
                "repo.commit" => !c.paths.is_empty(),
                "repo.push" => c.base != c.branch,
                DELIVER => c.base != c.branch && !c.paths.is_empty(),
                other => other == change_request && c.base != c.branch,
            }
            && serde_json::to_vec(self).is_ok_and(|bytes| bytes.len() <= 32768)
    }

    /// The proposal of a GitLab approval. Unlike a GitHub request from before
    /// proposals existed, a GitLab commit, push or merge request without a complete
    /// proposal is never approvable.
    fn read(action: &Value) -> Result<Self, &'static str> {
        let invalid = "GitLab write needs a complete, current review proposal";
        let op = action["capability"].as_str().unwrap_or_default();
        let p: Self = serde_json::from_value(action["proposal"].clone()).map_err(|_| invalid)?;
        let args = &action["arguments"];
        let c = &p.change;
        // One spelling of a name, or two that agree.
        let alias = |a: &str, b: &str| match (args[a].as_str(), args[b].as_str()) {
            (Some(x), Some(y)) if x != y => Err(()),
            (x, y) => Ok(x.or(y)),
        };
        let named = |value: &str| {
            value.eq_ignore_ascii_case(&c.repository) || value == p.repository_id.to_string()
        };
        let present = |key: &str| !args[key].is_null();
        let targets = match op {
            "repo.commit" => args["message"]
                .as_str()
                .is_some_and(|m| !m.trim().is_empty()),
            "repo.push" => args["branch"] == c.branch,
            DELIVER => delivers_to(args, c),
            "merge_requests.create" => {
                alias("sourceBranch", "source_branch") == Ok(Some(c.branch.as_str()))
                    && alias("targetBranch", "target_branch")
                        .is_ok_and(|target| target.unwrap_or("main") == c.base)
                    && args["title"].as_str().is_some_and(|s| !s.trim().is_empty())
                    && ["project", "projectId"]
                        .into_iter()
                        .all(|key| !present(key) || args[key].as_str().is_some_and(named))
            }
            _ => false,
        };
        if !p.valid()
            || p.instance.kind != orbit_domain::work::CodeHostKind::Gitlab
            || c.operation != op
            || !args.is_object()
            || (present("repository") && !args["repository"].as_str().is_some_and(named))
            || !targets
            || action["connectionId"] != c.connection_id.to_string()
            || action["argumentsTruncated"] != false
            || !serde_json::to_vec(args).is_ok_and(|bytes| bytes.len() <= 65536)
            || c.arguments_hash != canonical_checksum(args)
            || action["proposalDigest"] != p.digest()
            || action.get("consumedAt").is_some()
        {
            return Err(invalid);
        }
        Ok(p)
    }
}

/// The proposal of an approval, in whichever version its connector uses. Every
/// place that reads a proposal reads it through [`Proposal::read`], so no connector's
/// write can be approved without one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proposal {
    /// GitHub: a repository named by path (version 1).
    V1(GitProposal),
    /// GitLab: a repository named by instance and id (version 2).
    V2(BoundProposal),
}

impl Proposal {
    /// `Ok(None)` when the action is not a Git write that is reviewed as a change.
    /// An error when it is one and its proposal is missing, incomplete or changed.
    pub fn read(action: &Value) -> Result<Option<Self>, &'static str> {
        let op = action["capability"].as_str().unwrap_or_default();
        if action["connector"] == "gitlab"
            && matches!(
                op,
                "repo.commit" | "repo.push" | "merge_requests.create" | DELIVER
            )
        {
            return BoundProposal::read(action).map(|p| Some(Self::V2(p)));
        }
        Ok(GitProposal::read(action)?.map(Self::V1))
    }

    /// The Git change: operation, repository path, branches, objects and paths.
    pub fn git(&self) -> &GitProposal {
        match self {
            Self::V1(p) => p,
            Self::V2(p) => &p.change,
        }
    }

    pub fn git_mut(&mut self) -> &mut GitProposal {
        match self {
            Self::V1(p) => p,
            Self::V2(p) => &mut p.change,
        }
    }

    pub fn digest(&self) -> String {
        match self {
            Self::V1(p) => p.digest(),
            Self::V2(p) => p.digest(),
        }
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::V1(p) => p.valid(),
            Self::V2(p) => p.valid(),
        }
    }

    /// What a reviewer confirms: `reviewed <object id>`.
    pub fn review_comment(&self) -> String {
        self.git().review_comment()
    }

    /// The connector whose binding the proposal was made through.
    pub fn connector(&self) -> &'static str {
        match self {
            Self::V1(_) => "github",
            Self::V2(p) => host_names(p.instance.kind).0,
        }
    }

    /// A pull request or merge request, as opposed to a commit or a push.
    pub fn opens_change_request(&self) -> bool {
        matches!(
            self.git().operation.as_str(),
            "pulls.create" | "merge_requests.create"
        )
    }

    /// One approval for a commit, a push and a change request ([`DELIVER`]).
    pub fn delivers(&self) -> bool {
        self.git().operation == DELIVER
    }

    /// The capabilities the agent's binding must hold for this proposal: its own
    /// operation, and for a combined delivery also the three it stands for.
    pub fn capabilities(&self) -> Vec<&str> {
        let own = self.git().operation.as_str();
        if !self.delivers() {
            return vec![own];
        }
        let request = match self {
            Self::V1(_) => "pulls.create",
            Self::V2(p) => host_names(p.instance.kind).1,
        };
        vec![own, "repo.commit", "repo.push", request]
    }

    /// The proposal as it is stored in the approval's requested action.
    pub fn to_value(&self) -> Value {
        match self {
            Self::V1(p) => serde_json::to_value(p),
            Self::V2(p) => serde_json::to_value(p),
        }
        .unwrap_or(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn fail_closed_on_legacy_and_invalid_refs() {
        for name in [
            "",
            "../main",
            "refs/heads/main",
            "--all",
            "a:b",
            "a//b",
            "a.lock",
            "HEAD",
        ] {
            assert!(!branch_name(name))
        }
        assert!(branch_name("orbit/issue-12"));
        assert!(
            GitProposal::read(&json!({"connector":"github","capability":"repo.push"})).is_err()
        );
        assert_eq!(
            GitProposal::read(&json!({"connector":"gitlab","capability":"repo.push"})),
            Ok(None)
        );
        assert_eq!(GitProposal::read(&json!({"capability":"bash"})), Ok(None));
    }

    fn gitlab(origin: &str) -> orbit_domain::work::CodeHost {
        orbit_domain::work::CodeHost::from_api_base(
            orbit_domain::work::CodeHostKind::Gitlab,
            &format!("{origin}/api/v4"),
        )
        .unwrap()
    }

    /// A complete GitLab approval action for `operation` with its arguments.
    fn bound_action(operation: &str, args: Value) -> (Value, BoundProposal) {
        let connection = Uuid::from_u128(7);
        let proposal = BoundProposal {
            version: 2,
            instance: gitlab("https://gitlab.example"),
            repository_id: 4711,
            attempt_digest: Some("d".repeat(64)),
            change: GitProposal {
                version: 2,
                operation: operation.into(),
                repository: "acme/platform/app".into(),
                connection_id: connection,
                base: "main".into(),
                branch: "orbit/12".into(),
                head: "1".repeat(40),
                tree: "2".repeat(40),
                base_sha: "3".repeat(40),
                paths: if operation == "merge_requests.create" {
                    vec![]
                } else {
                    vec!["README.md".into()]
                },
                arguments_hash: canonical_checksum(&args),
                policy_hash: "4".repeat(64),
                dispatched_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            },
        };
        let action = json!({
            "connector": "gitlab",
            "capability": operation,
            "connectionId": connection,
            "arguments": args,
            "argumentsTruncated": false,
            "proposal": proposal,
            "proposalDigest": proposal.digest(),
        });
        (action, proposal)
    }

    #[test]
    fn a_gitlab_write_is_approvable_only_with_its_own_complete_proposal() {
        let merge = json!({"sourceBranch": "orbit/12", "targetBranch": "main", "title": "Fix"});
        for (operation, args) in [
            ("repo.commit", json!({"message": "Fix"})),
            ("repo.push", json!({"branch": "orbit/12"})),
            ("merge_requests.create", merge.clone()),
        ] {
            let (action, proposal) = bound_action(operation, args);
            assert!(proposal.valid(), "{operation}");
            let read = Proposal::read(&action).unwrap().unwrap();
            assert_eq!(read, Proposal::V2(proposal.clone()), "{operation}");
            assert_eq!(read.connector(), "gitlab");
            assert_eq!(read.digest(), proposal.digest());
            assert_eq!(
                read.opens_change_request(),
                operation == "merge_requests.create"
            );

            // No proposal, as an older worker sends: refused, not "nothing to review".
            let mut without = action.clone();
            without.as_object_mut().unwrap().remove("proposal");
            assert!(Proposal::read(&without).is_err(), "{operation}");
            // A GitHub-shaped proposal says nothing about the project's identity.
            let mut github_shaped = action.clone();
            let mut change = proposal.change.clone();
            change.version = 1;
            change.repository = "acme/app".into();
            github_shaped["proposal"] = json!(change);
            github_shaped["proposalDigest"] = json!(change.digest());
            assert!(Proposal::read(&github_shaped).is_err(), "{operation}");
            // Changed arguments, a truncated copy, a used grant, another connection.
            for (key, value) in [
                ("arguments", json!({"branch": "other"})),
                ("argumentsTruncated", json!(true)),
                ("consumedAt", json!("2026-01-01T00:00:00Z")),
                ("connectionId", json!(Uuid::from_u128(8))),
                ("proposalDigest", json!("0".repeat(64))),
            ] {
                let mut changed = action.clone();
                changed[key] = value;
                assert!(Proposal::read(&changed).is_err(), "{operation} {key}");
            }
        }
        // GitLab tools that are not Git changes need no proposal; GitHub keeps version 1.
        for capability in ["merge_requests.comment", "issues.update"] {
            let action = json!({"connector": "gitlab", "capability": capability});
            assert_eq!(Proposal::read(&action), Ok(None), "{capability}");
        }
        assert!(Proposal::read(&json!({"connector":"github","capability":"repo.push"})).is_err());
        assert_eq!(Proposal::read(&json!({"capability":"bash"})), Ok(None));
    }

    /// A complete GitHub approval action for a combined delivery.
    fn github_delivery(args: Value) -> (Value, GitProposal) {
        let connection = Uuid::from_u128(7);
        let proposal = GitProposal {
            version: 1,
            operation: DELIVER.into(),
            repository: "acme/app".into(),
            connection_id: connection,
            base: "main".into(),
            branch: "orbit/12".into(),
            head: "1".repeat(40),
            tree: "2".repeat(40),
            base_sha: "3".repeat(40),
            paths: vec!["README.md".into()],
            arguments_hash: canonical_checksum(&args),
            policy_hash: "4".repeat(64),
            dispatched_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
        };
        let action = json!({
            "connector": "github",
            "capability": DELIVER,
            "connectionId": connection,
            "arguments": args,
            "argumentsTruncated": false,
            "proposal": proposal,
            "proposalDigest": proposal.digest(),
        });
        (action, proposal)
    }

    /// #672: one approval for a commit, a push and a change request is given only for
    /// a proposal that names the commit, the branch and the request's text.
    #[test]
    fn a_combined_delivery_is_approvable_only_with_its_own_complete_proposal() {
        let args = json!({"message": "Fix", "branch": "orbit/12", "base": "main",
            "title": "Fix the thing", "body": "Fixes #12"});
        let (github, v1) = github_delivery(args.clone());
        let (gitlab, v2) = bound_action(DELIVER, args.clone());
        assert!(v1.valid() && v2.valid());
        for (action, expected) in [(github, Proposal::V1(v1)), (gitlab, Proposal::V2(v2))] {
            let host = expected.connector();
            let read = Proposal::read(&action).unwrap().unwrap();
            assert_eq!(read, expected, "{host}");
            assert!(read.delivers() && !read.opens_change_request(), "{host}");
            let request = if host == "gitlab" {
                "merge_requests.create"
            } else {
                "pulls.create"
            };
            assert_eq!(
                read.capabilities(),
                [DELIVER, "repo.commit", "repo.push", request]
            );
            // The reviewer confirms the commit that is pushed, not a tree.
            assert_eq!(
                read.review_comment(),
                format!("reviewed {}", "1".repeat(40))
            );

            // Never an ordinary approval without a diff: no proposal is a refusal.
            let mut without = action.clone();
            without.as_object_mut().unwrap().remove("proposal");
            assert!(Proposal::read(&without).is_err(), "{host}");
            // Every argument a reviewer reads is part of what was approved.
            for (key, value) in [
                ("message", json!(" ")),
                ("title", json!("")),
                ("branch", json!("orbit/13")),
                ("base", json!("release")),
                ("base", Value::Null),
                ("body", json!("Something else")),
                ("repository", json!("acme/other")),
            ] {
                let mut changed = action.clone();
                changed["arguments"][key] = value;
                assert!(Proposal::read(&changed).is_err(), "{host} {key}");
            }
            let mut used = action.clone();
            used["consumedAt"] = json!("2026-01-01T00:00:00Z");
            assert!(Proposal::read(&used).is_err(), "{host}");
            // Nothing to deliver, or a branch delivered into itself.
            let mut empty = expected.clone();
            empty.git_mut().paths.clear();
            let mut same = expected.clone();
            same.git_mut().branch = "main".into();
            assert!(!empty.valid() && !same.valid(), "{host}");
        }
    }

    #[test]
    fn a_merge_request_proposal_names_one_project_and_one_pair_of_branches() {
        let base = json!({"sourceBranch": "orbit/12", "targetBranch": "main", "title": "Fix"});
        let accepted = |args: Value| {
            let (action, _) = bound_action("merge_requests.create", args);
            Proposal::read(&action).is_ok()
        };
        assert!(accepted(base.clone()));
        // Either spelling, the default target, the project by path (any case) or by id.
        assert!(accepted(
            json!({"source_branch": "orbit/12", "title": "Fix"})
        ));
        for project in ["acme/platform/app", "Acme/Platform/App", "4711"] {
            let mut args = base.clone();
            args["project"] = json!(project);
            assert!(accepted(args), "{project}");
        }
        // Two spellings that disagree, another branch, another project, no title.
        for (key, value) in [
            ("source_branch", json!("orbit/13")),
            ("target_branch", json!("release")),
            ("sourceBranch", json!("orbit/13")),
            ("targetBranch", json!("release")),
            ("project", json!("acme/other")),
            ("projectId", json!("4712")),
            ("repository", json!("acme/other")),
            ("title", json!(" ")),
        ] {
            let mut args = base.clone();
            args[key] = value;
            assert!(!accepted(args), "{key}");
        }
    }

    #[test]
    fn a_bound_proposal_is_one_project_on_one_instance_for_one_attempt() {
        let (_, proposal) = bound_action("repo.push", json!({"branch": "orbit/12"}));
        let digest = proposal.digest();
        let mut changes: Vec<(&str, BoundProposal)> = Vec::new();
        let mut other = proposal.clone();
        other.repository_id = 4712;
        changes.push(("another project id under the same path", other));
        let mut other = proposal.clone();
        other.instance = gitlab("https://gitlab.other.example");
        changes.push(("the same id on another instance", other));
        let mut other = proposal.clone();
        other.attempt_digest = Some("e".repeat(64));
        changes.push(("another attempt", other));
        let mut other = proposal.clone();
        other.attempt_digest = None;
        changes.push(("no attempt", other));
        let mut other = proposal.clone();
        other.change.head = "9".repeat(40);
        changes.push(("another commit", other));
        for (what, other) in &changes {
            assert!(other.valid(), "{what}");
            assert_ne!(other.digest(), digest, "{what}");
        }
        // Neither version reads as the other, and the Git change alone is not the
        // identity of a version 2 proposal.
        assert!(!proposal.change.valid());
        assert_ne!(proposal.change.digest(), digest);
        for invalid in [
            {
                let mut p = proposal.clone();
                p.repository_id = 0;
                p
            },
            {
                let mut p = proposal.clone();
                p.version = 1;
                p
            },
            {
                let mut p = proposal.clone();
                p.change.version = 1;
                p
            },
            {
                let mut p = proposal.clone();
                p.change.repository = "acme".into();
                p
            },
            {
                let mut p = proposal.clone();
                p.attempt_digest = Some("short".into());
                p
            },
            {
                let mut p = proposal.clone();
                p.change.operation = "pulls.create".into();
                p
            },
            {
                let mut p = proposal.clone();
                p.instance.kind = orbit_domain::work::CodeHostKind::Github;
                p
            },
        ] {
            assert!(
                !invalid.valid() || {
                    // A GitHub instance is a valid shape but never a GitLab approval.
                    let mut action = bound_action("repo.push", json!({"branch": "orbit/12"})).0;
                    action["proposal"] = json!(invalid);
                    action["proposalDigest"] = json!(invalid.digest());
                    Proposal::read(&action).is_err()
                },
                "{invalid:?}"
            );
        }
    }
}
