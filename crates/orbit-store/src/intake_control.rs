//! What an operator does to a source of intake (#743, ADR 0024): pause it, let it go on,
//! give it another configuration, and see how it is doing.
//!
//! Each change is one transaction with its audit entry, under the lock on the source's
//! row that admission takes as well. So a batch is admitted before a change or meets it,
//! and no change is made that nobody can look up.

use chrono::{DateTime, Utc};
use orbit_contracts::intake::{Gap, Position, SourceDescriptor, MAX_REASON_CHARS};
use serde_json::json;
use sqlx::types::Json;
use uuid::Uuid;

use crate::audit::insert_audit_log;
use crate::models::AuditLogEntry;
use crate::{Store, StoreError, StoreResult};

/// Who changes a source, and why. The reason is required and kept in the audit log.
#[derive(Debug, Clone, Default)]
pub struct IntakeOperator {
    pub user_id: Option<Uuid>,
    pub email: Option<String>,
    pub request_id: Option<String>,
    pub ip_address: Option<String>,
    pub reason: String,
}

/// Another configuration of a source. What is `None` stays as it is.
#[derive(Debug, Clone, Default)]
pub struct IntakeChange {
    pub descriptor: Option<SourceDescriptor>,
    /// The profile whose workers read it; `Some(None)` is nobody.
    pub worker_profile_id: Option<Option<Uuid>>,
    /// Forget the place and read from the present. What came and went in between is not
    /// known, so this is stored as a gap.
    pub start_over: bool,
}

/// How a source is doing. Positions cannot be compared, so there is no number of records
/// that a reader is behind: the times say how long ago it was known to be current.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct IntakeStatus {
    pub version: i64,
    pub kind: String,
    pub worker_profile_id: Option<Uuid>,
    pub paused_at: Option<DateTime<Utc>>,
    pub pause_reason: Option<String>,
    /// The worker that holds the lease, also when the lease lapsed.
    pub holder: Option<String>,
    pub lease_until: Option<DateTime<Utc>>,
    /// Batches of readers that were stored.
    pub sequence: i64,
    pub last_admitted_at: Option<DateTime<Utc>>,
    /// When a reader last said that it had read everything there was.
    pub caught_up_at: Option<DateTime<Utc>>,
    /// Keys that need attention, and since when the oldest of them does.
    pub open: i64,
    pub oldest_open_at: Option<DateTime<Utc>>,
    pub gaps: i64,
    pub last_gap_at: Option<DateTime<Utc>>,
    pub rejections: i64,
    pub last_rejection_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct Current {
    version: i64,
    sequence: i64,
    descriptor: Json<SourceDescriptor>,
    worker_profile_id: Option<Uuid>,
    position: Option<Json<Position>>,
}

impl IntakeOperator {
    /// The reason is stored in a gap and in the audit log; neither may refuse it later.
    fn check(&self) -> StoreResult<()> {
        let reason = self.reason.trim();
        if reason.is_empty() || self.reason.chars().count() > MAX_REASON_CHARS {
            return Err(StoreError::Invalid(format!(
                "a reason of at most {MAX_REASON_CHARS} characters is required"
            )));
        }
        if reason.contains('\0') {
            return Err(StoreError::Invalid("the reason has a NUL in it".into()));
        }
        Ok(())
    }

    fn entry(&self, source: Uuid, action: &str, detail: serde_json::Value) -> AuditLogEntry {
        AuditLogEntry {
            actor_type: if self.user_id.is_some() {
                "user"
            } else {
                "system"
            }
            .into(),
            actor_id: self.user_id,
            actor_email: self.email.clone(),
            action: action.into(),
            target_type: Some("intake_source".into()),
            target_id: Some(source),
            metadata: json!({ "reason": self.reason, "change": detail }),
            request_id: self.request_id.clone(),
            ip_address: self.ip_address.clone(),
        }
    }
}

async fn lock(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
    source: Uuid,
) -> StoreResult<Current> {
    sqlx::query_as::<_, Current>(
        "SELECT version, sequence, descriptor, worker_profile_id, position \
         FROM intake_sources WHERE id = $1 AND org_id = $2 FOR UPDATE",
    )
    .bind(source)
    .bind(org_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StoreError::NotFound("intake source".into()))
}

impl Store {
    /// Stop a source, or let it go on from where it was. The lease, the fence and the
    /// place stay as they are, so nothing is read again and nothing is skipped. Returns
    /// whether this changed anything: a source that is paused already stays paused for
    /// the reason it was paused for.
    pub async fn pause_intake_source(
        &self,
        org_id: Uuid,
        source: Uuid,
        paused: bool,
        by: &IntakeOperator,
    ) -> StoreResult<bool> {
        by.check()?;
        let mut tx = self.begin().await?;
        // Only whether it is paused: the configuration is not needed here, and a stored
        // descriptor this release cannot read must not stop a pause.
        let paused_now: bool = sqlx::query_scalar(
            "SELECT paused_at IS NOT NULL FROM intake_sources \
             WHERE id = $1 AND org_id = $2 FOR UPDATE",
        )
        .bind(source)
        .bind(org_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("intake source".into()))?;
        if paused_now == paused {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE intake_sources \
             SET paused_at = CASE WHEN $2 THEN clock_timestamp() END, \
                 pause_reason = CASE WHEN $2 THEN $3 END, updated_at = now() \
             WHERE id = $1",
        )
        .bind(source)
        .bind(paused)
        .bind(&by.reason)
        .execute(&mut *tx)
        .await?;
        let action = if paused {
            "intake_source.paused"
        } else {
            "intake_source.resumed"
        };
        insert_audit_log(&mut *tx, org_id, &by.entry(source, action, json!({}))).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Give a source another configuration and return its new version. `expected` is the
    /// version the change was made for; a source that changed since then is a conflict.
    ///
    /// Whoever reads the source is fenced. The place is kept, or given up with
    /// [`IntakeChange::start_over`], which leaves a gap; a change that would lose it
    /// without saying so is refused, and so is one that makes it another kind of source.
    pub async fn change_intake_source(
        &self,
        org_id: Uuid,
        source: Uuid,
        expected: i64,
        change: &IntakeChange,
        by: &IntakeOperator,
    ) -> StoreResult<i64> {
        by.check()?;
        let mut tx = self.begin().await?;
        let current = lock(&mut tx, org_id, source).await?;
        if current.version != expected {
            return Err(StoreError::Conflict(format!(
                "the source is at version {}, not {expected}",
                current.version
            )));
        }
        let before = &current.descriptor.0;
        let descriptor = change.descriptor.as_ref().unwrap_or(before);
        let profile = change
            .worker_profile_id
            .unwrap_or(current.worker_profile_id);
        if descriptor == before && profile == current.worker_profile_id && !change.start_over {
            return Err(StoreError::Invalid("nothing would change".into()));
        }
        descriptor
            .validate()
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        // What is stored was stored by these: its keys and revisions would mean
        // something else.
        if (&descriptor.kind, descriptor.records, descriptor.revisions)
            != (&before.kind, before.records, before.revisions)
        {
            return Err(StoreError::Invalid(
                "another kind, records or revisions is another source".into(),
            ));
        }
        if current.position.is_some() && !descriptor.positions && !change.start_over {
            return Err(StoreError::Invalid(
                "the source would lose its place; say that it starts over".into(),
            ));
        }
        if let Some(profile) = profile {
            let known: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM worker_profiles WHERE id = $1 AND org_id = $2)",
            )
            .bind(profile)
            .bind(org_id)
            .fetch_one(&mut *tx)
            .await?;
            if !known {
                return Err(StoreError::NotFound("worker setup".into()));
            }
        }
        let version: i64 = sqlx::query_scalar(
            r#"
            UPDATE intake_sources
            SET version = version + 1, descriptor = $2, worker_profile_id = $3,
                generation = generation + 1, holder = NULL, lease_token_id = NULL,
                lease_until = NULL,
                snapshot_id = CASE WHEN $4 THEN NULL ELSE snapshot_id END,
                position = CASE WHEN $4 THEN NULL ELSE position END,
                caught_up_at = CASE WHEN $4 THEN NULL ELSE caught_up_at END,
                updated_at = now()
            WHERE id = $1
            RETURNING version
            "#,
        )
        .bind(source)
        .bind(Json(descriptor))
        .bind(profile)
        .bind(change.start_over)
        .fetch_one(&mut *tx)
        .await?;
        if change.start_over {
            let gap = Gap {
                after: current.position.map(|position| position.0),
                reason: by.reason.clone(),
            };
            let gap = serde_json::to_string(&gap)
                .map_err(|error| StoreError::Internal(error.to_string()))?;
            sqlx::query(
                "INSERT INTO intake_gaps (source_id, sequence, gap) VALUES ($1, $2, $3::json)",
            )
            .bind(source)
            // Like a reader's gap: it belongs to the batch that comes next. What was
            // observed up to the current one says nothing about the time after it.
            .bind(current.sequence + 1)
            .bind(gap)
            .execute(&mut *tx)
            .await?;
        }
        let detail = json!({
            "version": { "from": expected, "to": version },
            "descriptor": { "from": before, "to": descriptor },
            "workerProfileId": { "from": current.worker_profile_id, "to": profile },
            "startOver": change.start_over,
        });
        insert_audit_log(
            &mut *tx,
            org_id,
            &by.entry(source, "intake_source.changed", detail),
        )
        .await?;
        tx.commit().await?;
        Ok(version)
    }

    pub async fn intake_status(&self, org_id: Uuid, source: Uuid) -> StoreResult<IntakeStatus> {
        sqlx::query_as::<_, IntakeStatus>(
            r#"
            SELECT s.version, s.kind, s.worker_profile_id, s.paused_at, s.pause_reason,
                   s.holder, s.lease_until, s.sequence, s.last_admitted_at, s.caught_up_at,
                   o.open, o.oldest_open_at, g.gaps, g.last_gap_at,
                   r.rejections, r.last_rejection_at
            FROM intake_sources s,
                LATERAL (SELECT count(*) AS open, min(opened_at) AS oldest_open_at
                         FROM intake_openings
                         WHERE source_id = s.id AND closed_at IS NULL) o,
                LATERAL (SELECT count(*) AS gaps, max(recorded_at) AS last_gap_at
                         FROM intake_gaps WHERE source_id = s.id) g,
                LATERAL (SELECT count(*) AS rejections, max(rejected_at) AS last_rejection_at
                         FROM intake_rejections WHERE source_id = s.id) r
            WHERE s.id = $1 AND s.org_id = $2
            "#,
        )
        .bind(source)
        .bind(org_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("intake source".into()))
    }
}
