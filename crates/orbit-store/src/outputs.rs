//! Execution result outputs and their durable delivery queue.

use chrono::{Duration, Utc};
use uuid::Uuid;

use crate::models::{Output, OutputDelivery, OutputDeliveryJob, TeamRun};
use crate::{Store, StoreError, StoreResult};

/// Delivery attempts (including interrupted ones) before a retryable delivery is `dead`.
pub const MAX_DELIVERY_ATTEMPTS: i32 = 5;

/// Result of one delivery attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryOutcome {
    Succeeded,
    /// Transient failure: retry with backoff until [`MAX_DELIVERY_ATTEMPTS`], then `dead`.
    Retry,
    /// Permanent failure: never retried.
    Failed,
    /// Nothing to deliver (output deleted or disabled).
    Skipped,
}

impl Store {
    pub async fn list_outputs(&self, org_id: Uuid) -> StoreResult<Vec<Output>> {
        Ok(
            sqlx::query_as::<_, Output>(
                "SELECT * FROM outputs WHERE org_id = $1 ORDER BY name ASC",
            )
            .bind(org_id)
            .fetch_all(&self.pool)
            .await?,
        )
    }

    /// The targets are part of the row's one write: without agents and team it is an output
    /// of every run in the organization. The legacy `agent_id` column stays empty, so that
    /// deleting one target agent does not delete an output that has others.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_output(
        &self,
        org_id: Uuid,
        name: &str,
        kind: &str,
        agent_ids: &[Uuid],
        team_id: Option<Uuid>,
        events: &[String],
        secret_ref: &str,
        template: Option<&str>,
        telegram_chat_id: Option<&str>,
        telegram_message_thread_id: Option<&str>,
        enabled: bool,
        config: &serde_json::Value,
    ) -> StoreResult<Output> {
        sqlx::query_as::<_, Output>(
            r#"
            INSERT INTO outputs (id, org_id, name, kind, agent_ids, team_id, events, secret_ref,
                                 template, telegram_chat_id, telegram_message_thread_id, enabled,
                                 config)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            RETURNING *
            "#,
        )
        .bind(Uuid::now_v7())
        .bind(org_id)
        .bind(name)
        .bind(kind)
        .bind(agent_ids)
        .bind(team_id)
        .bind(events)
        .bind(secret_ref)
        .bind(template)
        .bind(telegram_chat_id)
        .bind(telegram_message_thread_id)
        .bind(enabled)
        .bind(config)
        .fetch_one(&self.pool)
        .await
        .map_err(|error| StoreError::of_named(error, "output", name))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_output(
        &self,
        org_id: Uuid,
        id: Uuid,
        name: &str,
        kind: &str,
        agent_ids: &[Uuid],
        team_id: Option<Uuid>,
        events: &[String],
        secret_ref: Option<&str>,
        template: Option<&str>,
        telegram_chat_id: Option<&str>,
        telegram_message_thread_id: Option<&str>,
        enabled: bool,
        config: &serde_json::Value,
    ) -> StoreResult<Output> {
        // The row, its targets and its config in one statement: a failure cannot leave an
        // S3 output with its settings from another kind or with `{}` (#390).
        sqlx::query_as::<_, Output>(
            r#"
            UPDATE outputs
            SET name = $3, kind = $4, agent_id = NULL, agent_ids = $5, team_id = $6, events = $7,
                secret_ref = COALESCE($8, secret_ref), template = $9,
                telegram_chat_id = $10, telegram_message_thread_id = $11, enabled = $12,
                config = $13,
                enqueue_from = CASE WHEN $12 AND NOT enabled THEN now() ELSE enqueue_from END,
                enqueue_cursor = CASE WHEN $12 AND NOT enabled THEN now() ELSE enqueue_cursor END,
                updated_at = now()
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(id)
        .bind(name)
        .bind(kind)
        .bind(agent_ids)
        .bind(team_id)
        .bind(events)
        .bind(secret_ref)
        .bind(template)
        .bind(telegram_chat_id)
        .bind(telegram_message_thread_id)
        .bind(enabled)
        .bind(config)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| StoreError::of_named(error, "output", name))?
        .ok_or_else(|| StoreError::NotFound("output".into()))
    }

    /// Replace the non-secret S3/configuration object for an output.
    pub async fn set_output_config(
        &self,
        org_id: Uuid,
        id: Uuid,
        config: &serde_json::Value,
    ) -> StoreResult<Output> {
        sqlx::query_as::<_, Output>(
            "UPDATE outputs SET config = $3, updated_at = now() WHERE org_id = $1 AND id = $2 RETURNING *",
        )
        .bind(org_id)
        .bind(id)
        .bind(config)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("output".into()))
    }

    pub async fn delete_output(&self, org_id: Uuid, id: Uuid) -> StoreResult<()> {
        let result = sqlx::query("DELETE FROM outputs WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound("output".into()));
        }
        Ok(())
    }

    pub async fn get_output(&self, org_id: Uuid, id: Uuid) -> StoreResult<Output> {
        sqlx::query_as::<_, Output>("SELECT * FROM outputs WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("output".into()))
    }

    /// Enqueue deliveries for terminal executions. Idempotent per output/execution.
    ///
    /// Not time-windowed: each output scans from its own high-water mark
    /// (`enqueue_cursor`, minus a safety overlap for late commits), never earlier than
    /// `enqueue_from` (creation / last re-enable), so an outage of any length still
    /// delivers each finished run once and a new output does not back-fill old runs.
    /// Archived runs are skipped: archiving moves `updated_at`, and the run's delivery
    /// may have been pruned by then, so it would otherwise be delivered a second time.
    pub async fn enqueue_output_deliveries(&self) -> StoreResult<u64> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            r#"
            INSERT INTO output_deliveries (id, org_id, output_id, execution_id)
            SELECT gen_random_uuid(), o.org_id, o.id, e.id
            FROM outputs o
            JOIN executions e
              ON e.org_id = o.org_id
             AND (cardinality(o.agent_ids) = 0 OR e.agent_id = ANY(o.agent_ids))
             AND e.status = ANY(o.events)
             AND e.updated_at >= GREATEST(o.enqueue_from, o.enqueue_cursor - interval '5 minutes')
             AND COALESCE(e.finished_at, e.updated_at) >= o.enqueue_from
             -- Archiving touches `updated_at`; an archived run was delivered before.
             AND e.archived_at IS NULL
            WHERE o.enabled AND o.team_id IS NULL
            ON CONFLICT (output_id, execution_id) DO NOTHING
            "#,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE outputs SET enqueue_cursor = now() WHERE enabled AND team_id IS NULL AND enqueue_cursor < now()",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected())
    }

    /// Announce approvals that wait to the outputs that ask for it (`approval_requested`).
    /// Idempotent per output/approval. Without a cursor: only waiting requests are read,
    /// and one that was asked before the output was switched on is not announced.
    pub async fn enqueue_approval_deliveries(&self) -> StoreResult<u64> {
        let result = sqlx::query(
            r#"
            INSERT INTO output_deliveries (id, org_id, output_id, approval_id)
            SELECT gen_random_uuid(), o.org_id, o.id, p.id
            FROM approvals p
            JOIN executions e ON e.id = p.execution_id
            LEFT JOIN team_runs t ON t.id = e.team_run_id
            JOIN outputs o
              ON o.org_id = p.org_id
             AND CASE WHEN o.team_id IS NOT NULL THEN o.team_id = t.team_id
                      ELSE cardinality(o.agent_ids) = 0 OR e.agent_id = ANY(o.agent_ids) END
            WHERE p.status = 'pending'
              AND (p.expires_at IS NULL OR p.expires_at > now())
              AND p.created_at >= o.enqueue_from
              AND o.enabled AND 'approval_requested' = ANY(o.events)
            ON CONFLICT (output_id, approval_id) WHERE approval_id IS NOT NULL DO NOTHING
            "#,
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Enqueue team-run outputs. Same cursor semantics as [`Self::enqueue_output_deliveries`].
    pub async fn enqueue_team_output_deliveries(&self) -> StoreResult<u64> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            r#"
            INSERT INTO output_deliveries (id, org_id, output_id, team_run_id)
            SELECT gen_random_uuid(), o.org_id, o.id, t.id
            FROM outputs o
            JOIN team_runs t
              ON t.org_id = o.org_id
             AND o.team_id = t.team_id
             AND t.status = ANY(o.events)
             AND t.updated_at >= GREATEST(o.enqueue_from, o.enqueue_cursor - interval '5 minutes')
             AND COALESCE(t.finished_at, t.updated_at) >= o.enqueue_from
             AND t.archived_at IS NULL
            WHERE o.enabled AND o.team_id IS NOT NULL
            ON CONFLICT (output_id, team_run_id) WHERE team_run_id IS NOT NULL DO NOTHING
            "#,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE outputs SET enqueue_cursor = now() WHERE enabled AND team_id IS NOT NULL AND enqueue_cursor < now()",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected())
    }

    /// Atomically claim up to `limit` due deliveries (pending and due, or `sending` with an
    /// expired lease). Claimed rows are `sending` with a fresh lease and claim token and
    /// `attempts` already incremented, so a crash mid-send still counts as an attempt.
    /// An output that is being sent to is passed over until that send has ended.
    /// Rows whose lease expired after the final attempt are marked `dead`.
    /// Their `response_status` is cleared: it was an earlier attempt's answer, and the
    /// final send got none, so whether it arrived is not known (ADR 0028).
    pub async fn claim_output_deliveries(
        &self,
        limit: i64,
        lease: Duration,
    ) -> StoreResult<Vec<OutputDeliveryJob>> {
        sqlx::query(
            r#"
            UPDATE output_deliveries
            SET status = 'dead', last_error = 'lease expired after final attempt',
                response_status = NULL,
                claim_token = NULL, lease_until = NULL, updated_at = now()
            WHERE status = 'sending' AND lease_until < now() AND attempts >= $1
            "#,
        )
        .bind(MAX_DELIVERY_ATTEMPTS)
        .execute(&self.pool)
        .await?;
        Ok(sqlx::query_as::<_, OutputDeliveryJob>(
            r#"
            UPDATE output_deliveries
            SET status = 'sending', attempts = attempts + 1,
                lease_until = now() + make_interval(secs => $2),
                claim_token = gen_random_uuid(), updated_at = now()
            WHERE id IN (
                SELECT id FROM output_deliveries due
                WHERE ((status = 'pending' AND next_attempt_at <= now())
                    OR (status = 'sending' AND lease_until < now()))
                  AND NOT EXISTS (
                      SELECT 1 FROM output_deliveries busy
                      WHERE busy.output_id = due.output_id
                        AND busy.status = 'sending' AND busy.lease_until >= now()
                  )
                ORDER BY next_attempt_at ASC
                LIMIT $1
                FOR UPDATE SKIP LOCKED
            )
            RETURNING id, org_id, output_id, execution_id, team_run_id, approval_id, attempts, claim_token, parts_sent
            "#,
        )
        .bind(limit)
        .bind(lease.num_milliseconds() as f64 / 1000.0)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Record one accepted message part of a multi-part delivery. Conditional on the caller
    /// still holding the claim, so a late write from a lost lease cannot advance the counter
    /// of the attempt that replaced it.
    pub async fn record_output_delivery_part(
        &self,
        id: Uuid,
        claim_token: Uuid,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            "UPDATE output_deliveries SET parts_sent = parts_sent + 1, updated_at = now() \
             WHERE id = $1 AND status = 'sending' AND claim_token = $2",
        )
        .bind(id)
        .bind(claim_token)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Delete up to `limit` old, terminal deliveries. Pending and in-flight rows are kept,
    /// so pruning never loses work. The bounded delete can be called repeatedly per tick.
    pub async fn prune_output_deliveries_before(
        &self,
        cutoff: chrono::DateTime<chrono::Utc>,
        limit: i64,
    ) -> StoreResult<u64> {
        let result = sqlx::query(
            r#"
            WITH doomed AS (
                SELECT id FROM output_deliveries
                WHERE created_at < $1
                  AND status IN ('succeeded', 'failed', 'dead', 'skipped')
                ORDER BY created_at ASC
                LIMIT $2
                FOR UPDATE SKIP LOCKED
            )
            DELETE FROM output_deliveries d USING doomed WHERE d.id = doomed.id
            "#,
        )
        .bind(cutoff)
        .bind(limit)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// The most recent deliveries of one output, newest first, with the task (and agent)
    /// of the run each one reports on. A run that `access` may not see (its agent, or its
    /// team for a team run) is left out of its row: an output can have several agents.
    pub async fn list_output_deliveries(
        &self,
        org_id: Uuid,
        output_id: Uuid,
        limit: i64,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<Vec<OutputDelivery>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        let agent_ok = crate::dashboard::visible("a");
        let team_ok = crate::dashboard::visible("tm");
        Ok(
            sqlx::query_as::<_, OutputDelivery>(sqlx::AssertSqlSafe(format!(
                r#"
            SELECT d.id, d.output_id, d.approval_id, d.status, d.attempts,
                   d.response_status, d.last_error, d.next_attempt_at, d.created_at, d.updated_at,
                   CASE WHEN {agent_ok} THEN e.id END AS execution_id,
                   CASE WHEN {agent_ok} THEN e.agent_name END AS agent_name,
                   CASE WHEN {team_ok} THEN t.id END AS team_run_id,
                   COALESCE(CASE WHEN {agent_ok} THEN e.input->>'task' END,
                            CASE WHEN {team_ok} THEN t.input->>'task' END) AS task
            FROM output_deliveries d
            LEFT JOIN approvals p ON p.id = d.approval_id
            LEFT JOIN executions e ON e.id = COALESCE(d.execution_id, p.execution_id)
            LEFT JOIN agents a ON a.id = e.agent_id
            LEFT JOIN team_runs t ON t.id = d.team_run_id
            LEFT JOIN agent_teams tm ON tm.id = t.team_id
            WHERE d.org_id = $1 AND d.output_id = $6
            ORDER BY d.created_at DESC, d.id DESC
            LIMIT $7
            "#
            )))
            .bind(org_id)
            .bind(privileged)
            .bind(user_id)
            .bind(&team_ids)
            .bind(isolation)
            .bind(output_id)
            .bind(limit.clamp(1, 200))
            .fetch_all(&self.pool)
            .await?,
        )
    }

    /// The newest delivery of every output in the organisation that has one.
    ///
    /// The lateral subquery fetches one row per output through the
    /// `output_deliveries(output_id, created_at DESC)` index, so the cost grows with the
    /// number of outputs instead of the number of deliveries in the organisation.
    pub async fn latest_output_deliveries(&self, org_id: Uuid) -> StoreResult<Vec<OutputDelivery>> {
        Ok(sqlx::query_as::<_, OutputDelivery>(
            r#"
            SELECT d.id, d.output_id, COALESCE(d.execution_id, p.execution_id) AS execution_id, d.team_run_id,
                   d.approval_id, d.status, d.attempts,
                   d.response_status, d.last_error, d.next_attempt_at, d.created_at, d.updated_at,
                   COALESCE(e.input->>'task', t.input->>'task') AS task, e.agent_name
            FROM outputs o
            JOIN LATERAL (
                SELECT id, output_id, execution_id, team_run_id, approval_id, status, attempts,
                       response_status, last_error, next_attempt_at, created_at, updated_at
                FROM output_deliveries d
                WHERE d.org_id = $1 AND d.output_id = o.id
                ORDER BY d.created_at DESC, d.id DESC
                LIMIT 1
            ) d ON true
            LEFT JOIN approvals p ON p.id = d.approval_id
            LEFT JOIN executions e ON e.id = COALESCE(d.execution_id, p.execution_id)
            LEFT JOIN team_runs t ON t.id = d.team_run_id
            WHERE o.org_id = $1
            "#,
        )
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Ids of outputs whose target the caller may see, including org-wide outputs.
    /// One query replaces a per-output lookup in `GET /api/v1/outputs`.
    pub async fn list_visible_output_ids(
        &self,
        org_id: Uuid,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<Vec<Uuid>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        Ok(sqlx::query_scalar(
            r#"
            SELECT o.id
            FROM outputs o
            LEFT JOIN agents a ON a.id = o.agent_id AND a.org_id = o.org_id
            LEFT JOIN agent_teams tm ON tm.id = o.team_id AND tm.org_id = o.org_id
            WHERE o.org_id = $1
              AND (
                  (cardinality(o.agent_ids) = 0 AND o.team_id IS NULL)
                  OR EXISTS (
                      SELECT 1 FROM unnest(o.agent_ids) AS target(agent_id)
                      JOIN agents a ON a.id = target.agent_id AND a.org_id = o.org_id
                      WHERE $2::bool OR a.owner_user_id = $3
                         OR CASE WHEN $5::bool AND a.owner_team_id IS NOT NULL
                              THEN a.owner_team_id = ANY($4)
                              ELSE a.visibility = 'org'
                                   OR (a.visibility = 'team' AND a.owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = a.owner_team_id AND lm.user_id = $3 AND lm.role = 'lead') END
                  )
                  OR (
                      o.team_id IS NOT NULL
                      AND ($2::bool OR tm.owner_user_id = $3
                           OR CASE WHEN $5::bool AND tm.owner_team_id IS NOT NULL
                                THEN tm.owner_team_id = ANY($4)
                                ELSE tm.visibility = 'org'
                                     OR (tm.visibility = 'team' AND tm.owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = tm.owner_team_id AND lm.user_id = $3 AND lm.role = 'lead') END)
                  )
              )
            "#,
        )
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_team_run_any_org(&self, id: Uuid) -> StoreResult<TeamRun> {
        sqlx::query_as::<_, TeamRun>("SELECT * FROM team_runs WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("team run".into()))
    }

    /// Record the result of a claimed delivery. Conditional on the caller still holding the
    /// claim (`status = 'sending'` and matching token); returns `false` if the claim was lost
    /// (lease expired and reclaimed), in which case nothing is written.
    pub async fn finish_output_delivery(
        &self,
        id: Uuid,
        claim_token: Uuid,
        outcome: DeliveryOutcome,
        response_status: Option<i32>,
        error: Option<&str>,
        attempts: i32,
    ) -> StoreResult<bool> {
        let (status, next_attempt) = match outcome {
            DeliveryOutcome::Succeeded => ("succeeded", Utc::now()),
            DeliveryOutcome::Failed => ("failed", Utc::now()),
            DeliveryOutcome::Skipped => ("skipped", Utc::now()),
            DeliveryOutcome::Retry if attempts >= MAX_DELIVERY_ATTEMPTS => ("dead", Utc::now()),
            DeliveryOutcome::Retry => (
                "pending",
                Utc::now() + Duration::seconds(30 * i64::from(attempts.max(1))),
            ),
        };
        let result = sqlx::query(
            r#"
            UPDATE output_deliveries
            SET status = $3, next_attempt_at = $4, response_status = $5, last_error = $6,
                claim_token = NULL, lease_until = NULL, updated_at = now()
            WHERE id = $1 AND status = 'sending' AND claim_token = $2
            "#,
        )
        .bind(id)
        .bind(claim_token)
        .bind(status)
        .bind(next_attempt)
        .bind(response_status)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}
