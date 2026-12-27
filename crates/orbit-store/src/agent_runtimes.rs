//! Continuous agent runtimes (24/7 loop). The runtime asks the control plane to create
//! the next execution whenever the previous one reaches a terminal state.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::{Store, StoreResult};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentRuntime {
    pub id: Uuid,
    pub org_id: Uuid,
    pub agent_id: Uuid,
    pub status: String,
    pub task: String,
    pub harness_kind: String,
    pub last_execution_id: Option<Uuid>,
    pub last_error: Option<String>,
    pub next_run_at: DateTime<Utc>,
    pub interval_seconds: i32,
    /// Failed executions in a row; reset when an execution succeeds.
    pub consecutive_failures: i32,
    /// Last failed execution already counted and backed off from.
    pub failed_execution_id: Option<Uuid>,
    pub last_heartbeat_at: DateTime<Utc>,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub stopped_at: Option<DateTime<Utc>>,
    /// When an operator last restarted the runtime in place.
    pub restarted_at: Option<DateTime<Utc>>,
    /// When the runtime's latest execution was created.
    #[serde(skip)]
    pub last_launch_at: Option<DateTime<Utc>>,
    /// The worker hosting this runtime's long-running harness instance, while it holds
    /// the lease. Read it through [`AgentRuntime::current_instance`], which ignores a lapsed one.
    #[serde(skip)]
    pub instance_worker_id: Option<String>,
    /// The worker token that took the lease. Never leaves the store.
    #[serde(skip)]
    pub instance_token_id: Option<Uuid>,
    /// Fencing token: grows by one with every grant of the lease.
    #[serde(skip)]
    pub instance_fence: i64,
    #[serde(skip)]
    pub instance_lease_until: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub instance_state: Option<String>,
    #[serde(skip)]
    pub instance_acquired_at: Option<DateTime<Utc>>,
    /// The long-running harness instance a worker holds for this runtime, when there is
    /// one. Not a column: filled by [`AgentRuntime::presented`] for API responses.
    #[sqlx(skip)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<RuntimeInstance>,
    /// What the runtime is doing: `status` refined with `starting` and `degraded`. Not
    /// a column: read from the row by [`AgentRuntime::presented`] for API responses.
    #[sqlx(skip)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<orbit_domain::RuntimePhase>,
    /// Why the runtime is `starting` or `degraded`, in one sentence.
    #[sqlx(skip)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_reason: Option<String>,
}

/// A runtime's instance as its holder last reported it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInstance {
    /// The worker hosting the instance.
    pub worker_id: String,
    /// `starting`, `idle`, `busy`, `degraded`, `stopping`, `stopped` or `failed`.
    pub state: String,
    /// When this worker took the instance.
    pub since: DateTime<Utc>,
    /// The worker must report again before this time to keep the instance.
    pub lease_until: DateTime<Utc>,
}

impl AgentRuntime {
    /// The runtime as the API shows it: with the instance a worker currently holds and
    /// with its phase. Every response goes through here. `last_execution_status` is the
    /// status of `last_execution_id`'s execution.
    pub fn presented(mut self, now: DateTime<Utc>, last_execution_status: Option<&str>) -> Self {
        self.instance = self.current_instance(now);
        let condition = self.condition(now, last_execution_status);
        self.phase = Some(condition.phase);
        self.phase_reason = condition.reason;
        self
    }

    /// What the runtime is doing at `now`. Without the latest execution's status it is
    /// read from the row alone, where the failure count lags (see
    /// [`orbit_domain::RuntimeFacts`]).
    pub fn condition(
        &self,
        now: DateTime<Utc>,
        last_execution_status: Option<&str>,
    ) -> orbit_domain::RuntimeCondition {
        let instance = self.current_instance(now);
        orbit_domain::runtime_condition(&orbit_domain::RuntimeFacts {
            status: &self.status,
            now,
            created_at: self.created_at,
            restarted_at: self.restarted_at,
            last_launch_at: self.last_launch_at,
            last_heartbeat_at: self.last_heartbeat_at,
            consecutive_failures: self.consecutive_failures,
            last_run: last_execution_status.map(orbit_domain::LastRun::from_status),
            last_failure_counted: self.last_execution_id.is_some()
                && self.failed_execution_id == self.last_execution_id,
            has_last_error: self.last_error.is_some(),
            instance_state: instance.as_ref().map(|instance| instance.state.as_str()),
        })
    }

    /// The instance a worker currently holds for this runtime: `None` when no worker
    /// holds the lease, the lease lapsed, or the runtime is not running.
    pub fn current_instance(&self, now: DateTime<Utc>) -> Option<RuntimeInstance> {
        if self.status != "running" {
            return None;
        }
        let lease_until = self.instance_lease_until.filter(|until| *until > now)?;
        Some(RuntimeInstance {
            worker_id: self.instance_worker_id.clone()?,
            state: self
                .instance_state
                .clone()
                .unwrap_or_else(|| "starting".into()),
            since: self.instance_acquired_at.unwrap_or(lease_until),
            lease_until,
        })
    }
}

impl Store {
    pub async fn create_agent_runtime(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        task: &str,
        harness_kind: &str,
        interval_seconds: i32,
        created_by: Option<Uuid>,
    ) -> StoreResult<AgentRuntime> {
        sqlx::query_as::<_, AgentRuntime>(
            r#"
            INSERT INTO agent_runtimes (id, org_id, agent_id, task, harness_kind, interval_seconds, created_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING *
            "#,
        )
        .bind(Uuid::now_v7())
        .bind(org_id)
        .bind(agent_id)
        .bind(task)
        .bind(harness_kind)
        .bind(interval_seconds)
        .bind(created_by)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn get_agent_runtime(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            "SELECT * FROM agent_runtimes WHERE org_id = $1 AND agent_id = $2 AND status IN ('running','stopping') ORDER BY created_at DESC LIMIT 1",
        )
        .bind(org_id)
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn list_running_agent_runtimes(&self) -> StoreResult<Vec<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            "SELECT * FROM agent_runtimes WHERE status IN ('running','stopping') ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Record that a running or stopping runtime is alive, at most every 15 seconds: it
    /// counts as silent after a minute, and every replica reports every few seconds.
    pub async fn heartbeat_agent_runtime(&self, runtime_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE agent_runtimes SET last_heartbeat_at = now(), updated_at = now() WHERE id = $1 AND status IN ('running','stopping') \
             AND (last_heartbeat_at IS NULL OR last_heartbeat_at < now() - interval '15 seconds')",
        )
        .bind(runtime_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Atomically claim the next tick for a runtime. Only one API replica can create the
    /// next execution; the short lease is released when the execution row is written.
    /// `last_execution_id` is the run the caller found finished: when another replica has
    /// started one since, that run is not finished and there is no tick to claim.
    pub async fn claim_agent_runtime_tick(
        &self,
        runtime_id: Uuid,
        last_execution_id: Option<Uuid>,
        lease_until: DateTime<Utc>,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET updated_at = now(), next_run_at = $2
            WHERE id = $1 AND status = 'running' AND next_run_at <= now()
              AND last_execution_id IS NOT DISTINCT FROM $3
            RETURNING *
            "#,
        )
        .bind(runtime_id)
        .bind(lease_until)
        .bind(last_execution_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    // ---- Instance lease -------------------------------------------------------------
    //
    // One worker at a time hosts a running runtime's long-running harness instance.
    // The holder is (worker token, worker id); `instance_fence` grows with every grant.
    // Nothing here writes `status`, and a runtime that is not `running` grants and
    // renews nothing, so stopping a runtime takes its instance away at the next renewal.

    /// Grant the instance lease to this worker: when nobody holds it, when the holder's
    /// lease lapsed, or when the same worker asks again (it restarted and lost its
    /// instance). Every grant bumps the fence, so whatever held the previous one can no
    /// longer renew. `None`: another worker holds it, or the runtime is not running.
    pub async fn acquire_runtime_instance(
        &self,
        org_id: Uuid,
        runtime_id: Uuid,
        token_id: Uuid,
        worker_id: &str,
        lease_seconds: i64,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET instance_worker_id = $4,
                instance_token_id = $3,
                instance_fence = instance_fence + 1,
                instance_lease_until = now() + make_interval(secs => $5),
                instance_state = 'starting',
                instance_acquired_at = now()
            WHERE id = $2 AND org_id = $1 AND status = 'running'
              AND (
                    instance_worker_id IS NULL
                 OR instance_lease_until IS NULL
                 OR instance_lease_until <= now()
                 OR (instance_worker_id = $4 AND instance_token_id = $3)
              )
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(runtime_id)
        .bind(token_id)
        .bind(worker_id)
        .bind(lease_seconds as f64)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Extend the lease and record the instance's state. Only the current grant can:
    /// same worker, same token, same fence, runtime still running. A lease that lapsed
    /// but was not granted to anyone else is still this worker's to renew.
    #[allow(clippy::too_many_arguments)]
    pub async fn renew_runtime_instance(
        &self,
        org_id: Uuid,
        runtime_id: Uuid,
        token_id: Uuid,
        worker_id: &str,
        fence: i64,
        state: &str,
        lease_seconds: i64,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE agent_runtimes
            SET instance_lease_until = now() + make_interval(secs => $7),
                instance_state = $6
            WHERE id = $2 AND org_id = $1 AND status = 'running'
              AND instance_worker_id = $4 AND instance_token_id = $3 AND instance_fence = $5
            "#,
        )
        .bind(org_id)
        .bind(runtime_id)
        .bind(token_id)
        .bind(worker_id)
        .bind(fence)
        .bind(state)
        .bind(lease_seconds as f64)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Give the lease back. A stale fence releases nothing; the fence itself is kept.
    pub async fn release_runtime_instance(
        &self,
        org_id: Uuid,
        runtime_id: Uuid,
        token_id: Uuid,
        worker_id: &str,
        fence: i64,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE agent_runtimes
            SET instance_worker_id = NULL, instance_token_id = NULL,
                instance_lease_until = NULL, instance_state = NULL,
                instance_acquired_at = NULL
            WHERE id = $2 AND org_id = $1
              AND instance_worker_id = $4 AND instance_token_id = $3 AND instance_fence = $5
            "#,
        )
        .bind(org_id)
        .bind(runtime_id)
        .bind(token_id)
        .bind(worker_id)
        .bind(fence)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// A runtime by id, in any status, for the worker API.
    pub async fn get_agent_runtime_by_id(
        &self,
        org_id: Uuid,
        runtime_id: Uuid,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            "SELECT * FROM agent_runtimes WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(runtime_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    // ---- Status transitions -------------------------------------------------------
    //
    // `status` is only ever changed by the explicit, conditional transitions below, so a
    // concurrent writer (an operator pressing Stop, a tick finishing late) can never
    // revive a runtime:
    //
    //   running  -> stopping   request_agent_runtime_stop   (WHERE status IN running|stopping)
    //   stopping -> stopped    finish_agent_runtime_stop    (WHERE status = 'stopping')
    //   running|stopping -> stopped
    //                          halt_agent_runtime           (agent gone/inactive)
    //   running  -> stopped    halt_running_agent_runtime   (permanent tick error)
    //   running  -> stopped    record_agent_runtime_failure (stop = true; max failures)
    //   running  -> running    restart_agent_runtime        (WHERE status = 'running')
    //
    // Tick bookkeeping (`advance_*`, `record_*`) never writes `status` except the last
    // failure row above. There is deliberately no unconditional "set status" function.
    // `starting` and `degraded` are not stored: see `AgentRuntime::condition`.

    /// Operator Restart, in place: the runtime keeps its id and stays `running`.
    ///
    /// - The instance lease is taken from its holder (the fence is kept: it only grows
    ///   with a grant), so the holder stops its instance at its next renewal and the
    ///   next execution starts a new one.
    /// - The failure count and the backoff are cleared and the next execution is due
    ///   now. The latest execution is marked as accounted for, so the tick does not
    ///   count a failure the operator has just answered with a restart.
    ///
    /// The caller cancels the latest execution. Returns `None` unless the runtime is
    /// `running`: a `stopping` or `stopped` runtime is never revived.
    pub async fn restart_agent_runtime(
        &self,
        runtime_id: Uuid,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET restarted_at = now(),
                consecutive_failures = 0,
                failed_execution_id = last_execution_id,
                last_error = NULL,
                next_run_at = now(),
                instance_worker_id = NULL, instance_token_id = NULL,
                instance_lease_until = NULL, instance_state = NULL,
                instance_acquired_at = NULL,
                updated_at = now()
            WHERE id = $1 AND status = 'running'
            RETURNING *
            "#,
        )
        .bind(runtime_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Operator Stop: `running -> stopping` (idempotent for `stopping`). Returns `None`
    /// when the runtime is already stopped.
    pub async fn request_agent_runtime_stop(
        &self,
        runtime_id: Uuid,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET status = 'stopping', updated_at = now()
            WHERE id = $1 AND status IN ('running','stopping')
            RETURNING *
            "#,
        )
        .bind(runtime_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// `stopping -> stopped`, once the last execution is terminal. Never touches a
    /// runtime in any other state.
    pub async fn finish_agent_runtime_stop(
        &self,
        runtime_id: Uuid,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET status = 'stopped', stopped_at = now(), updated_at = now(), next_run_at = now()
            WHERE id = $1 AND status = 'stopping'
            RETURNING *
            "#,
        )
        .bind(runtime_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Platform-initiated stop (`running|stopping -> stopped`) with a reason, used when
    /// the agent no longer exists or is inactive. Cannot move a stopped runtime.
    pub async fn halt_agent_runtime(
        &self,
        runtime_id: Uuid,
        reason: &str,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET status = 'stopped', last_error = $2, stopped_at = now(), updated_at = now(),
                next_run_at = now()
            WHERE id = $1 AND status IN ('running','stopping')
            RETURNING *
            "#,
        )
        .bind(runtime_id)
        .bind(reason)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Permanent tick error (`running -> stopped`). A `stopping` runtime is left for the
    /// stopping branch to finish.
    pub async fn halt_running_agent_runtime(
        &self,
        runtime_id: Uuid,
        reason: &str,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET status = 'stopped', last_error = $2, stopped_at = now(), updated_at = now(),
                next_run_at = now()
            WHERE id = $1 AND status = 'running'
            RETURNING *
            "#,
        )
        .bind(runtime_id)
        .bind(reason)
        .fetch_optional(&self.pool)
        .await?)
    }

    // ---- Tick bookkeeping (never changes status) ----------------------------------

    /// Record an error and the next attempt time without touching `status`. Applies only
    /// to a `running` runtime: a `stopping`/`stopped` runtime keeps its state and
    /// schedule. Returns `None` if the runtime is not running any more.
    pub async fn advance_agent_runtime(
        &self,
        runtime_id: Uuid,
        last_error: Option<&str>,
        next_run_at: DateTime<Utc>,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET last_error = $2, next_run_at = $3, updated_at = now()
            WHERE id = $1 AND status = 'running'
            RETURNING *
            "#,
        )
        .bind(runtime_id)
        .bind(last_error)
        .bind(next_run_at)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Record a failed execution: bump the counter, remember which execution it was and
    /// back off. With `stop = true` (failure limit reached) the runtime moves
    /// `running -> stopped` in the same statement. Applies only to a `running` runtime;
    /// returns `None` otherwise, so a concurrent Stop is never overwritten.
    pub async fn record_agent_runtime_failure(
        &self,
        runtime_id: Uuid,
        stop: bool,
        failed_execution_id: Uuid,
        consecutive_failures: i32,
        last_error: &str,
        next_run_at: DateTime<Utc>,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET status = CASE WHEN $2 THEN 'stopped' ELSE status END,
                failed_execution_id = $3,
                consecutive_failures = $4,
                last_error = $5,
                next_run_at = $6,
                updated_at = now(),
                stopped_at = CASE WHEN $2 THEN now() ELSE stopped_at END
            WHERE id = $1 AND status = 'running'
              -- A restart meanwhile has accounted for this failure.
              AND failed_execution_id IS DISTINCT FROM $3
            RETURNING *
            "#,
        )
        .bind(runtime_id)
        .bind(stop)
        .bind(failed_execution_id)
        .bind(consecutive_failures)
        .bind(last_error)
        .bind(next_run_at)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Record a newly created execution; never changes `status`. `reset_failures` clears
    /// the failure counter and is set when the previous execution did not fail.
    ///
    /// The tick claimed the runtime while it was `running`, but an operator may have
    /// pressed Stop since. So `last_execution_id` is recorded for `running` and
    /// `stopping` runtimes (the stopping branch waits on, and cancels, that execution),
    /// while the schedule/error/failure fields only change while `running`. Returns
    /// `None` if the runtime is already `stopped`; the caller must then cancel the
    /// orphaned execution.
    pub async fn record_agent_runtime_launch(
        &self,
        runtime_id: Uuid,
        execution_id: Uuid,
        reset_failures: bool,
        next_run_at: DateTime<Utc>,
    ) -> StoreResult<Option<AgentRuntime>> {
        Ok(sqlx::query_as::<_, AgentRuntime>(
            r#"
            UPDATE agent_runtimes
            SET last_execution_id = $2,
                last_error = CASE WHEN status = 'running' THEN NULL ELSE last_error END,
                consecutive_failures = CASE WHEN status = 'running' AND $3 THEN 0 ELSE consecutive_failures END,
                failed_execution_id = CASE WHEN status = 'running' AND $3 THEN NULL ELSE failed_execution_id END,
                next_run_at = CASE WHEN status = 'running' THEN $4 ELSE next_run_at END,
                last_launch_at = now(),
                updated_at = now()
            WHERE id = $1 AND status IN ('running','stopping')
            RETURNING *
            "#,
        )
        .bind(runtime_id)
        .bind(execution_id)
        .bind(reset_failures)
        .bind(next_run_at)
        .fetch_optional(&self.pool)
        .await?)
    }
}
