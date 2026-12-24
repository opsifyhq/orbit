//! Agent Team work-source dispatcher.
//!
//! Runs in the control plane (`orbit-api`) and turns matching GitHub/GitLab issues into
//! durable queue items. A per-team Postgres advisory lock guarantees that two API
//! replicas never dispatch the same issue for the same team at the same time; the
//! `(team_id, external_key)` unique constraint guarantees it is never enqueued twice.

use chrono::Utc;
use serde_json::Value;
use uuid::Uuid;

use orbit_security::AuthContext;
use orbit_store::team_queue::TeamQueueItem;
use orbit_store::AgentTeam;

use crate::state::AppState;
use crate::team_runs::parse_definition;
use crate::work_sources::{self, WorkSourceDefinition};

/// Pages one poll may request from a source. With [`work_sources::SCAN_PAGE_SIZE`]
/// this bounds the records inspected per poll.
pub const MAX_PAGES_PER_POLL: usize = 5;
/// Time one poll may spend scanning before it stops and resumes at the next poll.
const SCAN_TIME_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);
/// Hard limit for one team's poll, so a hanging source cannot stall the tick.
const TEAM_POLL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(90);
/// Auto-run stops starting items this long after the poll began.
const POLL_WORK_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);
/// Teams polled at the same time. Each poll holds one pooled connection for its lock
/// and uses a second for its queries, so this stays small next to the pool (10).
const CONCURRENT_TEAM_POLLS: usize = 2;
/// Wait after a throttled answer that names no delay, and the longest wait honoured.
const THROTTLE_DEFAULT_SECONDS: u64 = 60;
const THROTTLE_MAX_SECONDS: u64 = 3600;

pub async fn dispatch_tick(state: &AppState) -> anyhow::Result<()> {
    dispatch_tick_in(state, None).await
}

/// One tick over the teams of one organization, or of all. Tests that share a
/// database tick over their own organization: a tick over all would poll the work
/// sources of other tests' teams, with their connections and against their stand-ins.
pub async fn dispatch_tick_in(state: &AppState, org_id: Option<Uuid>) -> anyhow::Result<()> {
    use futures::StreamExt;
    let teams = state
        .store
        .list_agent_teams_with_enabled_work_source(org_id)
        .await?;
    futures::stream::iter(teams)
        .for_each_concurrent(CONCURRENT_TEAM_POLLS, |team| async move {
            let (org_id, team_id) = (team.org_id, team.id);
            match tokio::time::timeout(TEAM_POLL_DEADLINE, dispatch_team(state, team)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(error = %error, "work source dispatch failed"),
                Err(_) => {
                    tracing::warn!(%team_id, "work source dispatch timed out");
                    let _ = state
                        .store
                        .set_team_poll_status(
                            org_id,
                            team_id,
                            Some("The work source did not answer in time. The poll is retried."),
                        )
                        .await;
                }
            }
        })
        .await;
    Ok(())
}

/// Take the per-team dispatch lock for the lifetime of the returned transaction.
async fn try_team_lock(
    pool: &sqlx::PgPool,
    team_id: Uuid,
) -> anyhow::Result<Option<sqlx::Transaction<'static, sqlx::Postgres>>> {
    let mut tx = pool.begin().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(advisory_lock_id(team_id))
        .fetch_one(&mut *tx)
        .await?;
    Ok(locked.then_some(tx))
}

/// Take the per-team dispatch lock, waiting while another poll holds it.
async fn team_lock(
    pool: &sqlx::PgPool,
    team_id: Uuid,
) -> anyhow::Result<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(advisory_lock_id(team_id))
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// Poll one team now with another scan time budget than the default. The budget is the
/// only thing that differs from [`dispatch_team_now`]; tests use it to reach the cutoff
/// without waiting for it.
pub async fn dispatch_team_within(
    state: &AppState,
    team: AgentTeam,
    scan_budget: std::time::Duration,
) -> anyhow::Result<()> {
    poll_team(state, team, true, scan_budget).await
}

/// Poll one team's work source now, whether or not its interval has passed. For
/// tests and operator tooling: it takes the same lock, waiting while another poll holds
/// it, and follows the same rules.
pub async fn dispatch_team_now(state: &AppState, team: AgentTeam) -> anyhow::Result<()> {
    poll_team(state, team, true, SCAN_TIME_BUDGET).await
}

async fn dispatch_team(state: &AppState, team: AgentTeam) -> anyhow::Result<()> {
    poll_team(state, team, false, SCAN_TIME_BUDGET).await
}

async fn poll_team(
    state: &AppState,
    team: AgentTeam,
    now: bool,
    scan_budget: std::time::Duration,
) -> anyhow::Result<()> {
    let definition = parse_definition(&team).map_err(|error| anyhow::anyhow!(error.message))?;
    let Some(source) = definition.work_source.clone() else {
        return Ok(());
    };
    if !source.enabled {
        return Ok(());
    }
    if !now && !poll_due(&team, &source) {
        return Ok(());
    }
    // A throttled provider is left alone until the time it named, also when asked to
    // poll now.
    if team
        .work_source_not_before
        .is_some_and(|not_before| not_before > Utc::now())
    {
        return Ok(());
    }

    // Transaction-scoped advisory lock: released on commit, rollback or when the
    // transaction is dropped (including a panic or cancelled task), so a failure can never
    // return a pooled connection that still holds the lock. A scheduled pass skips a team
    // another replica is polling; a poll asked for now waits for it instead of doing
    // nothing.
    let lock = if now {
        Some(team_lock(state.store.pool(), team.id).await?)
    } else {
        try_team_lock(state.store.pool(), team.id).await?
    };
    let Some(lock) = lock else {
        tracing::debug!(team_id = %team.id, "work source dispatch skipped: lock held by another replica");
        return Ok(());
    };
    // The team was read before the lock was taken, and another poll may have finished
    // since. Decide again from the stored row, and scan from its page.
    let team = match state.store.get_agent_team(team.org_id, team.id).await {
        Ok(team) => team,
        Err(orbit_store::StoreError::NotFound(_)) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let definition = parse_definition(&team).map_err(|error| anyhow::anyhow!(error.message))?;
    let Some(source) = definition
        .work_source
        .clone()
        .filter(|source| source.enabled)
    else {
        return Ok(());
    };
    if (!now && !poll_due(&team, &source))
        || team
            .work_source_not_before
            .is_some_and(|not_before| not_before > Utc::now())
    {
        return Ok(());
    }

    let result = dispatch_team_locked(state, &team, &source, scan_budget).await;
    if let Err(error) = &result {
        // Record the failure so the next attempt waits for `pollSeconds` instead of
        // retrying the connector on every tick.
        let _ = state
            .store
            .set_team_poll_status(team.org_id, team.id, Some(&error.to_string()))
            .await;
    }
    drop(lock);
    result
}

async fn dispatch_team_locked(
    state: &AppState,
    team: &AgentTeam,
    source: &WorkSourceDefinition,
    scan_budget: std::time::Duration,
) -> anyhow::Result<()> {
    // Nothing is requested for a selection the listing cannot honour (#699).
    if let Some(reason) = work_sources::unsupported_selection(source) {
        anyhow::bail!("The work source is not polled: {reason}.");
    }
    let connector = WorkSourceConnection::new(state, team, source).await?;
    let started = std::time::Instant::now();
    // First give up the claims of cancelled items (#700) and settle claims an earlier
    // poll left open (#661), then look for new work.
    reconcile_releases(state, team, source, &connector, started + scan_budget).await?;
    let withdrawn =
        reconcile_claims(state, team, source, &connector, started + scan_budget).await?;
    // GitHub's issue records do not carry the repository's id. It is read once per
    // poll, when the first issue is about to be claimed.
    let mut github_repository_ids = std::collections::HashMap::<String, Result<u64, String>>::new();
    let mut existing = state
        .store
        .list_team_queue_external_keys(team.id, 5000)
        .await?
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
    existing.extend(withdrawn);
    let client = connector.client.clone();
    let base_url = connector.base_url.clone();
    let token = connector.token.clone();

    // Scan oldest first from where the last poll stopped. `maxItems` limits what is
    // dispatched, not what is inspected: records that cannot be dispatched (pull
    // requests, issues already queued) must not hide the eligible ones behind them.
    let budget = source.max_items.max(1) as usize;
    let start_page = team.work_source_page.max(1) as u32;
    let mut page = start_page;
    let mut wrapped = false;
    let mut pages = 0usize;
    let mut inspected = 0usize;
    let mut seen = std::collections::HashSet::new();
    let mut last_error: Option<String> = None;
    let mut not_before = None;
    let mut dispatched = 0usize;
    // The page the next poll starts at.
    let next_page = loop {
        if dispatched >= budget {
            break page;
        }
        if pages >= MAX_PAGES_PER_POLL || started.elapsed() >= scan_budget {
            last_error.get_or_insert_with(|| {
                format!(
                    "Inspected {inspected} records on {pages} pages without filling the queue \
                     budget. The scan continues from page {page} at the next poll."
                )
            });
            break page;
        }
        let fetched = match source.provider.as_str() {
            "github" => {
                work_sources::github_issue_page(&client, &base_url, token.as_deref(), source, page)
                    .await
            }
            "gitlab" => {
                work_sources::gitlab_issue_page(&client, &base_url, token.as_deref(), source, page)
                    .await
            }
            other => anyhow::bail!("unsupported work source provider '{other}'"),
        };
        pages += 1;
        let listing = match fetched {
            Ok(listing) => listing,
            // Stop for this poll and resume at the same page. No retry within the poll.
            Err(error) => {
                if let work_sources::PageError::Throttled(seconds) = &error {
                    let wait = seconds
                        .unwrap_or(THROTTLE_DEFAULT_SECONDS)
                        .min(THROTTLE_MAX_SECONDS);
                    not_before = Some(Utc::now() + chrono::Duration::seconds(wait as i64));
                }
                last_error = Some(format!("Page {page} of the work source: {error}"));
                break page;
            }
        };
        inspected += listing.records.len();
        if listing.unidentified > 0 {
            last_error = Some(format!(
                "{} issue(s) on page {page} do not name their project and were skipped.",
                listing.unidentified
            ));
        }
        // A provider that ignores the page number would repeat itself forever.
        let known = seen.len();
        seen.extend(listing.records.iter().cloned());
        if seen.len() == known && !listing.records.is_empty() {
            break 1;
        }
        for issue in listing.issues {
            if existing.contains(&issue.key) {
                continue;
            }
            // The time budget is checked before every claim, so the hard cutoff of the
            // tick never interrupts one between its database write and its label write.
            if dispatched >= budget || started.elapsed() >= scan_budget {
                break;
            }
            let payload = serde_json::json!({
                "task": issue.title,
                "url": issue.url,
                "provider": source.provider,
                "number": issue.number,
                "labels": issue.labels,
            });
            let repository = issue
                .repository
                .clone()
                .or_else(|| issue.project.clone())
                .or_else(|| source.repository.clone())
                .or_else(|| source.project.clone());
            // Claiming writes labels with the connection's credential: stay inside its
            // allowlist, the rule the worker applies to checkouts (#384).
            if let Some(target) = repository.as_deref() {
                if !work_sources::connection_allows_target(&connector.config, target) {
                    last_error = Some(format!(
                        "{target} is not in the work source connection's allowedRepositories/allowedProjects"
                    ));
                    continue;
                }
            }
            // One owner per issue in this organization, whatever connection reaches it
            // (#700). That needs the repository's stable id: an issue that cannot be
            // named by it is not claimed, because a path alone cannot tell a renamed
            // repository from another one.
            let repository_id = match source.provider.as_str() {
                "github" => {
                    let target = repository.clone().unwrap_or_default();
                    if !github_repository_ids.contains_key(&target) {
                        let read = work_sources::get_github_repository_id(
                            &client,
                            &base_url,
                            token.as_deref(),
                            &target,
                        )
                        .await
                        .map_err(|error| error.to_string());
                        github_repository_ids.insert(target.clone(), read);
                    }
                    github_repository_ids[&target].clone().map(Some)
                }
                _ => Ok(issue.repository_id),
            };
            let stable_id = repository_id.as_ref().ok().copied().flatten();
            let owner_key = repository_id.and_then(|id| {
                work_sources::owner_key(team.org_id, &source.provider, &base_url, id, issue.number)
            });
            let owner_key = match owner_key {
                Ok(key) => key,
                Err(error) => {
                    last_error = Some(format!(
                        "{} is not claimed: its repository cannot be identified ({error}).",
                        issue.key
                    ));
                    continue;
                }
            };
            // One GitLab instance can be reached through several addresses, and the
            // owner key names the address. The instance is therefore also named by the
            // address it reports itself; without one it is not identified, and its
            // work is not claimed (#700).
            let declared_key = if source.provider == "gitlab" {
                let declared = issue.url.as_deref().zip(stable_id).and_then(|(url, id)| {
                    orbit_domain::work::declared_key(
                        team.org_id,
                        orbit_domain::work::CodeHostKind::Gitlab,
                        url,
                        id,
                        issue.number,
                    )
                });
                if declared.is_none() {
                    last_error = Some(format!(
                        "{} is not claimed: GitLab did not report the address it knows this issue under, so ORBIT cannot tell whether another connection reaches the same instance.",
                        issue.key
                    ));
                    continue;
                }
                declared
            } else {
                None
            };
            // The claim label is already on the issue. If no team of this organization
            // holds it, another ORBIT installation or organization that uses the same
            // labels may: it is left alone and reported, never claimed a second time.
            if has_label(
                &issue.labels,
                &source.claim_label,
                source.provider == "github",
            ) {
                use orbit_store::team_queue::SourceHolder;
                match state
                    .store
                    .source_work_holder(&owner_key, declared_key.as_deref())
                    .await?
                {
                    Some(SourceHolder::SameAddress) => {}
                    // Held by a team of this organization that reaches the same
                    // instance through another address: the label is that team's.
                    Some(SourceHolder::OtherAddress) => {
                        last_error = Some(other_address_reason(&issue.key));
                    }
                    None => {
                        last_error = Some(format!(
                            "{} already carries the label {} and is not claimed. Remove the label if nobody else is working on it.",
                            issue.key, source.claim_label
                        ));
                    }
                }
                continue;
            }
            // Enqueue first, claim second: a database error before the claim leaves the issue
            // untouched (it still matches the source labels and is picked up on the next poll).
            let claimed = enqueue_then_claim_declared(
                &state.store,
                team,
                connector.connection_id,
                &issue.key,
                &owner_key,
                declared_key.as_deref(),
                repository.as_deref(),
                &payload,
                source.max_attempts.clamp(1, 10) as i32,
                || async {
                    match source.provider.as_str() {
                        "github" => {
                            claim_github(&client, &base_url, token.as_deref(), source, &issue).await
                        }
                        "gitlab" => {
                            claim_gitlab(&client, &base_url, token.as_deref(), source, &issue).await
                        }
                        _ => unreachable!(),
                    }
                },
            )
            .await?;
            match claimed {
                EnqueueOutcome::Enqueued => dispatched += 1,
                // Another team's issue, or one this team already has: not ours to take.
                EnqueueOutcome::AlreadyQueued | EnqueueOutcome::OwnedElsewhere => {}
                EnqueueOutcome::OwnedThroughAnotherAddress => {
                    last_error = Some(other_address_reason(&issue.key));
                }
                EnqueueOutcome::ClaimFailed(error) => last_error = Some(error),
                EnqueueOutcome::ClaimUnconfirmed(error) => {
                    last_error = Some(format!(
                        "The claim of {} is not confirmed ({error}). It is checked again before the item can start.",
                        issue.key
                    ));
                }
            }
        }
        if dispatched >= budget || started.elapsed() >= scan_budget {
            // Claimed issues leave the listing, so the rest of this page moves up. Out
            // of time: the same page is read again at the next poll.
            if dispatched < budget {
                last_error.get_or_insert_with(|| {
                    format!(
                        "The scan ran out of time on page {page} after {inspected} records. \
                         It continues there at the next poll."
                    )
                });
            }
            break page;
        }
        if listing.last {
            // The end. Cover the pages before the starting point once, then start over.
            if start_page > 1 && !wrapped {
                wrapped = true;
                page = 1;
                continue;
            }
            break 1;
        }
        page += 1;
        if wrapped && page >= start_page {
            break 1;
        }
    };

    let unresolved = state.store.count_ambiguous_source_claims(team.id).await?;
    if unresolved > 0 {
        last_error.get_or_insert_with(|| {
            format!(
                "{unresolved} queue item(s) have a source claim that could not be confirmed. \
                 Recheck, confirm or cancel them in the queue."
            )
        });
    }
    state
        .store
        .set_team_scan_progress(
            team.org_id,
            team.id,
            last_error.as_deref(),
            next_page as i32,
            not_before,
        )
        .await?;

    if source.auto_run {
        auto_run_until(state, team, source, started + POLL_WORK_BUDGET).await?;
    }
    Ok(())
}

/// Start pending queue items of a team whose work source has `autoRun`, as the team
/// owner. Public so tests can drive it without a live work source.
pub async fn auto_run_pending(
    state: &AppState,
    team: &AgentTeam,
    source: &WorkSourceDefinition,
) -> anyhow::Result<()> {
    auto_run_until(
        state,
        team,
        source,
        std::time::Instant::now() + POLL_WORK_BUDGET,
    )
    .await
}

/// Start pending items until `deadline`. The rest waits for the next poll.
async fn auto_run_until(
    state: &AppState,
    team: &AgentTeam,
    source: &WorkSourceDefinition,
    deadline: std::time::Instant,
) -> anyhow::Result<()> {
    let max = source.max_items.clamp(1, 100) as usize;
    let pending = state
        .store
        .list_pending_team_queue(team.org_id, team.id, (max * 2) as i64)
        .await?;
    if pending.is_empty() {
        return Ok(());
    }
    // Auto-run acts as the team owner, so the shared preflight evaluates a real user's
    // access and the run records who it ran for (#383). A team without an owner (or with
    // a disabled one) cannot auto-run: the items stay pending and the reason is shown as
    // the team's poll error until an owner is set or the item is started by hand.
    let auth = match crate::preflight::background_identity(
        state,
        team.org_id,
        &[team.owner_user_id],
    )
    .await
    {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return refuse_auto_run(
                state,
                team,
                "auto-run needs a team owner; set an owner on the team or start the queue items by hand",
            )
            .await;
        }
        Err(error) => {
            return refuse_auto_run(
                state,
                team,
                &format!("auto-run refused for the team owner: {}", error.message),
            )
            .await;
        }
    };
    let mut started = 0usize;
    for item in pending {
        if started >= max || std::time::Instant::now() >= deadline {
            break;
        }
        // `start_queue_item` claims the item atomically and, on failure, records the error
        // on it: `pending` when it only came too early, else `failed`, which a person has to
        // retry. It enforces executions/day via `start_step`, so dispatcher auto-run cannot
        // bypass the license limit.
        if let Err(error) = start_queue_item(state, &auth, team, &item).await {
            tracing::warn!(
                error = %error,
                queue_item = %item.id,
                "failed to auto-run queue item"
            );
            // The team's other items would be held back by the same: they wait for a later
            // poll.
            if crate::team_runs::start_must_wait(&error) {
                return refuse_auto_run(state, team, &format!("auto-run waits: {}", error.message))
                    .await;
            }
            continue;
        }
        started += 1;
    }
    Ok(())
}

async fn refuse_auto_run(state: &AppState, team: &AgentTeam, message: &str) -> anyhow::Result<()> {
    tracing::warn!(team_id = %team.id, message, "work-source auto-run refused");
    state
        .store
        .set_team_poll_status(team.org_id, team.id, Some(message))
        .await?;
    Ok(())
}

/// Why an issue held through another address of one GitLab instance is left (#700).
fn other_address_reason(key: &str) -> String {
    format!(
        "{key} is not claimed: the GitLab instance reports the same address of its own as one that another connection of this organization reaches, and the issue is held there. Use one address for one instance."
    )
}

/// Result of [`enqueue_then_claim`].
#[derive(Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    /// Stored and claimed at the source: the item can start.
    Enqueued,
    AlreadyQueued,
    /// Another team holds the issue through the same connection. Nothing was written.
    OwnedElsewhere,
    /// The issue is held through another address of the instance that reports the
    /// same address of its own (#700). Nothing was written.
    OwnedThroughAnotherAddress,
    /// The source refused the claim, so nothing changed there. The item was withdrawn
    /// and the next poll starts over.
    ClaimFailed(String),
    /// The claim's outcome is unknown. The item is kept, cannot start, and is
    /// reconciled against the source by a later poll.
    ClaimUnconfirmed(String),
}

/// Store the queue item with its claim open, claim the issue at the source (which
/// removes its source labels), then record the claim as confirmed (#661).
///
/// The item is durable before the source is touched, so a stored item without a
/// confirmed claim is the record of an interruption: a crash before the label write,
/// or a label write whose answer never arrived. Such an item cannot start. Only a
/// refusal by the source (a 4xx answer) proves that nothing changed there and
/// withdraws the item.
#[allow(clippy::too_many_arguments)]
pub async fn enqueue_then_claim<F, Fut>(
    store: &orbit_store::Store,
    team: &AgentTeam,
    connection_id: Uuid,
    external_key: &str,
    owner_key: &str,
    repository: Option<&str>,
    payload: &Value,
    max_attempts: i32,
    claim: F,
) -> anyhow::Result<EnqueueOutcome>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    enqueue_then_claim_declared(
        store,
        team,
        connection_id,
        external_key,
        owner_key,
        None,
        repository,
        payload,
        max_attempts,
        claim,
    )
    .await
}

/// [`enqueue_then_claim`] with the key that names the instance by the address it
/// reports itself (#700).
#[allow(clippy::too_many_arguments)]
pub async fn enqueue_then_claim_declared<F, Fut>(
    store: &orbit_store::Store,
    team: &AgentTeam,
    connection_id: Uuid,
    external_key: &str,
    owner_key: &str,
    declared_key: Option<&str>,
    repository: Option<&str>,
    payload: &Value,
    max_attempts: i32,
    claim: F,
) -> anyhow::Result<EnqueueOutcome>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    use orbit_store::team_queue::SourceEnqueue;
    let item = match store
        .enqueue_source_item_declared(
            team.org_id,
            team.id,
            connection_id,
            external_key,
            owner_key,
            declared_key,
            repository,
            payload,
            max_attempts,
        )
        .await?
    {
        SourceEnqueue::Stored(item) => item,
        SourceEnqueue::AlreadyQueued => return Ok(EnqueueOutcome::AlreadyQueued),
        SourceEnqueue::OwnedElsewhere => return Ok(EnqueueOutcome::OwnedElsewhere),
        SourceEnqueue::OwnedThroughAnotherAddress => {
            return Ok(EnqueueOutcome::OwnedThroughAnotherAddress)
        }
    };
    match claim().await {
        Ok(()) => {
            // If this write fails the item stays `claiming`; the next poll finds the
            // claim label at the source and confirms it.
            if let Err(error) = store.confirm_source_claim(item.id).await {
                tracing::warn!(%error, queue_item = %item.id, "source claim not recorded; it is reconciled at the next poll");
            }
            Ok(EnqueueOutcome::Enqueued)
        }
        Err(error) if error.is::<work_sources::ProviderRefusal>() => {
            if let Err(undo) = store
                .delete_pending_team_queue_item(team.org_id, item.id)
                .await
            {
                tracing::warn!(error = %undo, queue_item = %item.id, "failed to withdraw queue item after claim refusal");
            }
            Ok(EnqueueOutcome::ClaimFailed(error.to_string()))
        }
        Err(error) => {
            let message = error.to_string();
            if let Err(error) = store.defer_source_claim(item.id, &message).await {
                tracing::warn!(%error, queue_item = %item.id, "failed to record the unconfirmed source claim");
            }
            Ok(EnqueueOutcome::ClaimUnconfirmed(message))
        }
    }
}

/// What the source's current state says about an unconfirmed claim.
#[derive(Debug, PartialEq, Eq)]
pub enum ClaimCheck {
    /// The issue still carries a source label: the claim was not applied. Write it.
    Apply,
    /// The claim label is there and the source labels are gone: the claim landed.
    Confirmed,
    /// The source does not say whose the issue is. An operator decides.
    Unclear(&'static str),
}

/// Decide from a fresh read of the issue. Ownership between teams is not decided
/// here: the store lets only one team of the organization hold an issue.
pub fn check_claim(
    issue: &work_sources::ExternalIssue,
    source: &WorkSourceDefinition,
) -> ClaimCheck {
    let has = |label: &String| has_label(&issue.labels, label, source.provider == "github");
    if issue.closed {
        return ClaimCheck::Unclear("the issue is closed at the source");
    }
    if source.labels.iter().any(has) {
        return ClaimCheck::Apply;
    }
    if has(&source.claim_label) {
        return ClaimCheck::Confirmed;
    }
    if source.labels.is_empty() {
        return ClaimCheck::Apply;
    }
    ClaimCheck::Unclear("the issue has neither the source labels nor the claim label")
}

fn has_label(labels: &[String], label: &str, fold_case: bool) -> bool {
    labels.iter().any(|current| {
        if fold_case {
            current.eq_ignore_ascii_case(label)
        } else {
            current == label
        }
    })
}

/// How the release of one cancelled item's claim ended.
enum Release {
    /// The claim label is off the issue, or was never on it.
    Released,
    /// The label stays, for the reason given.
    Kept(String),
}

/// Give up the claim of an item that was cancelled before it ran (#700): read the
/// issue, and remove the claim label only when this installation confirmed that it
/// wrote it. Nothing else on the issue changes, and the labels that made it eligible
/// are not put back.
async fn try_release(
    state: &AppState,
    source: &WorkSourceDefinition,
    connector: &WorkSourceConnection,
    item: &TeamQueueItem,
) -> anyhow::Result<Release> {
    use orbit_contracts::source_claim::{check_release, release_plan, ReleaseCheck};
    let kept = |reason: &str| Ok(Release::Kept(reason.to_string()));
    if item.source_connection_id != Some(connector.connection_id) {
        return kept(
            "the work source now uses another connection than the one the claim was made with",
        );
    }
    let target = item
        .repository
        .clone()
        .or_else(|| source.repository.clone())
        .or_else(|| source.project.clone());
    let number = item
        .payload
        .get("number")
        .and_then(Value::as_u64)
        .or_else(|| item.external_key.rsplit('#').next()?.parse().ok());
    let (Some(target), Some(number)) = (target, number) else {
        return kept("the item does not name its issue");
    };
    if !work_sources::connection_allows_target(&connector.config, &target) {
        return kept("the repository is no longer in the connection's allowlist");
    }
    let token = connector.token.as_deref();
    let github = source.provider == "github";
    let read = if github {
        work_sources::get_github_issue(
            &connector.client,
            &connector.base_url,
            token,
            &target,
            number,
        )
        .await
    } else {
        work_sources::get_gitlab_issue(
            &connector.client,
            &connector.base_url,
            token,
            &target,
            number,
        )
        .await
    };
    let issue = match read {
        Ok(issue) => issue,
        // The source answered and refused: reading again changes nothing.
        Err(error) if error.is::<work_sources::ProviderRefusal>() => {
            return Ok(Release::Kept(format!(
                "the issue could not be read ({error})"
            )));
        }
        Err(error) => return Err(error),
    };
    let confirmed = item.claim_held && item.claim_state.as_deref() == Some("claimed");
    match check_release(
        confirmed,
        has_label(&issue.labels, &source.claim_label, github),
    ) {
        ReleaseCheck::Nothing => Ok(Release::Released),
        ReleaseCheck::Keep(reason) => kept(reason),
        ReleaseCheck::Remove => {
            // Another team took the issue since the cancellation: the label on it is
            // that team's claim now.
            if state.store.source_work_passed_on(item.id).await? {
                return Ok(Release::Released);
            }
            let change = release_plan(&source.claim_label);
            let written = if github {
                work_sources::change_github_labels(
                    &connector.client,
                    &connector.base_url,
                    token,
                    &target,
                    number,
                    &change,
                )
                .await
            } else {
                work_sources::update_gitlab_labels(
                    &connector.client,
                    &connector.base_url,
                    token,
                    &target,
                    number,
                    &change.add,
                    &change.remove,
                )
                .await
            };
            match written {
                Ok(()) => Ok(Release::Released),
                Err(error) if error.is::<work_sources::ProviderRefusal>() => Ok(Release::Kept(
                    format!("the source refused to remove the label ({error})"),
                )),
                Err(error) => Err(error),
            }
        }
    }
}

async fn record_release(state: &AppState, item: &TeamQueueItem, ended: anyhow::Result<Release>) {
    let stored = match ended {
        Ok(Release::Released) => state.store.finish_claim_release(item.id, true, None).await,
        Ok(Release::Kept(reason)) => {
            state
                .store
                .finish_claim_release(item.id, false, Some(&reason))
                .await
        }
        // No answer, or one that says nothing: tried again later, a bounded number
        // of times.
        Err(error) => {
            state
                .store
                .defer_claim_release(item.id, &error.to_string())
                .await
        }
    };
    if let Err(error) = stored {
        tracing::warn!(%error, queue_item = %item.id, "claim release not recorded; it is tried again at the next poll");
    }
}

/// Time the cancellation of an item waits for its claim to be released.
const INLINE_RELEASE: std::time::Duration = std::time::Duration::from_secs(5);

/// Release the claim of an item right after it was cancelled, and return the item as
/// it stands. Best effort and bounded: whatever is not settled within
/// [`INLINE_RELEASE`], or fails, stays `pending` for the team's next polls. A request
/// cut off here is harmless: the next attempt starts from a fresh read of the issue.
pub(crate) async fn release_cancelled(state: &AppState, item: TeamQueueItem) -> TeamQueueItem {
    if item.release_state.as_deref() != Some("pending") {
        return item;
    }
    let attempt = async {
        match state.store.get_agent_team(item.org_id, item.team_id).await {
            Ok(team) => release_claim(state, &team, &item).await,
            Err(error) => {
                tracing::warn!(%error, queue_item = %item.id, "claim release deferred to the next poll");
            }
        }
    };
    if tokio::time::timeout(INLINE_RELEASE, attempt).await.is_err() {
        tracing::info!(queue_item = %item.id, "claim release continues at the next poll");
    }
    match state.store.get_team_queue_item(item.org_id, item.id).await {
        Ok(current) => current,
        Err(_) => item,
    }
}

async fn release_claim(state: &AppState, team: &AgentTeam, item: &TeamQueueItem) {
    let source = parse_definition(team)
        .ok()
        .and_then(|definition| definition.work_source);
    let Some(source) = source else {
        let reason = "the team has no work source any more";
        record_release(state, item, Ok(Release::Kept(reason.into()))).await;
        return;
    };
    let ended = match WorkSourceConnection::new(state, team, &source).await {
        Ok(connector) => try_release(state, &source, &connector, item).await,
        Err(error) => Err(error),
    };
    record_release(state, item, ended).await;
}

/// Releases that an earlier attempt could not settle. Runs under the team lock.
async fn reconcile_releases(
    state: &AppState,
    team: &AgentTeam,
    source: &WorkSourceDefinition,
    connector: &WorkSourceConnection,
    deadline: std::time::Instant,
) -> anyhow::Result<()> {
    for item in state
        .store
        .due_claim_releases(team.id, CLAIMS_PER_POLL)
        .await?
    {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let ended = try_release(state, source, connector, &item).await;
        record_release(state, &item, ended).await;
    }
    Ok(())
}

/// Unconfirmed claims checked per poll.
const CLAIMS_PER_POLL: i64 = 10;

/// Settle this team's unconfirmed claims against the source's current state. Runs
/// under the team lock, before the scan. Returns the keys withdrawn in this poll,
/// which the scan leaves alone until the next one.
async fn reconcile_claims(
    state: &AppState,
    team: &AgentTeam,
    source: &WorkSourceDefinition,
    connector: &WorkSourceConnection,
    deadline: std::time::Instant,
) -> anyhow::Result<std::collections::HashSet<String>> {
    let mut withdrawn = std::collections::HashSet::new();
    let token = connector.token.as_deref();
    for item in state
        .store
        .due_source_claims(team.id, CLAIMS_PER_POLL)
        .await?
    {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let target = item
            .repository
            .clone()
            .or_else(|| source.repository.clone())
            .or_else(|| source.project.clone());
        let number = item
            .payload
            .get("number")
            .and_then(Value::as_u64)
            .or_else(|| item.external_key.rsplit('#').next()?.parse().ok());
        let (Some(target), Some(number)) = (target, number) else {
            state
                .store
                .mark_source_claim_ambiguous(item.id, "the item does not name its issue")
                .await?;
            continue;
        };
        // The claim was made, and is owned, under one connection. Another credential
        // must not settle it.
        if item.source_connection_id != Some(connector.connection_id) {
            state
                .store
                .mark_source_claim_ambiguous(
                    item.id,
                    "the work source now uses another connection than the one the claim was made with",
                )
                .await?;
            continue;
        }
        // The same allowlist the first claim was held to.
        if !work_sources::connection_allows_target(&connector.config, &target) {
            state
                .store
                .mark_source_claim_ambiguous(
                    item.id,
                    "the repository is no longer in the connection's allowlist",
                )
                .await?;
            continue;
        }
        let read = match source.provider.as_str() {
            "github" => {
                work_sources::get_github_issue(
                    &connector.client,
                    &connector.base_url,
                    token,
                    &target,
                    number,
                )
                .await
            }
            _ => {
                work_sources::get_gitlab_issue(
                    &connector.client,
                    &connector.base_url,
                    token,
                    &target,
                    number,
                )
                .await
            }
        };
        let issue = match read {
            Ok(issue) => issue,
            Err(error) => {
                state
                    .store
                    .defer_source_claim(item.id, &format!("could not read the issue: {error}"))
                    .await?;
                continue;
            }
        };
        match check_claim(&issue, source) {
            ClaimCheck::Confirmed => {
                state.store.confirm_source_claim(item.id).await?;
            }
            ClaimCheck::Unclear(reason) => {
                state
                    .store
                    .mark_source_claim_ambiguous(item.id, reason)
                    .await?;
            }
            // Written from the labels just read, so changes made since the first
            // attempt are kept.
            ClaimCheck::Apply => {
                let written = match source.provider.as_str() {
                    "github" => {
                        claim_github(
                            &connector.client,
                            &connector.base_url,
                            token,
                            source,
                            &issue,
                        )
                        .await
                    }
                    _ => {
                        claim_gitlab(
                            &connector.client,
                            &connector.base_url,
                            token,
                            source,
                            &issue,
                        )
                        .await
                    }
                };
                match written {
                    Ok(()) => {
                        state.store.confirm_source_claim(item.id).await?;
                    }
                    // Nothing changed at the source: start over at a later poll. Not
                    // when the claim label is already on the issue (a claim written in
                    // two requests that stopped after the first, #700): the item stays,
                    // so the label is never left behind without an owner.
                    Err(error)
                        if error.is::<work_sources::ProviderRefusal>()
                            && !has_label(
                                &issue.labels,
                                &source.claim_label,
                                source.provider == "github",
                            ) =>
                    {
                        state
                            .store
                            .delete_pending_team_queue_item(team.org_id, item.id)
                            .await?;
                        withdrawn.insert(item.external_key.clone());
                    }
                    Err(error) => {
                        state
                            .store
                            .defer_source_claim(item.id, &error.to_string())
                            .await?;
                    }
                }
            }
        }
    }
    Ok(withdrawn)
}

async fn start_queue_item(
    state: &AppState,
    auth: &AuthContext,
    team: &AgentTeam,
    item: &TeamQueueItem,
) -> Result<crate::team_runs::TeamRunDetail, crate::error::ApiError> {
    crate::team_runs::start_queue_item(
        state,
        auth,
        team,
        item,
        crate::team_runs::StartedBy::Automatic,
    )
    .await
}

struct WorkSourceConnection {
    connection_id: Uuid,
    config: Value,
    base_url: String,
    token: Option<String>,
    client: reqwest::Client,
}

impl WorkSourceConnection {
    async fn new(
        state: &AppState,
        team: &AgentTeam,
        source: &WorkSourceDefinition,
    ) -> anyhow::Result<Self> {
        let connection_id = source
            .connection_id
            .ok_or_else(|| anyhow::anyhow!("work source has no connection"))?;
        let connection =
            crate::work_sources::work_source_connection(state, team, connection_id).await?;
        // A credential the connection names but the secret store no longer has stops
        // the poll: sent without it, a request reads as an anonymous caller's.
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
        let base_url = match source.provider.as_str() {
            "github" => connection
                .config
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("https://api.github.com")
                .trim_end_matches('/')
                .to_string(),
            "gitlab" => connection
                .config
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("https://gitlab.com/api/v4")
                .trim_end_matches('/')
                .to_string(),
            other => anyhow::bail!("unsupported work source provider '{other}'"),
        };
        orbit_security::check_outbound_url(&base_url, &state.outbound)
            .await
            .map_err(|error| anyhow::anyhow!("work source baseUrl refused: {error}"))?;
        Ok(Self {
            connection_id,
            config: connection.config.clone(),
            base_url,
            token,
            client: orbit_security::guarded_client_with_policy(
                std::time::Duration::from_secs(20),
                state.outbound.clone(),
            ),
        })
    }
}

async fn claim_github(
    client: &reqwest::Client,
    base_url: &str,
    token: Option<&str>,
    source: &WorkSourceDefinition,
    issue: &work_sources::ExternalIssue,
) -> anyhow::Result<()> {
    let repository = issue
        .repository
        .clone()
        .or_else(|| source.repository.clone())
        .ok_or_else(|| anyhow::anyhow!("GitHub issue has no repository"))?;
    // By name, never the whole list: a label added since the issue was read stays.
    let change = orbit_contracts::source_claim::claim_plan(&source.claim_label, &source.labels)
        .outstanding(&issue.labels, true);
    work_sources::change_github_labels(client, base_url, token, &repository, issue.number, &change)
        .await?;
    Ok(())
}

async fn claim_gitlab(
    client: &reqwest::Client,
    base_url: &str,
    token: Option<&str>,
    source: &WorkSourceDefinition,
    issue: &work_sources::ExternalIssue,
) -> anyhow::Result<()> {
    let project = issue
        .project
        .clone()
        .or_else(|| source.project.clone())
        .ok_or_else(|| anyhow::anyhow!("GitLab issue has no project"))?;
    work_sources::update_gitlab_labels(
        client,
        base_url,
        token,
        &project,
        issue.number,
        std::slice::from_ref(&source.claim_label),
        &source.labels,
    )
    .await?;
    Ok(())
}

/// The advisory lock of a team: both halves of its id folded together. The first half
/// of a version 7 id is its millisecond timestamp, so teams created in the same
/// millisecond shared a lock while only that half was used, and a poll of one was
/// skipped whenever the other was being polled (#699).
fn advisory_lock_id(team_id: Uuid) -> i64 {
    let (high, low) = team_id.as_u64_pair();
    (high ^ low) as i64
}

fn poll_due(team: &AgentTeam, source: &WorkSourceDefinition) -> bool {
    match team.last_poll_at {
        None => true,
        Some(last_poll_at) => {
            let seconds = source.poll_seconds.clamp(5, 86_400);
            let due = last_poll_at + chrono::Duration::seconds(seconds);
            due <= Utc::now()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Take the lock, waiting for a dropped transaction's queued rollback to reach the
    /// server. Dropping a `Transaction` only queues the ROLLBACK; sqlx sends it when the
    /// connection is returned to the pool by a background task, so another connection can
    /// briefly still see the lock held. A leaked lock would never come free.
    async fn take_team_lock_within(
        pool: &sqlx::PgPool,
        team_id: Uuid,
        deadline: std::time::Duration,
    ) -> Option<sqlx::Transaction<'static, sqlx::Postgres>> {
        let until = tokio::time::Instant::now() + deadline;
        loop {
            if let Some(lock) = try_team_lock(pool, team_id).await.unwrap() {
                return Some(lock);
            }
            if tokio::time::Instant::now() >= until {
                return None;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// A panic while the lock is held must not leave it behind on a pooled connection.
    #[tokio::test]
    async fn team_lock_is_released_when_the_holder_panics() {
        let Some(url) = orbit_store::test_database_url() else {
            return;
        };
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(3)
            .connect(&url)
            .await
            .unwrap();
        let team_id = Uuid::now_v7();
        let held = try_team_lock(&pool, team_id).await.unwrap();
        assert!(held.is_some());
        assert!(
            try_team_lock(&pool, team_id).await.unwrap().is_none(),
            "second taker must see the lock held"
        );
        // An explicit rollback releases the lock before it returns.
        held.unwrap().rollback().await.unwrap();
        // Holder task panics with the lock taken; its transaction is only dropped.
        let task_pool = pool.clone();
        let panicked = tokio::spawn(async move {
            let _lock = try_team_lock(&task_pool, team_id).await.unwrap().unwrap();
            panic!("boom");
        })
        .await;
        assert!(panicked.is_err());
        // Every pooled connection must be able to take the lock again once the dropped
        // transaction's rollback has been sent.
        for _ in 0..3 {
            let lock = take_team_lock_within(&pool, team_id, std::time::Duration::from_secs(5))
                .await
                .expect("lock leaked after panic");
            lock.rollback().await.unwrap();
        }
    }

    #[test]
    fn lock_id_is_stable() {
        let id = Uuid::parse_str("00000000-0000-0000-0000-000000000000").unwrap();
        assert_eq!(advisory_lock_id(id), 0);
        let other = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        assert_eq!(advisory_lock_id(other), 1, "every byte counts");
    }

    #[test]
    fn teams_created_together_do_not_share_a_lock() {
        // Ids made back to back share their timestamp half most of the time.
        let ids: Vec<Uuid> = (0..2000).map(|_| Uuid::now_v7()).collect();
        let same_first_half = ids
            .windows(2)
            .filter(|pair| pair[0].as_u64_pair().0 == pair[1].as_u64_pair().0)
            .count();
        assert!(
            same_first_half > 0,
            "the premise: ids share their first half"
        );
        let locks: std::collections::HashSet<i64> =
            ids.iter().map(|id| advisory_lock_id(*id)).collect();
        assert_eq!(locks.len(), ids.len());
    }

    /// GitHub compares label names without regard to case, as the rest of the
    /// dispatcher does for it: a source label written as `ready` matches the issue's
    /// `Ready`.
    #[test]
    fn github_claim_check_ignores_label_case() {
        let source = WorkSourceDefinition {
            provider: "github".into(),
            labels: vec!["ready".into()],
            ..WorkSourceDefinition::default()
        };
        let issue = |labels: Vec<String>| work_sources::ExternalIssue {
            key: "acme/app#1".into(),
            repository: None,
            repository_id: None,
            project: None,
            number: 1,
            title: String::new(),
            labels,
            url: None,
            closed: false,
        };
        assert_eq!(
            check_claim(&issue(vec!["Ready".into()]), &source),
            ClaimCheck::Apply
        );
        assert_eq!(
            check_claim(
                &issue(vec![source.claim_label.to_ascii_uppercase()]),
                &source
            ),
            ClaimCheck::Confirmed
        );
    }

    #[test]
    fn claim_check_follows_the_source_labels() {
        let source = WorkSourceDefinition {
            provider: "github".into(),
            labels: vec!["ready".into()],
            ..WorkSourceDefinition::default()
        };
        let issue = |labels: &[&str], closed: bool| work_sources::ExternalIssue {
            key: "acme/app#1".into(),
            repository: None,
            repository_id: None,
            project: None,
            number: 1,
            title: String::new(),
            labels: labels.iter().map(|label| label.to_string()).collect(),
            url: None,
            closed,
        };
        let claim = source.claim_label.as_str();
        for (labels, closed, expected) in [
            (vec!["ready", "x"], false, ClaimCheck::Apply),
            // Half applied: the source label is still there, so the write is repeated.
            (vec!["ready", claim], false, ClaimCheck::Apply),
            (vec![claim, "x"], false, ClaimCheck::Confirmed),
        ] {
            assert_eq!(
                check_claim(&issue(&labels, closed), &source),
                expected,
                "{labels:?}"
            );
        }
        assert!(matches!(
            check_claim(&issue(&["x"], false), &source),
            ClaimCheck::Unclear(_)
        ));
        assert!(matches!(
            check_claim(&issue(&["ready"], true), &source),
            ClaimCheck::Unclear(_)
        ));
        assert!(matches!(
            check_claim(&issue(&[claim], true), &source),
            ClaimCheck::Unclear(_)
        ));
        // A source without labels offers every open issue.
        let unlabelled = WorkSourceDefinition {
            labels: vec![],
            ..source.clone()
        };
        assert_eq!(
            check_claim(&issue(&["x"], false), &unlabelled),
            ClaimCheck::Apply
        );
        assert_eq!(
            check_claim(&issue(&[claim], false), &unlabelled),
            ClaimCheck::Confirmed
        );
    }

    #[test]
    fn poll_due_after_interval() {
        let mut team = AgentTeam {
            id: Uuid::now_v7(),
            org_id: Uuid::now_v7(),
            owner_user_id: None,
            owner_team_id: None,
            visibility: "org".into(),
            name: "t".into(),
            description: String::new(),
            definition: serde_json::json!({}),
            a2a_enabled: false,
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_poll_at: None,
            last_poll_error: None,
            work_source_page: 1,
            work_source_not_before: None,
        };
        let source = WorkSourceDefinition {
            poll_seconds: 60,
            ..Default::default()
        };
        assert!(poll_due(&team, &source));
        team.last_poll_at = Some(Utc::now());
        assert!(!poll_due(&team, &source));
        team.last_poll_at = Some(Utc::now() - chrono::Duration::seconds(61));
        assert!(poll_due(&team, &source));
    }
}
