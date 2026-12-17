//! Tenant-scoped durable transitions. Never store copied observation payloads.
use crate::{Store, StoreError, StoreResult};
use chrono::{DateTime, Utc};
use orbit_contracts::incident::{Advance, Phase};
use uuid::Uuid;

#[derive(Debug, sqlx::FromRow)]
pub struct Transition {
    pub version: i64,
    pub recorded_at: DateTime<Utc>,
    pub observed_sequence: i64,
    pub owner_id: Option<Uuid>,
    pub phase: String,
    pub severity: String,
}

impl Store {
    pub async fn incident_history(&self, org: Uuid, id: Uuid) -> StoreResult<Vec<Transition>> {
        Ok(sqlx::query_as(
            "SELECT t.* FROM incident_transitions t JOIN incidents i ON i.id=t.incident_id
             WHERE i.org_id=$1 AND i.id=$2 ORDER BY version",
        )
        .bind(org)
        .bind(id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn advance_incident(
        &self,
        org: Uuid,
        id: Uuid,
        change: &Advance,
    ) -> StoreResult<i64> {
        let mut tx = self.pool.begin().await?;
        // Acquire the source fence before reading any state, just as admission does.
        let sequence: i64 = sqlx::query_scalar(
            "SELECT s.sequence FROM intake_sources s JOIN incidents i ON s.id=i.source_id
             WHERE s.org_id=$1 AND i.id=$2 FOR UPDATE OF s",
        )
        .bind(org)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("incident".into()))?;
        if sequence != change.observed_sequence {
            return Err(StoreError::Conflict("source advanced".into()));
        }
        let (version, phase, observed): (i64, String, i64) = sqlx::query_as(
            "SELECT version, phase, observed_sequence FROM incident_transitions
             WHERE incident_id=$1 ORDER BY version DESC LIMIT 1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        let current: Phase = serde_json::from_value(serde_json::Value::String(phase))
            .map_err(|_| StoreError::Internal("invalid incident phase".into()))?;
        if change.expected_version != version || !current.permits(change.phase) {
            return Err(StoreError::Conflict(
                "incident changed or transition denied".into(),
            ));
        }
        let owner: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM users WHERE org_id=$1 AND id=$2 AND status='active' FOR SHARE",
        )
        .bind(org)
        .bind(change.owner)
        .fetch_optional(&mut *tx)
        .await?;
        if owner.is_none() {
            return Err(StoreError::NotFound("active incident owner".into()));
        }
        if change.phase == Phase::Resolved {
            let closed = sqlx::query(
                "UPDATE intake_openings o SET closed_at=clock_timestamp()
                 FROM incidents i JOIN intake_records r USING(source_id,key)
                 JOIN intake_sources s ON s.id=i.source_id
                 WHERE i.org_id=$1 AND i.id=$2 AND o.source_id=i.source_id AND o.key=i.key
                   AND o.occurrence=i.occurrence AND o.closed_at IS NULL AND r.present AND NOT r.attention
                   AND s.snapshot_id IS NULL AND s.sequence > $3
                   AND r.changed_at > (SELECT recorded_at FROM incident_transitions
                                       WHERE incident_id=$2 AND version=$4)
                   AND NOT EXISTS (SELECT 1 FROM intake_gaps g
                                   WHERE g.source_id=i.source_id AND g.sequence > $3)",
            )
            .bind(org)
            .bind(id)
            .bind(observed)
            .bind(version)
            .execute(&mut *tx)
            .await?;
            if closed.rows_affected() != 1 {
                return Err(StoreError::Conflict(
                    "current observation does not permit resolution".into(),
                ));
            }
        }
        let next = version + 1;
        sqlx::query(
            "INSERT INTO incident_transitions
                 (incident_id, version, observed_sequence, owner_id, phase, severity)
             VALUES ($1, $2, $3, $4, $5::jsonb #>> '{}', $6::jsonb #>> '{}')",
        )
        .bind(id)
        .bind(next)
        .bind(sequence)
        .bind(change.owner)
        .bind(sqlx::types::Json(change.phase))
        .bind(sqlx::types::Json(change.severity))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(next)
    }
}
