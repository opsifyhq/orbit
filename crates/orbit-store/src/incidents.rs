//! Tenant-scoped durable transitions. Never store copied observation payloads.
use crate::{Store, StoreError, StoreResult};
use chrono::{DateTime, Utc};
use orbit_contracts::incident::{Advance, HistoryPage, IncidentPage, Phase};
use uuid::Uuid;

#[derive(Debug, sqlx::FromRow, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = IncidentTransition)]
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
        let (sequence, kind): (i64, String) = sqlx::query_as(
            "SELECT s.sequence, s.kind FROM intake_sources s JOIN incidents i ON s.id=i.source_id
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
            if kind == "kubernetes.deployment.v1" {
                use orbit_contracts::operations::readiness::{Readiness, Window};
                // A quiet interval before an alert is still degraded. Never use
                // the absence of an alert as evidence of recovery.
                // Unregistered historical sources have no duty. For a bound source,
                // hold the active registration through commit. A pause/resume or
                // read failure invalidates the preceding part of a healthy window.
                let sample: Option<(serde_json::Value, Option<DateTime<Utc>>)> = sqlx::query_as(
                    "SELECT r.payload, greatest(authority.eligible_since, s.resumed_at)
                     FROM incidents i JOIN intake_records r USING(source_id,key)
                     JOIN intake_sources s ON s.id=i.source_id
                     LEFT JOIN deployment_duties d ON d.source_id=s.id
                     LEFT JOIN LATERAL (
                        SELECT greatest(a.fault_at, duty.updated_at) AS eligible_since
                        FROM active_deployment_duties a
                        JOIN responsibilities duty ON duty.id=a.responsibility_id
                        WHERE a.source_id=s.id FOR SHARE OF a, duty
                     ) authority ON true
                     WHERE i.id=$1 AND s.paused_at IS NULL AND s.lease_until > clock_timestamp()
                       AND r.changed_at > clock_timestamp() - interval '10 seconds'
                       AND (d.source_id IS NULL OR authority.eligible_since IS NOT NULL)",
                )
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
                let verified = sample.is_some_and(|(p, eligible_since)| {
                    let Ok(counts) = serde_json::from_value::<Readiness>(p["readiness"].clone())
                    else {
                        return false;
                    };
                    let Ok(window) = serde_json::from_value::<Window>(p["window"].clone()) else {
                        return false;
                    };
                    counts.degraded() == Some(false)
                        && !window.degraded
                        && counts.generation == window.generation
                        && window.contiguous(Utc::now().timestamp())
                        && window.at.saturating_sub(window.since) >= 45
                        && eligible_since
                            .is_none_or(|since| window.at.saturating_sub(since.timestamp()) > 45)
                });
                if !verified {
                    return Err(StoreError::Conflict(
                        "sustained Deployment health is unconfirmed".into(),
                    ));
                }
            }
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

#[derive(Debug, serde::Serialize, utoipa::ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct IncidentSummary {
    pub id: Uuid,
    pub source_id: Uuid,
    pub namespace: Option<String>,
    pub deployment: Option<String>,
    pub occurrence: i64,
    pub version: i64,
    pub observed_sequence: i64,
    pub owner_id: Option<Uuid>,
    pub phase: String,
    pub severity: String,
    pub recorded_at: DateTime<Utc>,
}

impl Store {
    pub async fn list_incidents(
        &self,
        org: Uuid,
        page: IncidentPage,
    ) -> StoreResult<Vec<IncidentSummary>> {
        let mut query = sqlx::QueryBuilder::new(
            "SELECT i.id,i.source_id,i.occurrence,t.version,s.sequence AS observed_sequence,
                    t.owner_id,t.phase,t.severity,t.recorded_at,
                    d.target->>'namespace' AS namespace,d.target->>'name' AS deployment
             FROM incidents i JOIN intake_sources s ON s.id=i.source_id AND s.org_id=i.org_id
             LEFT JOIN deployment_duties d ON d.source_id=i.source_id AND d.org_id=i.org_id
             JOIN incident_transitions t ON t.incident_id=i.id
             WHERE NOT EXISTS (
                 SELECT FROM incident_transitions newer
                 WHERE newer.incident_id=t.incident_id AND newer.version>t.version
             ) AND i.org_id=",
        );
        query.push_bind(org);
        match page {
            IncidentPage::After(id) => {
                if let Some(id) = id {
                    query.push(" AND i.id>").push_bind(id);
                }
                query.push(" ORDER BY i.id");
            }
            IncidentPage::Recent(cursor) => {
                if let Some((time, id)) = cursor {
                    query
                        .push(" AND (t.recorded_at,t.incident_id)<(")
                        .push_bind(time)
                        .push(",")
                        .push_bind(id)
                        .push(")");
                }
                query.push(" ORDER BY t.recorded_at DESC,t.incident_id DESC");
            }
        }
        Ok(query
            .push(" LIMIT 100")
            .build_query_as()
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn incident_page(
        &self,
        org: Uuid,
        id: Uuid,
        page: HistoryPage,
    ) -> StoreResult<Vec<Transition>> {
        let mut query = sqlx::QueryBuilder::new(
            "SELECT t.* FROM incident_transitions t JOIN incidents i ON i.id=t.incident_id
             WHERE i.org_id=",
        );
        query.push_bind(org).push(" AND i.id=").push_bind(id);
        match page {
            HistoryPage::After(version) => {
                query
                    .push(" AND t.version>")
                    .push_bind(version)
                    .push(" ORDER BY t.version");
            }
            HistoryPage::Recent(before) => {
                if let Some(version) = before {
                    query.push(" AND t.version<").push_bind(version);
                }
                query.push(" ORDER BY t.version DESC");
            }
        }
        Ok(query
            .push(" LIMIT 100")
            .build_query_as()
            .fetch_all(&self.pool)
            .await?)
    }
}
