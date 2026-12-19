//! Receipts for GitHub pushes and pull requests (#657). Identities come from the
//! binding, the checkout and GitHub's response. Nothing here is agent text.
use super::*;
use orbit_contracts::delivery::{
    GithubWriteConfirmation, GithubWriteIntent, PullIdentity, RECEIPT_VERSION,
};
use orbit_contracts::proposal::GitProposal;

/// `Ok(None)` when the write cannot be described by a v1 receipt, such as a pull
/// request from a fork. It then proceeds as before and cannot be verified later.
pub(super) async fn intent(
    state: &BrokerState,
    tool: &ToolSpec,
    args: &Value,
    reviewed: Option<&GitProposal>,
    approval_id: Option<Uuid>,
    write_id: Uuid,
) -> anyhow::Result<Option<GithubWriteIntent>> {
    let binding = state.binding(tool);
    let dispatched_at = state
        .execution
        .started_at
        .ok_or_else(|| anyhow::anyhow!("missing dispatch"))?;
    let pull = tool.capability == "pulls.create";
    let mut intent = GithubWriteIntent {
        version: RECEIPT_VERSION,
        write_id,
        capability: tool.capability.clone(),
        dispatched_at,
        connection_id: binding.connection.id,
        repository: String::new(),
        branch: String::new(),
        base: None,
        sha: None,
        approval_id: None,
        proposal_digest: None,
    };
    if let Some(p) = reviewed {
        intent.connection_id = p.connection_id;
        intent.repository = p.repository.clone();
        intent.branch = p.branch.clone();
        intent.base = pull.then(|| p.base.clone());
        intent.sha = Some(p.head.clone());
        intent.approval_id = approval_id;
        intent.proposal_digest = Some(p.digest());
        anyhow::ensure!(
            approval_id.is_some() && intent.valid(),
            "incomplete reviewed write"
        );
        return Ok(Some(intent));
    }
    if pull {
        let ConnectorClient::Github(config) = &binding.client else {
            anyhow::bail!("wrong binding")
        };
        let (owner, name) = config
            .repo(&normalize_github_args(args))
            .map_err(anyhow::Error::msg)?;
        intent.repository = format!("{owner}/{name}");
        intent.branch = args["head"].as_str().unwrap_or_default().to_owned();
        intent.base = Some(args["base"].as_str().unwrap_or("main").to_owned());
    } else {
        let ConnectorClient::Github(config) = &binding.client else {
            anyhow::bail!("wrong binding")
        };
        let requested = args.get("repository").and_then(Value::as_str);
        let (workspace, connection_id, repository) = state
            .repo_target(requested, binding.connection.id)
            .map_err(anyhow::Error::msg)?;
        // The push uses the credential and allowlist of the connection it goes
        // through, so that must be the binding the policy evaluated.
        anyhow::ensure!(
            connection_id == binding.connection.id,
            "the repository is checked out through another connection"
        );
        let repository = repository
            .or_else(|| crate::git::input_string(&state.execution.input, "repository"))
            .or_else(|| config.default_repository.clone())
            .ok_or_else(|| anyhow::anyhow!("no repository is configured"))?;
        let (owner, name) = config
            .repo(&normalize_github_args(&json!({ "repository": repository })))
            .map_err(anyhow::Error::msg)?;
        // `repo` falls back to the default repository for a name it cannot split.
        anyhow::ensure!(
            format!("{owner}/{name}").eq_ignore_ascii_case(&repository),
            "conflicting repository"
        );
        intent.repository = repository;
        intent.branch = args["branch"].as_str().unwrap_or_default().to_owned();
        intent.sha = Some(crate::git::head_sha(&workspace, &state.cancel).await?);
    }
    Ok(intent.valid().then_some(intent))
}

/// Build the confirmation from the result of the write. `None` when GitHub's
/// answer names another repository, branch or commit than the intent.
pub(super) fn confirmation(
    intent: &GithubWriteIntent,
    result: &Value,
) -> Option<GithubWriteConfirmation> {
    let text = |key: &str| result[key].as_str();
    let pull = if intent.capability == "pulls.create" {
        let same =
            |key: &str| text(key).is_some_and(|r| r.eq_ignore_ascii_case(&intent.repository));
        if !same("headRepository")
            || !same("baseRepository")
            || text("head") != Some(&intent.branch)
        {
            return None;
        }
        Some(PullIdentity {
            number: result["number"].as_u64()?,
            id: result["id"].as_u64()?,
            base: text("base")?.to_owned(),
            base_sha: text("baseSha")?.to_owned(),
        })
    } else {
        if text("branch") != Some(&intent.branch) {
            return None;
        }
        None
    };
    let confirmation = GithubWriteConfirmation {
        write_id: intent.write_id,
        capability: intent.capability.clone(),
        repository: intent.repository.clone(),
        branch: intent.branch.clone(),
        sha: text(if pull.is_some() { "headSha" } else { "sha" })?.to_owned(),
        pull,
    };
    confirmation.answers(intent).then_some(confirmation)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const BASE: &str = "89abcdef0123456789abcdef0123456789abcdef";

    fn intent(capability: &str) -> GithubWriteIntent {
        let pull = capability == "pulls.create";
        GithubWriteIntent {
            version: RECEIPT_VERSION,
            write_id: Uuid::nil(),
            capability: capability.into(),
            dispatched_at: chrono::Utc::now(),
            connection_id: Uuid::nil(),
            repository: "acme/app".into(),
            branch: "orbit/issue-12".into(),
            base: pull.then(|| "main".into()),
            sha: (!pull).then(|| SHA.into()),
            approval_id: None,
            proposal_digest: None,
        }
    }

    #[test]
    fn a_push_is_confirmed_only_for_the_recorded_commit_and_branch() {
        let push = intent("repo.push");
        let pushed =
            json!({"status":"pushed","repository":"acme/app","branch":"orbit/issue-12","sha":SHA});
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
    fn a_pull_request_is_confirmed_only_from_github_identities() {
        let create = intent("pulls.create");
        let created = json!({"number":7,"id":2_900_000_000_u64,"head":"orbit/issue-12","base":"main",
            "headSha":SHA,"baseSha":BASE,"headRepository":"Acme/App","baseRepository":"acme/app",
            "url":"https://github.com/acme/app/pull/7","body":"Fixes #12"});
        let confirmed = confirmation(&create, &created).unwrap();
        assert_eq!(
            (
                confirmed.sha.as_str(),
                confirmed.pull.as_ref().unwrap().number
            ),
            (SHA, 7)
        );
        assert_eq!(confirmed.pull.unwrap().id, 2_900_000_000);
        for (key, value) in [
            ("headRepository", json!("mallory/app")),
            ("baseRepository", json!("acme/other")),
            ("head", json!("orbit/issue-13")),
            ("base", json!("release")),
            ("headSha", json!("moved")),
            ("number", Value::Null),
            ("id", json!("7")),
            ("baseSha", Value::Null),
        ] {
            let mut other = created.clone();
            other[key] = value;
            assert!(confirmation(&create, &other).is_none(), "{other}");
        }
        // A reviewed head must be the head GitHub reports.
        let mut reviewed = create.clone();
        reviewed.sha = Some(BASE.into());
        assert!(confirmation(&reviewed, &created).is_none());
    }
}
