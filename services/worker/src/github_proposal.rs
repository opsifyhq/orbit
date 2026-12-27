//! Resolve targets through the binding and checkout manifest, never via an agent URL.
use super::*;
use orbit_contracts::proposal::{branch_name, policy_hash, GitProposal, Proposal, DELIVER};

/// The proposal of a Git write that needs approval, for the code host of its binding.
/// `None` for every other tool.
pub(super) async fn prepare(
    state: &BrokerState,
    tool: &ToolSpec,
    args: &Value,
) -> anyhow::Result<Option<Proposal>> {
    if state.binding(tool).slug == "gitlab"
        && matches!(
            tool.capability.as_str(),
            "repo.commit" | "repo.push" | "merge_requests.create" | DELIVER
        )
    {
        return gitlab_proposal::prepare(state, tool, args).await.map(Some);
    }
    Ok(prepare_github(state, tool, args).await?.map(Proposal::V1))
}

async fn prepare_github(
    state: &BrokerState,
    tool: &ToolSpec,
    args: &Value,
) -> anyhow::Result<Option<GitProposal>> {
    let binding = state.binding(tool);
    if binding.slug != "github"
        || !matches!(
            tool.capability.as_str(),
            "repo.commit" | "repo.push" | "pulls.create" | DELIVER
        )
    {
        return Ok(None);
    }
    let ConnectorClient::Github(config) = &binding.client else {
        anyhow::bail!("wrong binding")
    };
    anyhow::ensure!(
        args.is_object() && serde_json::to_vec(args)?.len() <= APPROVAL_ARGUMENTS_LIMIT,
        "incomplete arguments"
    );
    let requested = args.get("repository").and_then(Value::as_str);
    let pull = tool.capability == "pulls.create";
    let deliver = tool.capability == DELIVER;
    let full = args["owner"]
        .as_str()
        .zip(args["repo"].as_str())
        .map(|(o, r)| format!("{o}/{r}"));
    let (root, id, repo) = state
        .repo_target(requested.or(full.as_deref()), binding.connection.id)
        .map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        id == binding.connection.id,
        "approval requires the checkout binding"
    );
    let spec = state
        .repo_specs
        .iter()
        .find(|s| Some(&s.repository) == repo.as_ref());
    let resolved = repo
        .or_else(|| crate::git::input_string(&state.execution.input, "repository"))
        .or_else(|| config.default_repository.clone());
    let (owner, name) = if pull {
        config.repo(args)
    } else {
        config.repo(&json!({ "repository": resolved }))
    }
    .map_err(anyhow::Error::msg)?;
    let repository = format!("{owner}/{name}");
    anyhow::ensure!(
        requested.is_none_or(|v| v.eq_ignore_ascii_case(&repository))
            && resolved
                .as_ref()
                .is_none_or(|r| r.eq_ignore_ascii_case(&repository)),
        "conflicting repository"
    );
    // The broker has written the base of a pull request into the arguments.
    let base = if pull || deliver {
        args["base"].as_str().unwrap_or_default().to_owned()
    } else {
        state.checkout_base(&root, spec).await
    };
    let branch = args[if pull { "head" } else { "branch" }]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    anyhow::ensure!(
        branch_name(&base) && (tool.capability == "repo.commit" || branch_name(&branch)),
        "invalid branch"
    );
    let mut proposal = GitProposal {
        version: 1,
        operation: tool.capability.clone(),
        repository,
        connection_id: id,
        base,
        branch,
        head: String::new(),
        tree: String::new(),
        base_sha: String::new(),
        paths: vec![],
        arguments_hash: orbit_domain::canonical_checksum(args),
        policy_hash: policy_hash(
            state.execution.agent_version_id,
            state.autonomy.level(),
            state.approval_mode,
            &state.tool_policies,
            &binding.connection.config,
        ),
        dispatched_at: state
            .execution
            .started_at
            .ok_or_else(|| anyhow::anyhow!("missing dispatch"))?,
    };
    if pull {
        proposal.base_sha =
            github::branch(&state.http, config, &proposal.repository, &proposal.base)
                .await?
                .0;
        (proposal.head, proposal.tree) =
            github::branch(&state.http, config, &proposal.repository, &proposal.branch).await?;
    } else if deliver {
        let message = args["message"].as_str().unwrap_or_default();
        let (root, dir) = (&root, &state.harness_dir);
        crate::git::review::snapshot_delivery(root, dir, &mut proposal, message, &state.cancel)
            .await?;
        // The pull request is opened against the base the diff was made from. A base
        // that moved since the checkout is refused here, before a person is asked.
        let remote = github::branch(&state.http, config, &proposal.repository, &proposal.base);
        anyhow::ensure!(
            remote.await?.0 == proposal.base_sha,
            "the base branch moved"
        );
    } else {
        crate::git::review::snapshot(&root, &state.harness_dir, &mut proposal, &state.cancel)
            .await?;
    }
    anyhow::ensure!(proposal.valid(), "proposal unavailable");
    Ok(Some(proposal))
}

/// Show the reviewer the change itself (#659). The proposal names objects that exist only
/// in this worker's checkout until they are pushed, so the diff has to come from here.
/// Never fails the tool call: a missing upload leaves the reviewer the checkout procedure.
pub(super) async fn upload_evidence(state: &BrokerState, tool: &ToolSpec, p: &Proposal) {
    let binding = state.binding(tool);
    let git = p.git();
    let Ok((root, id, _)) = state.repo_target(Some(&git.repository), binding.connection.id) else {
        return;
    };
    if id != git.connection_id {
        return;
    }
    let built = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        crate::git::review::evidence(&root, p, &state.secrets, &state.cancel),
    )
    .await;
    let outcome = match built {
        Ok(Ok(evidence)) => {
            let upload = orbit_contracts::review::AnyReviewUpload::new(p, evidence);
            state
                .client
                .review_evidence(state.execution.id, &upload)
                .await
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Err(anyhow::anyhow!("timed out")),
    };
    if let Err(error) = outcome {
        // The error text can name paths of the repository; keep it out of events.
        tracing::warn!(execution_id = %state.execution.id, "review evidence unavailable: {error}");
    }
}

pub(super) async fn consume(
    state: &BrokerState,
    tool: &ToolSpec,
    args: &Value,
    approval: &Approval,
    p: &Proposal,
) -> anyhow::Result<()> {
    let binding = state.binding(tool);
    let git = p.git();
    anyhow::ensure!(
        !state.cancel.is_cancelled()
            && approval.execution_id == state.execution.id
            && Proposal::read(&approval.requested_action)
                .ok()
                .flatten()
                .as_ref()
                == Some(p)
            && git.arguments_hash == orbit_domain::canonical_checksum(args)
            && approval.comment.as_deref() == Some(&p.review_comment()),
        "proposal changed"
    );
    let fresh = state
        .client
        .connection(state.execution.id, git.connection_id)
        .await?;
    anyhow::ensure!(
        fresh.connection.id == binding.connection.id
            && fresh.connection.is_usable()
            && fresh.connector.slug == p.connector()
            && fresh.connection.config == binding.connection.config,
        "binding changed"
    );
    if !p.opens_change_request() {
        let (root, id, _) = state
            .repo_target(Some(&git.repository), binding.connection.id)
            .map_err(anyhow::Error::msg)?;
        anyhow::ensure!(id == git.connection_id, "changed connection");
        let (dir, cancel) = (&state.harness_dir, &state.cancel);
        if p.delivers() {
            let message = args["message"].as_str().unwrap_or_default();
            crate::git::review::recheck_delivery(&root, dir, p, message, cancel).await?;
        } else {
            crate::git::review::recheck(&root, dir, p, cancel).await?;
        }
    }
    // The approval is spent only on the project and refs the reviewer saw.
    match (p, &binding.client) {
        (Proposal::V2(bound), _) => gitlab_proposal::still_current(state, tool, bound).await?,
        (Proposal::V1(change), ConnectorClient::Github(config)) if p.delivers() => {
            let (base, _) =
                github::branch(&state.http, config, &change.repository, &change.base).await?;
            anyhow::ensure!(
                base == change.base_sha,
                gitlab_proposal::RecheckFailure(gitlab_proposal::DELIVERY_BASE_CHANGED)
            );
        }
        _ => {}
    }
    state
        .client
        .consume_approval(state.execution.id, approval.id, p.digest())
        .await
}
