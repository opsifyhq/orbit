//! Review evidence for Git proposals (#659): the diff a worker uploads for a reviewer.
use orbit_contracts::proposal::Proposal;
use orbit_contracts::review::{ReviewEvidence, ReviewUpload};
use uuid::Uuid;

use crate::{ExecutionRecord, Store, StoreError, StoreResult};

impl Store {
    /// Keep the evidence for one proposal of the current dispatch. Written once: the same
    /// upload again is accepted, another one for the same digest is refused.
    pub async fn record_review_evidence(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        upload: &ReviewUpload,
    ) -> StoreResult<()> {
        self.record_proposal_evidence(
            execution,
            token,
            &Proposal::V1(upload.proposal.clone()),
            &upload.evidence,
        )
        .await
    }

    /// [`Self::record_review_evidence`] for a proposal of either version (#697).
    pub async fn record_proposal_evidence(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        proposal: &Proposal,
        evidence: &ReviewEvidence,
    ) -> StoreResult<()> {
        if !proposal.valid() || !evidence.valid_for_proposal(proposal) {
            return Err(StoreError::Invalid(
                "review evidence does not match its proposal".into(),
            ));
        }
        let p = proposal.git();
        let mut tx = self.pool.begin().await?;
        let active: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM executions WHERE id=$1 AND org_id=$2 AND serving_token(worker_token_id, contract_worker_token_id)=$3
              AND started_at=$4 AND status IN ('running','awaiting_approval') FOR UPDATE",
        )
        .bind(execution.id)
        .bind(execution.org_id)
        .bind(token)
        .bind(p.dispatched_at)
        .fetch_optional(&mut *tx)
        .await?;
        if active.is_none() {
            return Err(StoreError::Conflict("stale dispatch".into()));
        }
        let value = sqlx::types::Json(evidence);
        let inserted = sqlx::query(
            "INSERT INTO approval_review_evidence (execution_id,digest,dispatched_at,evidence)
             VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
        )
        .bind(execution.id)
        .bind(&evidence.digest)
        .bind(p.dispatched_at)
        .bind(value)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            let same: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM approval_review_evidence
                  WHERE execution_id=$1 AND digest=$2 AND evidence=$3)",
            )
            .bind(execution.id)
            .bind(&evidence.digest)
            .bind(sqlx::types::Json(evidence))
            .fetch_one(&mut *tx)
            .await?;
            if !same {
                return Err(StoreError::Conflict(
                    "review evidence already recorded for this proposal".into(),
                ));
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// The evidence for a proposal digest of an execution in this organisation.
    pub async fn review_evidence(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
        digest: &str,
    ) -> StoreResult<Option<ReviewEvidence>> {
        let row: Option<(sqlx::types::Json<ReviewEvidence>,)> = sqlx::query_as(
            "SELECT r.evidence FROM approval_review_evidence r
               JOIN executions e ON e.id=r.execution_id
              WHERE e.org_id=$1 AND r.execution_id=$2 AND r.digest=$3",
        )
        .bind(org_id)
        .bind(execution_id)
        .bind(digest)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(evidence,)| evidence.0))
    }

    /// The request that replaced this one: a later request of the same execution for the
    /// same operation on the same repository. A changed proposal ends the pending request as `expired` before its
    /// deadline, which otherwise reads like a timeout.
    pub async fn approval_superseded_by(
        &self,
        approval: &crate::Approval,
    ) -> StoreResult<Option<Uuid>> {
        let early = approval
            .decided_at
            .zip(approval.expires_at)
            .is_some_and(|(decided, expires)| decided < expires);
        if approval.status != "expired" || !early {
            return Ok(None);
        }
        Ok(sqlx::query_scalar(
            "SELECT n.id FROM approvals n
              WHERE n.org_id=$1 AND n.execution_id=$2 AND n.id<>$3 AND n.created_at>=$4
                AND n.requested_action ? 'proposal'
                AND n.requested_action->>'capability'=$5->>'capability'
                AND n.requested_action->'connector' IS NOT DISTINCT FROM $5->'connector'
                AND n.requested_action->'connectionId' IS NOT DISTINCT FROM $5->'connectionId'
                AND n.requested_action#>'{proposal,repository}'
                    IS NOT DISTINCT FROM $5#>'{proposal,repository}'
                AND n.requested_action#>'{proposal,instance}'
                    IS NOT DISTINCT FROM $5#>'{proposal,instance}'
                AND n.requested_action#>'{proposal,repositoryId}'
                    IS NOT DISTINCT FROM $5#>'{proposal,repositoryId}'
              ORDER BY n.created_at LIMIT 1",
        )
        .bind(approval.org_id)
        .bind(approval.execution_id)
        .bind(approval.id)
        .bind(approval.created_at)
        .bind(&approval.requested_action)
        .fetch_optional(&self.pool)
        .await?)
    }
}
