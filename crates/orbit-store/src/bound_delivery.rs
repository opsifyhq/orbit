//! Version 2 write receipts and delivery verification results (#698, ADR 0020).
//!
//! The same rules as `github_delivery`, for a repository named by instance and
//! stable id and for the attempt a run is held to. Version 1 rows live in their own
//! tables and are never read or written here.
use chrono::{DateTime, Utc};
use orbit_contracts::delivery::{
    BoundWriteConfirmation, BoundWriteIntent, BoundWriteReceipt, DeliveryVerification,
};
use orbit_contracts::proposal::BoundProposal;
use sqlx::types::Json;
use uuid::Uuid;

use crate::github_delivery::{GithubDeliveryVerification, UNREADABLE_BACKOFF_MINUTES};
use crate::{ExecutionRecord, Store, StoreError, StoreResult};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BoundWriteRow {
    pub execution_id: Uuid,
    pub intent: Json<BoundWriteIntent>,
    pub confirmation: Option<Json<BoundWriteConfirmation>>,
    pub started_at: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
}

impl Store {
    /// Approved pushes and change requests of the run (also as one combined call) that
    /// were handed to a worker and have no receipt: the approval was spent, or it predates reviewed proposals
    /// (a worker of that time wrote without spending anything). An approval with a
    /// proposal that was never spent was never written, and is not counted.
    pub async fn unrecorded_bound_writes(&self, run: Uuid, connector: &str) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM approvals a JOIN executions e ON e.id=a.execution_id
              WHERE e.team_run_id=$1 AND a.status='approved'
                AND a.requested_action->>'connector'=$2
                AND lower(a.requested_action->>'capability') IN ('repo.push','merge_requests.create','repo.deliver')
                AND (a.requested_action ? 'consumedAt' OR NOT a.requested_action ? 'proposal')
                AND NOT EXISTS (SELECT 1 FROM bound_write_receipts r
                                 WHERE r.intent->>'approvalId'=a.id::text)",
        )
        .bind(run)
        .bind(connector)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The authenticated worker reports identities for its own current dispatch. A
    /// refused intent must stop the write. A replay of the same receipt is a no-op.
    pub async fn record_bound_write(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        receipt: &BoundWriteReceipt,
    ) -> StoreResult<()> {
        match receipt {
            BoundWriteReceipt::Intent(intent) => {
                self.record_bound_intent(execution, token, intent).await
            }
            BoundWriteReceipt::Confirmation(confirmation) => {
                self.record_bound_confirmation(execution, token, confirmation)
                    .await
            }
        }
    }

    async fn record_bound_intent(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        intent: &BoundWriteIntent,
    ) -> StoreResult<()> {
        if !intent.valid() {
            return Err(StoreError::Invalid("invalid write intent".into()));
        }
        // The run's frozen binding decides which project and attempt a write may
        // name. The worker never chooses them. A run without a binding has no attempt.
        let bound = match self.delivery_binding(execution).await? {
            Some(binding) => {
                let repository = &binding.work.repository;
                intent.attempt_digest.as_deref() == Some(binding.attempt_digest().as_str())
                    && intent.instance == repository.instance
                    && Some(intent.repository_id) == repository.id
                    && intent.connection_id == binding.connection_id
            }
            None => intent.attempt_digest.is_none(),
        };
        if !bound {
            return Err(StoreError::Conflict(
                "the write targets another project or attempt than this run is bound to".into(),
            ));
        }
        let mut tx = self.pool.begin().await?;
        let scope: Option<Uuid> = sqlx::query_scalar(
            "SELECT coalesce(team_run_id, id) FROM executions WHERE id=$1 AND org_id=$2
              AND serving_token(worker_token_id, contract_worker_token_id)=$3 AND started_at=$4 AND NOT cancel_requested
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
        // One writer per run at a time, so two steps cannot both pass the check below.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('bound-write:' || $1::text,0))")
            .bind(scope)
            .execute(&mut *tx)
            .await?;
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
            let covered = action.is_some_and(|action| {
                serde_json::from_value::<BoundProposal>(action["proposal"].clone()).is_ok_and(|p| {
                    p.valid()
                        && action["proposalDigest"] == p.digest()
                        && intent.matches_proposal(&p)
                })
            });
            if !covered {
                return Err(StoreError::Conflict(
                    "approval does not cover this write".into(),
                ));
            }
        }
        let replay: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM bound_write_receipts
              WHERE execution_id=$1 AND write_id=$2 AND intent=$3 AND confirmation IS NULL)",
        )
        .bind(execution.id)
        .bind(intent.write_id)
        .bind(Json(intent))
        .fetch_one(&mut *tx)
        .await?;
        if replay {
            return Ok(());
        }
        // A write whose outcome is unknown is settled by a person, not by writing
        // again: a second push or merge request could repeat or overwrite the first.
        let unknown: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM bound_write_receipts r
               JOIN executions e ON e.id=r.execution_id
              WHERE coalesce(e.team_run_id, e.id)=$1 AND r.confirmation IS NULL)",
        )
        .bind(scope)
        .fetch_one(&mut *tx)
        .await?;
        if unknown {
            return Err(StoreError::Conflict(
                "an earlier write of this run has no confirmed result".into(),
            ));
        }
        let inserted = sqlx::query(
            "INSERT INTO bound_write_receipts (execution_id, write_id, intent)
             VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
        )
        .bind(execution.id)
        .bind(intent.write_id)
        .bind(Json(intent))
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(StoreError::Conflict(
                "write or approval already recorded".into(),
            ));
        }
        tx.commit().await?;
        Ok(())
    }

    /// Accepted after cancellation too: the write already happened. Written once.
    async fn record_bound_confirmation(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        confirmation: &BoundWriteConfirmation,
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        let row: Option<(Json<BoundWriteIntent>, Option<Json<BoundWriteConfirmation>>)> =
            sqlx::query_as(
                "SELECT r.intent, r.confirmation FROM bound_write_receipts r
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
            "UPDATE bound_write_receipts SET confirmation=$3, confirmed_at=clock_timestamp()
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

    /// Every version 2 receipt of a team run, oldest first across its executions.
    pub async fn bound_write_receipts(&self, run: Uuid) -> StoreResult<Vec<BoundWriteRow>> {
        Ok(sqlx::query_as(
            "SELECT r.execution_id, r.intent, r.confirmation, r.started_at, r.confirmed_at
             FROM bound_write_receipts r JOIN executions e ON e.id=r.execution_id
             WHERE e.team_run_id=$1 ORDER BY r.started_at, r.write_id",
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Replace the run's result. Consecutive unreadable results count up and
    /// schedule a bounded number of re-reads. Any other result resets the count.
    pub async fn save_bound_delivery_verification(
        &self,
        org_id: Uuid,
        run: Uuid,
        attempt_digest: &str,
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
            "INSERT INTO bound_delivery_verifications AS v
                 (team_run_id, org_id, attempt_digest, status, reason, observed,
                  unreadable_attempts, next_check_at)
             SELECT r.id, r.org_id, $8, $3, $4, $5, $6::int,
                    CASE WHEN $6::int=1 THEN clock_timestamp() + make_interval(mins => $7[1]) END
             FROM team_runs r WHERE r.id=$2 AND r.org_id=$1
             ON CONFLICT (team_run_id) DO UPDATE SET
                 attempt_digest=EXCLUDED.attempt_digest,
                 status=EXCLUDED.status, reason=EXCLUDED.reason, observed=EXCLUDED.observed,
                 checked_at=clock_timestamp(),
                 unreadable_attempts=CASE WHEN $6::int=1 THEN v.unreadable_attempts+1 ELSE 0 END,
                 next_check_at=CASE WHEN $6::int=1 AND v.unreadable_attempts < cardinality($7)
                     THEN clock_timestamp() + make_interval(mins => $7[v.unreadable_attempts+1]) END
             RETURNING v.team_run_id, v.org_id, v.status, v.reason, v.observed,
                 v.unreadable_attempts, v.checked_at, v.next_check_at",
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
        .bind(attempt_digest)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("team run".into()))
    }

    pub async fn get_bound_delivery_verification(
        &self,
        org_id: Uuid,
        run: Uuid,
    ) -> StoreResult<Option<GithubDeliveryVerification>> {
        Ok(sqlx::query_as(
            "SELECT team_run_id, org_id, status, reason, observed, unreadable_attempts,
                    checked_at, next_check_at
               FROM bound_delivery_verifications WHERE org_id=$1 AND team_run_id=$2",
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
    pub async fn claim_due_bound_delivery_verifications(
        &self,
        limit: i64,
        org_id: Option<Uuid>,
    ) -> StoreResult<Vec<(Uuid, Uuid)>> {
        Ok(sqlx::query_as(
            "UPDATE bound_delivery_verifications SET next_check_at=clock_timestamp()+interval '10 minutes'
             WHERE team_run_id IN (
                 SELECT team_run_id FROM bound_delivery_verifications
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
