//! Control-plane maintenance loops: scheduled triggers and orphaned-execution reaping.
//!
//! These used to run inside the worker, which required database access. They are
//! control-plane responsibilities, so they now run in `orbit-api` and keep workers
//! token-only.

use std::time::{Duration, Instant};

use chrono::Utc;
use orbit_contracts::{subjects, OrbitEvent};
use orbit_domain::{AgentStatus, ExecutionStatus, LogLevel, TriggerSource};
use orbit_store::Trigger;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::state::AppState;
use crate::supervisor::{supervise, supervise_graceful};

pub fn spawn(state: AppState) -> Vec<JoinHandle<()>> {
    let mut handles = Vec::new();
    // Offline license: re-read the mounted file so airgapped renewals apply without a
    // restart (Secret volume updates propagate within ~60s).
    handles.push(supervise("license", &state, |license_state| async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut previous = license_phase(&license_state.license_status());
        loop {
            ticker.tick().await;
            let tick = Tick::start(&license_state, "license");
            license_state.license.reload();
            tick.done(true);
            let current = license_phase(&license_state.license_status());
            if current != previous {
                audit_license_transition(&license_state, previous, current).await;
                previous = current;
            }
        }
    }));

    handles.push(supervise("outputs", &state, |output_state| async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let tick = Tick::start(&output_state, "outputs");
            let ok = crate::output_delivery::deliver_pending(&output_state).await;
            tick.done(ok);
        }
    }));

    handles.push(supervise_graceful(
        "scheduler",
        &state,
        SCHEDULER_SHUTDOWN_GRACE,
        |scheduler_state| async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                // A shutdown request stops new work, but the tick already started (and any
                // triggers it claimed) is allowed to finish under the supervisor's grace.
                if scheduler_state.shutdown.is_cancelled() {
                    break;
                }
                let tick = Tick::start(&scheduler_state, "scheduler");
                let result = scheduler_tick(&scheduler_state).await;
                tick.done(result.is_ok());
                if let Err(error) = result {
                    tracing::error!(%error, "scheduler tick failed");
                }
            }
        },
    ));

    handles.push(supervise("reaper", &state, |reaper_state| async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(15));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut listening = Listening::default();
        loop {
            ticker.tick().await;
            let tick = Tick::start(&reaper_state, "reaper");
            let reachable = reaper_state.store.health().await.is_ok();
            let heard = listening.long_enough(reachable, Instant::now());
            let reaped = reap(&reaper_state, heard, heard).await;
            revoke_finished_launch_tokens(&reaper_state).await;
            tick.done(reaped);
        }
    }));

    handles.push(supervise("launches", &state, |launch_state| async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(15));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let tick = Tick::start(&launch_state, "launches");
            let ok = crate::launches::refresh_active_launches(&launch_state).await;
            tick.done(ok);
        }
    }));

    handles.push(supervise("team_runs", &state, |team_state| async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(2));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let tick = Tick::start(&team_state, "team_runs");
            let mut ok = true;
            // Page through every running run (keyset on id) so a backlog of long-lived
            // runs cannot starve newer ones.
            let mut after = None;
            loop {
                match team_state.store.list_running_team_runs(after, 50).await {
                    Ok(runs) if runs.is_empty() => break,
                    Ok(runs) => {
                        after = runs.last().map(|run| run.id);
                        for run in runs {
                            match crate::team_runs::advance(&team_state, run).await {
                                Ok(_) => team_state.metrics.team_run_advanced(),
                                Err(error) => {
                                    ok = false;
                                    tracing::warn!(%error, "team run advance failed");
                                }
                            }
                        }
                    }
                    Err(error) => {
                        ok = false;
                        tracing::warn!(%error, "team run polling failed");
                        break;
                    }
                }
            }
            tick.done(ok);
        }
    }));

    // Apart from the loop above: these ask code hosts, and one that does not answer must
    // not keep any team's next step waiting.
    handles.push(supervise(
        "team_outcomes",
        &state,
        |outcome_state| async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(2));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let tick = Tick::start(&outcome_state, "team_outcomes");
                let mut ok = true;
                if let Err(error) = crate::team_runs::reconcile_team_outcomes(&outcome_state).await
                {
                    ok = false;
                    tracing::warn!(%error, "team outcome reconciliation failed");
                }
                if let Err(error) = crate::issue_sync::run_due(&outcome_state).await {
                    ok = false;
                    tracing::warn!(%error, "issue synchronization failed");
                }
                if let Err(error) = crate::github_delivery::retry_unreadable(&outcome_state).await {
                    ok = false;
                    tracing::warn!(%error, "delivery verification retry failed");
                }
                if let Err(error) = crate::gitlab_delivery::retry_unreadable(&outcome_state).await {
                    ok = false;
                    tracing::warn!(%error, "GitLab delivery verification retry failed");
                }
                tick.done(ok);
            }
        },
    ));

    handles.push(supervise(
        "dispatcher",
        &state,
        |dispatcher_state| async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let tick = Tick::start(&dispatcher_state, "dispatcher");
                let result = crate::dispatcher::dispatch_tick(&dispatcher_state).await;
                tick.done(result.is_ok());
                if let Err(error) = result {
                    tracing::error!(%error, "work source dispatcher tick failed");
                }
            }
        },
    ));

    // Work from the ledger (#739): followed, recovered and started from PostgreSQL
    // alone, so a missed bus event delays nothing.
    handles.push(supervise("work", &state, |work_state| async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let tick = Tick::start(&work_state, "work");
            let result = crate::work_runs::tick(&work_state).await;
            tick.done(result.is_ok());
            if let Err(error) = result {
                tracing::error!(%error, "work tick failed");
            }
        }
    }));

    handles.push(supervise("worker_tags", &state, |tag_state| async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let holder = Uuid::now_v7();
        let mut starting = true;
        loop {
            ticker.tick().await;
            let tick = Tick::start(&tag_state, "worker_tags");
            let result = async {
                if tag_state.launcher_url.is_some()
                    && tag_state
                        .store
                        .lead_worker_updates(holder, starting)
                        .await?
                {
                    starting = false;
                    let tag = crate::images::image_tag();
                    reconcile_worker_tags_in(&tag_state, None, &tag).await?;
                }
                anyhow::Ok(())
            }
            .await;
            tick.done(result.is_ok());
            if let Err(error) = result {
                tracing::warn!(%error, "worker tag reconciliation failed");
            }
        }
    }));

    handles.push(supervise(
        "self_learning",
        &state,
        |learning_state| async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let tick = Tick::start(&learning_state, "self_learning");
                let result = crate::self_learning::analyze_pending(&learning_state).await;
                tick.done(result.is_ok());
                if let Err(error) = result {
                    tracing::warn!(%error, "self-learning analysis failed");
                }
            }
        },
    ));

    handles.push(supervise("runtime", &state, |runtime_state| async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let tick = Tick::start(&runtime_state, "runtime");
            let result = runtime_tick(&runtime_state).await;
            tick.done(result.is_ok());
            if let Err(error) = result {
                tracing::warn!(%error, "agent runtime tick failed");
            }
        }
    }));

    handles.push(supervise(
        "retention",
        &state,
        |retention_state| async move {
            // Run shortly after start, then every 6 hours.
            let mut ticker = tokio::time::interval(Duration::from_secs(6 * 3600));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                archive_old_runs(&retention_state).await;
                if let Err(error) = retention_state.store.prune_schedule_occurrences().await {
                    tracing::warn!(%error, "schedule occurrence pruning failed");
                }
            }
        },
    ));

    handles.push(supervise(
        "memory_pruner",
        &state,
        |pruner_state| async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(3600));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let tick = Tick::start(&pruner_state, "memory_pruner");
                let result = pruner_state.store.prune_expired_memory().await;
                tick.done(result.is_ok());
                match result {
                    Ok(n) if n > 0 => tracing::info!(count = n, "pruned expired memory entries"),
                    Ok(_) => {}
                    Err(error) => tracing::warn!(%error, "memory pruning failed"),
                }
            }
        },
    ));
    handles.extend(spawn_audit_retention(&state));
    handles.extend(spawn_artifact_retention(&state));
    handles
}

/// Times one pass of a background loop for `orbit_background_tick_duration_seconds`.
/// A pass that is dropped (shutdown, panic) is not recorded.
struct Tick {
    metrics: std::sync::Arc<crate::metrics::Metrics>,
    name: &'static str,
    started: std::time::Instant,
}

impl Tick {
    fn start(state: &AppState, name: &'static str) -> Self {
        Self {
            metrics: state.metrics.clone(),
            name,
            started: std::time::Instant::now(),
        }
    }

    fn done(self, ok: bool) {
        self.metrics
            .background_tick(self.name, self.started.elapsed(), ok);
    }
}

/// Lifecycle phase derived from the verified status. `expired` is distinct from an
/// unusable license (`invalid`) and from no license at all (`community`).
pub(crate) fn license_phase(status: &orbit_security::LicenseStatus) -> &'static str {
    if !status.valid {
        return match status.error.as_deref() {
            Some(error) if error.contains("expired") => "expired",
            Some(_) => "invalid",
            None => "community",
        };
    }
    if status.grace {
        "grace"
    } else {
        "active"
    }
}

/// A scheduled/runtime tick that would exceed `executions_per_day` is skipped, not failed:
/// a failure would auto-disable a trigger or stop a runtime. Report the skip in the audit
/// log and logs so operators can see why no execution was created.
pub(crate) async fn audit_license_skip(
    state: &AppState,
    org_id: Uuid,
    target_type: &str,
    target_id: Uuid,
    reason: &str,
) {
    tracing::warn!(%org_id, target_type, %target_id, reason, "execution skipped: license limit reached");
    if let Err(error) = state
        .store
        .append_audit_log(
            org_id,
            "system",
            None,
            None,
            "execution.license_skipped",
            Some(target_type),
            Some(target_id),
            serde_json::json!({ "limit": "executions_per_day", "reason": reason }),
            None,
            None,
        )
        .await
    {
        tracing::error!(%error, "failed to audit skipped execution");
    }
}

/// Record active → grace → expired (and renew/install) transitions in the audit log.
/// The license itself is installation-wide, so it is logged against the default org with
/// a system actor. No credential or signed token is written.
pub async fn audit_license_transition(state: &AppState, from: &str, to: &str) {
    let license = state.license_status();
    tracing::info!(from, to, "license phase changed");
    if let Err(error) = state
        .store
        .append_audit_log(
            state.default_org_id,
            "system",
            None,
            None,
            "license.phase_changed",
            Some("license"),
            None,
            serde_json::json!({
                "from": from,
                "to": to,
                "licenseId": license.license_id,
            }),
            None,
            None,
        )
        .await
    {
        tracing::error!(%error, from, to, "failed to audit license phase change");
    }
}

/// The moment `days` ago. A number no date can hold means the start of time, so nothing is
/// older.
pub(crate) fn days_ago(days: u32) -> chrono::DateTime<Utc> {
    Utc::now()
        .checked_sub_signed(chrono::Duration::days(days.into()))
        .unwrap_or(chrono::DateTime::UNIX_EPOCH)
}

/// Parse a retention that is opt-in (`ORBIT_AUDIT_RETENTION_DAYS`,
/// `ORBIT_ARTIFACT_RETENTION_DAYS`). Unset, empty, `0` or invalid -> keep everything
/// (`None`), so an upgrade or a typing mistake never deletes anything.
fn opt_in_retention_days(key: &str, raw: Option<&str>) -> Option<u32> {
    match raw.map(str::trim).filter(|value| !value.is_empty()) {
        None => None,
        Some(value) => match value.parse::<u32>() {
            Ok(0) => None,
            Ok(days) => Some(days),
            Err(_) => {
                tracing::warn!(key, value, "invalid retention days; nothing is deleted");
                None
            }
        },
    }
}

/// Delete audit log rows older than `ORBIT_AUDIT_RETENTION_DAYS` (unset or `0` keeps
/// everything). Runs daily under `supervise` (restarted after a panic, stopped on
/// shutdown). The store deletes in bounded batches and holds an advisory lock, so only
/// one API replica prunes at a time.
fn spawn_audit_retention(state: &AppState) -> Option<JoinHandle<()>> {
    let key = "ORBIT_AUDIT_RETENTION_DAYS";
    let days = opt_in_retention_days(key, std::env::var(key).ok().as_deref())?;
    Some(supervise(
        "audit_retention",
        state,
        move |retention_state| async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(24 * 3600));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let cutoff = days_ago(days);
                match retention_state.store.prune_audit_logs(cutoff).await {
                    Ok(0) => {}
                    Ok(count) => tracing::info!(count, days, "pruned old audit log entries"),
                    Err(error) => tracing::warn!(%error, "audit log pruning failed"),
                }
            }
        },
    ))
}

/// Remove the content of artifacts older than `ORBIT_ARTIFACT_RETENTION_DAYS` (unset or
/// `0` keeps it), daily and supervised as the audit retention is. What is still needed is
/// kept; see `Store::expire_artifacts`.
fn spawn_artifact_retention(state: &AppState) -> Option<JoinHandle<()>> {
    let key = "ORBIT_ARTIFACT_RETENTION_DAYS";
    let days = opt_in_retention_days(key, std::env::var(key).ok().as_deref())?;
    Some(supervise(
        "artifact_retention",
        state,
        move |retention_state| async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(24 * 3600));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let cutoff = days_ago(days);
                match retention_state.store.expire_artifacts(cutoff).await {
                    Ok(0) => {}
                    Ok(count) => {
                        tracing::info!(count, days, "removed the content of old artifacts")
                    }
                    Err(error) => tracing::warn!(%error, "artifact retention failed"),
                }
            }
        },
    ))
}

/// Archive terminal executions, team runs and worker launches older than the configured
/// retention window. History is kept; the default list simply stops showing old runs.
async fn archive_old_runs(state: &AppState) {
    let Some(days) = state.archive_after_days else {
        return;
    };
    let cutoff = days_ago(days);
    match state.store.archive_executions_before(cutoff).await {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, days, "archived old executions"),
        Err(error) => tracing::warn!(%error, "execution archive failed"),
    }
    match state.store.archive_team_runs_before(cutoff).await {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, days, "archived old team runs"),
        Err(error) => tracing::warn!(%error, "team run archive failed"),
    }
    match state.store.archive_worker_launches_before(cutoff).await {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, days, "archived old worker launches"),
        Err(error) => tracing::warn!(%error, "worker launch archive failed"),
    }
}

/// Give the in-flight occurrence time to finish. Unfinished work remains durable.
const SCHEDULER_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// Triggers claimed per store call (keeps lock/transaction time bounded).
const TRIGGER_CLAIM_SIZE: i64 = 10;
/// Repeat claims per tick so a backlog of more than ten due triggers clears promptly.
/// Each batch advances `next_run_at` before it fires, so nothing is fired twice.
const MAX_TRIGGER_BATCHES_PER_TICK: usize = 10;

/// How many responsibilities one tick claims, and how many occurrences it ends.
const RESPONSIBILITY_BATCH: i64 = 100;

/// Claim the responsibilities that are due and decide every occurrence that waits
/// (#738). Draining also on a tick with no new claim picks up what a replica that
/// stopped left behind. `org` limits the drain to one organization.
pub async fn responsibility_tick(state: &AppState, org: Option<Uuid>) -> anyhow::Result<()> {
    state
        .store
        .claim_due_responsibilities(RESPONSIBILITY_BATCH)
        .await?;
    for _ in 0..RESPONSIBILITY_BATCH {
        if state.shutdown.is_cancelled() {
            break;
        }
        let Some(pending) = state.store.next_pending_occurrence(org).await? else {
            break;
        };
        dispatch_occurrence(state, pending).await?;
    }
    Ok(())
}

/// Decide one occurrence of a responsibility and record what became of it.
///
/// One that passes `responsibilities::occurrence_decision` is admitted as work, which
/// `work_runs` starts. When storage is away the occurrence is left as it is and decided on
/// a later tick.
pub async fn dispatch_occurrence(
    state: &AppState,
    mut pending: orbit_store::responsibilities::PendingOccurrence,
) -> anyhow::Result<&'static str> {
    let (responsibility, version) = (pending.responsibility_id, pending.version);
    let stored_reports = crate::work_runs::stored_reports(state).await?;
    let (reason, work) = match crate::responsibilities::occurrence_decision(
        state,
        pending.org_id,
        responsibility,
        version,
    )
    .await
    {
        // Every check passed: the occurrence is work. It is admitted; what this build
        // runs is queued, and the rest is closed as refused in the same step (#739).
        Ok((reason, Some(spec))) => match crate::responsibilities::occurrence_work(
            &spec,
            responsibility,
            version,
            pending.scheduled_at,
            stored_reports,
        ) {
            Some(work)
                if work.iter().any(|piece| piece.attempts.is_some())
                    && pending
                        .daily_limit_reached(
                            spec.cadence().and_then(|(_, tz)| tz),
                            spec.budgets.occurrences_per_day,
                        )
                        .await? =>
            {
                ("daily_budget_exhausted", Vec::new())
            }
            Some(work) => (reason, work),
            None => ("responsibility_unreadable", Vec::new()),
        },
        Ok((reason, None)) => (reason, Vec::new()),
        Err(error) if error.is_transient() => return Err(error.into()),
        Err(error) => {
            tracing::warn!(%responsibility, version, %error, "responsibility check failed");
            ("responsibility_check_failed", Vec::new())
        }
    };
    let started = work.iter().any(|piece| piece.attempts.is_some());
    let finished = state
        .store
        .finish_occurrence(pending, reason, &work)
        .await?;
    if let Some(stopped) = finished.stopped {
        return Ok(stopped);
    }
    Ok(if started { "work_admitted" } else { reason })
}

async fn scheduler_tick(state: &AppState) -> anyhow::Result<()> {
    if let Err(error) = responsibility_tick(state, None).await {
        tracing::warn!(%error, "responsibility tick failed");
    }
    match state.store.repair_stuck_schedule_triggers().await {
        Ok(0) => {}
        Ok(count) => tracing::warn!(count, "repaired schedule triggers with no next run"),
        Err(error) => tracing::warn!(%error, "schedule trigger repair failed"),
    }
    let mut failed = FailedFires::default();
    for _ in 0..MAX_TRIGGER_BATCHES_PER_TICK {
        state.store.claim_due_triggers(TRIGGER_CLAIM_SIZE).await?;
        // Drain even on a tick with no new claims. A previous replica may have
        // advanced a whole batch without dispatching any of its occurrences.
        if !dispatch_pending_batch(state, None, &mut failed).await? {
            break;
        }
    }
    Ok(())
}

/// The occurrences whose dispatch failed during one scheduler tick and stayed pending
/// (a temporary storage failure, or an outcome that could not be stored). Create one
/// per tick and pass it to every [`dispatch_pending_batch`] of that tick.
///
/// A failed occurrence is still the oldest, so the next pick returns it again. Rather
/// than end the tick there, which kept every other due schedule waiting behind it, the
/// pick is kept open: its row stays locked, and `next_pending_fire` skips locked rows
/// and returns the next occurrence. Dropping this at the end of the tick releases the
/// rows, so the next tick retries them. A held pick keeps a pool connection idle in
/// its transaction, beside the up to four a dispatch uses (its own pick, the agent and
/// licence locks, a query), so at most [`MAX_HELD_FAILED_FIRES`] is held; at the next
/// failure the tick ends as before.
#[derive(Default)]
pub struct FailedFires {
    keys: std::collections::HashSet<(Uuid, chrono::DateTime<Utc>)>,
    held: Vec<PendingFire>,
}

/// Failed occurrences one tick steps past. The pool (10 connections by default) is
/// shared with every other loop, and a second failure in one tick points to a storage
/// problem rather than to one occurrence.
const MAX_HELD_FAILED_FIRES: usize = 1;

/// Dispatch up to `TRIGGER_CLAIM_SIZE` pending schedule occurrences, oldest first, of
/// `org`, or of every organization (the scheduler). Tests pass their own organization,
/// so they do not fire the occurrences of the tests beside them. Returns `false` when
/// the tick should end: nothing is pending, the scheduler is shutting down, or more
/// occurrences failed than [`FailedFires`] holds back.
pub async fn dispatch_pending_batch(
    state: &AppState,
    org: Option<Uuid>,
    failed: &mut FailedFires,
) -> anyhow::Result<bool> {
    for _ in 0..TRIGGER_CLAIM_SIZE {
        if state.shutdown.is_cancelled() {
            return Ok(false);
        }
        let Some(pending) = state.store.next_pending_fire(org).await? else {
            return Ok(false);
        };
        let occurrence = (pending.trigger_id, pending.scheduled_at);
        if failed.keys.contains(&occurrence) {
            if failed.held.len() >= MAX_HELD_FAILED_FIRES {
                return Ok(false);
            }
            // Keep it locked for the rest of the tick and pick the next one.
            failed.held.push(pending);
            continue;
        }
        if let Err(error) = dispatch_pending(state, pending).await {
            tracing::warn!(%error, "scheduled trigger failed");
            failed.keys.insert(occurrence);
        }
    }
    Ok(true)
}

pub use orbit_store::triggers::FireOutcome;
use orbit_store::triggers::PendingFire;

fn count_fire(state: &AppState, result: &anyhow::Result<FireOutcome>) {
    match result {
        Ok(FireOutcome::Started(_)) => state.metrics.trigger_fired(),
        Ok(FireOutcome::Skipped(reason)) => state.metrics.trigger_skipped(reason),
        Err(_) => state.metrics.trigger_failed(),
    }
}

/// Direct invocation for single-trigger callers. The scheduler always dispatches
/// from the durable queue via `dispatch_pending`.
pub async fn fire_trigger(state: &AppState, trigger: Trigger) -> anyhow::Result<FireOutcome> {
    let (org, id) = (trigger.org_id, trigger.id);
    let result = fire_trigger_inner(state, trigger).await;
    state
        .store
        .finish_fire(org, id, None, result.as_ref().ok())
        .await?;
    count_fire(state, &result);
    result
}

pub async fn dispatch_pending(
    state: &AppState,
    pending: PendingFire,
) -> anyhow::Result<FireOutcome> {
    let result = resume_fire(state, &pending).await;
    // Do not turn temporary storage failures into a permanent missed run.
    if let Err(error) = &result {
        if error
            .downcast_ref::<orbit_store::StoreError>()
            .is_some_and(|e| e.is_transient())
            || error
                .downcast_ref::<crate::error::ApiError>()
                .is_some_and(|e| e.is_transient())
        {
            return result;
        }
    }
    state
        .store
        .finish_fire(
            pending.org_id,
            pending.trigger_id,
            Some(pending),
            result.as_ref().ok(),
        )
        .await?;
    count_fire(state, &result);
    result
}

async fn resume_fire(state: &AppState, p: &PendingFire) -> anyhow::Result<FireOutcome> {
    let key = fire_key(p.trigger_id, p.scheduled_at);
    // Reconcile before quota and contention checks. The already-created run
    // can itself be the reason those checks would now refuse the occurrence.
    if let Some(agent) = p.agent_id {
        if let Some(run) = state
            .store
            .get_execution_by_idempotency_key(p.org_id, &key)
            .await?
        {
            anyhow::ensure!(
                run.agent_id == agent && run.trigger_id == Some(p.trigger_id),
                "schedule key collision"
            );
            return Ok(FireOutcome::Started(run.id));
        }
    } else if let Some(run) = state
        .store
        .get_team_run_by_idempotency_key(p.org_id, &key)
        .await?
    {
        anyhow::ensure!(
            Some(run.team_id) == p.team_id
                && run.input["payload"]["triggerId"] == serde_json::json!(p.trigger_id),
            "team schedule key collision"
        );
        if run.status == "running" && state.store.list_team_steps(run.id).await?.is_empty() {
            let definition = serde_json::from_value(run.input["definition"].clone())?;
            return start_scheduled_team(state, p.trigger_id, run, &definition).await;
        }
        return Ok(FireOutcome::Started(run.id));
    }
    let mut trigger = match state.store.get_trigger(p.org_id, p.trigger_id).await {
        Ok(t) if t.enabled && t.agent_id == p.agent_id && t.agent_team_id == p.team_id => t,
        Ok(_) | Err(orbit_store::StoreError::NotFound(_)) => {
            return Ok(FireOutcome::Skipped("target_changed"))
        }
        Err(e) => return Err(e.into()),
    };
    trigger.last_fired_at = Some(p.scheduled_at);
    fire_trigger_inner(state, trigger).await
}

fn fire_key(id: Uuid, scheduled: chrono::DateTime<Utc>) -> String {
    format!("trigger:{id}:{}", scheduled.timestamp_micros())
}

async fn fire_trigger_inner(state: &AppState, trigger: Trigger) -> anyhow::Result<FireOutcome> {
    if let Some(team_id) = trigger.agent_team_id {
        return fire_team_trigger(state, trigger, team_id).await;
    }
    let agent_id = trigger
        .agent_id
        .ok_or_else(|| anyhow::anyhow!("trigger has no target"))?;
    // `claim_due_triggers` already stored the next occurrence atomically with the claim.
    let agent = state.store.get_agent(trigger.org_id, agent_id).await?;
    if AgentStatus::parse(&agent.status) != Some(AgentStatus::Active) {
        tracing::debug!(agent_id = %agent.id, "scheduled trigger skipped: agent is not active");
        return Ok(FireOutcome::Skipped("inactive"));
    }
    let version = state
        .store
        .get_current_version(trigger.org_id, &agent)
        .await?;
    let spec: orbit_domain::AgentSpec = serde_json::from_value(version.spec.clone())?;

    // A schedule never has two runs waiting: without a worker they would only pile up.
    if state.store.trigger_run_is_queued(trigger.id).await? {
        tracing::info!(trigger_id = %trigger.id, "scheduled trigger skipped: its previous run is still queued");
        return Ok(FireOutcome::Skipped("previous_run_queued"));
    }
    let load = state
        .store
        .agent_load(
            trigger.org_id,
            agent.id,
            crate::handlers::catalog::LIVE_WORKER_SECS,
        )
        .await?;
    if load
        .may_start(spec.resources.max_concurrent_executions)
        .is_err()
    {
        tracing::info!(agent_id = %agent.id, "scheduled trigger skipped: concurrency limit");
        return Ok(FireOutcome::Skipped("concurrency"));
    }

    let fired_at = trigger.last_fired_at.unwrap_or_else(Utc::now);
    // A schedule may carry its own task; otherwise the agent gets a generic prompt.
    let task = trigger
        .config
        .get("task")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|task| !task.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!(
                "Scheduled run for agent '{}'. Perform your configured monitoring task.",
                agent.name
            )
        });
    let input = serde_json::json!({
        "task": task,
        "payload": { "triggerId": trigger.id, "firedAt": fired_at },
        "provenance": {
            "source": "schedule",
            "trusted": false,
            "subject": trigger.id,
            "receivedAt": fired_at,
        },
        "agentVersion": version.version,
    });

    let named = trigger.harness_kind.as_deref();
    // A name this build does not know was saved by a newer ORBIT.
    if let Some(name) = named.filter(|name| name.parse::<orbit_domain::HarnessKind>().is_err()) {
        tracing::warn!(trigger_id = %trigger.id, harness = %name, "scheduled trigger skipped: unknown harness");
        return Ok(FireOutcome::Skipped("no_harness"));
    }
    let Some(harness_kind) = state
        .resolve_harness(named, &spec)
        .await
        .map_err(|error| anyhow::anyhow!(error.message))?
    else {
        tracing::warn!(trigger_id = %trigger.id, "scheduled trigger skipped: no harness configured");
        return Ok(FireOutcome::Skipped("no_harness"));
    };
    let placement = spec
        .harness
        .as_ref()
        .map(|harness| harness.placement.as_str())
        .unwrap_or("auto");
    // Shared execution preflight (#140), evaluated at fire time for the trigger owner (or,
    // for spec-derived triggers without an owner, the agent owner). If that user lost
    // access to the agent, a connection or the provider, the run fails with a recorded
    // error and counts towards the trigger's consecutive-failure auto-disable. Harness
    // unavailability and the hourly quota skip this tick instead of failing the trigger.
    let identity_user = trigger.owner_user_id.or(agent.owner_user_id);
    let verdict = crate::preflight::evaluate_background(&crate::preflight::BackgroundPreflight {
        state,
        org_id: trigger.org_id,
        owners: &[trigger.owner_user_id, agent.owner_user_id],
        agent: &agent,
        spec: &spec,
        harness: harness_kind,
        extra_connection_ids: &[],
        team: None,
    })
    .await?;
    match verdict {
        crate::preflight::BackgroundVerdict::Allowed => {}
        crate::preflight::BackgroundVerdict::Denied(error) => {
            crate::preflight::audit_denied_run(
                state,
                trigger.org_id,
                "trigger.fire_denied",
                "trigger",
                trigger.id,
                &error,
                identity_user,
            )
            .await;
            anyhow::bail!("scheduled run refused: {}", error.message);
        }
        crate::preflight::BackgroundVerdict::Delayed(
            crate::preflight::DelayReason::HarnessUnavailable,
            error,
        ) => {
            tracing::warn!(trigger_id = %trigger.id, error = %error.message, "scheduled trigger skipped: harness unavailable");
            return Ok(FireOutcome::Skipped("harness_unavailable"));
        }
        crate::preflight::BackgroundVerdict::Delayed(
            crate::preflight::DelayReason::HourlyQuota,
            error,
        ) => {
            tracing::info!(trigger_id = %trigger.id, error = %error.message, "scheduled trigger skipped: hourly quota reached");
            return Ok(FireOutcome::Skipped("hourly_quota"));
        }
    }
    let idempotency_key = fire_key(trigger.id, fired_at);
    // The checks above fail fast; this one holds the agent's lock across the insert (#433).
    let execution = match crate::preflight::create_execution_within_agent_limits(
        state,
        orbit_store::executions::NewExecution {
            org_id: trigger.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind,
            trigger_source: TriggerSource::Schedule,
            placement,
            trigger_id: Some(trigger.id),
            input,
            session_ref: None,
            skills: &[],
            timeout_seconds: spec.resources.timeout_seconds,
            requested_by: None,
            idempotency_key: Some(idempotency_key.as_str()),
            team_run_id: None,
            team_step_index: None,
        },
        &spec,
        crate::preflight::AgentLimits::ConcurrencyAndQuota,
    )
    .await
    {
        Ok(execution) => execution,
        Err(error) if error.code == "license_limit" => {
            audit_license_skip(state, trigger.org_id, "trigger", trigger.id, &error.message).await;
            return Ok(FireOutcome::Skipped("license_limit"));
        }
        // A parallel start reached the agent's concurrency limit or quota first: skip the
        // tick like the checks above do, without counting it as a failure.
        Err(error) if error.code == "rate_limited" => {
            tracing::info!(trigger_id = %trigger.id, error = %error.message, "scheduled trigger skipped: agent limit reached");
            return Ok(FireOutcome::Skipped("agent_limit"));
        }
        Err(error) => return Err(error.into()),
    };

    let event = OrbitEvent::new(
        subjects::EXECUTION_REQUESTED,
        "orbit-api-scheduler",
        serde_json::json!({
            "executionId": execution.id,
            "agentId": agent.id,
            "triggerId": trigger.id,
            "harness": harness_kind.as_str(),
        }),
    )
    .with_org(trigger.org_id)
    .with_idempotency(format!("exec:{}", execution.id));
    if let Err(error) = state.bus.publish(event).await {
        tracing::warn!(%error, "scheduled execution publish failed; polling will pick it up");
    }
    tracing::info!(
        execution_id = %execution.id,
        agent_id = %agent.id,
        status = ExecutionStatus::Queued.as_str(),
        "scheduled execution queued"
    );
    Ok(FireOutcome::Started(execution.id))
}

/// Fire a schedule trigger that targets a team. The team owner (or the trigger's owner)
/// is the identity for access and background launches; a team with a live run skips the
/// tick instead of stacking overlapping runs.
async fn fire_team_trigger(
    state: &AppState,
    trigger: Trigger,
    team_id: Uuid,
) -> anyhow::Result<FireOutcome> {
    let team = state.store.get_agent_team(trigger.org_id, team_id).await?;
    if state
        .store
        .has_running_team_run(trigger.org_id, team_id)
        .await?
    {
        tracing::info!(team_id = %team_id, "scheduled team trigger skipped: a run is active");
        return Ok(FireOutcome::Skipped("team_busy"));
    }
    let owners = [trigger.owner_user_id, team.owner_user_id, team.created_by];
    let Some(access) = crate::preflight::background_access(state, trigger.org_id, &owners).await?
    else {
        anyhow::bail!("scheduled team trigger has no active owner identity");
    };
    let definition = crate::team_runs::parse_definition(&team)?;
    let step_agent_ids: Vec<Uuid> = definition.steps.iter().map(|step| step.agent_id).collect();
    crate::preflight::authorize_team_run(
        state,
        trigger.org_id,
        &access,
        &team,
        &step_agent_ids,
        &crate::team_runs::team_connection_ids(&definition),
    )
    .await?;

    let fired_at = trigger.last_fired_at.unwrap_or_else(Utc::now);
    let configured_task = trigger
        .config
        .get("task")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|task| !task.is_empty());
    let task = configured_task.map(str::to_string).unwrap_or_else(|| {
        if definition.instructions.trim().is_empty() {
            format!(
                "Scheduled run for team '{}'. Perform your configured task.",
                team.name
            )
        } else {
            definition.instructions.clone()
        }
    });
    let instructions = if configured_task.is_some() {
        definition.instructions.clone()
    } else {
        String::new()
    };
    let mut payload = serde_json::json!({ "triggerId": trigger.id, "firedAt": fired_at });
    definition.fill_repositories(&mut payload);
    let input = serde_json::json!({
        "task": task,
        "instructions": instructions,
        "payload": payload,
        "definition": definition.clone(),
        "autoApprove": false,
    });
    let idempotency_key = fire_key(trigger.id, fired_at);
    let run = state
        .store
        .create_team_run_with_key(
            trigger.org_id,
            team_id,
            &input,
            owners[0].or(owners[1]).or(owners[2]),
            Some(&idempotency_key),
        )
        .await?;

    start_scheduled_team(state, trigger.id, run, &definition).await
}

/// A tick held back by a limit or a harness is skipped like an agent's (see
/// [`audit_license_skip`]); any other error fails it.
async fn skip_delayed(
    state: &AppState,
    run: &orbit_store::TeamRun,
    trigger_id: Uuid,
    error: crate::error::ApiError,
) -> anyhow::Result<FireOutcome> {
    let Some(reason) = error.delay() else {
        return Err(error.into());
    };
    if reason == "license_limit" {
        audit_license_skip(state, run.org_id, "trigger", trigger_id, &error.message).await;
    } else {
        tracing::info!(%trigger_id, team_id = %run.team_id, reason, error = %error.message, "scheduled team trigger skipped");
    }
    Ok(FireOutcome::Skipped(reason))
}

async fn start_scheduled_team(
    state: &AppState,
    trigger_id: Uuid,
    run: orbit_store::TeamRun,
    definition: &crate::team_runs::TeamDefinition,
) -> anyhow::Result<FireOutcome> {
    // Under the run's turn: the team loop starts a run that waits too long for its steps.
    let started = crate::team_runs::start_missing_first_steps(state, &run, definition).await;
    if let Err(error) = started {
        // Nothing started yet and the storage may answer next time: the occurrence stays
        // pending and `resume_fire` starts this run again.
        if error.is_transient()
            && state
                .store
                .list_team_steps(run.id)
                .await
                .map_or(true, |steps| steps.is_empty())
        {
            return Err(error.into());
        }
        // A run that started nothing is taken away, so a skipped tick leaves none behind.
        if error.delay().is_some() && state.store.delete_stepless_team_run(run.id).await? {
            return skip_delayed(state, &run, trigger_id, error).await;
        }
        if let Ok(cancelled) = state
            .store
            .request_team_run_cancel(run.org_id, run.id)
            .await
        {
            crate::team_runs::announce_cancel(state, run.org_id, &cancelled).await;
        }
        let _ = state
            .store
            .finish_team_run(run.id, "failed", None, Some(&error.message))
            .await;
        return skip_delayed(state, &run, trigger_id, error).await;
    }
    tracing::info!(
        team_id = %run.team_id,
        team_run_id = %run.id,
        trigger_id = %trigger_id,
        "scheduled team run started"
    );
    Ok(FireOutcome::Started(run.id))
}

/// A worker whose heartbeat stops for this long is considered gone.
pub(crate) const HEARTBEAT_STALE_SECONDS: i64 = 90;
/// How long an execution lease is valid after the worker's last heartbeat.
pub(crate) const EXECUTION_LEASE_SECONDS: i64 = 90;
/// A claimed run with no activity for this long was never started by its worker. Long
/// enough for the slowest silent part of a start: one repository checkout, which reports
/// when it finishes.
const UNSTARTED_SILENT_SECONDS: i64 = 600;
/// How long a claimed, never-started run may ignore a cancel request.
const UNSTARTED_CANCEL_SECONDS: i64 = 60;
/// Rows pruned per bounded delete; the reaper repeats until the batch is short or the
/// per-tick cap is reached so a large backlog cannot hold a long transaction open.
const OUTPUT_DELIVERY_PRUNE_BATCH: i64 = 1000;
const MAX_OUTPUT_DELIVERY_PRUNE_BATCHES: usize = 10;
/// Default slack added to `timeout_seconds` before a still-`running` run is ended by the
/// platform. Override with `ORBIT_EXECUTION_TIMEOUT_GRACE_SECONDS`.
const DEFAULT_TIMEOUT_GRACE_SECONDS: i64 = 300;

fn timeout_grace_seconds() -> i64 {
    std::env::var("ORBIT_EXECUTION_TIMEOUT_GRACE_SECONDS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value >= 0)
        .unwrap_or(DEFAULT_TIMEOUT_GRACE_SECONDS)
}

/// A single-execution launch's worker token has no use once its execution is terminal;
/// revoke it so a leaked token cannot be replayed.
async fn revoke_finished_launch_tokens(state: &AppState) {
    match state.store.revoke_finished_single_execution_tokens().await {
        Ok(ids) if !ids.is_empty() => {
            tracing::info!(
                count = ids.len(),
                "revoked worker tokens of finished single-execution launches"
            );
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "single-execution token revocation failed"),
    }
}

/// Since when workers could report without a break. They report through this API into the
/// database, so while either was away a silent worker says nothing about the worker.
#[derive(Default)]
struct Listening {
    since: Option<Instant>,
    last: Option<Instant>,
}

impl Listening {
    /// Note one check of the database. True once every worker had time to report again.
    fn long_enough(&mut self, reachable: bool, now: Instant) -> bool {
        const STALE: Duration = Duration::from_secs(HEARTBEAT_STALE_SECONDS as u64);
        // A long gap between two checks is an outage in which a call hung and did not fail.
        const GAP: Duration = Duration::from_secs(60);
        if !reachable || self.last.is_some_and(|last| now - last > GAP) {
            self.since = None;
        }
        self.last = Some(now);
        reachable && now - *self.since.get_or_insert(now) >= STALE
    }
}

/// Returns `false` when any of the reaper's steps failed (each is logged). `lost_workers`
/// and `leases` say whether to end runs whose worker, or whose lease, went silent.
async fn reap(state: &AppState, lost_workers: bool, leases: bool) -> bool {
    let mut ok = true;
    // Workers killed by the cluster (SIGKILL, eviction, node loss) cannot call `offline`.
    // Keep their row long enough to explain the gap, then prune it so the UI does not
    // accumulate ghost workers forever.
    let heartbeat_retention_hours = std::env::var("ORBIT_WORKER_STALE_RETENTION_HOURS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value >= 1)
        .unwrap_or(24);
    match state
        .store
        .delete_stale_worker_heartbeats(heartbeat_retention_hours)
        .await
    {
        Ok(count) if count > 0 => {
            tracing::info!(count, "pruned stale worker heartbeats");
        }
        Ok(_) => {}
        Err(error) => {
            ok = false;
            tracing::warn!(%error, "pruning stale worker heartbeats failed");
        }
    }

    if let Some(days) = state.output_delivery_retention_days {
        let cutoff = days_ago(days);
        let mut pruned = 0u64;
        for _ in 0..MAX_OUTPUT_DELIVERY_PRUNE_BATCHES {
            match state
                .store
                .prune_output_deliveries_before(cutoff, OUTPUT_DELIVERY_PRUNE_BATCH)
                .await
            {
                Ok(count) => {
                    pruned += count;
                    if count < OUTPUT_DELIVERY_PRUNE_BATCH as u64 {
                        break;
                    }
                }
                Err(error) => {
                    ok = false;
                    tracing::warn!(%error, "output delivery pruning failed");
                    break;
                }
            }
        }
        if pruned > 0 {
            tracing::info!(count = pruned, days, "pruned old output deliveries");
        }
    }

    let lost = if lost_workers {
        state
            .store
            .reap_orphaned_executions(HEARTBEAT_STALE_SECONDS)
            .await
    } else {
        Ok(Vec::new())
    };
    match lost {
        Ok(rows) => {
            for execution in rows {
                tracing::warn!(
                    execution_id = %execution.id,
                    worker_id = ?execution.worker_id,
                    "reaped orphaned execution"
                );
                report_ended_execution(
                    state,
                    &execution,
                    "worker heartbeat expired; execution marked failed",
                    &orbit_store::workers::worker_lost_error(),
                )
                .await;
            }
        }
        Err(error) => {
            ok = false;
            tracing::warn!(%error, "execution reaper failed");
        }
    }

    // A live worker that stops reporting an execution leaves its lease to expire. The
    // outcome is genuinely unknown, so end it as failed rather than running forever.
    let unresponsive = if leases {
        state
            .store
            .reap_expired_execution_leases(HEARTBEAT_STALE_SECONDS)
            .await
    } else {
        Ok(Vec::new())
    };
    match unresponsive {
        Ok(rows) => {
            for execution in rows {
                tracing::warn!(
                    execution_id = %execution.id,
                    worker_id = ?execution.worker_id,
                    "reaped execution with an expired lease"
                );
                report_ended_execution(
                    state,
                    &execution,
                    "worker stopped reporting this execution; outcome is unknown",
                    &orbit_store::workers::harness_unresponsive_error(),
                )
                .await;
            }
        }
        Err(error) => {
            ok = false;
            tracing::warn!(%error, "expired execution lease reaper failed");
        }
    }

    match state
        .store
        .reap_unstarted_executions(None, UNSTARTED_SILENT_SECONDS, UNSTARTED_CANCEL_SECONDS)
        .await
    {
        Ok(rows) => {
            for execution in rows {
                let cancelled = execution.status == ExecutionStatus::Cancelled.as_str();
                tracing::warn!(
                    execution_id = %execution.id,
                    worker_id = ?execution.worker_id,
                    status = %execution.status,
                    "ended execution its worker never started"
                );
                let message = if cancelled {
                    "cancelled; the worker that took this execution never started it"
                } else {
                    "a worker took this execution but never started it; execution marked failed"
                };
                let data = execution.error.clone().unwrap_or_else(
                    || serde_json::json!({ "code": "worker_did_not_start", "retryable": true }),
                );
                record_ended_execution(state, &execution, message, &data).await;
            }
        }
        Err(error) => {
            ok = false;
            tracing::warn!(%error, "unstarted execution reaper failed");
        }
    }

    match state
        .store
        .reap_timed_out_executions(None, timeout_grace_seconds())
        .await
    {
        Ok(rows) => {
            for execution in rows {
                tracing::warn!(
                    execution_id = %execution.id,
                    worker_id = ?execution.worker_id,
                    "ended execution that outlived its timeout"
                );
                let message = format!(
                    "execution outlived its {}s timeout (plus grace) without being reported finished; marked timed out",
                    execution.timeout_seconds
                );
                let data = execution.error.clone().unwrap_or_else(
                    || serde_json::json!({ "code": "execution_timeout", "retryable": true }),
                );
                report_ended_execution(state, &execution, &message, &data).await;
            }
        }
        Err(error) => {
            ok = false;
            tracing::warn!(%error, "timed-out execution reaper failed");
        }
    }
    ok
}

/// Record why the platform ended an execution and tell subscribers. A run that was asked to
/// cancel ended as cancelled; how its worker was lost is then not a failure of the run.
pub(crate) async fn report_ended_execution(
    state: &AppState,
    execution: &orbit_store::ExecutionRecord,
    message: &str,
    data: &serde_json::Value,
) {
    if execution.status == ExecutionStatus::Cancelled.as_str() {
        let message = "execution cancelled; its worker was gone before it confirmed the cancel";
        record_ended_execution(state, execution, message, &serde_json::json!({})).await;
    } else {
        record_ended_execution(state, execution, message, data).await;
    }
}

async fn record_ended_execution(
    state: &AppState,
    execution: &orbit_store::ExecutionRecord,
    message: &str,
    data: &serde_json::Value,
) {
    if let Err(err) = state
        .store
        .append_execution_event(
            execution.org_id,
            execution.id,
            "error",
            LogLevel::Error,
            message,
            data,
        )
        .await
    {
        tracing::warn!(execution_id = %execution.id, error = %err, "failed to append execution event");
    }
    let event = OrbitEvent::new(
        subjects::EXECUTION_UPDATED,
        "orbit-api-reaper",
        serde_json::json!({
            "executionId": execution.id,
            "agentId": execution.agent_id,
            "status": execution.status,
        }),
    )
    .with_org(execution.org_id)
    .with_idempotency(format!("reap:{}", execution.id));
    let _ = state.bus.publish(event).await;
    // A worker that vanished (or stopped reporting a still-live harness) may have caused
    // side effects, so its team run must not be auto-retried. The same holds for a worker
    // terminated by the runtime (OOM, eviction, exit or node loss). Other endings keep the
    // normal team poller behaviour, including queue retries for runs that never started
    // (`worker_did_not_start`, from the reaper or from a container that never started).
    let code = data.get("code").and_then(serde_json::Value::as_str);
    let worker_terminated = code
        .and_then(orbit_contracts::WorkerTerminationReason::parse)
        .is_some_and(orbit_contracts::WorkerTerminationReason::ends_without_retry);
    if worker_terminated || matches!(code, Some("harness_unresponsive")) {
        if let Err(error) = crate::team_runs::fail_team_run_for_execution(state, execution).await {
            tracing::warn!(%error, execution_id = %execution.id, "failed to fail team run for ended execution");
        }
    }
}

/// End executions left over from a previous API process before background loops start.
/// The reaper is idempotent; a failed pass is retried by the regular tick. No worker could
/// report while no API ran, so a silent worker is left to a later tick.
pub async fn reconcile_startup(state: &AppState) {
    let ok = reap(state, false, true).await;
    tracing::info!(ok, "startup execution reconciliation completed");
}

/// Replace the workers of platform-follow setups that run another image than `tag`. A
/// worker first finishes the runs it has while it gets no new ones; only then is it stopped,
/// which revokes its token. Tests pass their own organization (see
/// `refresh_active_launches_in`).
#[doc(hidden)]
pub async fn reconcile_worker_tags_in(
    state: &AppState,
    org_id: Option<Uuid>,
    tag: &str,
) -> anyhow::Result<()> {
    if state.launcher_url.is_none() {
        return Ok(());
    }
    let profiles = state.store.list_platform_follow_profiles().await?;
    for profile in profiles {
        if org_id.is_some_and(|org_id| org_id != profile.org_id) {
            continue;
        }
        let Some(user_id) = profile.owner_user_id else {
            continue;
        };
        let desired = format!("{}:{}", profile.image, tag);
        let auth = orbit_security::AuthContext {
            user_id,
            org_id: profile.org_id,
            email: "system@orbit.local".into(),
            display_name: "ORBIT auto-update".into(),
            role: orbit_domain::UserRole::Owner,
            method: orbit_security::AuthMethod::ApiToken,
            scopes: Vec::new(),
            token_id: None,
        };
        // A launch for a single run is not replaced: it ends with its run.
        let Some(launch) = state
            .store
            .find_live_launch_for_profile(profile.org_id, profile.id)
            .await?
        else {
            // A failed old-version launch can leave a platform-follow profile with no live
            // launch. Relaunch it once on the desired tag; if the new launch fails too its
            // image already equals `desired`, so this does not loop.
            if let Some(latest) = state
                .store
                .latest_worker_launch_for_profile(profile.org_id, profile.id)
                .await?
            {
                if latest.status == "failed" && latest.image != desired {
                    if let Some(token_id) = latest.worker_token_id {
                        let _ = state
                            .store
                            .revoke_worker_token(profile.org_id, token_id)
                            .await;
                    }
                    match crate::launches::launch_profile_internal(state, &auth, profile.id, None)
                        .await
                    {
                        Ok(new_launch) => {
                            tracing::info!(
                                profile = %profile.name,
                                old = %latest.image,
                                new = %new_launch.image,
                                "failed worker auto-relaunched for platform tag"
                            );
                            crate::audit::record(
                                state,
                                &auth,
                                "worker.auto_relaunched",
                                Some("worker_profile"),
                                Some(profile.id),
                                serde_json::json!({
                                    "oldImage": latest.image,
                                    "newImage": new_launch.image,
                                    "launchId": new_launch.id,
                                    "previousLaunchId": latest.id,
                                }),
                            )
                            .await;
                        }
                        Err(error) => {
                            tracing::error!(profile = %profile.name, %error, "failed worker auto-relaunch failed");
                        }
                    }
                }
            }
            continue;
        };
        if launch.image == desired {
            continue;
        }
        if let Some(token_id) = launch.worker_token_id {
            // A claim that came in just before the drain may still be taking a run, so
            // the worker is stopped no earlier than in the next pass.
            let draining = state.store.drain_worker_token(token_id).await?;
            if !draining
                || state
                    .store
                    .worker_token_has_open_executions(profile.org_id, token_id)
                    .await?
            {
                tracing::info!(profile = %profile.name, launch_id = %launch.id, "worker update waits until its runs have finished");
                continue;
            }
        }
        let old_image = launch.image.clone();
        match crate::launches::stop_launch_internal(state, &auth, launch).await {
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(profile = %profile.name, %error, "could not stop old worker");
                continue;
            }
        }
        match crate::launches::launch_profile_internal(state, &auth, profile.id, None).await {
            Ok(new_launch) => {
                tracing::info!(
                    profile = %profile.name,
                    old = %old_image,
                    new = %new_launch.image,
                    "worker auto-relaunched for platform tag"
                );
                crate::audit::record(
                    state,
                    &auth,
                    "worker.auto_relaunched",
                    Some("worker_profile"),
                    Some(profile.id),
                    serde_json::json!({
                        "oldImage": old_image,
                        "newImage": new_launch.image,
                        "launchId": new_launch.id,
                    }),
                )
                .await;
            }
            Err(error) => {
                tracing::error!(profile = %profile.name, %error, "worker auto-relaunch failed");
            }
        }
    }
    Ok(())
}

enum RuntimeTickError {
    /// Retrying cannot help; the runtime is stopped with a clear `last_error`.
    Permanent(String),
    /// Possibly recoverable (store hiccup, agent edited later); retried with backoff.
    Transient(anyhow::Error),
}

impl From<orbit_store::StoreError> for RuntimeTickError {
    fn from(error: orbit_store::StoreError) -> Self {
        Self::Transient(error.into())
    }
}

const RUNTIME_MIN_BACKOFF_SECONDS: i64 = 30;
const RUNTIME_MAX_BACKOFF_SECONDS: i64 = 900;
/// A runtime stops after this many failed executions in a row.
#[doc(hidden)]
pub const RUNTIME_MAX_CONSECUTIVE_FAILURES: i32 = 5;

/// Exponential backoff from the runtime interval (at least 30s), doubling per
/// consecutive failure and capped at 15 minutes.
fn runtime_failure_backoff(interval_seconds: i32, failures: i32) -> chrono::Duration {
    let base = (interval_seconds as i64).max(RUNTIME_MIN_BACKOFF_SECONDS);
    let doublings = (failures.max(1) - 1).min(16) as u32;
    chrono::Duration::seconds(
        base.saturating_mul(1i64 << doublings)
            .min(RUNTIME_MAX_BACKOFF_SECONDS),
    )
}

/// Whether a run failed because the session it should resume does not exist any more.
fn session_missing(run: &orbit_store::ExecutionRecord) -> bool {
    run.error
        .as_ref()
        .and_then(|error| error.pointer("/details/code"))
        .is_some_and(|code| code == orbit_contracts::SESSION_MISSING_CODE)
}

fn runtime_tick_key(runtime_id: uuid::Uuid, last_execution_id: Option<uuid::Uuid>) -> String {
    match last_execution_id {
        Some(id) => format!("runtime:{runtime_id}:after:{id}"),
        None => format!("runtime:{runtime_id}:first"),
    }
}

/// Advance continuous agent runtimes: create the next execution when the previous one
/// is terminal, and stop runtimes whose agent is no longer active. Every runtime is
/// handled independently: a failure is recorded on that runtime (with backoff, or a stop
/// for permanent errors) and never prevents the others from advancing.
#[doc(hidden)]
pub async fn runtime_tick(state: &AppState) -> anyhow::Result<()> {
    for runtime in state.store.list_running_agent_runtimes().await? {
        let (runtime_id, org_id) = (runtime.id, runtime.org_id);
        let interval = runtime.interval_seconds;
        let Err(failure) = advance_runtime(state, runtime).await else {
            continue;
        };
        // Never moves `stopping`/`stopped` runtimes: both writes are conditional on
        // `status = 'running'`.
        let result = match &failure {
            RuntimeTickError::Permanent(message) => {
                tracing::warn!(%runtime_id, %org_id, error = %message, "agent runtime stopped after permanent error");
                state
                    .store
                    .halt_running_agent_runtime(runtime_id, message)
                    .await
            }
            RuntimeTickError::Transient(error) => {
                let message = error.to_string();
                tracing::warn!(%runtime_id, %org_id, error = %message, "agent runtime tick failed");
                state
                    .store
                    .advance_agent_runtime(
                        runtime_id,
                        Some(&message),
                        chrono::Utc::now() + runtime_failure_backoff(interval.max(60), 1),
                    )
                    .await
            }
        };
        if let Err(error) = result {
            tracing::error!(%runtime_id, %org_id, %error, "could not record runtime failure");
        }
    }
    Ok(())
}

/// A runtime bookkeeping write whose failure must not stop the tick, but must not vanish
/// either (#436).
fn logged<T>(runtime_id: uuid::Uuid, what: &str, result: Result<T, orbit_store::StoreError>) {
    if let Err(error) = result {
        tracing::warn!(%runtime_id, %error, "agent runtime {what} write failed");
    }
}

async fn advance_runtime(
    state: &AppState,
    runtime: orbit_store::agent_runtimes::AgentRuntime,
) -> Result<(), RuntimeTickError> {
    logged(
        runtime.id,
        "heartbeat",
        state.store.heartbeat_agent_runtime(runtime.id).await,
    );
    // Only a missing agent stops the runtime; any other lookup error is a storage
    // failure, retried with backoff on the next tick (#436).
    let agent = match state
        .store
        .get_agent(runtime.org_id, runtime.agent_id)
        .await
    {
        Ok(agent) => agent,
        Err(orbit_store::StoreError::NotFound(_)) => {
            logged(
                runtime.id,
                "halt",
                state
                    .store
                    .halt_agent_runtime(runtime.id, "agent no longer exists")
                    .await,
            );
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    if agent.status != "active" {
        logged(
            runtime.id,
            "halt",
            state
                .store
                .halt_agent_runtime(runtime.id, "agent is not active")
                .await,
        );
        return Ok(());
    }

    // Not due yet: nothing below would start a run, so the last one is not read.
    if runtime.status == "running" && runtime.next_run_at > chrono::Utc::now() {
        return Ok(());
    }

    // A last execution that cannot be read is not "finished": starting another run on a
    // read error could run two at once. Only a row that is really gone counts as done.
    let last = match runtime.last_execution_id {
        Some(id) => match state.store.get_execution(runtime.org_id, id).await {
            Ok(execution) => Some(execution),
            Err(orbit_store::StoreError::NotFound(_)) => None,
            Err(error) => return Err(error.into()),
        },
        None => None,
    };
    let last_terminal = last.as_ref().is_none_or(|execution| {
        matches!(
            ExecutionStatus::parse(&execution.status),
            Some(status) if status.is_terminal()
        )
    });
    if runtime.status == "stopping" {
        if last_terminal {
            logged(
                runtime.id,
                "finish stop",
                state.store.finish_agent_runtime_stop(runtime.id).await,
            );
        } else if let Some(id) = runtime.last_execution_id {
            // An execution launched by a tick that raced the Stop is not covered by the
            // handler's cancel; cancel it here so Stop does not wait for a full run.
            logged(
                runtime.id,
                "cancel execution",
                state
                    .store
                    .request_execution_cancel(runtime.org_id, id)
                    .await,
            );
        }
        return Ok(());
    }
    if !last_terminal {
        return Ok(());
    }
    let Some(runtime) = state
        .store
        .claim_agent_runtime_tick(
            runtime.id,
            runtime.last_execution_id,
            chrono::Utc::now() + chrono::Duration::seconds(5),
        )
        .await
        .map_err(|error| RuntimeTickError::Transient(error.into()))?
    else {
        return Ok(());
    };
    let last_failed = last
        .as_ref()
        // A run the reaper ended as `timed_out` is as unsuccessful as one that failed; if
        // it did not count, a runtime whose runs always time out would loop forever.
        .filter(|execution| matches!(execution.status.as_str(), "failed" | "timed_out"));
    if let Some(failed) = last_failed {
        // First time this failure is seen: count it and back off. Once accounted for, the
        // next due tick falls through and creates a new execution.
        if runtime.failed_execution_id != Some(failed.id) {
            let failures = runtime.consecutive_failures.saturating_add(1);
            let reason = failed
                .error
                .as_ref()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "execution failed".into());
            let (stop, message, next_run_at) = if failures >= RUNTIME_MAX_CONSECUTIVE_FAILURES {
                (
                    true,
                    format!("stopped after {failures} consecutive failed executions: {reason}"),
                    chrono::Utc::now(),
                )
            } else {
                (
                    false,
                    reason,
                    chrono::Utc::now()
                        + runtime_failure_backoff(runtime.interval_seconds, failures),
                )
            };
            state
                .store
                .record_agent_runtime_failure(
                    runtime.id,
                    stop,
                    failed.id,
                    failures,
                    &message,
                    next_run_at,
                )
                .await?;
            return Ok(());
        }
    }

    // An unknown harness is a property of the runtime row itself and can never heal:
    // stop the runtime instead of retrying forever.
    let harness_kind = runtime
        .harness_kind
        .parse::<orbit_domain::HarnessKind>()
        .map_err(|_| {
            RuntimeTickError::Permanent(format!(
                "runtime has an unknown harness '{}'",
                runtime.harness_kind
            ))
        })?;
    // A missing version or a spec that no longer parses can be fixed by editing the
    // agent, so these back off and recover on their own.
    let version = state
        .store
        .get_current_version(runtime.org_id, &agent)
        .await
        .map_err(|error| RuntimeTickError::Transient(error.into()))?;
    let spec: orbit_domain::AgentSpec =
        serde_json::from_value(version.spec.clone()).map_err(|error| {
            RuntimeTickError::Transient(anyhow::anyhow!("agent spec is invalid: {error}"))
        })?;
    // Shared execution preflight (#140) for the runtime creator (falling back to the
    // agent owner). Lost access stops the runtime with a recorded error; an unavailable
    // harness or exhausted hourly quota delays the next tick.
    let verdict = crate::preflight::evaluate_background(&crate::preflight::BackgroundPreflight {
        state,
        org_id: runtime.org_id,
        owners: &[runtime.created_by, agent.owner_user_id],
        agent: &agent,
        spec: &spec,
        harness: harness_kind,
        extra_connection_ids: &[],
        team: None,
    })
    .await
    .map_err(|error| RuntimeTickError::Transient(error.into()))?;
    match verdict {
        crate::preflight::BackgroundVerdict::Allowed => {}
        crate::preflight::BackgroundVerdict::Denied(error) => {
            crate::preflight::audit_denied_run(
                state,
                runtime.org_id,
                "runtime.run_denied",
                "agent",
                agent.id,
                &error,
                runtime.created_by.or(agent.owner_user_id),
            )
            .await;
            let _ = state
                .store
                .halt_agent_runtime(runtime.id, &format!("run refused: {}", error.message))
                .await;
            return Ok(());
        }
        crate::preflight::BackgroundVerdict::Delayed(_, error) => {
            let _ = state
                .store
                .advance_agent_runtime(
                    runtime.id,
                    Some(&format!("run delayed: {}", error.message)),
                    chrono::Utc::now()
                        + chrono::Duration::seconds(runtime.interval_seconds.max(30) as i64),
                )
                .await;
            return Ok(());
        }
    }
    // The session of the last run, unless that run failed because it is gone: asking for
    // it again would fail the same way until the runtime stops.
    let session_missing = last_failed.is_some_and(session_missing);
    let input = serde_json::json!({
        "task": runtime.task,
        "payload": { "runtimeId": runtime.id },
        "provenance": {
            "source": "runtime",
            "trusted": true,
            "subject": runtime.id,
            "receivedAt": Utc::now(),
        },
    });
    // Deterministic per tick: the previous execution id only changes once the runtime row
    // is updated below, so a retry after a partial failure reuses the same execution.
    let idempotency_key = runtime_tick_key(runtime.id, runtime.last_execution_id);
    let execution = match crate::preflight::create_execution_within_agent_limits(
        state,
        orbit_store::executions::NewExecution {
            org_id: runtime.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind,
            trigger_source: TriggerSource::Manual,
            placement: spec
                .harness
                .as_ref()
                .map(|harness| harness.placement.as_str())
                .unwrap_or("auto"),
            trigger_id: None,
            input,
            session_ref: last
                .as_ref()
                .filter(|_| !session_missing)
                .and_then(|execution| execution.session_ref.as_deref()),
            skills: &[],
            timeout_seconds: spec.resources.timeout_seconds,
            requested_by: runtime.created_by,
            idempotency_key: Some(&idempotency_key),
            team_run_id: None,
            team_step_index: None,
        },
        &spec,
        crate::preflight::AgentLimits::QuotaOnly,
    )
    .await
    {
        Ok(execution) => execution,
        Err(error) if error.code == "license_limit" => {
            audit_license_skip(
                state,
                runtime.org_id,
                "agent_runtime",
                runtime.id,
                &error.message,
            )
            .await;
            // Skip this tick without counting it as a failure: the runtime stays
            // enabled and tries again at its normal interval.
            logged(
                runtime.id,
                "skip",
                state
                    .store
                    .advance_agent_runtime(
                        runtime.id,
                        Some("run skipped: license limit reached"),
                        chrono::Utc::now()
                            + chrono::Duration::seconds(runtime.interval_seconds.max(30) as i64),
                    )
                    .await,
            );
            return Ok(());
        }
        // The hourly quota was used up by a parallel start: delay the tick like the check
        // above does.
        Err(error) if error.code == "rate_limited" => {
            let _ = state
                .store
                .advance_agent_runtime(
                    runtime.id,
                    Some(&format!("run delayed: {}", error.message)),
                    chrono::Utc::now()
                        + chrono::Duration::seconds(runtime.interval_seconds.max(30) as i64),
                )
                .await;
            return Ok(());
        }
        Err(error) => return Err(RuntimeTickError::Transient(error.into())),
    };
    // Does not touch `status`. If the runtime was stopped while this tick was in flight
    // the write is refused: cancel the execution so nothing keeps running for it.
    let recorded = state
        .store
        .record_agent_runtime_launch(
            runtime.id,
            execution.id,
            last_failed.is_none(),
            chrono::Utc::now() + chrono::Duration::seconds(runtime.interval_seconds as i64),
        )
        .await?;
    if session_missing {
        let noted = state
            .store
            .append_execution_event(
                runtime.org_id,
                execution.id,
                "status",
                orbit_domain::LogLevel::Warn,
                "the conversation of the last run is gone, so this run starts a new one",
                &serde_json::json!({}),
            )
            .await;
        logged(runtime.id, "note the new session", noted.map(|_| ()));
    }
    if recorded.is_none() {
        logged(
            runtime.id,
            "cancel execution",
            state
                .store
                .request_execution_cancel(runtime.org_id, execution.id)
                .await,
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{days_ago, license_phase, opt_in_retention_days, Listening};
    use orbit_security::LicenseStatus;
    use std::time::{Duration, Instant};

    /// Any accepted number of days gives a date; the largest reaches back past every row.
    #[test]
    fn a_long_retention_gives_a_date() {
        assert!(days_ago(u32::MAX) < days_ago(10_000));
        assert!(days_ago(0) <= chrono::Utc::now());
    }

    /// Silent workers are judged only after 90 seconds in which they could report.
    #[test]
    fn workers_get_time_to_report_after_an_outage() {
        let start = Instant::now();
        let mut listening = Listening::default();
        let mut heard = |reachable, second| {
            listening.long_enough(reachable, start + Duration::from_secs(second))
        };
        for second in [0, 15, 30, 45, 60, 75] {
            assert!(!heard(true, second), "{second}");
        }
        assert!(heard(true, 90));
        assert!(heard(true, 105));
        // The database went away: count again from its return.
        assert!(!heard(false, 120));
        assert!(!heard(true, 135));
        assert!(!heard(true, 195));
        assert!(heard(true, 225));
        // A check that hung through an outage and then succeeded.
        assert!(!heard(true, 400));
        assert!(!heard(true, 460));
        assert!(heard(true, 490));
    }

    #[test]
    fn opt_in_retention_parsing() {
        assert_eq!(opt_in_retention_days("KEY", None), None);
        assert_eq!(opt_in_retention_days("KEY", Some("")), None);
        assert_eq!(opt_in_retention_days("KEY", Some("90")), Some(90));
        assert_eq!(opt_in_retention_days("KEY", Some("0")), None);
        assert_eq!(opt_in_retention_days("KEY", Some("abc")), None);
    }

    #[test]
    fn license_phases_distinguish_grace_expiry_and_invalid() {
        let status = LicenseStatus::community();
        assert_eq!(license_phase(&status), "community");

        let mut status = LicenseStatus::community();
        status.valid = true;
        assert_eq!(license_phase(&status), "active");
        status.grace = true;
        assert_eq!(license_phase(&status), "grace");
        status.valid = false;
        status.error = Some("license expired".into());
        assert_eq!(license_phase(&status), "expired");
        status.error = Some("license signature is invalid".into());
        assert_eq!(license_phase(&status), "invalid");
    }
}
