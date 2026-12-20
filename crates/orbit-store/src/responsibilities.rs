//! Owned responsibilities and their versions (#738, ADR 0025).
//!
//! A responsibility has a state and a current version. A version is a row that is
//! never changed. Its cadence and the next time it is due are columns of the
//! responsibility itself, and its occurrences have a table of their own: nothing
//! of a responsibility is a row in `triggers`, where a release before this one
//! would take it for an ordinary schedule and start an ordinary run.
//!
//! The claim writes the current version into the occurrence in the transaction that
//! advances the next time.
//!
//! What the specification means is `orbit_contracts::responsibility`; this module
//! stores it as the API validated it.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use orbit_domain::new_id;

use crate::models::{Responsibility, ResponsibilityOccurrence, ResponsibilityVersion};
use crate::triggers::schedule_next_run;
use crate::{Store, StoreError, StoreResult};

/// The most missed times one claim records for one responsibility. Beyond it the
/// next time is computed from now and the rest are not made up.
pub const MAX_MISSED_TICKS: usize = 100;

/// One occurrence that waits, with the transaction that holds it. Dropped without
/// [`Store::finish_occurrence`], it waits again.
pub struct PendingOccurrence {
    tx: Transaction<'static, Postgres>,
    pub org_id: Uuid,
    pub responsibility_id: Uuid,
    pub version: i32,
    pub scheduled_at: DateTime<Utc>,
}

impl PendingOccurrence {
    /// Serialize checks on the parent. Under READ COMMITTED the separate SELECT
    /// sees any admission committed by a dispatcher we just waited for.
    pub async fn daily_limit_reached(
        &mut self,
        timezone: Option<&str>,
        limit: u32,
    ) -> StoreResult<bool> {
        let tz = orbit_domain::schedule::parse_timezone(timezone)
            .map_err(|_| StoreError::Invalid("cadence timezone".into()))?;
        sqlx::query(
            "SELECT id FROM responsibilities WHERE org_id = $1 AND id = $2 FOR NO KEY UPDATE",
        )
        .bind(self.org_id)
        .bind(self.responsibility_id)
        .fetch_one(&mut *self.tx)
        .await?;
        // Bound the index scan without assuming every local date has 24 hours.
        let instants: Vec<DateTime<Utc>> = sqlx::query_scalar(
            "SELECT scheduled_at FROM responsibility_occurrences
             WHERE org_id=$1 AND responsibility_id=$2 AND outcome='started'
               AND scheduled_at BETWEEN $3::timestamptz - interval '48 hours'
                                    AND $3::timestamptz + interval '48 hours'",
        )
        .bind(self.org_id)
        .bind(self.responsibility_id)
        .bind(self.scheduled_at)
        .fetch_all(&mut *self.tx)
        .await?;
        let day = self.scheduled_at.with_timezone(&tz).date_naive();
        Ok(instants
            .iter()
            .filter(|t| t.with_timezone(&tz).date_naive() == day)
            .count()
            >= limit as usize)
    }
}

/// What [`Store::finish_occurrence`] recorded.
#[derive(Debug, Clone)]
pub struct FinishedOccurrence {
    /// The work admitted with the occurrence.
    pub work_ids: Vec<Uuid>,
    /// Set when the responsibility had stopped by the time the occurrence was finished
    /// (`responsibility_paused`, `responsibility_retired` or `responsibility_missing`):
    /// the occurrence ended as skipped with this reason and no work was admitted.
    pub stopped: Option<&'static str>,
}

/// Work that one occurrence stands for: one piece for each resource in scope.
#[derive(Debug, Clone)]
pub struct OccurrenceWork {
    pub key: orbit_contracts::work::WorkKey,
    /// `SourceRef` and `SubjectRef` as admitted.
    pub source_ref: serde_json::Value,
    pub subject: serde_json::Value,
    pub title: String,
    pub owner_user_id: Uuid,
    /// How many attempts the work gets when this build runs it. `None` is work this
    /// build does not run: it is admitted and closed as refused in the same step.
    pub attempts: Option<i32>,
}

/// One version as the API validated it.
#[derive(Debug, Clone)]
pub struct NewResponsibilityVersion<'a> {
    pub name: &'a str,
    pub owner_user_id: Uuid,
    /// The agent that acts, or
    pub agent_id: Option<Uuid>,
    /// the team that acts. Exactly one.
    pub agent_team_id: Option<Uuid>,
    /// `(cron, timezone)` when it occurs on a schedule.
    pub cadence: Option<(&'a str, Option<&'a str>)>,
    pub spec: &'a Value,
    pub digest: &'a str,
}

impl NewResponsibilityVersion<'_> {
    fn schedule(&self) -> Option<Value> {
        self.cadence
            .map(|(cron, timezone)| json!({ "cron": cron, "timezone": timezone }))
    }
}

/// What a state change asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsibilityChange {
    Pause,
    Resume,
    Retire,
}

fn name_taken(error: sqlx::Error) -> StoreError {
    if error
        .as_database_error()
        .is_some_and(|db| db.is_unique_violation())
    {
        StoreError::Conflict("a responsibility with this name already exists".into())
    } else {
        error.into()
    }
}

async fn locked(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    id: Uuid,
) -> StoreResult<Responsibility> {
    sqlx::query_as::<_, Responsibility>(
        "SELECT * FROM responsibilities WHERE org_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(org_id)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StoreError::NotFound("responsibility".into()))
}

async fn insert_version(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    id: Uuid,
    version: i32,
    created_by: Option<Uuid>,
    new: &NewResponsibilityVersion<'_>,
) -> StoreResult<()> {
    sqlx::query(
        "INSERT INTO responsibility_versions \
             (responsibility_id, version, org_id, spec, digest, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(version)
    .bind(org_id)
    .bind(new.spec)
    .bind(new.digest)
    .bind(created_by)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// End every occurrence that still waits. Called when a responsibility stops, so that
/// nothing claimed before the stop starts after it.
///
/// An occurrence the dispatcher holds at this moment is left to it: finishing it reads
/// the state again under the responsibility's row lock and ends it with the reason.
async fn end_waiting(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    reason: &str,
) -> StoreResult<u64> {
    Ok(sqlx::query(
        "UPDATE responsibility_occurrences o \
         SET outcome = 'skipped', reason = $2, finished_at = clock_timestamp() \
         FROM (SELECT scheduled_at FROM responsibility_occurrences \
               WHERE responsibility_id = $1 AND outcome IS NULL \
               FOR UPDATE SKIP LOCKED) waiting \
         WHERE o.responsibility_id = $1 AND o.scheduled_at = waiting.scheduled_at",
    )
    .bind(id)
    .bind(reason)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}

impl Store {
    pub async fn create_responsibility(
        &self,
        org_id: Uuid,
        created_by: Option<Uuid>,
        new: &NewResponsibilityVersion<'_>,
    ) -> StoreResult<Responsibility> {
        let id = new_id();
        let cadence = new.schedule();
        let next = cadence
            .as_ref()
            .and_then(|config| schedule_next_run(config, Utc::now()));
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO responsibilities \
                 (id, org_id, name, owner_user_id, created_by, cadence, next_occurrence_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(org_id)
        .bind(new.name)
        .bind(new.owner_user_id)
        .bind(created_by)
        .bind(&cadence)
        .bind(next)
        .execute(&mut *tx)
        .await
        .map_err(name_taken)?;
        insert_version(&mut tx, org_id, id, 1, created_by, new).await?;
        tx.commit().await?;
        self.get_responsibility(org_id, id).await
    }

    pub async fn get_responsibility(&self, org_id: Uuid, id: Uuid) -> StoreResult<Responsibility> {
        sqlx::query_as::<_, Responsibility>(
            "SELECT * FROM responsibilities WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("responsibility".into()))
    }

    /// Newest first. Retired ones are part of the list: they are history.
    pub async fn list_responsibilities(&self, org_id: Uuid) -> StoreResult<Vec<Responsibility>> {
        Ok(sqlx::query_as::<_, Responsibility>(
            "SELECT * FROM responsibilities WHERE org_id = $1 ORDER BY created_at DESC, id DESC",
        )
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Newest first.
    pub async fn list_responsibility_versions(
        &self,
        org_id: Uuid,
        id: Uuid,
    ) -> StoreResult<Vec<ResponsibilityVersion>> {
        Ok(sqlx::query_as::<_, ResponsibilityVersion>(
            "SELECT responsibility_id, version, spec, digest, created_by, created_at \
             FROM responsibility_versions \
             WHERE org_id = $1 AND responsibility_id = $2 ORDER BY version DESC",
        )
        .bind(org_id)
        .bind(id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_responsibility_version(
        &self,
        org_id: Uuid,
        id: Uuid,
        version: i32,
    ) -> StoreResult<ResponsibilityVersion> {
        sqlx::query_as::<_, ResponsibilityVersion>(
            "SELECT responsibility_id, version, spec, digest, created_by, created_at \
             FROM responsibility_versions \
             WHERE org_id = $1 AND responsibility_id = $2 AND version = $3",
        )
        .bind(org_id)
        .bind(id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("responsibility version".into()))
    }

    /// Write the next version. `expected` is the version the editor read: when it is
    /// no longer the current one, nothing is written and the edit is a conflict, so
    /// two edits at once never produce a version that neither editor saw.
    ///
    /// Occurrences that were claimed keep the version they froze.
    pub async fn add_responsibility_version(
        &self,
        org_id: Uuid,
        id: Uuid,
        expected: i32,
        created_by: Option<Uuid>,
        new: &NewResponsibilityVersion<'_>,
    ) -> StoreResult<Responsibility> {
        let mut tx = self.pool.begin().await?;
        let current = locked(&mut tx, org_id, id).await?;
        if current.state == "retired" {
            return Err(StoreError::Conflict(
                "a retired responsibility takes no new version".into(),
            ));
        }
        if current.current_version != expected {
            return Err(StoreError::Conflict(format!(
                "version {expected} is no longer current; the current version is {}",
                current.current_version
            )));
        }
        let version = current.current_version + 1;
        insert_version(&mut tx, org_id, id, version, created_by, new).await?;
        // An edit that leaves the cadence alone leaves the next time alone too: a
        // time that is due and not yet claimed is not lost to an edit of the goal. It
        // then occurs with the new version. Another cadence starts from now. A paused
        // responsibility has no next time until it is resumed.
        let cadence = new.schedule();
        let next = cadence
            .as_ref()
            .and_then(|config| schedule_next_run(config, Utc::now()));
        sqlx::query(
            "UPDATE responsibilities SET name = $2, owner_user_id = $3, current_version = $4, \
                 cadence = $5, \
                 next_occurrence_at = CASE \
                     WHEN state <> 'active' OR $5::jsonb IS NULL THEN NULL \
                     WHEN cadence = $5 AND next_occurrence_at IS NOT NULL THEN next_occurrence_at \
                     ELSE $6 END, \
                 updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(new.name)
        .bind(new.owner_user_id)
        .bind(version)
        .bind(&cadence)
        .bind(next)
        .execute(&mut *tx)
        .await
        .map_err(name_taken)?;
        tx.commit().await?;
        self.get_responsibility(org_id, id).await
    }

    /// Pause, resume or retire. Returns the responsibility and how many waiting
    /// occurrences the change ended.
    ///
    /// - **Pause** stops claiming and ends what waits as `responsibility_paused`.
    /// - **Resume** starts from now: what was due while it was paused is not made up.
    /// - **Retire** is final. A retired responsibility is refused every later change,
    ///   and the database refuses the same (`responsibilities_guard`).
    ///
    /// Pausing a paused one, resuming an active one and retiring a retired one change
    /// nothing and succeed.
    pub async fn change_responsibility(
        &self,
        org_id: Uuid,
        id: Uuid,
        change: ResponsibilityChange,
    ) -> StoreResult<(Responsibility, u64)> {
        let mut tx = self.pool.begin().await?;
        let current = locked(&mut tx, org_id, id).await?;
        let state = current.state.as_str();
        let mut ended = 0;
        match (change, state) {
            (ResponsibilityChange::Pause, "paused")
            | (ResponsibilityChange::Resume, "active")
            | (ResponsibilityChange::Retire, "retired") => {}
            (_, "retired") => {
                return Err(StoreError::Conflict(
                    "a retired responsibility cannot be restarted or paused; create a new one"
                        .into(),
                ))
            }
            (ResponsibilityChange::Pause, _) => {
                sqlx::query(
                    "UPDATE responsibilities SET state = 'paused', next_occurrence_at = NULL, \
                         updated_at = now() WHERE id = $1",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                ended = end_waiting(&mut tx, id, "responsibility_paused").await?;
            }
            (ResponsibilityChange::Retire, _) => {
                sqlx::query(
                    "UPDATE responsibilities SET state = 'retired', retired_at = now(), \
                         next_occurrence_at = NULL, updated_at = now() WHERE id = $1",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                ended = end_waiting(&mut tx, id, "responsibility_retired").await?;
            }
            (ResponsibilityChange::Resume, _) => {
                let cadence: Option<Value> =
                    sqlx::query_scalar("SELECT cadence FROM responsibilities WHERE id = $1")
                        .bind(id)
                        .fetch_one(&mut *tx)
                        .await?;
                let next = cadence
                    .as_ref()
                    .and_then(|config| schedule_next_run(config, Utc::now()));
                sqlx::query(
                    "UPDATE responsibilities SET state = 'active', next_occurrence_at = $2, \
                         updated_at = now() WHERE id = $1",
                )
                .bind(id)
                .bind(next)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok((self.get_responsibility(org_id, id).await?, ended))
    }

    /// Newest first.
    pub async fn list_responsibility_occurrences(
        &self,
        org_id: Uuid,
        id: Uuid,
        limit: i64,
    ) -> StoreResult<Vec<ResponsibilityOccurrence>> {
        Ok(sqlx::query_as::<_, ResponsibilityOccurrence>(
            "SELECT responsibility_id, version, scheduled_at, outcome, reason, run_id, finished_at \
             FROM responsibility_occurrences \
             WHERE org_id = $1 AND responsibility_id = $2 \
             ORDER BY scheduled_at DESC LIMIT $3",
        )
        .bind(org_id)
        .bind(id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Claim the responsibilities that are due: write an occurrence with the version
    /// that is current now and advance the next time, in one transaction. Returns how
    /// many were claimed.
    ///
    /// The row lock is the one an edit takes, so an occurrence names the version
    /// before an edit or the one after it. A responsibility another transaction holds
    /// is skipped and found on the next tick. Safe on every replica.
    ///
    /// Times that should have occurred and did not (the API was down, the scheduler
    /// was behind) are recorded as `skipped`/`missed_tick`. Only the oldest time that
    /// came due is claimed to run, late; the later missed ones are not run.
    pub async fn claim_due_responsibilities(&self, limit: i64) -> StoreResult<u64> {
        let mut tx = self.pool.begin().await?;
        let due: Vec<(Uuid, Uuid, i32, Value, DateTime<Utc>)> = sqlx::query_as(
            "SELECT id, org_id, current_version, cadence, next_occurrence_at \
             FROM responsibilities \
             WHERE state = 'active' AND next_occurrence_at <= now() \
             ORDER BY next_occurrence_at LIMIT $1 FOR UPDATE SKIP LOCKED",
        )
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        let now = Utc::now();
        let claimed = due.len() as u64;
        for (id, org_id, version, cadence, at) in due {
            sqlx::query(
                "INSERT INTO responsibility_occurrences \
                     (responsibility_id, scheduled_at, org_id, version) \
                 VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(at)
            .bind(org_id)
            .bind(version)
            .execute(&mut *tx)
            .await?;
            let mut missed = at;
            for _ in 0..MAX_MISSED_TICKS {
                match schedule_next_run(&cadence, missed) {
                    Some(next) if next <= now => missed = next,
                    _ => break,
                }
                sqlx::query(
                    "INSERT INTO responsibility_occurrences \
                         (responsibility_id, scheduled_at, org_id, version, outcome, reason, \
                          finished_at) \
                     VALUES ($1, $2, $3, $4, 'skipped', 'missed_tick', clock_timestamp()) \
                     ON CONFLICT DO NOTHING",
                )
                .bind(id)
                .bind(missed)
                .bind(org_id)
                .bind(version)
                .execute(&mut *tx)
                .await?;
            }
            let next = schedule_next_run(&cadence, now);
            if next.is_none() {
                tracing::warn!(responsibility_id = %id, "responsibility has no next occurrence");
            }
            sqlx::query(
                "UPDATE responsibilities SET next_occurrence_at = $2, updated_at = now() \
                 WHERE id = $1",
            )
            .bind(id)
            .bind(next)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(claimed)
    }

    /// The oldest occurrence that waits and that no other dispatcher holds, locked
    /// until it is finished or dropped. `org` limits it to one organization (tests
    /// that share a database).
    pub async fn next_pending_occurrence(
        &self,
        org: Option<Uuid>,
    ) -> StoreResult<Option<PendingOccurrence>> {
        let mut tx = self.pool.begin().await?;
        let row: Option<(Uuid, Uuid, i32, DateTime<Utc>)> = sqlx::query_as(
            "SELECT org_id, responsibility_id, version, scheduled_at \
             FROM responsibility_occurrences \
             WHERE outcome IS NULL AND ($1::uuid IS NULL OR org_id = $1) \
             ORDER BY scheduled_at LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .bind(org)
        .fetch_optional(&mut *tx)
        .await?;
        Ok(row.map(
            |(org_id, responsibility_id, version, scheduled_at)| PendingOccurrence {
                tx,
                org_id,
                responsibility_id,
                version,
                scheduled_at,
            },
        ))
    }

    /// End an occurrence, with the reason, and say so in the audit log.
    ///
    /// `work` is what the occurrence stands for when every check of the
    /// responsibility passed. It is admitted to the work ledger (#739) in this
    /// transaction: the occurrence and its work are recorded together or not at all,
    /// and a replay admits nothing twice. Work this build runs is queued and the
    /// occurrence ends as started; work it does not run is settled as refused with
    /// `reason`, and an occurrence with none to run ends as skipped.
    ///
    /// The dispatcher decided without a lock, and a pause or retire that commits after
    /// it read the state passes over the occurrence it holds. So the state is read
    /// again here under the responsibility's row lock: a stop that committed first
    /// ends the occurrence as skipped with its reason and admits nothing, and one
    /// that comes later waits for this transaction.
    pub async fn finish_occurrence(
        &self,
        pending: PendingOccurrence,
        reason: &str,
        work: &[OccurrenceWork],
    ) -> StoreResult<FinishedOccurrence> {
        let mut tx = pending.tx;
        let state: Option<String> = sqlx::query_scalar(
            "SELECT state FROM responsibilities WHERE id = $1 FOR NO KEY UPDATE",
        )
        .bind(pending.responsibility_id)
        .fetch_optional(&mut *tx)
        .await?;
        let stopped = match state.as_deref() {
            Some("active") => None,
            Some("paused") => Some("responsibility_paused"),
            Some(_) => Some("responsibility_retired"),
            None => Some("responsibility_missing"),
        };
        let (reason, work) = match stopped {
            Some(stopped) => (stopped, &[][..]),
            None => (reason, work),
        };
        let started = work.iter().any(|piece| piece.attempts.is_some());
        let (outcome, action) = if started {
            ("started", "responsibility.occurrence_started")
        } else {
            ("skipped", "responsibility.occurrence_skipped")
        };
        let mut work_ids = Vec::with_capacity(work.len());
        for piece in work {
            let admitted = crate::work::admit_work_in(
                &mut tx,
                &crate::work::NewWork {
                    key: &piece.key,
                    source_ref: &piece.source_ref,
                    subject: &piece.subject,
                    title: &piece.title,
                    owner_user_id: Some(piece.owner_user_id),
                    responsibility: Some((pending.responsibility_id, pending.version)),
                    request: None,
                    max_attempts: piece.attempts.unwrap_or(1).max(1),
                    admit: match piece.attempts {
                        Some(_) => orbit_contracts::work::Admit::Queued,
                        None => orbit_contracts::work::Admit::Refused,
                    },
                    reason: piece.attempts.is_none().then_some(reason),
                },
            )
            .await?;
            work_ids.push(admitted.item().id);
        }
        sqlx::query(
            "UPDATE responsibility_occurrences \
             SET outcome = $4, reason = $3, finished_at = clock_timestamp() \
             WHERE responsibility_id = $1 AND scheduled_at = $2 AND outcome IS NULL",
        )
        .bind(pending.responsibility_id)
        .bind(pending.scheduled_at)
        .bind(if started { "work_admitted" } else { reason })
        .bind(outcome)
        .execute(&mut *tx)
        .await?;
        crate::audit::insert_audit_log(
            &mut *tx,
            pending.org_id,
            &crate::models::AuditLogEntry {
                actor_type: "system".into(),
                actor_id: None,
                actor_email: None,
                action: action.into(),
                target_type: Some("responsibility".into()),
                target_id: Some(pending.responsibility_id),
                metadata: json!({
                    "reason": if started { "work_admitted" } else { reason },
                    "scheduledAt": pending.scheduled_at,
                    "version": pending.version,
                    "workIds": work_ids,
                }),
                request_id: None,
                ip_address: None,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(FinishedOccurrence { work_ids, stopped })
    }
}
