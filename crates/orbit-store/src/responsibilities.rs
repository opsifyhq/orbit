//! Owned responsibilities and their versions (#738, ADR 0025).
//!
//! A responsibility has a state and a current version. A version is a row that is
//! never changed. Its cadence is an ordinary schedule trigger that names the
//! responsibility: the scheduler claims it only while the responsibility is active,
//! and writes the current version into the occurrence in the same transaction.
//!
//! What the specification means is `orbit_contracts::responsibility`; this module
//! stores it as the API validated it.

use chrono::Utc;
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use orbit_domain::new_id;

use crate::models::{Responsibility, ResponsibilityOccurrence, ResponsibilityVersion};
use crate::triggers::schedule_next_run;
use crate::{Store, StoreError, StoreResult};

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

/// A responsibility with the time its next occurrence is due. A macro and not a
/// constant: sqlx takes literal SQL only.
macro_rules! select {
    ($rest:literal) => {
        concat!(
            "SELECT r.*, t.next_run_at AS next_occurrence_at \
             FROM responsibilities r \
             LEFT JOIN triggers t ON t.id = r.trigger_id AND t.enabled ",
            $rest
        )
    };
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

/// Lock a responsibility for a change, its schedule first.
///
/// The scheduler's claim locks a schedule and then reads its responsibility. Every
/// change here takes the two in the same order, so a claim and a change that meet
/// wait for each other and never deadlock. A claim skips a schedule that is locked
/// and finds it again on its next tick.
async fn locked(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    id: Uuid,
) -> StoreResult<Responsibility> {
    sqlx::query("SELECT id FROM triggers WHERE org_id = $1 AND responsibility_id = $2 FOR UPDATE")
        .bind(org_id)
        .bind(id)
        .execute(&mut **tx)
        .await?;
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
/// An occurrence the dispatcher holds at this moment is left to it: waiting for its
/// lock here, while holding the schedule's, could deadlock with a dispatcher that
/// records a failure on the schedule. The dispatcher ends that occurrence itself.
async fn end_waiting(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    reason: &str,
) -> StoreResult<u64> {
    Ok(sqlx::query(
        "UPDATE schedule_occurrences o \
         SET outcome = 'skipped', reason = $2, finished_at = clock_timestamp() \
         FROM (SELECT trigger_id, scheduled_at FROM schedule_occurrences \
               WHERE responsibility_id = $1 AND outcome IS NULL \
               FOR UPDATE SKIP LOCKED) waiting \
         WHERE o.trigger_id = waiting.trigger_id AND o.scheduled_at = waiting.scheduled_at",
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
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO responsibilities (id, org_id, name, owner_user_id, created_by) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(org_id)
        .bind(new.name)
        .bind(new.owner_user_id)
        .bind(created_by)
        .execute(&mut *tx)
        .await
        .map_err(name_taken)?;
        insert_version(&mut tx, org_id, id, 1, created_by, new).await?;
        if let Some(config) = new.schedule() {
            let trigger_id = new_id();
            sqlx::query(
                "INSERT INTO triggers \
                     (id, org_id, agent_id, agent_team_id, kind, enabled, config, next_run_at, \
                      responsibility_id, owner_user_id) \
                 VALUES ($1, $2, $3, $4, 'schedule', true, $5, $6, $7, $8)",
            )
            .bind(trigger_id)
            .bind(org_id)
            .bind(new.agent_id)
            .bind(new.agent_team_id)
            .bind(&config)
            .bind(schedule_next_run(&config, Utc::now()))
            .bind(id)
            .bind(new.owner_user_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query("UPDATE responsibilities SET trigger_id = $2 WHERE id = $1")
                .bind(id)
                .bind(trigger_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        self.get_responsibility(org_id, id).await
    }

    pub async fn get_responsibility(&self, org_id: Uuid, id: Uuid) -> StoreResult<Responsibility> {
        sqlx::query_as::<_, Responsibility>(select!("WHERE r.org_id = $1 AND r.id = $2"))
            .bind(org_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("responsibility".into()))
    }

    /// Newest first. Retired ones are part of the list: they are history.
    pub async fn list_responsibilities(&self, org_id: Uuid) -> StoreResult<Vec<Responsibility>> {
        Ok(sqlx::query_as::<_, Responsibility>(select!(
            "WHERE r.org_id = $1 ORDER BY r.created_at DESC, r.id DESC"
        ))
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
    /// Occurrences that were claimed keep the version they froze. The schedule is
    /// replaced and its next time is computed from now.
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
        let active = current.state == "active";
        let trigger_id = match (current.trigger_id, new.schedule()) {
            (Some(trigger_id), Some(config)) => {
                let next = active
                    .then(|| schedule_next_run(&config, Utc::now()))
                    .flatten();
                // An edit that leaves the cadence alone leaves the next time alone
                // too: a time that is due and not yet claimed is not lost to an edit
                // of the goal. It then occurs with the new version.
                let updated = sqlx::query(
                    "UPDATE triggers SET agent_id = $2, agent_team_id = $3, config = $4, \
                         enabled = $5, owner_user_id = $7, \
                         next_run_at = CASE WHEN $5 AND enabled AND config = $4 \
                                             AND next_run_at IS NOT NULL \
                                            THEN next_run_at ELSE $6 END, \
                         consecutive_failures = 0, updated_at = now() \
                     WHERE id = $1 AND responsibility_id = $8",
                )
                .bind(trigger_id)
                .bind(new.agent_id)
                .bind(new.agent_team_id)
                .bind(&config)
                .bind(active)
                .bind(next)
                .bind(new.owner_user_id)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                if updated.rows_affected() == 0 {
                    // Its schedule went with the agent or team it named.
                    Some(insert_schedule(&mut tx, org_id, id, new, &config, active).await?)
                } else {
                    Some(trigger_id)
                }
            }
            (Some(trigger_id), None) => {
                sqlx::query(
                    "UPDATE triggers SET enabled = false, next_run_at = NULL, updated_at = now() \
                     WHERE id = $1 AND responsibility_id = $2",
                )
                .bind(trigger_id)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                Some(trigger_id)
            }
            (None, Some(config)) => {
                Some(insert_schedule(&mut tx, org_id, id, new, &config, active).await?)
            }
            (None, None) => None,
        };
        sqlx::query(
            "UPDATE responsibilities SET name = $2, owner_user_id = $3, current_version = $4, \
                 trigger_id = $5, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(new.name)
        .bind(new.owner_user_id)
        .bind(version)
        .bind(trigger_id)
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
                    "UPDATE responsibilities SET state = 'paused', updated_at = now() WHERE id = $1",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                stop_schedule(&mut tx, id).await?;
                ended = end_waiting(&mut tx, id, "responsibility_paused").await?;
            }
            (ResponsibilityChange::Retire, _) => {
                sqlx::query(
                    "UPDATE responsibilities SET state = 'retired', retired_at = now(), \
                         updated_at = now() WHERE id = $1",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                stop_schedule(&mut tx, id).await?;
                ended = end_waiting(&mut tx, id, "responsibility_retired").await?;
            }
            (ResponsibilityChange::Resume, _) => {
                sqlx::query(
                    "UPDATE responsibilities SET state = 'active', updated_at = now() WHERE id = $1",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                let config: Option<Value> = sqlx::query_scalar(
                    "SELECT config FROM triggers WHERE responsibility_id = $1 FOR UPDATE",
                )
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
                // Only a responsibility whose current version has a cadence runs on
                // its schedule again.
                let cadence: bool = sqlx::query_scalar(
                    "SELECT v.spec -> 'occurs' ->> 'by' = 'cadence' \
                     FROM responsibility_versions v \
                     WHERE v.responsibility_id = $1 AND v.version = $2",
                )
                .bind(id)
                .bind(current.current_version)
                .fetch_one(&mut *tx)
                .await?;
                if let Some(config) = config.filter(|_| cadence) {
                    sqlx::query(
                        "UPDATE triggers SET enabled = true, next_run_at = $2, \
                             consecutive_failures = 0, updated_at = now() \
                         WHERE responsibility_id = $1",
                    )
                    .bind(id)
                    .bind(schedule_next_run(&config, Utc::now()))
                    .execute(&mut *tx)
                    .await?;
                }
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
            "SELECT responsibility_id, responsibility_version AS version, scheduled_at, \
                    outcome, reason, run_id, finished_at \
             FROM schedule_occurrences \
             WHERE org_id = $1 AND responsibility_id = $2 \
             ORDER BY scheduled_at DESC LIMIT $3",
        )
        .bind(org_id)
        .bind(id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }
}

async fn insert_schedule(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    id: Uuid,
    new: &NewResponsibilityVersion<'_>,
    config: &Value,
    active: bool,
) -> StoreResult<Uuid> {
    // One schedule per responsibility: a disabled leftover is replaced.
    sqlx::query("DELETE FROM triggers WHERE responsibility_id = $1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    let trigger_id = new_id();
    sqlx::query(
        "INSERT INTO triggers \
             (id, org_id, agent_id, agent_team_id, kind, enabled, config, next_run_at, \
              responsibility_id, owner_user_id) \
         VALUES ($1, $2, $3, $4, 'schedule', $5, $6, $7, $8, $9)",
    )
    .bind(trigger_id)
    .bind(org_id)
    .bind(new.agent_id)
    .bind(new.agent_team_id)
    .bind(active)
    .bind(config)
    .bind(
        active
            .then(|| schedule_next_run(config, Utc::now()))
            .flatten(),
    )
    .bind(id)
    .bind(new.owner_user_id)
    .execute(&mut **tx)
    .await?;
    Ok(trigger_id)
}

async fn stop_schedule(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> StoreResult<()> {
    sqlx::query(
        "UPDATE triggers SET enabled = false, next_run_at = NULL, updated_at = now() \
         WHERE responsibility_id = $1",
    )
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
