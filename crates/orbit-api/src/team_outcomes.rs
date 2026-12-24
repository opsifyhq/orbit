//! Close-the-loop for Agent Team queue items.
//!
//! When a TeamRun terminates, mirror its outcome back to the source issue through the
//! configured connector: remove the claim label, add a done/failed label and (on success)
//! post a comment that links only change requests the platform verified, never a URL
//! from the agent's output.

use serde_json::Value;

use orbit_store::team_queue::TeamQueueItem;
use orbit_store::TeamRun;

use crate::state::AppState;
use crate::team_runs::{parse_definition, TeamDefinition};
use crate::work_sources::{self, WorkSourceDefinition};

pub(crate) struct WorkSourceConnector {
    source: WorkSourceDefinition,
    /// The connection's config, for its `allowedRepositories` / `allowedProjects` (#384).
    pub(crate) connection_config: Value,
    pub(crate) base_url: String,
    pub(crate) token: Option<String>,
    pub(crate) client: reqwest::Client,
}

/// After this long, give up retrying source-side side effects (labels/comments) and just
/// close the queue item, so a permanently broken connection cannot pin it `running`.
const OUTCOME_RETRY_WINDOW_SECS: i64 = 3600;
/// How long an operator's cancel waits for another caller's outcome lease before leaving
/// the run to the outcome reconciler. Other callers do not wait: the reconciler's next
/// pass applies what they leave.
const CANCEL_OUTCOME_WAIT_MS: u64 = 20_000;

/// Apply a terminal run's outcome to the queue item and its source issue.
///
/// Ordering is what makes this retryable: the source-side side effects run first and the
/// queue item is only closed (status leaves `running`) once they succeeded. Any error is
/// returned with the item still `running` and the run terminal, which is exactly the
/// marker `list_team_runs_pending_outcome` selects, so a later tick retries. Side effects
/// are idempotent (labels are recomputed from the issue's current labels, and an issue that
/// already carries the done label is not commented on again).
///
/// The run's output is not read: the completion comment links only change requests
/// the platform verified.
pub(crate) async fn close_queue_loop(
    state: &AppState,
    run: &TeamRun,
    status: &str,
    error: Option<&str>,
) -> anyhow::Result<()> {
    close_queue_loop_inner(state, run, status, error, true, 0).await
}

/// An operator cancelled the run: mirror the `cancelled` outcome to the source issue
/// (claim label removed, `failedLabel` added) and close the queue item (#393). Errors
/// are logged, not returned: the item then stays `running` next to a terminal run, which
/// is what `reconcile_team_outcomes` retries.
pub(crate) async fn close_cancelled_queue_loop(state: &AppState, run: &TeamRun, reason: &str) {
    let wait_ms = CANCEL_OUTCOME_WAIT_MS;
    if let Err(error) =
        close_queue_loop_inner(state, run, "cancelled", Some(reason), false, wait_ms).await
    {
        tracing::warn!(%error, run_id = %run.id, "could not apply the cancelled outcome yet; it is retried");
    }
}

/// Close the queue item of a run ended by the platform without offering a retry: the
/// worker lost the execution, so replaying it would duplicate unknown side effects.
pub(crate) async fn close_queue_loop_without_retry(
    state: &AppState,
    run: &TeamRun,
    status: &str,
    error: Option<&str>,
) -> anyhow::Result<()> {
    close_queue_loop_inner(state, run, status, error, false, 0).await
}

#[derive(Default)]
pub(crate) struct GithubOutcome {
    pub refusal: Option<String>,
    links: Vec<String>,
}

/// The harness can exit normally after a refusal. Derive the delivery outcome
/// from durable evidence both at finalization and when replaying a pending outcome.
pub(crate) async fn github_outcome(
    state: &AppState,
    run: &TeamRun,
    source: Option<&WorkSourceDefinition>,
) -> anyhow::Result<GithubOutcome> {
    let Some(source) = source.filter(|s| s.provider == "github") else {
        return Ok(GithubOutcome::default());
    };
    // A run with a delivery contract, version 1 or 2, is decided by the one evaluator
    // (#658, #695). Valid or not, it never takes the path below.
    if orbit_contracts::binding::RunContract::declared(&run.input) {
        return Ok(GithubOutcome::default());
    }
    let evidence = state.store.github_queue_evidence(run.id).await?;
    // A pull request is confirmed on the instance the source's connection points at,
    // GitHub Enterprise Server too. A connection that cannot be read is taken as
    // github.com, as before: this decides a terminal run and must not fail on it.
    let api_base = if evidence.pulls.iter().any(Option::is_some) {
        source_api_base(state, run, source)
            .await
            .unwrap_or_else(|| DEFAULT_GITHUB_API.to_string())
    } else {
        DEFAULT_GITHUB_API.to_string()
    };
    let mut links = Vec::new();
    let mut confirmed = false;
    for url in evidence.pulls {
        let Some(url) = url else {
            confirmed = true;
            continue;
        };
        if orbit_contracts::github_pull_url_on(
            &api_base,
            source.repository.as_deref().unwrap_or_default(),
            &url,
        )
        .is_some()
        {
            confirmed = true;
            if !links
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&url))
            {
                links.push(url);
            }
        }
    }
    let refusal = evidence.rejected.filter(|_| !confirmed).map(|capability| {
        format!(
            "Reviewer rejected {capability}. No pull request was confirmed. \
             Check remote state before retrying manually."
        )
    });
    Ok(GithubOutcome { refusal, links })
}

/// One caller at a time per run, on the run as it is now: a second caller then finds
/// the verification, the decision and the closed item of the first, instead of reading
/// GitHub or commenting a second time. The lease holds no database connection. A
/// caller that cannot get it within `wait_ms` leaves the run to the outcome reconciler,
/// which lists every terminal run whose item is still open. The durable "without retry"
/// check in `apply_outcome_once` (#394) gives the reconciler the caller's decision.
async fn close_queue_loop_inner(
    state: &AppState,
    run: &TeamRun,
    status: &str,
    error: Option<&str>,
    retry_allowed: bool,
    wait_ms: u64,
) -> anyhow::Result<()> {
    let mut waited = 0;
    let lease = loop {
        if let Some(lease) = state.store.claim_team_run_outcome(run.id).await? {
            break lease;
        }
        if waited >= wait_ms {
            tracing::debug!(run_id = %run.id, "another caller is applying this run's outcome");
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        waited += 50;
    };
    let applied = async {
        let run = state.store.get_team_run(run.org_id, run.id).await?;
        apply_outcome_once(state, &run, status, error, retry_allowed).await
    }
    .await;
    if let Err(error) = state
        .store
        .release_team_run_outcome(run.id, lease, applied.is_ok())
        .await
    {
        tracing::warn!(%error, run_id = %run.id, "could not release the outcome lease; it expires");
    }
    applied
}

async fn apply_outcome_once(
    state: &AppState,
    run: &TeamRun,
    status: &str,
    error: Option<&str>,
    retry_allowed: bool,
) -> anyhow::Result<()> {
    // One read of the code host, stored. The delivery result below uses it. A run
    // held to a version 2 binding is read by its own adapter (#698).
    match crate::gitlab_delivery::reader(run) {
        crate::gitlab_delivery::Reader::Bound(binding) => {
            crate::gitlab_delivery::verify_finished_run(state, run, &binding).await
        }
        crate::gitlab_delivery::Reader::Github => {
            crate::github_delivery::verify_finished_run(state, run).await
        }
        // The decision below reports the binding as invalid. Nothing is read.
        crate::gitlab_delivery::Reader::Invalid(_) => {}
    }
    let item = state.store.get_team_queue_item_by_run(run.id).await?;
    // Decided and stored before the work source is even resolved, so a connector
    // failure or a restart replays the same decision (#658). A direct rerun has no
    // queue item and still gets its own result.
    let decided = crate::delivery_result::decide(state, run, item.as_ref(), retry_allowed).await?;
    // An attempt that wrote to GitHub without completing holds its item until an
    // operator resolves it (#663), whatever the item's status is by now: an item
    // cancelled while its run was pushing is held too.
    if let Some(decided) = decided.as_ref().filter(|d| !d.result.pending()) {
        let completed = decided.result.result == orbit_domain::completion::Delivery::Completed;
        // The hold exists since the first write intent. Now it gets its final kind,
        // or lifts because the delivery is complete.
        match crate::recovery::hold_after(state, run, completed).await? {
            Some(hold) => {
                state
                    .store
                    .hold_team_queue_item(run.id, hold.as_str())
                    .await?;
            }
            None => state.store.release_team_queue_hold(run.id).await?,
        }
    }
    let Some(item) = item else {
        return Ok(());
    };
    if item.status != "running" {
        return Ok(());
    }
    let expired = run
        .finished_at
        .map(|at| (chrono::Utc::now() - at).num_seconds() > OUTCOME_RETRY_WINDOW_SECS)
        .unwrap_or(false);
    let definition = definition_for_run(state, run).await?;
    let source = definition
        .as_ref()
        .and_then(|definition| definition.work_source.clone());
    let github = github_outcome(state, run, source.as_ref()).await?;
    // The issue is brought up to date by its own recorded operations (#662, and #701
    // for GitLab), so the item closes on the decision and never waits for a comment or
    // a label.
    let synced = source.as_ref().filter(|source| {
        matches!(source.provider.as_str(), "github" | "gitlab")
            && source.enabled
            && source.connection_id.is_some()
    });
    if let (Some(decided), Some(source)) = (&decided, synced) {
        return close_and_sync(state, run, &item, source, decided).await;
    }
    let connector = match source {
        Some(source) => match connector_for_work_source(state, run, &source).await {
            Ok(connector) => connector,
            // A deleted connection can never come back: skip side effects, close the item.
            Err(error)
                if matches!(
                    error.downcast_ref::<orbit_store::StoreError>(),
                    Some(orbit_store::StoreError::NotFound(_))
                ) =>
            {
                tracing::warn!(%error, queue_item = %item.id, "work source connection is gone; skipping outcome side effects");
                None
            }
            // Lost access is not retried: the credential is not used on the owner's behalf.
            Err(error) if error.is::<crate::work_sources::WorkSourceAccessLost>() => {
                tracing::warn!(%error, queue_item = %item.id, "skipping outcome side effects");
                None
            }
            Err(error) if expired => {
                tracing::warn!(%error, queue_item = %item.id, "giving up on outcome side effects");
                None
            }
            Err(error) => return Err(error),
        },
        None => None,
    };

    if let Some(decided) = decided {
        return close_decided(state, run, &item, connector.as_ref(), decided, expired).await;
    }
    let writes = state.store.github_write_uncertain(run.id).await?;
    let refusal = github
        .refusal
        .as_deref()
        .filter(|_| matches!(status, "succeeded" | "failed"));
    let status = if (writes == Some(true) || refusal.is_some()) && status == "succeeded" {
        "failed"
    } else {
        status
    };
    let error = if refusal.is_some() {
        refusal
    } else if writes.is_some() && status != "succeeded" {
        Some("GitHub write attempted. Inspect the remote branch and pull requests before manual retry.")
    } else {
        error
    };
    let mut retry = refusal.is_none()
        && writes.is_none()
        && retry_allowed
        && status == "failed"
        && item.max_attempts > item.attempts + 1;
    // Durable form of the "without retry" decision (#394): a run that lost a worker is
    // not retried even when it reaches this through the team poller or the outcome
    // reconciler instead of `close_queue_loop_without_retry`.
    if retry
        && state
            .store
            .team_run_execution_failed_with(run.id, &crate::team_runs::ended_without_retry_codes())
            .await?
            .is_some()
    {
        retry = false;
    }
    let outcome = match status {
        "succeeded" => "done",
        "failed" if retry => "retry",
        "failed" => "failed",
        "cancelled" => "cancelled",
        _ => return Ok(()),
    };
    if let Some(connector) = &connector {
        // Only GitHub has verified links for a run without a delivery policy.
        let applied = apply_outcome(state, run.id, connector, &item, outcome, &github.links).await;
        match applied {
            Ok(()) => {}
            // A foreign target never becomes valid: close the item without side effects.
            Err(error) if error.is::<crate::work_sources::WorkSourceTargetRefused>() => {
                tracing::warn!(%error, queue_item = %item.id, "skipping outcome side effects");
            }
            Err(error) if expired => {
                tracing::warn!(%error, queue_item = %item.id, "giving up on outcome side effects");
            }
            Err(error) => return Err(error),
        }
    }
    match status {
        "succeeded" => {
            state
                .store
                .close_team_queue_item_by_run(run.id, "succeeded", None)
                .await?;
        }
        "failed" if retry => {
            state
                .store
                .release_team_queue_item_for_retry(run.id, error)
                .await?;
        }
        "failed" => {
            state
                .store
                .close_team_queue_item_by_run(run.id, "failed", error)
                .await?;
        }
        _ => {
            state
                .store
                .close_team_queue_item_by_run(run.id, "cancelled", error)
                .await?;
        }
    }
    Ok(())
}

/// Close the queue item on a stored delivery result and record what its source issue
/// should show (#662, #701). The issue is then updated by `issue_sync`, now and, when that
/// does not finish, on its own schedule. A pending result changes nothing.
async fn close_and_sync(
    state: &AppState,
    run: &TeamRun,
    item: &TeamQueueItem,
    source: &WorkSourceDefinition,
    decided: &crate::delivery_result::Decided,
) -> anyhow::Result<()> {
    use orbit_domain::completion::Delivery;
    let result = &decided.result;
    if result.pending() {
        return Ok(());
    }
    let outcome = match result.result {
        Delivery::Completed => "done",
        Delivery::Cancelled => "cancelled",
        _ if result.retry => "retry",
        _ => "failed",
    };
    state
        .store
        .set_team_queue_delivery(run.id, result.result.as_str(), result.next_action.as_str())
        .await?;
    // Only the verified change request is linked, never a URL from agent output, so
    // the comment is fixed text and a number.
    let links: Vec<String> = decided
        .pull
        .map(|number| {
            orbit_contracts::issue_sync::change_request_line(source.provider == "gitlab", number)
        })
        .into_iter()
        .collect();
    let comment = (outcome == "done").then(|| success_comment(&links));
    crate::issue_sync::plan(state, run, item, source, outcome, comment.as_deref(), false).await?;
    let reason = Some(result.reason.as_str());
    match outcome {
        "done" => {
            state
                .store
                .close_team_queue_item_by_run(run.id, "succeeded", None)
                .await?;
        }
        "retry" => {
            // The ready labels go back before the task can be claimed again, so this
            // run's labels never land on top of the next attempt's claim.
            crate::issue_sync::run_now(state, run.id).await;
            state
                .store
                .release_team_queue_item_for_retry(run.id, reason)
                .await?;
            return Ok(());
        }
        other => {
            state
                .store
                .close_team_queue_item_by_run(run.id, other, reason)
                .await?;
        }
    }
    crate::issue_sync::run_now(state, run.id).await;
    Ok(())
}

/// The issue update of an attempt an operator reconciled with its existing pull
/// request (#663): the done label and the completion comment, replacing the plan the
/// failed result left. Only the resolve call uses this.
pub(crate) async fn sync_reconciled(
    state: &AppState,
    run: &TeamRun,
    item: &TeamQueueItem,
    pull: Option<u64>,
) -> anyhow::Result<()> {
    let source = definition_for_run(state, run)
        .await?
        .and_then(|definition| definition.work_source)
        .filter(|source| {
            source.provider == "github" && source.enabled && source.connection_id.is_some()
        });
    let Some(source) = source else {
        return Ok(());
    };
    let links: Vec<String> = pull
        .map(|number| format!("Pull request #{number}"))
        .into_iter()
        .collect();
    let comment = success_comment(&links);
    crate::issue_sync::plan(state, run, item, &source, "done", Some(&comment), true).await?;
    crate::issue_sync::run_now(state, run.id).await;
    Ok(())
}

/// Apply a stored delivery result (#658) in one pass, for a work source whose issue
/// cannot be synchronized on its own (disabled, or without a connection): the done
/// label and the completion comment only for a verified completion, a retry only when nothing was attempted, and the
/// failed label with the reason otherwise. A pending result changes nothing; the
/// outcome reconciler comes back to it.
async fn close_decided(
    state: &AppState,
    run: &TeamRun,
    item: &TeamQueueItem,
    connector: Option<&WorkSourceConnector>,
    decided: crate::delivery_result::Decided,
    expired: bool,
) -> anyhow::Result<()> {
    use orbit_domain::completion::Delivery;
    let result = &decided.result;
    if result.pending() {
        return Ok(());
    }
    let outcome = match result.result {
        Delivery::Completed => "done",
        Delivery::Cancelled => "cancelled",
        _ if result.retry => "retry",
        _ => "failed",
    };
    state
        .store
        .set_team_queue_delivery(run.id, result.result.as_str(), result.next_action.as_str())
        .await?;
    if let Some(connector) = connector {
        // Only the verified pull request is linked, never a URL from agent output.
        let links: Vec<String> = decided
            .pull
            .map(|number| format!("Pull request #{number}"))
            .into_iter()
            .collect();
        match apply_outcome(state, run.id, connector, item, outcome, &links).await {
            Ok(()) => {}
            Err(error) if error.is::<crate::work_sources::WorkSourceTargetRefused>() => {
                tracing::warn!(%error, queue_item = %item.id, "skipping outcome side effects");
            }
            Err(error) if expired => {
                tracing::warn!(%error, queue_item = %item.id, "giving up on outcome side effects");
            }
            Err(error) => return Err(error),
        }
    }
    let reason = Some(result.reason.as_str());
    match outcome {
        "done" => {
            state
                .store
                .close_team_queue_item_by_run(run.id, "succeeded", None)
                .await?;
        }
        "retry" => {
            state
                .store
                .release_team_queue_item_for_retry(run.id, reason)
                .await?;
        }
        other => {
            state
                .store
                .close_team_queue_item_by_run(run.id, other, reason)
                .await?;
        }
    }
    Ok(())
}

/// `None`: the run stored no definition and its team is gone or has none that can be used.
pub(crate) async fn definition_for_run(
    state: &AppState,
    run: &TeamRun,
) -> orbit_store::StoreResult<Option<TeamDefinition>> {
    if let Some(value) = run.input.get("definition") {
        if let Ok(definition) = serde_json::from_value::<TeamDefinition>(value.clone()) {
            return Ok(Some(definition));
        }
    }
    match state.store.get_agent_team(run.org_id, run.team_id).await {
        Ok(team) => Ok(parse_definition(&team).ok()),
        Err(orbit_store::StoreError::NotFound(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) async fn connector_for_work_source(
    state: &AppState,
    run: &TeamRun,
    source: &WorkSourceDefinition,
) -> anyhow::Result<Option<WorkSourceConnector>> {
    if !source.enabled {
        return Ok(None);
    }
    let Some(connection_id) = source.connection_id else {
        return Ok(None);
    };
    let team = state.store.get_agent_team(run.org_id, run.team_id).await?;
    connector_for_team(state, &team, source, connection_id)
        .await
        .map(Some)
}

const DEFAULT_GITHUB_API: &str = "https://api.github.com";

/// The API base of a work source's connection.
pub(crate) fn api_base(provider: &str, config: &Value) -> anyhow::Result<String> {
    let default = match provider {
        "github" => DEFAULT_GITHUB_API,
        "gitlab" => "https://gitlab.com/api/v4",
        other => anyhow::bail!("unsupported work source provider '{other}'"),
    };
    Ok(config
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or(default)
        .trim_end_matches('/')
        .to_string())
}

/// The origin of the code host instance an API base belongs to, as ADR 0020 names it.
pub(crate) fn instance_origin(provider: &str, base_url: &str) -> Option<String> {
    let kind = orbit_domain::work::CodeHostKind::parse(provider)?;
    orbit_domain::work::CodeHost::from_api_base(kind, base_url)
        .ok()
        .map(|host| host.origin)
}

/// The instance a work source's connection points at now, without its credential.
/// `None` when the connection cannot be read; the instance is then recorded with the
/// first write.
pub(crate) async fn source_instance(
    state: &AppState,
    run: &TeamRun,
    source: &WorkSourceDefinition,
) -> Option<String> {
    instance_origin(
        &source.provider,
        &source_api_base(state, run, source).await?,
    )
}

/// The API base a work source's connection points at now, read without its credential.
/// `None` when the source names no connection or it cannot be read.
async fn source_api_base(
    state: &AppState,
    run: &TeamRun,
    source: &WorkSourceDefinition,
) -> Option<String> {
    let team = state
        .store
        .get_agent_team(run.org_id, run.team_id)
        .await
        .ok()?;
    let connection =
        crate::work_sources::work_source_connection(state, &team, source.connection_id?)
            .await
            .ok()?;
    api_base(&source.provider, &connection.config).ok()
}

/// The connector of a work source, for a team: its base URL, credential and a client
/// bound to the API's outbound policy.
pub(crate) async fn connector_for_team(
    state: &AppState,
    team: &orbit_store::AgentTeam,
    source: &WorkSourceDefinition,
    connection_id: uuid::Uuid,
) -> anyhow::Result<WorkSourceConnector> {
    let connection =
        crate::work_sources::work_source_connection(state, team, connection_id).await?;
    // A credential the connection names but the secret store no longer has stops every
    // host call made through this connector: sent without it, a request reads as an
    // anonymous caller's (the dispatcher's poll follows the same rule).
    let token = match &connection.credential_ref {
        Some(reference) => Some(
            state
                .store
                .get_secret_value(reference)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!("the work source connection's credential is missing")
                })?
                .expose()
                .to_string(),
        ),
        None => None,
    };
    let base_url = api_base(&source.provider, &connection.config)?;
    orbit_security::check_outbound_url(&base_url, &state.outbound)
        .await
        .map_err(|error| anyhow::anyhow!("work source baseUrl refused: {error}"))?;
    Ok(WorkSourceConnector {
        source: source.clone(),
        connection_config: connection.config.clone(),
        base_url,
        token,
        client: orbit_security::guarded_client_with_policy(
            std::time::Duration::from_secs(20),
            state.outbound.clone(),
        ),
    })
}

/// Write `outcome` to the source issue of `run`. `links` are the change requests the
/// platform verified for the run; the completion comment names nothing else.
///
/// For `done` the labels the outcome takes off go first, then the comment, then the
/// done label, which marks the whole outcome as applied. The comment is posted once:
/// it is recorded on the run when the code host accepted it, and a retry after a
/// failed label write writes only the labels. A comment whose answer was lost is not
/// recorded and is posted again.
async fn apply_outcome(
    state: &AppState,
    run: uuid::Uuid,
    connector: &WorkSourceConnector,
    item: &TeamQueueItem,
    outcome: &str,
    links: &[String],
) -> anyhow::Result<()> {
    let number = parse_number(&item.external_key)?;
    let target = match connector.source.provider.as_str() {
        "github" => item
            .repository
            .clone()
            .or_else(|| connector.source.repository.clone())
            .ok_or_else(|| anyhow::anyhow!("queue item has no repository"))?,
        "gitlab" => item
            .repository
            .clone()
            .or_else(|| connector.source.project.clone())
            .ok_or_else(|| anyhow::anyhow!("queue item has no GitLab project"))?,
        other => anyhow::bail!("unsupported work source provider '{other}'"),
    };
    ensure_target_allowed(connector, &target)?;
    let project = (connector.source.provider == "gitlab").then_some(target.as_str());
    let current = current_labels(connector, &target, number, project).await?;
    if outcome == "done" && current.contains(&connector.source.done_label) {
        return Ok(());
    }
    let change = outcome_label_change(&connector.source, &current, outcome);
    if outcome != "done" {
        return write_outcome_labels(connector, &target, number, &change).await;
    }
    let (add, remove) = (change.add, change.remove);
    let removal = orbit_contracts::source_claim::LabelChange {
        add: Vec::new(),
        remove,
    };
    write_outcome_labels(connector, &target, number, &removal).await?;
    if !state.store.team_run_outcome_comment_posted(run).await? {
        post_completion_comment(connector, &target, number, links).await?;
        state.store.record_team_run_outcome_comment(run).await?;
    }
    let addition = orbit_contracts::source_claim::LabelChange {
        add,
        remove: Vec::new(),
    };
    write_outcome_labels(connector, &target, number, &addition).await
}

async fn post_completion_comment(
    connector: &WorkSourceConnector,
    target: &str,
    number: u64,
    links: &[String],
) -> anyhow::Result<()> {
    let body = success_comment(links);
    if connector.source.provider == "github" {
        work_sources::comment_github(
            &connector.client,
            &connector.base_url,
            connector.token.as_deref(),
            target,
            number,
            &body,
        )
        .await
    } else {
        work_sources::comment_gitlab(
            &connector.client,
            &connector.base_url,
            connector.token.as_deref(),
            target,
            number,
            &body,
        )
        .await
    }
}

/// By name, never the whole list (#700): a label somebody adds while the outcome is
/// written stays. Nothing is sent for an empty change.
async fn write_outcome_labels(
    connector: &WorkSourceConnector,
    target: &str,
    number: u64,
    change: &orbit_contracts::source_claim::LabelChange,
) -> anyhow::Result<()> {
    if connector.source.provider == "github" {
        work_sources::change_github_labels(
            &connector.client,
            &connector.base_url,
            connector.token.as_deref(),
            target,
            number,
            change,
        )
        .await
    } else {
        work_sources::update_gitlab_labels(
            &connector.client,
            &connector.base_url,
            connector.token.as_deref(),
            target,
            number,
            &change.add,
            &change.remove,
        )
        .await
    }
}

/// The outcome writer only touches the work source's own repository or project, within
/// the connection allowlist; the item's stored repository is caller data (#384).
pub(crate) fn ensure_target_allowed(
    connector: &WorkSourceConnector,
    target: &str,
) -> anyhow::Result<()> {
    if crate::work_sources::work_source_allows_target(
        &connector.source,
        &connector.connection_config,
        target,
    ) {
        Ok(())
    } else {
        Err(crate::work_sources::WorkSourceTargetRefused {
            target: target.to_string(),
        }
        .into())
    }
}

async fn current_labels(
    connector: &WorkSourceConnector,
    target: &str,
    number: u64,
    project: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    if connector.source.provider == "github" {
        Ok(work_sources::get_github_issue(
            &connector.client,
            &connector.base_url,
            connector.token.as_deref(),
            target,
            number,
        )
        .await?
        .labels)
    } else {
        let project =
            project.ok_or_else(|| anyhow::anyhow!("GitLab outcome requires a project"))?;
        Ok(work_sources::get_gitlab_issue(
            &connector.client,
            &connector.base_url,
            connector.token.as_deref(),
            project,
            number,
        )
        .await?
        .labels)
    }
}

/// What an outcome still has to change on the source issue: the labels the work source
/// owns, and only those the issue lacks or still has. On GitHub, which compares label
/// names without regard to case, the comparison folds case. On GitLab it is exact, as
/// in the claim path (`dispatcher::check_claim`, `has_label`) and
/// `orbit_contracts::source_claim`; whether GitLab itself folds case is not verified
/// (`issue_sync` folds it for both hosts).
fn outcome_label_change(
    source: &WorkSourceDefinition,
    current: &[String],
    outcome: &str,
) -> orbit_contracts::source_claim::LabelChange {
    let (add, remove) = orbit_contracts::issue_sync::label_plan(
        outcome,
        &source.claim_label,
        &source.done_label,
        &source.failed_label,
        &source.labels,
    );
    orbit_contracts::source_claim::LabelChange { add, remove }
        .outstanding(current, source.provider == "github")
}

pub(crate) fn parse_number(external_key: &str) -> anyhow::Result<u64> {
    external_key
        .rsplit_once('#')
        .and_then(|(_, number)| number.parse::<u64>().ok())
        .ok_or_else(|| anyhow::anyhow!("external key has no numeric issue id"))
}

fn success_comment(links: &[String]) -> String {
    let mut body = "ORBIT agent team completed this issue.".to_string();
    if !links.is_empty() {
        body.push_str("\n\nLinked changes:\n");
        for link in links {
            body.push_str(&format!("- {link}\n"));
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On GitLab a line of a note that starts with `/` is a quick action, carried out
    /// as the account that posts the note. The completion comment is fixed text and
    /// a number, and none of its lines can start one (#701).
    #[test]
    fn the_completion_comment_cannot_carry_a_quick_action() {
        use orbit_contracts::issue_sync::{change_request_line, comment_marker};
        for gitlab in [false, true] {
            for links in [vec![], vec![change_request_line(gitlab, 12)]] {
                let body = format!(
                    "{}\n\n{}",
                    success_comment(&links),
                    comment_marker(uuid::Uuid::nil())
                );
                for line in body.lines() {
                    assert!(!line.trim_start().starts_with('/'), "{line:?}");
                }
                assert_eq!(body.contains("!12"), gitlab && !links.is_empty());
                assert_eq!(body.contains("#12"), !gitlab && !links.is_empty());
            }
        }
    }

    #[test]
    fn github_label_transitions() {
        let source = WorkSourceDefinition {
            labels: vec!["agent-ready".into()],
            ..Default::default()
        };
        let s = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        let current = s(&["agent-ready", "agent-in-progress", "keep-me"]);
        let done = outcome_label_change(&source, &current, "done");
        // Only labels the source owns are named, and only those that must change.
        assert_eq!(done.add, s(&["agent-done"]));
        assert_eq!(done.remove, s(&["agent-in-progress", "agent-ready"]));

        let mut stale = current;
        stale.push(source.done_label.clone());
        let failed = outcome_label_change(&source, &stale, "failed");
        assert_eq!(failed.add, s(&["agent-failed"]));
        assert!(failed.remove.contains(&source.done_label));
        assert!(!failed.remove.contains(&"keep-me".to_string()));
    }

    /// GitLab names only the labels that must change, as GitHub does: a retry does not
    /// remove and add the same ready labels, and an outcome takes off what an earlier
    /// outcome left.
    #[test]
    fn gitlab_label_transitions() {
        let source = WorkSourceDefinition {
            provider: "gitlab".into(),
            labels: vec!["ready".into()],
            ..Default::default()
        };
        let s = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        let current = s(&["ready", "agent-in-progress", "keep"]);
        let retry = outcome_label_change(&source, &current, "retry");
        assert!(retry.add.is_empty(), "{:?}", retry.add);
        assert_eq!(retry.remove, s(&["agent-in-progress"]));

        let stale = s(&["agent-in-progress", "agent-failed", "ready", "keep"]);
        let done = outcome_label_change(&source, &stale, "done");
        assert_eq!(done.add, s(&["agent-done"]));
        assert_eq!(
            done.remove,
            s(&["agent-failed", "agent-in-progress", "ready"])
        );
    }

    /// GitHub label names compare without regard to case. Whether GitLab's do is not
    /// verified, and this path compares them exactly there, as the claim path does.
    #[test]
    fn only_github_outcome_labels_fold_case() {
        let s = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        let current = s(&["Ready", "Agent-In-Progress"]);
        for (provider, remove) in [
            ("github", s(&["agent-in-progress", "ready"])),
            ("gitlab", s(&[])),
        ] {
            let source = WorkSourceDefinition {
                provider: provider.into(),
                labels: vec!["ready".into()],
                ..Default::default()
            };
            let mut done = outcome_label_change(&source, &current, "done");
            done.remove.sort();
            assert_eq!(done.add, s(&["agent-done"]), "{provider}");
            assert_eq!(done.remove, remove, "{provider}");
        }
    }
}
