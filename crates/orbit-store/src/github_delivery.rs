//! GitHub write receipts and delivery verification results (#657, ADR 0019).
use chrono::{DateTime, Utc};
use orbit_contracts::delivery::{
    DeliveryVerification, GithubWriteConfirmation, GithubWriteIntent, GithubWriteReceipt,
};
use orbit_contracts::proposal::GitProposal;
use serde::Serialize;
use sqlx::types::Json;
use uuid::Uuid;

use crate::{ExecutionRecord, Store, StoreError, StoreResult};

/// Automatic re-reads after an unreadable result, in minutes. Then an operator decides.
pub const UNREADABLE_BACKOFF_MINUTES: [i64; 4] = [1, 5, 30, 120];

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GithubWriteRow {
    pub execution_id: Uuid,
    pub intent: Json<GithubWriteIntent>,
    pub confirmation: Option<Json<GithubWriteConfirmation>>,
    pub started_at: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GithubDeliveryVerification {
    pub team_run_id: Uuid,
    #[serde(skip)]
    pub org_id: Uuid,
    #[schema(value_type = DeliveryVerification)]
    pub status: String,
    pub reason: String,
    /// Identities read from the receipts and from GitHub. No credentials.
    pub observed: serde_json::Value,
    pub unreadable_attempts: i32,
    pub checked_at: DateTime<Utc>,
    /// Next automatic read. Absent once the result is final or retries ran out.
    pub next_check_at: Option<DateTime<Utc>>,
}

impl Store {
    /// The authenticated worker reports identities for its own current dispatch.
    /// A refused intent must stop the write. A replay of the same receipt is a no-op.
    pub async fn record_github_write(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        receipt: &GithubWriteReceipt,
    ) -> StoreResult<()> {
        match receipt {
            GithubWriteReceipt::Intent(intent) => {
                self.record_github_intent(execution, token, intent).await
            }
            GithubWriteReceipt::Confirmation(confirmation) => {
                self.record_github_confirmation(execution, token, confirmation)
                    .await
            }
        }
    }

    async fn record_github_intent(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        intent: &GithubWriteIntent,
    ) -> StoreResult<()> {
        if !intent.valid() {
            return Err(StoreError::Invalid("invalid GitHub write intent".into()));
        }
        let mut tx = self.pool.begin().await?;
        let scope: Option<Uuid> = sqlx::query_scalar(
            "SELECT coalesce(team_run_id, id) FROM executions WHERE id=$1 AND org_id=$2 AND serving_token(worker_token_id, contract_worker_token_id)=$3
              AND started_at=$4 AND NOT cancel_requested
              AND status IN ('running','awaiting_approval') FOR UPDATE",
        )
        .bind(execution.id)
        .bind(execution.org_id)
        .bind(token)
        .bind(intent.dispatched_at)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(scope) = scope else {
            return Err(StoreError::Conflict("stale dispatch".into()));
        };
        // The lock the start marker of a write takes, so that a write which may not start
        // is refused here and leaves no receipt that nothing will ever confirm.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('github:' || $1::text,0))")
            .bind(scope)
            .execute(&mut *tx)
            .await?;
        // Another write of this run that started and has no confirmation.
        if crate::team_queue::github_write_state(&mut *tx, scope).await? == Some(true) {
            return Err(StoreError::Conflict(
                "an earlier write of this run has no confirmed result".into(),
            ));
        }
        if let Some(approval) = intent.approval_id {
            // Only a decision consumed for exactly this proposal covers the write.
            let action: Option<serde_json::Value> = sqlx::query_scalar(
                "SELECT requested_action FROM approvals WHERE id=$1 AND org_id=$2
                  AND execution_id=$3 AND status='approved' AND requested_action ? 'consumedAt'",
            )
            .bind(approval)
            .bind(execution.org_id)
            .bind(execution.id)
            .fetch_optional(&mut *tx)
            .await?;
            let covered = action
                .and_then(|a| serde_json::from_value::<GitProposal>(a["proposal"].clone()).ok())
                .is_some_and(|p| p.valid() && intent.matches_proposal(&p));
            if !covered {
                return Err(StoreError::Conflict(
                    "approval does not cover this write".into(),
                ));
            }
        }
        let inserted = sqlx::query(
            "INSERT INTO github_write_receipts (execution_id, write_id, intent)
             VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
        )
        .bind(execution.id)
        .bind(intent.write_id)
        .bind(Json(intent))
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            let same: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM github_write_receipts
                  WHERE execution_id=$1 AND write_id=$2 AND intent=$3 AND confirmation IS NULL)",
            )
            .bind(execution.id)
            .bind(intent.write_id)
            .bind(Json(intent))
            .fetch_one(&mut *tx)
            .await?;
            if !same {
                return Err(StoreError::Conflict(
                    "write or approval already recorded".into(),
                ));
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Accepted after cancellation too: the write already happened.
    async fn record_github_confirmation(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        confirmation: &GithubWriteConfirmation,
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        let row: Option<(Json<GithubWriteIntent>, Option<Json<GithubWriteConfirmation>>)> =
            sqlx::query_as(
                "SELECT r.intent, r.confirmation FROM github_write_receipts r
                 JOIN executions e ON e.id=r.execution_id
                 WHERE r.execution_id=$1 AND r.write_id=$2 AND e.org_id=$3
                   AND serving_token(e.worker_token_id, e.contract_worker_token_id)=$4 AND e.started_at=(r.intent->>'dispatchedAt')::timestamptz
                 FOR UPDATE OF r",
            )
            .bind(execution.id)
            .bind(confirmation.write_id)
            .bind(execution.org_id)
            .bind(token)
            .fetch_optional(&mut *tx)
            .await?;
        let Some((intent, existing)) = row else {
            return Err(StoreError::Conflict("no intent for this write".into()));
        };
        if !confirmation.answers(&intent) {
            return Err(StoreError::Invalid(
                "confirmation does not match its intent".into(),
            ));
        }
        match existing {
            Some(Json(recorded)) if recorded == *confirmation => return Ok(()),
            Some(_) => return Err(StoreError::Conflict("write already confirmed".into())),
            None => {}
        }
        sqlx::query(
            "UPDATE github_write_receipts SET confirmation=$3, confirmed_at=clock_timestamp()
             WHERE execution_id=$1 AND write_id=$2",
        )
        .bind(execution.id)
        .bind(confirmation.write_id)
        .bind(Json(confirmation))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Every receipt of a team run, oldest first across its executions.
    pub async fn github_write_receipts(&self, run: Uuid) -> StoreResult<Vec<GithubWriteRow>> {
        Ok(sqlx::query_as(
            "SELECT r.execution_id, r.intent, r.confirmation, r.started_at, r.confirmed_at
             FROM github_write_receipts r JOIN executions e ON e.id=r.execution_id
             WHERE e.team_run_id=$1 ORDER BY r.started_at, r.write_id",
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Replace the run's result. Consecutive unreadable results count up and
    /// schedule a bounded number of re-reads. Any other result resets the count.
    pub async fn save_delivery_verification(
        &self,
        org_id: Uuid,
        run: Uuid,
        status: DeliveryVerification,
        reason: &str,
        observed: &serde_json::Value,
    ) -> StoreResult<GithubDeliveryVerification> {
        let unreadable = status == DeliveryVerification::Unreadable;
        // A measure (#670), not part of the verification: a failure is logged and the
        // verification is still saved.
        if let Err(error) = self.note_remote_state(org_id, run, observed).await {
            tracing::warn!(%error, %run, "could not keep the change request's state");
        }
        sqlx::query_as(
            "INSERT INTO github_delivery_verifications AS v
                 (team_run_id, org_id, status, reason, observed, unreadable_attempts, next_check_at)
             SELECT r.id, r.org_id, $3, $4, $5, $6::int,
                    CASE WHEN $6::int=1 THEN clock_timestamp() + make_interval(mins => $7[1]) END
             FROM team_runs r WHERE r.id=$2 AND r.org_id=$1
             ON CONFLICT (team_run_id) DO UPDATE SET
                 status=EXCLUDED.status, reason=EXCLUDED.reason, observed=EXCLUDED.observed,
                 checked_at=clock_timestamp(),
                 unreadable_attempts=CASE WHEN $6::int=1 THEN v.unreadable_attempts+1 ELSE 0 END,
                 next_check_at=CASE WHEN $6::int=1 AND v.unreadable_attempts < cardinality($7)
                     THEN clock_timestamp() + make_interval(mins => $7[v.unreadable_attempts+1]) END
             RETURNING v.*",
        )
        .bind(org_id)
        .bind(run)
        .bind(status.as_str())
        .bind(reason)
        .bind(observed)
        .bind(i32::from(unreadable))
        .bind(
            UNREADABLE_BACKOFF_MINUTES
                .iter()
                .map(|m| *m as i32)
                .collect::<Vec<i32>>(),
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("team run".into()))
    }

    pub async fn get_delivery_verification(
        &self,
        org_id: Uuid,
        run: Uuid,
    ) -> StoreResult<Option<GithubDeliveryVerification>> {
        Ok(sqlx::query_as(
            "SELECT * FROM github_delivery_verifications WHERE org_id=$1 AND team_run_id=$2",
        )
        .bind(org_id)
        .bind(run)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Claim unreadable results whose next read is due. The claim pushes the next
    /// read out, so two replicas do not read the same run at once. `org_id` narrows
    /// the claim to one organization: the platform passes `None`, tests that share a
    /// database pass their own, so one test's pass does not take another's row (#665).
    pub async fn claim_due_delivery_verifications(
        &self,
        limit: i64,
        org_id: Option<Uuid>,
    ) -> StoreResult<Vec<(Uuid, Uuid)>> {
        Ok(sqlx::query_as(
            "UPDATE github_delivery_verifications SET next_check_at=clock_timestamp()+interval '10 minutes'
             WHERE team_run_id IN (
                 SELECT team_run_id FROM github_delivery_verifications
                 WHERE status='unreadable' AND next_check_at <= clock_timestamp()
                   AND ($2::uuid IS NULL OR org_id = $2)
                 ORDER BY next_check_at LIMIT $1 FOR UPDATE SKIP LOCKED)
             RETURNING org_id, team_run_id",
        )
        .bind(limit)
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }
}
