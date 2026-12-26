//! Receipts for GitLab pushes and merge requests (#698). Identities come from the
//! binding, the checkout, the reviewed proposal and the instance's own answers, read
//! by project id. Nothing here is agent text.
use super::*;
use orbit_contracts::delivery::{
    BoundWriteConfirmation, BoundWriteIntent, ChangeRequestIdentity, BOUND_RECEIPT_VERSION,
};
use orbit_contracts::proposal::BoundProposal;

/// One write that is about to happen, and for a merge request the commit its target
/// branch pointed at when the write was recorded.
pub(super) struct Target {
    pub intent: BoundWriteIntent,
    pub base_sha: Option<String>,
}

impl Target {
    pub(super) fn merge(&self) -> Option<gitlab::MergeTarget<'_>> {
        let intent = &self.intent;
        Some(gitlab::MergeTarget {
            repository_id: intent.repository_id,
            repository: &intent.repository,
            branch: &intent.branch,
            base: intent.base.as_deref()?,
            head: &intent.sha,
            base_sha: self.base_sha.as_deref()?,
        })
    }
}

/// What the broker is about to write. A reviewed write is the reviewed proposal. A
/// write that policy allows without a review is resolved here the same way a review
/// would have resolved it: the project by id on the connection's own instance, the
/// commit from the checkout for a push, and both branch heads from the instance for a
/// merge request. An error means the target cannot be named, and nothing is written.
pub(super) async fn intent(
    state: &BrokerState,
    tool: &ToolSpec,
    args: &Value,
    reviewed: Option<&BoundProposal>,
    approval_id: Option<Uuid>,
    write_id: Uuid,
) -> anyhow::Result<Target> {
    let dispatched_at = state
        .execution
        .started_at
        .ok_or_else(|| anyhow::anyhow!("missing dispatch"))?;
    let merge = tool.capability == "merge_requests.create";
    let target = if let Some(p) = reviewed {
        let change = &p.change;
        anyhow::ensure!(
            approval_id.is_some()
                && (change.operation == tool.capability
                    || change.operation == orbit_contracts::proposal::DELIVER),
            "incomplete reviewed write"
        );
        Target {
            intent: BoundWriteIntent {
                version: BOUND_RECEIPT_VERSION,
                write_id,
                capability: tool.capability.clone(),
                dispatched_at,
                connection_id: change.connection_id,
                instance: p.instance.clone(),
                repository_id: p.repository_id,
                repository: change.repository.clone(),
                attempt_digest: p.attempt_digest.clone(),
                branch: change.branch.clone(),
                base: merge.then(|| change.base.clone()),
                sha: change.head.clone(),
                approval_id,
                proposal_digest: Some(p.digest()),
            },
            base_sha: merge.then(|| change.base_sha.clone()),
        }
    } else {
        let resolved = gitlab_proposal::resolve(state, tool, args).await?;
        let (branch, base, sha, base_sha) = if merge {
            let (source, target) =
                gitlab::merge_request_branches(args).map_err(anyhow::Error::msg)?;
            let head = |branch: String| async move {
                gitlab::branch_head(&state.http, resolved.config, resolved.project_id, &branch)
                    .await
                    .map_err(anyhow::Error::msg)
            };
            let sha = head(source.clone()).await?;
            let base_sha = head(target.clone()).await?;
            (source, Some(target), sha, Some(base_sha))
        } else {
            let root = resolved
                .checkout
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("a push needs the run's checkout"))?;
            let branch = args["branch"].as_str().unwrap_or_default().to_owned();
            let sha = crate::git::head_sha(root, &state.cancel).await?;
            (branch, None, sha, None)
        };
        Target {
            intent: BoundWriteIntent {
                version: BOUND_RECEIPT_VERSION,
                write_id,
                capability: tool.capability.clone(),
                dispatched_at,
                connection_id: state.binding(tool).connection.id,
                instance: resolved.instance,
                repository_id: resolved.project_id,
                repository: resolved.path,
                attempt_digest: resolved.attempt_digest,
                branch,
                base,
                sha,
                approval_id: None,
                proposal_digest: None,
            },
            base_sha,
        }
    };
    anyhow::ensure!(
        target.intent.valid() && target.intent.base.is_some() == target.base_sha.is_some(),
        "the write names no valid target"
    );
    Ok(target)
}

/// After a push: the branch of the recorded project, read by id, points at the
/// recorded commit. Anything else is reported, never assumed to have worked.
pub(super) async fn confirm_push(
    state: &BrokerState,
    tool: &ToolSpec,
    intent: &BoundWriteIntent,
) -> anyhow::Result<()> {
    let ConnectorClient::Gitlab(config) = &state.binding(tool).client else {
        anyhow::bail!("wrong binding")
    };
    let head = gitlab::branch_head(&state.http, config, intent.repository_id, &intent.branch)
        .await
        .map_err(|_| anyhow::anyhow!("unconfirmed GitLab push: the branch could not be read"))?;
    anyhow::ensure!(
        head == intent.sha,
        "unconfirmed GitLab push: the branch does not point at the recorded commit"
    );
    Ok(())
}

/// Build the confirmation from the result of the write. `None` when the result names
/// another project, branch or commit than the intent.
pub(super) fn confirmation(
    intent: &BoundWriteIntent,
    result: &Value,
) -> Option<BoundWriteConfirmation> {
    let text = |key: &str| result[key].as_str();
    let (branch, change_request) = if intent.opens_change_request() {
        if result["projectId"].as_u64() != Some(intent.repository_id) {
            return None;
        }
        let identity = ChangeRequestIdentity {
            number: result["iid"].as_u64()?,
            id: result["id"].as_u64()?,
            base: text("targetBranch")?.to_owned(),
            base_sha: text("baseSha")?.to_owned(),
            source_repository_id: result["sourceProjectId"].as_u64()?,
            target_repository_id: result["targetProjectId"].as_u64()?,
        };
        (text("sourceBranch")?, Some(identity))
    } else {
        (text("branch")?, None)
    };
    let confirmation = BoundWriteConfirmation {
        write_id: intent.write_id,
        capability: intent.capability.clone(),
        repository_id: intent.repository_id,
        branch: branch.to_owned(),
        sha: text("sha")?.to_owned(),
        change_request,
    };
    confirmation.answers(intent).then_some(confirmation)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const BASE: &str = "89abcdef0123456789abcdef0123456789abcdef";

    fn intent(capability: &str) -> BoundWriteIntent {
        let merge = capability == "merge_requests.create";
        BoundWriteIntent {
            version: BOUND_RECEIPT_VERSION,
            write_id: Uuid::nil(),
            capability: capability.into(),
            dispatched_at: chrono::Utc::now(),
            connection_id: Uuid::nil(),
            instance: orbit_domain::work::CodeHost::from_api_base(
                orbit_domain::work::CodeHostKind::Gitlab,
                "https://gitlab.example.com/api/v4",
            )
            .unwrap(),
            repository_id: 4711,
            repository: "acme/platform/app".into(),
            attempt_digest: None,
            branch: "orbit/issue-12".into(),
            base: merge.then(|| "main".into()),
            sha: SHA.into(),
            approval_id: None,
            proposal_digest: None,
        }
    }

    #[test]
    fn a_push_is_confirmed_only_for_the_recorded_commit_and_branch() {
        let push = intent("repo.push");
        let pushed = json!({"status":"pushed","repository":"acme/platform/app",
            "branch":"orbit/issue-12","sha":SHA});
        assert_eq!(confirmation(&push, &pushed).unwrap().sha, SHA);
        for (key, value) in [
            ("sha", json!(BASE)),
            ("branch", json!("main")),
            ("sha", Value::Null),
        ] {
            let mut other = pushed.clone();
            other[key] = value;
            assert!(confirmation(&push, &other).is_none(), "{other}");
        }
    }

    #[test]
    fn a_merge_request_is_confirmed_only_from_the_instances_identities() {
        let create = intent("merge_requests.create");
        let created = json!({"iid":7,"id":9007,"sourceBranch":"orbit/issue-12","targetBranch":"main",
            "sha":SHA,"baseSha":BASE,"projectId":4711,"sourceProjectId":4711,"targetProjectId":4711,
            "url":"https://gitlab.example.com/acme/platform/app/-/merge_requests/7"});
        let confirmed = confirmation(&create, &created).unwrap();
        let identity = confirmed.change_request.unwrap();
        assert_eq!((identity.number, identity.id), (7, 9007));
        for (key, value) in [
            // A fork, another target project, or the same path under another id.
            ("sourceProjectId", json!(9000)),
            ("targetProjectId", json!(4712)),
            ("projectId", json!(4712)),
            ("sourceBranch", json!("orbit/issue-13")),
            ("targetBranch", json!("release")),
            ("sha", json!(BASE)),
            ("iid", Value::Null),
            ("id", json!("9007")),
            ("baseSha", Value::Null),
        ] {
            let mut other = created.clone();
            other[key] = value;
            assert!(confirmation(&create, &other).is_none(), "{other}");
        }
    }
}
