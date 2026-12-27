//! GitLab proposals (#697). The project is resolved to its id and canonical path on
//! the connection's own instance before a reviewer is asked, and read again by id
//! before the approval is spent and after the write.
use super::*;
use orbit_contracts::proposal::{
    branch_name, policy_hash, BoundProposal, GitProposal, Proposal, BOUND_PROPOSAL_VERSION, DELIVER,
};
use orbit_domain::work::{CodeHost, CodeHostKind};

fn client(binding: &Binding) -> anyhow::Result<&GitLabClientConfig> {
    match &binding.client {
        ConnectorClient::Gitlab(config) => Ok(config),
        _ => anyhow::bail!("wrong binding"),
    }
}

/// The checkout of `path` in this run's workspace, made through this binding.
fn checkout_of(
    state: &BrokerState,
    binding: &Binding,
    config: &GitLabClientConfig,
    path: &str,
) -> anyhow::Result<std::path::PathBuf> {
    let (root, id, repo) = state
        .repo_target(Some(path), binding.connection.id)
        .map_err(anyhow::Error::msg)?;
    let name = repo
        .or_else(|| crate::git::input_string(&state.execution.input, "repository"))
        .or_else(|| config.default_project.clone())
        .unwrap_or_default();
    anyhow::ensure!(
        id == binding.connection.id && name.trim().trim_matches('/').eq_ignore_ascii_case(path),
        "the project is not this run's checkout"
    );
    Ok(root)
}

/// The project a merge request names, before the instance is asked: its project
/// argument, else the run's checkout through this binding (as [`resolve`] takes them).
pub(super) fn named_project(
    state: &BrokerState,
    binding: &Binding,
    config: &GitLabClientConfig,
    args: &Value,
) -> Option<String> {
    if gitlab::names_project(args) {
        return config.project_to_resolve(args).ok();
    }
    let requested = args.get("repository").and_then(Value::as_str);
    let (_, id, repo) = state.repo_target(requested, binding.connection.id).ok()?;
    if id != binding.connection.id {
        return None;
    }
    repo.or_else(|| crate::git::input_string(&state.execution.input, "repository"))
        .or_else(|| config.default_project.clone())
}

/// The project a GitLab write is for, as this run and the instance know it.
pub(super) struct Resolved<'a> {
    pub config: &'a GitLabClientConfig,
    pub instance: CodeHost,
    pub project_id: u64,
    /// The project's path on the instance now.
    pub path: String,
    /// The run's checkout of the project, when the write was named through it.
    pub checkout: Option<std::path::PathBuf>,
    /// The attempt the run is held to, if any.
    pub attempt_digest: Option<String>,
}

/// Resolve the project a commit, push or merge request names to its id and current
/// path on the connection's own instance (#697). Refuses a project outside the
/// connection, a checkout whose project moved, and a project other than the one a
/// run is bound to. Used before a review and, for a write that needs none, before the
/// write is recorded (#698).
pub(super) async fn resolve<'a>(
    state: &'a BrokerState,
    tool: &ToolSpec,
    args: &Value,
) -> anyhow::Result<Resolved<'a>> {
    let binding = state.binding(tool);
    let config = client(binding)?;
    let instance = CodeHost::from_api_base(CodeHostKind::Gitlab, &config.base_url)
        .map_err(anyhow::Error::msg)?;
    let merge_request = tool.capability == "merge_requests.create";
    let requested = args.get("repository").and_then(Value::as_str);
    if merge_request || tool.capability == DELIVER {
        // A title or draft that cannot be sent is refused before a review and a receipt.
        gitlab::merge_request_title(args).map_err(anyhow::Error::msg)?;
    }

    // The project as the agent or the checkout names it, then as the instance knows it.
    // A merge request without a project argument is for the run's checkout.
    let explicit = merge_request && gitlab::names_project(args);
    let (named, checkout) = if explicit {
        let named = config.project_to_resolve(args);
        (named.map_err(anyhow::Error::msg)?, None)
    } else {
        let (root, id, repo) = state
            .repo_target(requested, binding.connection.id)
            .map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            id == binding.connection.id,
            "approval requires the checkout binding"
        );
        let name = repo
            .or_else(|| crate::git::input_string(&state.execution.input, "repository"))
            .or_else(|| config.default_project.clone())
            .ok_or_else(|| anyhow::anyhow!("no repository is configured for this workspace"))?;
        let named = config
            .project_to_resolve(&json!({ "project": name }))
            .map_err(anyhow::Error::msg)?;
        (named, Some(root))
    };
    let (project_id, path) = gitlab::resolve_project(&state.http, config, &named)
        .await
        .map_err(anyhow::Error::msg)?;
    let names = |value: &str| {
        let value = value.trim().trim_matches('/');
        value.eq_ignore_ascii_case(&path) || value == project_id.to_string()
    };
    anyhow::ensure!(
        config.allows(project_id, &path) && requested.is_none_or(names),
        "project outside the connection or conflicting repository"
    );
    // A checkout is cloned and pushed by name. If the instance now knows the project
    // under another path, the name no longer says which project is written.
    anyhow::ensure!(explicit || names(&named), "the checkout's project moved");
    // A run held to a delivery binding writes to the project it is bound to.
    let attempt_digest = match &state.attempt {
        Some(attempt) => {
            anyhow::ensure!(
                attempt.instance == instance
                    && attempt.repository_id == project_id
                    && attempt.connection_id == binding.connection.id,
                "the write targets another project than the one this run is bound to"
            );
            Some(attempt.attempt_digest.clone())
        }
        None => None,
    };
    Ok(Resolved {
        config,
        instance,
        project_id,
        path,
        checkout,
        attempt_digest,
    })
}

pub(super) async fn prepare(
    state: &BrokerState,
    tool: &ToolSpec,
    args: &Value,
) -> anyhow::Result<Proposal> {
    let binding = state.binding(tool);
    anyhow::ensure!(
        args.is_object() && serde_json::to_vec(args)?.len() <= APPROVAL_ARGUMENTS_LIMIT,
        "incomplete arguments"
    );
    let merge_request = tool.capability == "merge_requests.create";
    let deliver = tool.capability == DELIVER;
    let Resolved {
        config,
        instance,
        project_id,
        path,
        checkout,
        attempt_digest,
    } = resolve(state, tool, args).await?;
    let names = |value: &str| {
        let value = value.trim().trim_matches('/');
        value.eq_ignore_ascii_case(&path) || value == project_id.to_string()
    };
    let root = match checkout {
        Some(root) => root,
        None => checkout_of(state, binding, config, &path)?,
    };

    let (base, branch) = if merge_request {
        let (source, target) = gitlab::merge_request_branches(args).map_err(anyhow::Error::msg)?;
        (target, source)
    } else if deliver {
        // The broker has written the base into the arguments.
        let text = |key: &str| args[key].as_str().unwrap_or_default().to_owned();
        (text("base"), text("branch"))
    } else {
        let spec = state.repo_specs.iter().find(|spec| names(&spec.repository));
        let base = state.checkout_base(&root, spec).await;
        (base, args["branch"].as_str().unwrap_or_default().to_owned())
    };
    anyhow::ensure!(
        branch_name(&base) && (tool.capability == "repo.commit" || branch_name(&branch)),
        "invalid branch"
    );
    let mut change = GitProposal {
        version: BOUND_PROPOSAL_VERSION,
        operation: tool.capability.clone(),
        repository: path,
        connection_id: binding.connection.id,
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
    if merge_request {
        change.base_sha = gitlab::branch_head(&state.http, config, project_id, &change.base)
            .await
            .map_err(anyhow::Error::msg)?;
        change.head = gitlab::branch_head(&state.http, config, project_id, &change.branch)
            .await
            .map_err(anyhow::Error::msg)?;
        // GitLab's branch and commit reads carry no tree id. The tree comes from the
        // commit itself, which this run's checkout must hold.
        change.tree = crate::git::review::tree_of(&root, &change.head, &state.cancel).await?;
    }
    let mut proposal = Proposal::V2(BoundProposal {
        version: BOUND_PROPOSAL_VERSION,
        instance,
        repository_id: project_id,
        attempt_digest,
        change,
    });
    if deliver {
        let message = args["message"].as_str().unwrap_or_default();
        let (dir, cancel) = (&state.harness_dir, &state.cancel);
        crate::git::review::snapshot_delivery(&root, dir, &mut proposal, message, cancel).await?;
        // The merge request is opened against the base the diff was made from. A base
        // that moved since the checkout is refused here, before a person is asked.
        let change = proposal.git();
        let remote = gitlab::branch_head(&state.http, config, project_id, &change.base)
            .await
            .map_err(anyhow::Error::msg)?;
        anyhow::ensure!(remote == change.base_sha, "the base branch moved");
    } else if !merge_request {
        crate::git::review::snapshot(&root, &state.harness_dir, &mut proposal, &state.cancel)
            .await?;
    }
    anyhow::ensure!(proposal.valid(), "proposal unavailable");
    Ok(proposal)
}

// These are the only recheck details safe to include in events and audit records.
const PROJECT_CHANGED: &str =
    "The GitLab project identity or path changed. Check the configured project and request a new review.";
const BRANCH_CHANGED: &str =
    "A reviewed GitLab branch moved. Review the current commits before retrying.";
/// A combined delivery cannot be asked again: its base is the one of the checkout.
pub(super) const DELIVERY_BASE_CHANGED: &str =
    "The base branch moved while the review was open. Nothing was committed or sent. Use the separate commit, push and request tools.";

pub(super) fn refusal(error: &anyhow::Error) -> Option<CallError> {
    use gitlab::ReviewError::Refused;
    use reqwest::StatusCode;
    if let Some(reason) = error.downcast_ref::<RecheckFailure>() {
        return Some(reason.0.into());
    }
    Some(match error.downcast_ref::<gitlab::ReviewError>()? {
        Refused(StatusCode::UNAUTHORIZED) => CallError::answered(
            401,
            "GitLab refused the credential. Check the connection before retrying.",
        ),
        Refused(StatusCode::FORBIDDEN) => {
            "GitLab refused access. Check project permissions before retrying.".into()
        }
        _ => "Cannot verify the GitLab target. Check the connection and project before retrying."
            .into(),
    })
}

#[derive(Debug)]
pub(super) struct RecheckFailure(pub(super) &'static str);
impl std::fmt::Display for RecheckFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// Before the approval is spent: the id still names the reviewed project under the
/// reviewed path, for a merge request both branches still point where they did, and for a
/// combined delivery the base does.
pub(super) async fn still_current(
    state: &BrokerState,
    tool: &ToolSpec,
    p: &BoundProposal,
) -> anyhow::Result<()> {
    let config = client(state.binding(tool))?;
    let change = &p.change;
    let (id, path) = gitlab::resolve_project(&state.http, config, &p.repository_id.to_string())
        .await
        .map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        id == p.repository_id && path == change.repository && config.allows(id, &path),
        RecheckFailure(PROJECT_CHANGED)
    );
    if change.operation == "merge_requests.create" {
        for (branch, expected) in [
            (&change.base, &change.base_sha),
            (&change.branch, &change.head),
        ] {
            let head = gitlab::branch_head(&state.http, config, id, branch)
                .await
                .map_err(anyhow::Error::msg)?;
            anyhow::ensure!(&head == expected, RecheckFailure(BRANCH_CHANGED));
        }
    }
    if change.operation == DELIVER {
        let base = gitlab::branch_head(&state.http, config, id, &change.base)
            .await
            .map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            base == change.base_sha,
            RecheckFailure(DELIVERY_BASE_CHANGED)
        );
    }
    Ok(())
}
