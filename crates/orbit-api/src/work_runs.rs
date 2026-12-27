//! Running work from the ledger (#739, ADR 0026).
//!
//! The control plane starts nothing itself: it claims queued work, creates an
//! ordinary execution through the same preflight and limits every other run goes
//! through, and follows that execution to its end by reading PostgreSQL. A worker
//! runs it. What the run may do is narrowed to the work contract when the worker's
//! context is built ([`narrow_to_contract`]), so the limit does not depend on what
//! the worker understands.
//!
//! This build runs one kind of work: a report made on a responsibility's cadence or
//! asked for once (`TaskRequest`),
//! whose evidence is a delivered output, its stored artifact or both
//! ([`Support::of_this_build`]). One that requires its stored artifact is started only
//! while the installation's setting is on ([`stored_reports`]).

use chrono::{Duration, Utc};
use orbit_contracts::task_request::TaskRequest;
use orbit_contracts::work::AttemptEnd;
use orbit_contracts::work_contract::{
    admit, Actor, Evaluator, ResponsibilityRef, SourceRef, SubjectRef, Support, WorkContract,
    RUN_INPUT_KEY,
};
use orbit_contracts::work_decision::{
    decide, ArtifactCondition, Bound, DeliveryStatus, Fact, Finding, Outcome, RunRef, Verdict,
};
use orbit_contracts::{subjects, OrbitEvent};
use orbit_domain::{AgentSpec, AgentStatus, CapabilityEffect, ExecutionStatus, TriggerSource};
use orbit_store::models::{ExecutionRecord, WorkItem};
use orbit_store::work::{AttemptedWork, Claimed, Fence, Started};
use orbit_store::StoreError;
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;

/// The name every replica of the API holds work under. The fence is the generation,
/// not the name: any replica may follow work another replica started.
pub const HOLDER: &str = "orbit-api";
/// How long a claim lasts without a renewal. Every tick renews what it follows.
pub const LEASE_SECONDS: i64 = 120;
/// The most work one tick follows and the most it starts.
const FOLLOW_LIMIT: i64 = 200;
const START_LIMIT: usize = 20;
/// The highest autonomy level a run from a read-only contract is given: Recommend.
/// Levels 1 and 2 deny every write outright (`orbit_domain::evaluate_capability`).
pub(crate) const READ_ONLY_LEVEL: u8 = 2;

/// Whether work that requires its stored report is started: the installation's setting,
/// off until an owner turns it on (#740, ADR 0029). Release 0.42.0 refuses such work for
/// good when it claims it, and settles a finished run of it as failed, so it is turned
/// on when no API replica of that release is left. Anything but a stored `true` is off.
pub async fn stored_reports(state: &AppState) -> Result<bool, ApiError> {
    Ok(crate::handlers::settings::load_work_settings(&state.store)
        .await?
        .run_stored_reports)
}

/// Whether work of `contract` is started: a kind this build declares, done by one agent
/// or by a team (ADR 0026, "A team's run from a contract"). Work that requires a stored
/// artifact is started only with `stored_reports` on, and only when its run could store
/// what is required: a team's could not, nor one whose requirement has an id that is no
/// artifact name.
pub fn runs(contract: &WorkContract, stored_reports: bool) -> bool {
    serde_json::to_value(contract)
        .ok()
        .is_some_and(|value| admit(&value, &Support::of_this_build()).is_ok())
        && (!contract.requires(Evaluator::ArtifactStored)
            || (stored_reports
                && !orbit_contracts::artifact::contract_artifacts(contract).is_empty()))
}

/// The idempotency key of the execution an attempt starts. `run` numbers the runs
/// the work has started, this one included (`Store::work_runs_started` + 1). A
/// claim that was given back before it recorded a run does not count, so a
/// dispatcher that died between creating the execution and recording it finds the
/// same execution again instead of starting a second one. Reopened work goes on
/// counting, so it never finds the run of an earlier round.
pub fn execution_key(work: &WorkItem, run: i64) -> String {
    format!("work:{}:{run}", work.id)
}

/// One pass: follow what is being attempted, take back what was lost, start what is
/// queued. In that order, so that a replica that was away renews its own leases
/// before anything treats them as lost. Safe on every replica.
///
/// An attempt that started a run and then loses its lease becomes `uncertain`, and that
/// must come from a holder that is gone, not from a read that failed here. So such an
/// attempt is not taken back by a pass that did not follow it. One that started nothing
/// always is.
pub async fn tick(state: &AppState) -> anyhow::Result<()> {
    let mut pass = Pass::default();
    let attempted = state.store.list_attempted_work(FOLLOW_LIMIT).await?;
    let mut read_all = (attempted.len() as i64) < FOLLOW_LIMIT;
    let mut unfollowed = Vec::new();
    for attempted in attempted {
        let work_id = attempted.item.id;
        if let Err(error) = follow(state, &attempted, &mut pass).await {
            unfollowed.push(work_id);
            tracing::warn!(%work_id, %error, "following work failed");
        }
    }
    // Before leases that ran out are taken back: a replica that was away renews its own first.
    if let Err(error) = state.store.renew_work(&pass.renewals, LEASE_SECONDS).await {
        read_all = false;
        tracing::warn!(%error, "renewing the leases of followed work failed");
    }
    let lost = state
        .store
        .recover_lost_work(None, read_all.then_some(unfollowed.as_slice()))
        .await?;
    if lost > 0 {
        tracing::info!(lost, "work recovered from the ledger");
    }
    let due = state.store.queue_due_work(None).await?;
    if due > 0 {
        tracing::info!(due, "waiting work queued");
    }
    if let Err(error) = follow_queues(state).await {
        tracing::warn!(%error, "following the team queues failed");
    }
    // A team's run whose work is settled or gone is followed by nothing: the work
    // was cancelled or reconciled while no attempt named the run. It is ended, so
    // that it does not go on, and does not count as the team's running run.
    match state.store.team_work_runs_without_work(FOLLOW_LIMIT).await {
        Ok(runs) => {
            for run in runs {
                if let Err(error) =
                    crate::team_runs::cancel_work_run(state, &run, "its work is settled").await
                {
                    tracing::warn!(%error, team_run_id = %run.id, "ending a team run without work failed");
                }
            }
        }
        Err(error) => tracing::warn!(%error, "looking for team runs without work failed"),
    }
    for _ in 0..START_LIMIT {
        let Some(claimed) = state.store.claim_work(None, HOLDER, LEASE_SECONDS).await? else {
            break;
        };
        let work_id = claimed.item.id;
        match start(state, &claimed).await {
            Ok(()) => {}
            // Nothing is known: the claim is left to its lease, and recovery gives
            // the attempt back.
            Err(error) if error.is_transient() => {
                tracing::warn!(%work_id, error = %error.message, "starting work failed; it is tried again");
            }
            // Known and not going to change by waiting: the work ends with the cause,
            // instead of being claimed again every lease and standing in the queue's way.
            Err(error) => {
                tracing::warn!(%work_id, error = %error.message, "work could not be started");
                let reason = format!("could not be started: {}", error.message);
                if let Err(error) = refuse(
                    state,
                    claimed.fence(),
                    &reason.chars().take(500).collect::<String>(),
                )
                .await
                {
                    tracing::warn!(%work_id, %error, "refusing work failed");
                }
            }
        }
    }
    Ok(())
}

/// The most queue items one pass brings in step.
const QUEUE_LIMIT: i64 = 200;

/// Keep the ledger's record of work the team queues run in step with the queues
/// (ADR 0026, "Work a team's queue runs"). The queue decides; this copies, from
/// PostgreSQL alone, so the record is at most one pass behind. Safe on every
/// replica: each item is one transaction that locks its record.
pub async fn follow_queues(state: &AppState) -> Result<(), StoreError> {
    // The search that grows with history is made on one pass in twelve: once a
    // minute for each replica, and on its first pass.
    static PASSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let ended_too = PASSES
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .is_multiple_of(12);
    follow_queues_with(state, ended_too).await
}

/// [`follow_queues`], saying whether to look at ended records too.
pub async fn follow_queues_with(state: &AppState, ended_too: bool) -> Result<(), StoreError> {
    state.store.renew_queue_work().await?;
    let (mut admitted, mut moved) = (0u32, 0u32);
    for item in state
        .store
        .queue_work_out_of_step(QUEUE_LIMIT, ended_too)
        .await?
    {
        match state.store.project_queue_work(item).await {
            Ok(done) => {
                admitted += u32::from(done.admitted);
                moved += u32::from(done.moves > 0);
                if done.diverged {
                    tracing::warn!(queue_item = %item, "the record of a queue item is final and differs from the item; it is left as it is");
                }
            }
            // Another replica's pass, or a transition that is not possible where the
            // record stands now: the next pass reads it again.
            Err(StoreError::Conflict(reason)) => {
                tracing::debug!(queue_item = %item, %reason, "queue record not moved in this pass");
            }
            Err(error) => {
                tracing::warn!(queue_item = %item, %error, "following a queue item failed");
            }
        }
    }
    if admitted + moved > 0 {
        tracing::debug!(admitted, moved, "queue records brought in step");
    }
    Ok(())
}

/// A write that lost its fence is another replica's write having won: not an error.
fn moved_on<T>(result: Result<T, StoreError>) -> Result<(), StoreError> {
    match result {
        Ok(_) | Err(StoreError::Conflict(_)) | Err(StoreError::NotFound(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

async fn end(
    state: &AppState,
    fence: Fence,
    end: AttemptEnd,
    reason: &str,
    retry_at: Option<chrono::DateTime<Utc>>,
) -> Result<(), StoreError> {
    moved_on(
        state
            .store
            .end_work_attempt(fence, end, Some(reason), retry_at)
            .await,
    )
}

async fn refuse(state: &AppState, fence: Fence, reason: &str) -> Result<(), StoreError> {
    end(
        state,
        fence,
        AttemptEnd::Failed { retryable: false },
        reason,
        None,
    )
    .await
}

/// When a failed attempt is tried again: later for each attempt already made.
fn retry_at(work: &WorkItem) -> chrono::DateTime<Utc> {
    Utc::now() + Duration::seconds(60 * i64::from(work.attempts.max(1)))
}

/// What one pass over the attempted work gathers.
#[derive(Default)]
struct Pass {
    /// The deliveries of finished runs were enqueued: once is enough for a pass.
    enqueued: bool,
    /// The attempts that go on. Their leases are renewed together after the pass.
    renewals: Vec<Fence>,
    /// What [`stop_reason`] said, by the authority it was asked for: many runs share one.
    stopped: std::collections::HashMap<String, Option<&'static str>>,
}

impl Pass {
    /// [`stop_reason`], asked once per authority in a pass.
    async fn stop_reason(
        &mut self,
        state: &AppState,
        org_id: Uuid,
        authority: &orbit_contracts::work_contract::Authority,
    ) -> anyhow::Result<Option<&'static str>> {
        let key = format!("{org_id} {}", serde_json::to_string(authority)?);
        if let Some(known) = self.stopped.get(&key) {
            return Ok(*known);
        }
        let reason = stop_reason(state, org_id, authority)
            .await
            .map_err(|error| anyhow::anyhow!(error.message))?;
        self.stopped.insert(key, reason);
        Ok(reason)
    }
}

async fn follow(
    state: &AppState,
    attempted: &AttemptedWork,
    pass: &mut Pass,
) -> anyhow::Result<()> {
    let work = &attempted.item;
    let fence = attempted.fence();
    if let Some(team_run_id) = attempted.team_run_id {
        return follow_team(state, attempted, team_run_id, pass).await;
    }
    // Claimed and nothing started yet: a replica is between the claim and the
    // execution. Its lease decides; nothing is renewed for it here.
    let Some(execution_id) = attempted.execution_id else {
        return Ok(());
    };
    let execution = match state.store.get_execution(work.org_id, execution_id).await {
        Ok(execution) => execution,
        Err(StoreError::NotFound(_)) => {
            end(
                state,
                fence,
                AttemptEnd::Failed { retryable: false },
                "the record of the run is gone",
                None,
            )
            .await?;
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let status = execution.status.parse::<ExecutionStatus>().ok();
    if !status.is_some_and(|status| status.is_terminal()) {
        // Work that may not go on is cancelled, and its run with it on the next pass.
        if !work.cancel_requested {
            let authority = execution
                .input
                .get(RUN_INPUT_KEY)
                .and_then(|value| admit(value, &Support::of_this_build()).ok())
                .map(|contract| contract.authority);
            if let Some(authority) = authority {
                if let Some(reason) = pass.stop_reason(state, work.org_id, &authority).await? {
                    match state
                        .store
                        .cancel_work(work.org_id, work.id, Some(reason), Some(HOLDER))
                        .await
                    {
                        Ok(_) | Err(StoreError::Conflict(_)) | Err(StoreError::NotFound(_)) => {}
                        Err(error) => return Err(error.into()),
                    }
                    moved_on(
                        state
                            .store
                            .request_execution_cancel(work.org_id, execution.id)
                            .await,
                    )?;
                    return Ok(());
                }
            }
        }
        if work.cancel_requested {
            // The worker reads the request and stops; the run's end settles the work.
            moved_on(
                state
                    .store
                    .request_execution_cancel(work.org_id, execution.id)
                    .await,
            )?;
        }
        pass.renewals.push(fence);
        return Ok(());
    }
    match status {
        Some(ExecutionStatus::Succeeded) => {
            let finished = execution.finished_at.unwrap_or(execution.updated_at);
            settle(
                state,
                attempted,
                Ran {
                    run: RunRef::Execution { id: execution.id },
                    input: &execution.input,
                    written: execution.created_at,
                    finished,
                },
                pass,
            )
            .await?
        }
        Some(ExecutionStatus::Cancelled) => end_cancelled(state, work, fence).await?,
        other => {
            // The run held no write capability from ORBIT and the contract names no
            // effect but the delivery, which the control plane makes only after a
            // successful run. A failed, timed-out or lost run therefore left nothing
            // of the work in doubt, and may be tried again. A rejected run is not.
            // Work that may not go on is not tried again: its run was refused at the
            // worker's claim, or failed while its authority was being taken away.
            let authority = execution
                .input
                .get(RUN_INPUT_KEY)
                .and_then(|value| admit(value, &Support::of_this_build()).ok())
                .map(|contract| contract.authority);
            if let Some(authority) = authority {
                if let Some(stopped) = pass.stop_reason(state, work.org_id, &authority).await? {
                    end(
                        state,
                        fence,
                        AttemptEnd::Failed { retryable: false },
                        stopped,
                        None,
                    )
                    .await?;
                    return Ok(());
                }
            }
            let retryable = other != Some(ExecutionStatus::Rejected);
            let reason = execution
                .error
                .as_ref()
                .and_then(|error| error.get("message"))
                .and_then(|message| message.as_str())
                .map(|message| format!("the run ended as {}: {message}", execution.status))
                .unwrap_or_else(|| format!("the run ended as {}", execution.status));
            end(
                state,
                fence,
                AttemptEnd::Failed { retryable },
                &reason.chars().take(500).collect::<String>(),
                Some(retry_at(work)),
            )
            .await?;
        }
    }
    Ok(())
}

/// The run of an attempt was cancelled. A run cancelled directly, not through its
/// work, cancels the work too: putting it back in the queue would only find the
/// same cancelled run.
async fn end_cancelled(state: &AppState, work: &WorkItem, fence: Fence) -> anyhow::Result<()> {
    let fence = if work.cancel_requested {
        fence
    } else {
        match state
            .store
            .cancel_work(
                work.org_id,
                work.id,
                Some("its run was cancelled"),
                Some(HOLDER),
            )
            .await
        {
            Ok(item) => Fence {
                work_id: item.id,
                generation: item.generation,
            },
            Err(StoreError::Conflict(_)) | Err(StoreError::NotFound(_)) => return Ok(()),
            Err(error) => return Err(error.into()),
        }
    };
    end(
        state,
        fence,
        AttemptEnd::Stopped,
        "the run was cancelled",
        None,
    )
    .await?;
    Ok(())
}

/// The key in a team run's payload that holds how many minutes its work gives one
/// attempt. A team's run has no time limit of its own, so the dispatcher keeps it.
const MINUTES_KEY: &str = "minutesPerAttempt";
/// Why a team's run was cancelled when its attempt's time was up.
const OUT_OF_TIME: &str = "its work ran out of time";

/// [`follow`] for work a team does: the attempt's run is the team's run. The team's
/// own loop moves the run from step to step; this reads where it stands.
async fn follow_team(
    state: &AppState,
    attempted: &AttemptedWork,
    team_run_id: Uuid,
    pass: &mut Pass,
) -> anyhow::Result<()> {
    let work = &attempted.item;
    let fence = attempted.fence();
    let run = match state.store.get_team_run(work.org_id, team_run_id).await {
        Ok(run) => run,
        Err(StoreError::NotFound(_)) => {
            end(
                state,
                fence,
                AttemptEnd::Failed { retryable: false },
                "the record of the run is gone",
                None,
            )
            .await?;
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let contract = run
        .input
        .get(RUN_INPUT_KEY)
        .and_then(|value| admit(value, &Support::of_this_build()).ok());
    let stopped = match &contract {
        Some(contract) if !work.cancel_requested => {
            pass.stop_reason(state, work.org_id, &contract.authority)
                .await?
        }
        _ => None,
    };
    match run.status.as_str() {
        "succeeded" => {
            let finished = run.finished_at.unwrap_or(run.updated_at);
            settle(
                state,
                attempted,
                Ran {
                    run: RunRef::TeamRun { id: run.id },
                    input: &run.input,
                    written: run.created_at,
                    finished,
                },
                pass,
            )
            .await?
        }
        // The dispatcher that cancelled the run for its time stopped before it
        // ended the attempt: it is ended here as it would have been.
        "cancelled" if run.error.as_deref() == Some(OUT_OF_TIME) && !work.cancel_requested => {
            end(
                state,
                fence,
                AttemptEnd::Failed { retryable: true },
                "the team's run took longer than its work gives an attempt",
                Some(retry_at(work)),
            )
            .await?;
        }
        "cancelled" => end_cancelled(state, work, fence).await?,
        "failed" => {
            // As for one agent's run: a step held no write capability from ORBIT
            // under a contract that names no write, so a failed run left nothing of
            // the work in doubt. Under any other contract what it changed is not known.
            let read_only = contract.as_ref().is_some_and(|contract| {
                contract
                    .actions
                    .iter()
                    .all(|action| action.effect == CapabilityEffect::Read)
            });
            let reason = match &run.error {
                Some(error) => format!("the team's run failed: {error}"),
                None => "the team's run failed".to_string(),
            };
            let (how, reason) = match stopped {
                Some(stopped) => (AttemptEnd::Failed { retryable: false }, stopped.to_string()),
                None if read_only => (AttemptEnd::Failed { retryable: true }, reason),
                None => (AttemptEnd::EffectUnknown, reason),
            };
            end(
                state,
                fence,
                how,
                &reason.chars().take(500).collect::<String>(),
                Some(retry_at(work)),
            )
            .await?;
        }
        // Running, or waiting on a person at a step.
        _ => {
            if let Some(reason) = stopped {
                match state
                    .store
                    .cancel_work(work.org_id, work.id, Some(reason), Some(HOLDER))
                    .await
                {
                    Ok(_) | Err(StoreError::Conflict(_)) | Err(StoreError::NotFound(_)) => {}
                    Err(error) => return Err(error.into()),
                }
                crate::team_runs::cancel_work_run(state, &run, "its work may not go on").await?;
                return Ok(());
            }
            if work.cancel_requested {
                // The next pass finds the run cancelled and settles the work.
                crate::team_runs::cancel_work_run(state, &run, "its work was cancelled").await?;
            } else if let Some(minutes) = run.input["payload"][MINUTES_KEY]
                .as_i64()
                .filter(|minutes| Utc::now() - run.created_at > Duration::minutes(*minutes))
            {
                // A step that waits on a person counts: the attempt has one budget.
                if crate::team_runs::cancel_work_run(state, &run, OUT_OF_TIME).await? {
                    end(
                        state,
                        fence,
                        AttemptEnd::Failed { retryable: true },
                        &format!("the team's run took longer than {minutes} minutes"),
                        Some(retry_at(work)),
                    )
                    .await?;
                }
                return Ok(());
            }
            pass.renewals.push(fence);
        }
    }
    Ok(())
}

/// Start the team's run of `work` (ADR 0026, "A team's run from a contract").
async fn start_team(
    state: &AppState,
    claimed: &Claimed,
    contract: &WorkContract,
    minutes_per_attempt: u32,
    team_id: Uuid,
) -> Result<(), ApiError> {
    let work = &claimed.item;
    let fence = claimed.fence();
    let org_id = work.org_id;
    let Some(task) = contract.task() else {
        return Ok(refuse(state, fence, crate::responsibilities::NOT_RUN).await?);
    };
    let team = match state.store.get_agent_team(org_id, team_id).await {
        Ok(team) => team,
        Err(StoreError::NotFound(_)) => {
            return Ok(refuse(state, fence, "the team is gone").await?);
        }
        Err(error) => return Err(error.into()),
    };
    // Evidence that cannot come to exist is refused before anything runs.
    if !state.store.team_output_exists(org_id, team.id).await? {
        return Ok(refuse(
            state,
            fence,
            "no enabled output delivers this team's successful runs, so the report could not be shown delivered",
        )
        .await?);
    }
    let wait = |reason: String| async move {
        moved_on(
            state
                .store
                .wait_work(fence, Utc::now() + Duration::seconds(60), &reason)
                .await,
        )
    };
    let key = execution_key(work, state.store.work_runs_started(work.id).await? + 1);
    // One run of a team at a time, as for its scheduled runs. A run this work
    // already started is taken up again whatever else the team runs.
    if state
        .store
        .get_team_run_by_idempotency_key(org_id, &key)
        .await?
        .is_none()
        && state.store.has_running_team_run(org_id, team.id).await?
    {
        return Ok(wait("the team is running another run".into()).await?);
    }
    let asked = work.request.as_ref().and(work.owner_user_id);
    let payload = serde_json::json!({
        "workId": work.id,
        "responsibilityId": work.responsibility_id,
        "responsibilityVersion": work.responsibility_version,
        "occurrence": work.occurrence,
        MINUTES_KEY: minutes_per_attempt,
    });
    let run =
        match crate::team_runs::start_work_run(state, &team, contract, &task, payload, asked, &key)
            .await
        {
            Ok(run) => run,
            Err(error) if error.code == "license_limit" || error.code == "rate_limited" => {
                return Ok(wait(error.message).await?);
            }
            Err(error) => return Err(error),
        };
    // Whatever state the run is in, it is the attempt's run: following it settles
    // the work, also when a replay found it already ended.
    state
        .store
        .start_work_attempt(
            fence,
            Started {
                execution_id: None,
                team_run_id: Some(run.id),
            },
        )
        .await?;
    tracing::info!(work_id = %work.id, team_run_id = %run.id, "team work started");
    Ok(())
}

/// What an attempt ran: one agent's execution or a team's run, the input it was
/// written with, and when it was written and ended.
#[derive(Clone, Copy)]
struct Ran<'a> {
    run: RunRef,
    input: &'a serde_json::Value,
    written: chrono::DateTime<Utc>,
    finished: chrono::DateTime<Utc>,
}

/// Decide whether the attempt's run met its contract, keep the decision and end
/// the attempt on it (ADR 0028). The contract is the one the run carried, not the
/// responsibility as it is now. The facts are the control plane's own records of what
/// this run delivered and stored; nothing the agent said is read, and the report is not
/// judged. While evidence may still come nothing is decided and nothing is stored.
async fn settle(
    state: &AppState,
    attempted: &AttemptedWork,
    ran: Ran<'_>,
    pass: &mut Pass,
) -> anyhow::Result<()> {
    let work = &attempted.item;
    let fence = attempted.fence();
    let carried = ran.input.get(RUN_INPUT_KEY);
    let Some(contract) = carried
        .and_then(|value| admit(value, &Support::of_this_build()).ok())
        .filter(|contract| contract.tenant == work.org_id)
    else {
        end(
            state,
            fence,
            AttemptEnd::Failed { retryable: false },
            "the run carries no work contract this build decides",
            None,
        )
        .await?;
        return Ok(());
    };
    let read = || async {
        match ran.run {
            RunRef::Execution { id } => state.store.output_delivery_states(work.org_id, id).await,
            RunRef::TeamRun { id } => {
                state
                    .store
                    .team_output_delivery_states(work.org_id, id)
                    .await
            }
        }
    };
    // Only what the contract requires is read: a report that has to be stored is not
    // held up by an output that happens to deliver it too.
    let delivered = contract.requires(Evaluator::OutputDelivered);
    let mut deliveries = if delivered { read().await? } else { Vec::new() };
    if delivered && deliveries.is_empty() && !pass.enqueued {
        // The delivery loop may not have seen the finished run yet. Enqueueing is
        // idempotent for each output and run.
        pass.enqueued = true;
        state.store.enqueue_output_deliveries().await?;
        state.store.enqueue_team_output_deliveries().await?;
        deliveries = read().await?;
    }
    let bound = Bound {
        tenant: work.org_id,
        work: work.id,
        attempt: contract.attempt,
        run: ran.run,
        from: ran.written,
        // The delivery loop gets one lease to enqueue before none counts as none.
        quiet_until: ran.finished + Duration::seconds(LEASE_SECONDS),
    };
    // Tenant and run are taken from each record, not from what was asked for, so
    // a record of another run would be set aside by the decision and named in it.
    // A delivery record names no work and no attempt: those follow from its run.
    let mut facts = Vec::with_capacity(deliveries.len());
    for delivery in &deliveries {
        let run = match (delivery.execution_id, delivery.team_run_id) {
            (Some(id), None) => RunRef::Execution { id },
            (None, Some(id)) => RunRef::TeamRun { id },
            _ => ran.run,
        };
        let Some(status) = DeliveryStatus::parse(&delivery.status) else {
            // A status a later release writes. It is not guessed at: the attempt
            // waits until the record has a status this build knows. Nothing else
            // ends that wait but cancelling the work.
            tracing::warn!(delivery = %delivery.id, status = %delivery.status, "a delivery has a status this build does not know; its work waits");
            pass.renewals.push(fence);
            return Ok(());
        };
        facts.push(Fact {
            tenant: delivery.org_id,
            work: work.id,
            attempt: contract.attempt,
            run,
            subject: contract.subject.clone(),
            observed_at: delivery.updated_at,
            finding: Finding::Delivery {
                delivery: delivery.id,
                output: delivery.output_id,
                status,
                response_status: delivery.response_status,
            },
        });
    }
    if contract.requires(Evaluator::ArtifactStored) {
        facts.extend(stored_facts(state, &contract, work.id, ran.run).await?);
    }
    // The decision's clock is this replica's, and never earlier than a record it
    // reads: the records carry the database's time, which may be ahead of ours.
    let now = facts
        .iter()
        .map(|fact| fact.observed_at)
        .fold(Utc::now(), std::cmp::max);
    let decision = match decide(&contract, &bound, &facts, now) {
        Verdict::Pending(_) => {
            pass.renewals.push(fence);
            return Ok(());
        }
        Verdict::Final(decision) => decision,
    };
    // Not retried when it is not completed: a second run would write a second
    // report, and a receiver that did answer late would get both.
    let how = match decision.outcome {
        Outcome::Completed => AttemptEnd::Succeeded,
        _ => AttemptEnd::Failed { retryable: false },
    };
    let evaluators: Vec<String> = decision
        .requirements
        .iter()
        .map(|requirement| requirement.evaluator.as_str().to_owned())
        .collect();
    let stored = serde_json::to_value(&*decision)?;
    // The contract as the run carried it, not as this build writes it.
    let carried = carried.cloned().unwrap_or_default();
    moved_on(
        state
            .store
            .end_work_attempt_decided(
                fence,
                how,
                Some(&decision.reason),
                None,
                Some(&orbit_store::work::NewDecision {
                    version: i16::from(decision.version),
                    outcome: decision.outcome.as_str(),
                    reason: &decision.reason,
                    evaluators: &evaluators,
                    decision: &stored,
                    contract: &carried,
                    decided_at: decision.decided_at,
                }),
            )
            .await,
    )?;
    Ok(())
}

/// What the run stored, as facts. Organization, work, attempt and run are the
/// artifact's own, written by the control plane when it was stored, so one that is
/// bound to something else is set aside by the decision. One that names no work and no
/// attempt (the database has both or neither) was stored before the ledger had recorded
/// its run: both then follow from the run, as they do for a delivery. Its content is
/// digested to compare it with its stored digest and is not part of the fact.
async fn stored_facts(
    state: &AppState,
    contract: &WorkContract,
    work: Uuid,
    run: RunRef,
) -> anyhow::Result<Vec<Fact>> {
    // A team's work is not started with this evidence (`runs`): it has no such fact.
    let RunRef::Execution { id } = run else {
        return Ok(Vec::new());
    };
    let mut facts = Vec::new();
    // Digested by the database: the contents are not read on every pass.
    let digests = state
        .store
        .execution_artifact_content_digests(contract.tenant, id)
        .await?;
    for artifact in state
        .store
        .list_execution_artifacts(contract.tenant, id)
        .await?
    {
        // A kind or version a later release writes is not what this contract asks for.
        let (Some(kind), Ok(version)) = (
            orbit_contracts::artifact::ArtifactKind::parse(&artifact.kind),
            u16::try_from(artifact.version),
        ) else {
            continue;
        };
        let condition = if artifact.revoked_at.is_some() {
            ArtifactCondition::Revoked
        } else if digests.get(&artifact.id) == Some(&artifact.digest) {
            ArtifactCondition::Intact
        } else {
            ArtifactCondition::Damaged
        };
        let (work, attempt) = artifact
            .work_id
            .zip(artifact.work_attempt)
            .unwrap_or((work, contract.attempt));
        facts.push(Fact {
            tenant: artifact.org_id,
            work,
            attempt,
            run: RunRef::Execution {
                id: artifact.execution_id,
            },
            subject: contract.subject.clone(),
            observed_at: artifact.created_at,
            finding: Finding::Artifact {
                artifact: artifact.id,
                name: artifact.name,
                artifact_kind: kind,
                version,
                digest: artifact.digest,
                size: artifact.size_bytes,
                condition,
            },
        });
    }
    Ok(facts)
}

/// Why work under `authority` may not go on, when it may not: its responsibility was
/// retired, or its owner may no longer have this actor work with these connections.
/// A paused responsibility stops nothing that runs: what started finishes under its
/// frozen version (ADR 0025).
pub async fn stop_reason(
    state: &AppState,
    org_id: Uuid,
    authority: &orbit_contracts::work_contract::Authority,
) -> Result<Option<&'static str>, ApiError> {
    if let Some(named) = &authority.responsibility {
        match state.store.get_responsibility(org_id, named.id).await {
            Ok(responsibility) => {
                if !matches!(responsibility.state.as_str(), "active" | "paused") {
                    return Ok(Some("responsibility_retired"));
                }
            }
            Err(StoreError::NotFound(_)) => return Ok(Some("responsibility_missing")),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(crate::responsibilities::authorize_owner(
        state,
        org_id,
        &crate::responsibilities::Asked {
            tenant: authority.tenant,
            owner: authority.owner,
            actor: &authority.actor,
            connections: &authority.connections,
        },
    )
    .await?
    .err()
    .map(|denied| denied.reason))
}

/// The contract of one attempt of `work`, checked again against what is true now,
/// and how many minutes the attempt may take. `Err` carries the reason the work is
/// refused at use.
async fn contract_of(
    state: &AppState,
    work: &WorkItem,
) -> Result<Result<(WorkContract, u32), String>, ApiError> {
    if let Some(request) = &work.request {
        return asked_contract(state, work, request).await;
    }
    let (Some(responsibility), Some(version)) =
        (work.responsibility_id, work.responsibility_version)
    else {
        return Ok(Err(
            "the work names no responsibility and carries no request".into(),
        ));
    };
    let (reason, spec) =
        crate::responsibilities::occurrence_decision(state, work.org_id, responsibility, version)
            .await?;
    let Some(spec) = spec else {
        return Ok(Err(reason.into()));
    };
    let (Ok(source), Ok(subject), Ok(version)) = (
        serde_json::from_value::<SourceRef>(work.source_ref.clone()),
        serde_json::from_value::<SubjectRef>(work.subject.clone()),
        u32::try_from(version),
    ) else {
        return Ok(Err("the work's source or subject does not parse".into()));
    };
    let named = ResponsibilityRef {
        id: responsibility,
        version,
    };
    match spec.occurrence(named, source, subject, Uuid::now_v7()) {
        Ok(contract) if runs(&contract, stored_reports(state).await?) => {
            Ok(Ok((contract, spec.budgets.minutes_per_attempt)))
        }
        Ok(_) => Ok(Err(crate::responsibilities::NOT_RUN.into())),
        Err(_) => Ok(Err("responsibility_unreadable".into())),
    }
}

/// The contract of one attempt of work somebody asked for once: the frozen request,
/// unchanged since it was admitted, and what its requester may do now.
async fn asked_contract(
    state: &AppState,
    work: &WorkItem,
    request: &serde_json::Value,
) -> Result<Result<(WorkContract, u32), String>, ApiError> {
    let Ok(request) = TaskRequest::parse(request) else {
        return Ok(Err("request_unreadable".into()));
    };
    if work.request_digest.as_deref() != Some(request.digest().as_str())
        || work.owner_user_id != Some(request.requested_by)
    {
        return Ok(Err("request_unreadable".into()));
    }
    if let Err(denied) = crate::responsibilities::authorize_owner(
        state,
        work.org_id,
        &crate::responsibilities::Asked {
            tenant: request.tenant,
            owner: request.requested_by,
            actor: &request.actor,
            connections: &request.connections,
        },
    )
    .await?
    {
        return Ok(Err(denied.reason.into()));
    }
    let contract = request.contract(Uuid::now_v7());
    if !runs(&contract, stored_reports(state).await?) {
        return Ok(Err(crate::responsibilities::NOT_RUN.into()));
    }
    Ok(Ok((contract, request.minutes_per_attempt)))
}

async fn start(state: &AppState, claimed: &Claimed) -> Result<(), ApiError> {
    let work = &claimed.item;
    let fence = claimed.fence();
    let org_id = work.org_id;
    let (contract, minutes_per_attempt) = match contract_of(state, work).await? {
        Ok(found) => found,
        Err(reason) => return Ok(refuse(state, fence, &reason).await?),
    };
    let agent_id = match contract.authority.actor {
        Actor::Agent { id } => id,
        Actor::Team { id } => {
            return start_team(state, claimed, &contract, minutes_per_attempt, id).await;
        }
    };
    let Some(task) = contract.task() else {
        return Ok(refuse(state, fence, crate::responsibilities::NOT_RUN).await?);
    };
    let agent = state.store.get_agent(org_id, agent_id).await?;
    if AgentStatus::parse(&agent.status) != Some(AgentStatus::Active) {
        return Ok(refuse(state, fence, "the agent is not active").await?);
    }
    let version = state.store.get_current_version(org_id, &agent).await?;
    let spec = crate::handlers::parse_spec(&version)?;
    // Evidence that cannot come to exist is refused before anything runs.
    if contract.requires(Evaluator::OutputDelivered)
        && !state.store.agent_output_exists(org_id, agent.id).await?
    {
        return Ok(refuse(
            state,
            fence,
            "no enabled output delivers this agent's successful runs, so the report could not be shown delivered",
        )
        .await?);
    }
    let wait = |reason: String| async move {
        moved_on(
            state
                .store
                .wait_work(fence, Utc::now() + Duration::seconds(60), &reason)
                .await,
        )
    };
    let Some(harness_kind) = state.resolve_harness(None, &spec).await? else {
        return Ok(wait("no harness is configured".into()).await?);
    };
    let placement = spec
        .harness
        .as_ref()
        .map(|harness| harness.placement.as_str())
        .unwrap_or("auto");
    let owner = Some(contract.authority.owner);
    match crate::preflight::evaluate_background(&crate::preflight::BackgroundPreflight {
        state,
        org_id,
        owners: &[owner, agent.owner_user_id],
        agent: &agent,
        spec: &spec,
        harness: harness_kind,
        extra_connection_ids: &[],
        team: None,
    })
    .await?
    {
        crate::preflight::BackgroundVerdict::Allowed => {}
        crate::preflight::BackgroundVerdict::Denied(error) => {
            crate::preflight::audit_denied_run(
                state,
                org_id,
                "work.start_denied",
                "work",
                work.id,
                &error,
                owner,
            )
            .await;
            return Ok(refuse(state, fence, &format!("refused: {}", error.message)).await?);
        }
        crate::preflight::BackgroundVerdict::Delayed(_, error) => {
            return Ok(wait(error.message).await?);
        }
    }
    let now = Utc::now();
    // Who asked, for work asked for once.
    let asked = work.request.as_ref().and(work.owner_user_id);
    let mut input = serde_json::json!({
        "task": task,
        "name": work.title,
        "payload": {
            "workId": work.id,
            "responsibilityId": work.responsibility_id,
            "responsibilityVersion": work.responsibility_version,
            "occurrence": work.occurrence,
        },
        "provenance": {
            "source": if asked.is_some() { "request" } else { "responsibility" },
            "trusted": false,
            "subject": asked.or(work.responsibility_id),
            "receivedAt": now,
        },
        "agentVersion": version.version,
        RUN_INPUT_KEY: contract,
    });
    // The narrowing is in the API that serves the worker, and a worker that took the
    // run here can have a later call answered by a replica from before it existed.
    // So a contract with no write also carries a fixed run autonomy, which every
    // release applies (`orbit_domain::apply_run_autonomy`) where it decides a write.
    if !contract
        .actions
        .iter()
        .any(|action| action.effect != CapabilityEffect::Read)
    {
        input[orbit_domain::TEAM_AUTONOMY_KEY] = serde_json::json!({
            "mode": "fixed",
            "level": spec.autonomy.level.min(READ_ONLY_LEVEL),
        });
    }
    let budget = u64::from(minutes_per_attempt).saturating_mul(60);
    let key = execution_key(work, state.store.work_runs_started(work.id).await? + 1);
    let execution = match crate::preflight::create_execution_within_agent_limits(
        state,
        orbit_store::executions::NewExecution {
            org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind,
            // A cadence is a schedule; the execution's source column has no value of
            // its own for it. The provenance above names the responsibility.
            trigger_source: if asked.is_some() {
                TriggerSource::Manual
            } else {
                TriggerSource::Schedule
            },
            placement,
            trigger_id: None,
            input,
            session_ref: None,
            skills: &[],
            timeout_seconds: spec.resources.timeout_seconds.min(budget.max(60)),
            requested_by: asked,
            idempotency_key: Some(key.as_str()),
            team_run_id: None,
            team_step_index: None,
        },
        &spec,
        crate::preflight::AgentLimits::ConcurrencyAndQuota,
    )
    .await
    {
        Ok(execution) => execution,
        Err(error) if error.code == "license_limit" || error.code == "rate_limited" => {
            return Ok(wait(error.message).await?);
        }
        Err(error) => return Err(error),
    };
    state
        .store
        .start_work_attempt(
            fence,
            Started {
                execution_id: Some(execution.id),
                team_run_id: None,
            },
        )
        .await?;
    if execution.status == ExecutionStatus::Queued.as_str() {
        let event = OrbitEvent::new(
            subjects::EXECUTION_REQUESTED,
            "orbit-api-work",
            serde_json::json!({
                "executionId": execution.id,
                "agentId": agent.id,
                "workId": work.id,
                "harness": harness_kind.as_str(),
            }),
        )
        .with_org(org_id)
        .with_idempotency(format!("exec:{}", execution.id));
        if let Err(error) = state.bus.publish(event).await {
            tracing::warn!(%error, "work execution publish failed; polling will pick it up");
        }
    }
    tracing::info!(work_id = %work.id, execution_id = %execution.id, "work started");
    Ok(())
}

/// Hold a run to its work contract. Called where the worker's context is built, for
/// an execution whose input carries a contract: the agent's own grants are the most
/// the run can have, and the contract takes away everything it does not name.
///
/// - Only connections the contract's authority names stay bound.
/// - Of their capabilities, only those the contract lists as actions stay, and only
///   with the effect the connector's catalog gives them. For a contract with no
///   write among its actions, only reads stay.
/// - A binding left with nothing is removed, because an empty list means the
///   connector's default reads.
/// - A contract with no write gets an autonomy level that denies writes.
///
/// A contract this build does not run is refused: an execution carrying one was
/// queued by another release.
///
/// This narrows what the tool broker allows. It does not contain what the harness's
/// own tools can reach from the worker (#703).
pub async fn narrow_to_contract(
    state: &AppState,
    execution: &ExecutionRecord,
    spec: &mut AgentSpec,
) -> Result<(), ApiError> {
    let Some(value) = execution.input.get(RUN_INPUT_KEY) else {
        return Ok(());
    };
    let contract = admit(value, &Support::of_this_build()).map_err(|refusal| {
        ApiError::conflict(format!(
            "{}: {refusal}",
            orbit_contracts::work_contract::NOT_RUN
        ))
    })?;
    // Checked again at every use (ADR 0025): a run whose responsibility was retired,
    // or whose owner may no longer have this agent work with these connections, is
    // given nothing more.
    if let Some(reason) = stop_reason(state, execution.org_id, &contract.authority).await? {
        return Err(ApiError::forbidden(format!(
            "the work this run belongs to may not go on: {reason}"
        )));
    }
    // The contract's actor does the work: the agent itself, or a team, and then this
    // is a step of a run of that team (the step's agent comes from the run's own
    // frozen definition).
    let for_this_run = match contract.authority.actor {
        Actor::Agent { id } => id == execution.agent_id && execution.team_run_id.is_none(),
        Actor::Team { id } => match execution.team_run_id {
            Some(run) => {
                state
                    .store
                    .get_team_run(execution.org_id, run)
                    .await?
                    .team_id
                    == id
            }
            None => false,
        },
    };
    if contract.tenant != execution.org_id || !for_this_run {
        return Err(ApiError::conflict(
            "the run's work contract names another organization or actor",
        ));
    }
    let writes = contract
        .actions
        .iter()
        .any(|action| action.effect != CapabilityEffect::Read);
    let mut kept = Vec::new();
    for mut binding in std::mem::take(&mut spec.connectors) {
        if !binding
            .connection_id
            .is_some_and(|id| contract.authority.connections.contains(&id))
        {
            continue;
        }
        let catalog = state
            .store
            .get_connector_by_slug(execution.org_id, &binding.connector)
            .await?
            .map(|connector| connector.capabilities)
            .unwrap_or_default();
        let connector = binding.connector.clone();
        binding.capabilities.retain(|capability| {
            let name = format!("{connector}.{capability}");
            let effect = catalog
                .as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .find(|item| item.get("id").and_then(|id| id.as_str()) == Some(capability))
                })
                .and_then(|item| item.get("effect"))
                .and_then(|effect| effect.as_str())
                .and_then(CapabilityEffect::parse);
            contract
                .actions
                .iter()
                .any(|action| action.capability == name && Some(action.effect) == effect)
        });
        if !binding.capabilities.is_empty() {
            kept.push(binding);
        }
    }
    spec.connectors = kept;
    if !writes {
        spec.autonomy.level = spec.autonomy.level.min(READ_ONLY_LEVEL);
    }
    Ok(())
}
