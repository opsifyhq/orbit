//! Persistence for self-learning analyses and optimization proposals (#820).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

use crate::{Store, StoreError, StoreResult};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelfLearningProposal {
    pub id: Uuid,
    pub org_id: Uuid,
    pub resource_type: String,
    pub resource_id: Uuid,
    pub source_execution_id: Option<Uuid>,
    pub base_version: i32,
    pub change_proposal_id: Option<Uuid>,
    pub before_text: String,
    pub after_text: String,
    pub evidence: serde_json::Value,
    pub rationale: String,
    pub confidence: String,
    pub risk: String,
    pub estimated_tool_calls_saved: i32,
    pub estimated_tokens_saved: i32,
    pub status: String,
    pub analyzer_version: i32,
    pub provider_id: Option<Uuid>,
    pub model: Option<String>,
    pub result_version: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewSelfLearningProposal<'a> {
    pub org_id: Uuid,
    pub resource_type: &'a str,
    pub resource_id: Uuid,
    pub source_execution_id: Option<Uuid>,
    pub base_version: i32,
    pub before_text: &'a str,
    pub after_text: &'a str,
    pub evidence: &'a serde_json::Value,
    pub rationale: &'a str,
    pub confidence: &'a str,
    pub risk: &'a str,
    pub estimated_tool_calls_saved: i32,
    pub estimated_tokens_saved: i32,
    pub analyzer_version: i32,
    pub provider_id: Option<Uuid>,
    pub model: Option<&'a str>,
}

/// When a claim is given up: its replica stopped. One analysis makes at most one model call
/// of two minutes.
const ABANDONED: &str = "a.status = 'running' AND a.created_at < now() - interval '15 minutes'";

impl Store {
    /// Finished runs that nobody analyzed or analyzes, oldest first.
    pub async fn list_executions_pending_self_learning(
        &self,
        org_id: Option<Uuid>,
        limit: i64,
    ) -> StoreResult<Vec<crate::ExecutionRecord>> {
        Ok(
            sqlx::query_as::<_, crate::ExecutionRecord>(sqlx::AssertSqlSafe(format!(
                r#"
            SELECT e.* FROM executions e
            LEFT JOIN self_learning_analyses a ON a.execution_id = e.id
            WHERE (a.execution_id IS NULL OR ({ABANDONED}))
              AND e.archived_at IS NULL
              AND e.status IN ('succeeded', 'failed', 'timed_out', 'cancelled', 'rejected')
              AND e.finished_at IS NOT NULL
              AND e.finished_at > now() - interval '30 days'
              AND ($2::uuid IS NULL OR e.org_id = $2)
            ORDER BY e.finished_at ASC
            LIMIT $1
            "#
            )))
            .bind(limit)
            .bind(org_id)
            .fetch_all(&self.pool)
            .await?,
        )
    }

    /// Take the analysis of a run, so that no other replica makes the same model call.
    /// `false` when somebody else is at it or, without `again`, when it was done before.
    pub async fn claim_self_learning_analysis(
        &self,
        execution_id: Uuid,
        org_id: Uuid,
        again: bool,
    ) -> StoreResult<bool> {
        let claimed = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"
            INSERT INTO self_learning_analyses AS a (execution_id, org_id, status)
            VALUES ($1, $2, 'running')
            ON CONFLICT (execution_id) DO UPDATE
              SET status = 'running', error = NULL, created_at = now()
              WHERE ($3 AND a.status <> 'running') OR ({ABANDONED})
            "#
        )))
        .bind(execution_id)
        .bind(org_id)
        .bind(again)
        .execute(&self.pool)
        .await?;
        Ok(claimed.rows_affected() == 1)
    }

    /// Record how a claimed analysis ended.
    pub async fn finish_self_learning_analysis(
        &self,
        execution_id: Uuid,
        status: &str,
        error: Option<&str>,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE self_learning_analyses SET status = $2, error = $3 \
             WHERE execution_id = $1 AND status = 'running'",
        )
        .bind(execution_id)
        .bind(status)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn open_self_learning_proposal(
        &self,
        org_id: Uuid,
        resource_type: &str,
        resource_id: Uuid,
        base_version: i32,
    ) -> StoreResult<Option<SelfLearningProposal>> {
        Ok(sqlx::query_as::<_, SelfLearningProposal>(
            r#"
            SELECT * FROM self_learning_proposals
            WHERE org_id = $1 AND resource_type = $2 AND resource_id = $3
              AND base_version = $4 AND status = 'proposed'
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(org_id)
        .bind(resource_type)
        .bind(resource_id)
        .bind(base_version)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Expire the open proposals written against another version of the resource, and
    /// supersede the change proposals behind them: neither can be approved any more.
    pub async fn expire_stale_self_learning_proposals(
        &self,
        org_id: Uuid,
        resource_type: &str,
        resource_id: Uuid,
        current_version: i32,
    ) -> StoreResult<()> {
        sqlx::query(
            r#"
            WITH stale AS (
                UPDATE self_learning_proposals
                SET status = 'expired', updated_at = now()
                WHERE org_id = $1 AND resource_type = $2 AND resource_id = $3
                  AND base_version <> $4 AND status = 'proposed'
                RETURNING change_proposal_id
            )
            UPDATE change_proposals
            SET status = 'superseded', decided_at = now(), updated_at = now(),
                decision_note = 'superseded by version ' || $4::text
            WHERE org_id = $1 AND status = 'pending'
              AND id IN (SELECT change_proposal_id FROM stale)
            "#,
        )
        .bind(org_id)
        .bind(resource_type)
        .bind(resource_id)
        .bind(current_version)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The proposed texts for a resource that were applied or rejected. Advice in one of
    /// them has been decided and is not proposed again.
    pub async fn decided_self_learning_texts(
        &self,
        org_id: Uuid,
        resource_type: &str,
        resource_id: Uuid,
    ) -> StoreResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT after_text FROM self_learning_proposals WHERE org_id = $1 \
             AND resource_type = $2 AND resource_id = $3 AND status IN ('applied', 'rejected')",
        )
        .bind(org_id)
        .bind(resource_type)
        .bind(resource_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Store a change proposal with the self-learning proposal that explains it, or nothing:
    /// a conflict when the resource got an open proposal in the meantime.
    pub async fn propose_self_learning_change(
        &self,
        change: &crate::changes::NewChangeProposal<'_>,
        new: &NewSelfLearningProposal<'_>,
    ) -> StoreResult<(crate::changes::ChangeProposal, SelfLearningProposal)> {
        let mut tx = self.pool.begin().await?;
        let change = Self::insert_change_proposal(&mut *tx, change).await?;
        let proposal = sqlx::query_as::<_, SelfLearningProposal>(
            r#"
            INSERT INTO self_learning_proposals
                (id, org_id, resource_type, resource_id, source_execution_id, base_version,
                 change_proposal_id, before_text, after_text, evidence, rationale, confidence,
                 risk, estimated_tool_calls_saved, estimated_tokens_saved, provider_id, model,
                 analyzer_version)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18)
            RETURNING *
            "#,
        )
        .bind(Uuid::now_v7())
        .bind(new.org_id)
        .bind(new.resource_type)
        .bind(new.resource_id)
        .bind(new.source_execution_id)
        .bind(new.base_version)
        .bind(change.id)
        .bind(new.before_text)
        .bind(new.after_text)
        .bind(new.evidence)
        .bind(new.rationale)
        .bind(new.confidence)
        .bind(new.risk)
        .bind(new.estimated_tool_calls_saved)
        .bind(new.estimated_tokens_saved)
        .bind(new.provider_id)
        .bind(new.model)
        .bind(new.analyzer_version)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| {
            if error
                .as_database_error()
                .map(|db| db.is_unique_violation())
                .unwrap_or(false)
            {
                StoreError::Conflict("self-learning proposal already exists".into())
            } else {
                StoreError::from(error)
            }
        })?;
        tx.commit().await?;
        Ok((change, proposal))
    }

    pub async fn get_self_learning_proposal(
        &self,
        org_id: Uuid,
        proposal_id: Uuid,
    ) -> StoreResult<SelfLearningProposal> {
        sqlx::query_as::<_, SelfLearningProposal>(
            "SELECT * FROM self_learning_proposals WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(proposal_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("self-learning proposal".into()))
    }

    pub async fn list_self_learning_proposals(
        &self,
        org_id: Uuid,
        resource_type: Option<&str>,
        resource_id: Option<Uuid>,
        execution_id: Option<Uuid>,
        status: Option<&str>,
        limit: i64,
    ) -> StoreResult<Vec<SelfLearningProposal>> {
        self.sync_self_learning_from_changes(org_id).await?;
        Ok(sqlx::query_as::<_, SelfLearningProposal>(
            r#"
            SELECT * FROM self_learning_proposals
            WHERE org_id = $1
              AND ($2::text IS NULL OR resource_type = $2)
              AND ($3::uuid IS NULL OR resource_id = $3)
              AND ($4::uuid IS NULL OR source_execution_id = $4)
              AND ($5::text IS NULL OR status = $5)
            ORDER BY created_at DESC
            LIMIT $6
            "#,
        )
        .bind(org_id)
        .bind(resource_type)
        .bind(resource_id)
        .bind(execution_id)
        .bind(status)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn count_self_learning_proposals_since(
        &self,
        org_id: Uuid,
        since: DateTime<Utc>,
    ) -> StoreResult<i64> {
        Ok(sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM self_learning_proposals WHERE org_id = $1 AND created_at >= $2",
        )
        .bind(org_id)
        .bind(since)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Mirror decisions made through the existing change-review lifecycle into the
    /// self-learning read model. The change_proposals table stays the source of truth.
    pub async fn sync_self_learning_from_changes(&self, org_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            r#"
            UPDATE self_learning_proposals s
            SET status = CASE cp.status
                    WHEN 'approved' THEN 'applied'
                    WHEN 'rejected' THEN 'rejected'
                    WHEN 'superseded' THEN 'expired'
                    ELSE s.status END,
                result_version = COALESCE(cp.result_version, s.result_version),
                updated_at = now()
            FROM change_proposals cp
            WHERE s.org_id = $1 AND s.change_proposal_id = cp.id
              AND s.status = 'proposed'
              AND cp.status IN ('approved', 'rejected', 'superseded')
            "#,
        )
        .bind(org_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn mark_self_learning_proposal(
        &self,
        org_id: Uuid,
        proposal_id: Uuid,
        status: &str,
        result_version: Option<i32>,
    ) -> StoreResult<SelfLearningProposal> {
        sqlx::query_as::<_, SelfLearningProposal>(
            r#"
            UPDATE self_learning_proposals
            SET status = $3, result_version = COALESCE($4, result_version), updated_at = now()
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(proposal_id)
        .bind(status)
        .bind(result_version)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("self-learning proposal".into()))
    }
}
