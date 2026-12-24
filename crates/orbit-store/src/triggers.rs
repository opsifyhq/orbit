use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use orbit_domain::{new_id, TriggerSpec};

use crate::models::Trigger;
use crate::{Store, StoreError, StoreResult};

/// Next fire time for a schedule trigger config (`cron` + optional IANA `timezone`),
/// strictly after `after`. `None` when the config is invalid or never fires again.
pub fn schedule_next_run(
    config: &serde_json::Value,
    after: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let cron = config.get("cron")?.as_str()?;
    let timezone = config.get("timezone").and_then(|value| value.as_str());
    orbit_domain::next_occurrence(cron, timezone, after)
        .ok()
        .flatten()
}

/// Reconcile the spec-managed triggers for an agent with the ones declared in its spec.
///
/// Called inside the agent creation/version transaction. Only rows with `managed = true`
/// are ever touched; triggers created through `POST /api/v1/triggers` are preserved.
/// A spec trigger that is unchanged (same kind and config) keeps its row, id and firing
/// history; it is re-enabled (an edit is a fresh start) and its failure counter resets.
/// Changed or removed spec triggers are replaced or deleted. Manual executions are not
/// triggers.
pub(crate) async fn sync_agent_triggers(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    agent_id: Uuid,
    triggers: &[TriggerSpec],
) -> StoreResult<()> {
    let mut existing: Vec<(Uuid, String, serde_json::Value)> = sqlx::query_as(
        "SELECT id, kind, config FROM triggers \
         WHERE org_id = $1 AND agent_id = $2 AND managed \
         ORDER BY created_at, id FOR UPDATE",
    )
    .bind(org_id)
    .bind(agent_id)
    .fetch_all(&mut **tx)
    .await?;

    let now = Utc::now();
    for spec in triggers {
        let (kind, config) = match spec {
            TriggerSpec::Schedule {
                cron,
                timezone,
                task,
            } => (
                "schedule",
                // The task travels in the trigger config, where the scheduler reads it.
                match task
                    .as_deref()
                    .map(str::trim)
                    .filter(|task| !task.is_empty())
                {
                    Some(task) => json!({ "cron": cron, "timezone": timezone, "task": task }),
                    None => json!({ "cron": cron, "timezone": timezone }),
                },
            ),
            TriggerSpec::Webhook { secret_ref } => ("webhook", json!({ "secretRef": secret_ref })),
            TriggerSpec::Event { subject } => ("event", json!({ "subject": subject })),
            TriggerSpec::Manual => continue,
        };
        let next_run_at = if kind == "schedule" {
            schedule_next_run(&config, now)
        } else {
            None
        };

        if let Some(pos) = existing
            .iter()
            .position(|(_, k, c)| k == kind && *c == config)
        {
            let (id, _, _) = existing.remove(pos);
            sqlx::query(
                r#"
                UPDATE triggers
                SET enabled = NOT paused_by_person, consecutive_failures = 0,
                    next_run_at = CASE WHEN kind = 'schedule' AND (next_run_at IS NULL OR NOT enabled)
                                       THEN $2 ELSE next_run_at END,
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(id)
            .bind(next_run_at)
            .execute(&mut **tx)
            .await?;
            continue;
        }

        sqlx::query(
            r#"
            INSERT INTO triggers (id, org_id, agent_id, kind, enabled, config, next_run_at, managed)
            VALUES ($1, $2, $3, $4, true, $5, $6, true)
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(agent_id)
        .bind(kind)
        .bind(config)
        .bind(next_run_at)
        .execute(&mut **tx)
        .await?;
    }

    // Managed rows no longer declared by the spec.
    let stale: Vec<Uuid> = existing.into_iter().map(|(id, _, _)| id).collect();
    if !stale.is_empty() {
        sqlx::query("DELETE FROM triggers WHERE org_id = $1 AND id = ANY($2) AND managed")
            .bind(org_id)
            .bind(&stale)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Reconcile the spec-managed triggers for an agent team, mirroring agent spec sync.
/// Every kind is stored, as for an agent, but only schedules fire. The row carries the
/// team's access fields so trigger listings do not expose a private team's schedule.
pub(crate) async fn sync_team_triggers_tx(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    team_id: Uuid,
    triggers: &[TriggerSpec],
    owner_user_id: Option<Uuid>,
    owner_team_id: Option<Uuid>,
    visibility: &str,
) -> StoreResult<()> {
    let mut existing: Vec<(Uuid, String, serde_json::Value)> = sqlx::query_as(
        "SELECT id, kind, config FROM triggers          WHERE org_id = $1 AND agent_team_id = $2 AND managed          ORDER BY created_at, id FOR UPDATE",
    )
    .bind(org_id)
    .bind(team_id)
    .fetch_all(&mut **tx)
    .await?;

    let now = Utc::now();
    for spec in triggers {
        let (kind, config) = match spec {
            TriggerSpec::Schedule {
                cron,
                timezone,
                task,
            } => (
                "schedule",
                match task
                    .as_deref()
                    .map(str::trim)
                    .filter(|task| !task.is_empty())
                {
                    Some(task) => json!({ "cron": cron, "timezone": timezone, "task": task }),
                    None => json!({ "cron": cron, "timezone": timezone }),
                },
            ),
            // Stored as for an agent. Nothing fires webhook or event triggers yet, for a
            // team or an agent: only the scheduler starts runs.
            TriggerSpec::Webhook { secret_ref } => ("webhook", json!({ "secretRef": secret_ref })),
            TriggerSpec::Event { subject } => ("event", json!({ "subject": subject })),
            TriggerSpec::Manual => continue,
        };
        let next_run_at = if kind == "schedule" {
            schedule_next_run(&config, now)
        } else {
            None
        };

        if let Some(pos) = existing
            .iter()
            .position(|(_, k, c)| k == kind && *c == config)
        {
            let (id, _, _) = existing.remove(pos);
            sqlx::query(
                r#"
                UPDATE triggers
                SET enabled = NOT paused_by_person, consecutive_failures = 0,
                    owner_user_id = $2, owner_team_id = $3, visibility = $4,
                    next_run_at = CASE WHEN kind = 'schedule' AND (next_run_at IS NULL OR NOT enabled)
                                       THEN $5 ELSE next_run_at END,
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(id)
            .bind(owner_user_id)
            .bind(owner_team_id)
            .bind(visibility)
            .bind(next_run_at)
            .execute(&mut **tx)
            .await?;
            continue;
        }

        sqlx::query(
            r#"
            INSERT INTO triggers
                (id, org_id, agent_team_id, kind, enabled, config, next_run_at, managed,
                 owner_user_id, owner_team_id, visibility)
            VALUES ($1, $2, $3, $4, true, $5, $6, true, $7, $8, $9)
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(team_id)
        .bind(kind)
        .bind(config)
        .bind(next_run_at)
        .bind(owner_user_id)
        .bind(owner_team_id)
        .bind(visibility)
        .execute(&mut **tx)
        .await?;
    }

    let stale: Vec<Uuid> = existing.into_iter().map(|(id, _, _)| id).collect();
    if !stale.is_empty() {
        sqlx::query("DELETE FROM triggers WHERE org_id = $1 AND id = ANY($2) AND managed")
            .bind(org_id)
            .bind(&stale)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

impl Store {
    pub async fn sync_team_triggers(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        triggers: &[TriggerSpec],
        owner_user_id: Option<Uuid>,
        owner_team_id: Option<Uuid>,
        visibility: &str,
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        sync_team_triggers_tx(
            &mut tx,
            org_id,
            team_id,
            triggers,
            owner_user_id,
            owner_team_id,
            visibility,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Triggers the caller may see. A trigger is listed only when the caller can see
    /// both the trigger and what it runs: a spec-managed trigger carries no access of
    /// its own, so a private agent's or team's schedule (and its task) would otherwise
    /// list to everybody in the organization.
    pub async fn list_triggers(
        &self,
        org_id: Uuid,
        agent_id: Option<Uuid>,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<Vec<Trigger>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        Ok(sqlx::query_as::<_, Trigger>(
            r#"
            SELECT t.*, COALESCE(e.id, r.id) AS last_run_id, o.scheduled_at AS last_run_at,
                   COALESCE(e.status, r.status) AS last_run_status,
                   EXISTS (SELECT 1 FROM approvals p JOIN executions x ON x.id = p.execution_id
                           WHERE (x.id = e.id OR x.team_run_id = r.id)
                             AND p.status = 'pending') AS last_run_waiting_for_approval
            FROM triggers t
            LEFT JOIN agents a ON a.org_id = t.org_id AND a.id = t.agent_id
            LEFT JOIN agent_teams g ON g.org_id = t.org_id AND g.id = t.agent_team_id
            LEFT JOIN LATERAL (
                SELECT run_id, scheduled_at FROM schedule_occurrences o
                WHERE o.trigger_id = t.id AND o.outcome = 'started'
                ORDER BY o.scheduled_at DESC LIMIT 1) o ON true
            LEFT JOIN executions e ON e.org_id = t.org_id AND e.id = o.run_id
            LEFT JOIN team_runs r ON r.org_id = t.org_id AND r.id = o.run_id
            WHERE t.org_id = $1 AND ($2::uuid IS NULL OR t.agent_id = $2)
              AND ($3::bool OR (
                   (t.owner_user_id = $4
                    OR CASE WHEN $6::bool AND t.owner_team_id IS NOT NULL
                         THEN t.owner_team_id = ANY($5)
                         ELSE t.visibility = 'org'
                              OR (t.visibility = 'team' AND t.owner_team_id = ANY($5)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = t.owner_team_id AND lm.user_id = $4 AND lm.role = 'lead') END)
                   AND (t.agent_id IS NULL OR a.owner_user_id = $4
                    OR CASE WHEN $6::bool AND a.owner_team_id IS NOT NULL
                         THEN a.owner_team_id = ANY($5)
                         ELSE a.visibility = 'org'
                              OR (a.visibility = 'team' AND a.owner_team_id = ANY($5)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = a.owner_team_id AND lm.user_id = $4 AND lm.role = 'lead') END)
                   AND (t.agent_team_id IS NULL OR g.owner_user_id = $4
                    OR CASE WHEN $6::bool AND g.owner_team_id IS NOT NULL
                         THEN g.owner_team_id = ANY($5)
                         ELSE g.visibility = 'org'
                              OR (g.visibility = 'team' AND g.owner_team_id = ANY($5)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = g.owner_team_id AND lm.user_id = $4 AND lm.role = 'lead') END)))
            ORDER BY t.created_at DESC
            "#,
        )
        .bind(org_id)
        .bind(agent_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_all(&self.pool)
        .await?)
    }

    /// A team's triggers the caller may see: like [`Self::list_triggers`], the caller
    /// must be able to see the team as well as the trigger.
    pub async fn list_team_triggers(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<Vec<Trigger>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        Ok(sqlx::query_as::<_, Trigger>(
            r#"
            SELECT t.* FROM triggers t
            JOIN agent_teams g ON g.org_id = t.org_id AND g.id = t.agent_team_id
            WHERE t.org_id = $1 AND t.agent_team_id = $2
              AND ($3::bool OR (
                   (t.owner_user_id = $4
                    OR CASE WHEN $6::bool AND t.owner_team_id IS NOT NULL
                         THEN t.owner_team_id = ANY($5)
                         ELSE t.visibility = 'org'
                              OR (t.visibility = 'team' AND t.owner_team_id = ANY($5)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = t.owner_team_id AND lm.user_id = $4 AND lm.role = 'lead') END)
                   AND (g.owner_user_id = $4
                    OR CASE WHEN $6::bool AND g.owner_team_id IS NOT NULL
                         THEN g.owner_team_id = ANY($5)
                         ELSE g.visibility = 'org'
                              OR (g.visibility = 'team' AND g.owner_team_id = ANY($5)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = g.owner_team_id AND lm.user_id = $4 AND lm.role = 'lead') END)))
            ORDER BY t.created_at DESC
            "#,
        )
        .bind(org_id)
        .bind(team_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn create_team_trigger(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        kind: &str,
        config: serde_json::Value,
        enabled: bool,
    ) -> StoreResult<Trigger> {
        self.get_agent_team(org_id, team_id).await?;
        if kind != "schedule" && kind != "manual" {
            return Err(StoreError::Invalid(format!(
                "team triggers support only schedule, not '{kind}'"
            )));
        }
        let next_run_at = if kind == "schedule" {
            schedule_next_run(&config, Utc::now())
        } else {
            None
        };
        Ok(sqlx::query_as::<_, Trigger>(
            r#"
            INSERT INTO triggers (id, org_id, agent_team_id, kind, enabled, config, next_run_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(team_id)
        .bind(kind)
        .bind(enabled)
        .bind(config)
        .bind(next_run_at)
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn get_trigger(&self, org_id: Uuid, trigger_id: Uuid) -> StoreResult<Trigger> {
        sqlx::query_as::<_, Trigger>("SELECT * FROM triggers WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(trigger_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("trigger".into()))
    }

    /// Add a trigger outside of an agent version (e.g. an operator-managed webhook).
    pub async fn create_trigger(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        kind: &str,
        harness_kind: Option<&str>,
        config: serde_json::Value,
        enabled: bool,
    ) -> StoreResult<Trigger> {
        // Ensure the agent belongs to the org before creating the trigger.
        self.get_agent(org_id, agent_id).await?;
        if !matches!(kind, "schedule" | "webhook" | "event" | "manual") {
            return Err(StoreError::Invalid(format!("unknown trigger kind: {kind}")));
        }
        let next_run_at = if kind == "schedule" {
            schedule_next_run(&config, Utc::now())
        } else {
            None
        };
        Ok(sqlx::query_as::<_, Trigger>(
            r#"
            INSERT INTO triggers (id, org_id, agent_id, kind, harness_kind, enabled, config, next_run_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(agent_id)
        .bind(kind)
        .bind(harness_kind)
        .bind(enabled)
        .bind(config)
        .bind(next_run_at)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Enable or disable a trigger. Enabling a schedule trigger recomputes `next_run_at`
    /// from now (a stale past or NULL value would otherwise fire a burst or never fire)
    /// and clears the failure counter. Disabling is remembered as a person's choice, so
    /// saving the agent or team does not enable the trigger again.
    pub async fn set_trigger_enabled(
        &self,
        org_id: Uuid,
        trigger_id: Uuid,
        enabled: bool,
    ) -> StoreResult<Trigger> {
        let current = self.get_trigger(org_id, trigger_id).await?;
        let next_run_at = if enabled && current.kind == "schedule" {
            schedule_next_run(&current.config, Utc::now())
        } else {
            current.next_run_at
        };
        sqlx::query_as::<_, Trigger>(
            r#"
            UPDATE triggers
            SET enabled = $3,
                paused_by_person = NOT $3,
                next_run_at = $4,
                consecutive_failures = CASE WHEN $3 THEN 0 ELSE consecutive_failures END,
                updated_at = now()
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(trigger_id)
        .bind(enabled)
        .bind(next_run_at)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("trigger".into()))
    }

    pub async fn delete_trigger(&self, org_id: Uuid, trigger_id: Uuid) -> StoreResult<()> {
        let result = sqlx::query("DELETE FROM triggers WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(trigger_id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound("trigger".into()));
        }
        Ok(())
    }

    /// Claim due schedule triggers.
    ///
    /// The claim and the next `next_run_at` are written in one transaction, so a crash can
    /// never leave an enabled trigger with a NULL `next_run_at`: either the claim rolled
    /// back (the trigger is still due and is retried) or it committed with the next
    /// occurrence already stored. The next occurrence is computed from now, so missed runs
    /// are not replayed. `FOR UPDATE SKIP LOCKED` keeps multiple replicas from claiming
    /// the same row.
    pub async fn claim_due_triggers(&self, limit: i64) -> StoreResult<Vec<Trigger>> {
        let mut tx = self.pool.begin().await?;
        let due = sqlx::query_as::<_, Trigger>(
            r#"
            SELECT * FROM triggers
            WHERE enabled AND kind = 'schedule' AND next_run_at IS NOT NULL AND next_run_at <= now()
            ORDER BY next_run_at ASC
            LIMIT $1
            FOR UPDATE SKIP LOCKED
            "#,
        )
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let now = Utc::now();
        let mut claimed = Vec::with_capacity(due.len());
        for trigger in due {
            let next = schedule_next_run(&trigger.config, now);
            if next.is_none() {
                tracing::warn!(trigger_id = %trigger.id, "schedule trigger has no next occurrence");
            }
            sqlx::query(
                "INSERT INTO schedule_occurrences(org_id,trigger_id,scheduled_at,agent_id,team_id)
                VALUES ($1,$2,$3,$4,$5) ON CONFLICT (trigger_id,scheduled_at) DO NOTHING",
            )
            .bind(trigger.org_id)
            .bind(trigger.id)
            .bind(trigger.next_run_at)
            .bind(trigger.agent_id)
            .bind(trigger.agent_team_id)
            .execute(&mut *tx)
            .await?;
            claimed.push(
                sqlx::query_as::<_, Trigger>(
                    r#"
                    UPDATE triggers
                    SET next_run_at = $2, last_fired_at = next_run_at, updated_at = now()
                    WHERE id = $1
                    RETURNING *
                    "#,
                )
                .bind(trigger.id)
                .bind(next)
                .fetch_one(&mut *tx)
                .await?,
            );
        }
        tx.commit().await?;
        Ok(claimed)
    }

    /// Repair enabled schedule triggers stuck with `next_run_at IS NULL` (written by
    /// versions before #111 when a crash hit between claim and reschedule). Recomputes
    /// them from now; rows whose cron/timezone is invalid or never fires stay NULL.
    /// Returns the number of repaired rows. Safe to run on every replica.
    pub async fn repair_stuck_schedule_triggers(&self) -> StoreResult<u64> {
        let mut tx = self.pool.begin().await?;
        let stuck: Vec<(Uuid, serde_json::Value)> = sqlx::query_as(
            r#"
            SELECT id, config FROM triggers
            WHERE enabled AND kind = 'schedule' AND next_run_at IS NULL
            FOR UPDATE SKIP LOCKED
            "#,
        )
        .fetch_all(&mut *tx)
        .await?;
        let now = Utc::now();
        let mut repaired = 0;
        for (id, config) in stuck {
            let Some(next) = schedule_next_run(&config, now) else {
                continue;
            };
            sqlx::query(
                "UPDATE triggers SET next_run_at = $2, updated_at = now() WHERE id = $1 AND next_run_at IS NULL",
            )
            .bind(id)
            .bind(next)
            .execute(&mut *tx)
            .await?;
            repaired += 1;
        }
        tx.commit().await?;
        Ok(repaired)
    }
}

/// How long a settled schedule occurrence is kept. Its key prevents the same trigger and
/// instant from being claimed twice, which cannot happen this late: a claim always moves
/// the trigger's `next_run_at` past the present. Only the newest start of a trigger is
/// still read, as its last run (`list_triggers`), and is kept.
pub const SCHEDULE_OCCURRENCE_RETENTION_DAYS: i64 = 30;
/// Rows per delete, and deletes per retention pass.
const SCHEDULE_OCCURRENCE_PRUNE_BATCH: i64 = 5_000;
const SCHEDULE_OCCURRENCE_PRUNE_BATCHES: usize = 50;

#[derive(Debug, PartialEq)]
pub enum FireOutcome {
    Started(Uuid),
    Skipped(&'static str),
}

/// Holds a lock on one pending occurrence only. If the process dies PostgreSQL
/// releases it immediately. Other replicas can drain the rest of the batch.
pub struct PendingFire {
    tx: Transaction<'static, Postgres>,
    pub org_id: Uuid,
    pub trigger_id: Uuid,
    pub scheduled_at: DateTime<Utc>,
    pub agent_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
}

impl Store {
    pub async fn next_pending_fire(&self, org: Option<Uuid>) -> StoreResult<Option<PendingFire>> {
        let mut tx = self.pool.begin().await?;
        let row=sqlx::query_as::<_,(Uuid,Uuid,DateTime<Utc>,Option<Uuid>,Option<Uuid>)>(
            "SELECT org_id,trigger_id,scheduled_at,agent_id,team_id FROM schedule_occurrences o
             WHERE outcome IS NULL AND ($1::uuid IS NULL OR org_id=$1)
             AND NOT EXISTS (SELECT 1 FROM schedule_occurrences earlier
                WHERE earlier.trigger_id=o.trigger_id AND earlier.outcome IS NULL AND earlier.scheduled_at<o.scheduled_at)
             ORDER BY scheduled_at,trigger_id LIMIT 1 FOR UPDATE OF o SKIP LOCKED")
             .bind(org).fetch_optional(&mut *tx).await?;
        Ok(row.map(
            |(org_id, trigger_id, scheduled_at, agent_id, team_id)| PendingFire {
                tx,
                org_id,
                trigger_id,
                scheduled_at,
                agent_id,
                team_id,
            },
        ))
    }

    /// Delete settled schedule occurrences older than
    /// [`SCHEDULE_OCCURRENCE_RETENTION_DAYS`], in bounded batches. Returns how many
    /// were deleted. Called by the API's retention loop.
    pub async fn prune_schedule_occurrences(&self) -> StoreResult<u64> {
        let cutoff = Utc::now() - chrono::Duration::days(SCHEDULE_OCCURRENCE_RETENTION_DAYS);
        let mut pruned = 0;
        for _ in 0..SCHEDULE_OCCURRENCE_PRUNE_BATCHES {
            let count = self
                .prune_schedule_occurrences_before(cutoff, SCHEDULE_OCCURRENCE_PRUNE_BATCH)
                .await?;
            pruned += count;
            if count < SCHEDULE_OCCURRENCE_PRUNE_BATCH as u64 {
                break;
            }
        }
        Ok(pruned)
    }

    /// Delete up to `limit` settled schedule occurrences that finished before `cutoff`.
    /// A pending occurrence is never deleted, whatever its age: it is work not done yet.
    /// Neither is the last run of a trigger that still exists.
    pub async fn prune_schedule_occurrences_before(
        &self,
        cutoff: DateTime<Utc>,
        limit: i64,
    ) -> StoreResult<u64> {
        let result = sqlx::query(
            "WITH doomed AS (
                SELECT trigger_id, scheduled_at FROM schedule_occurrences s
                WHERE outcome IS NOT NULL AND finished_at < $1
                  AND NOT (outcome = 'started'
                           AND EXISTS (SELECT 1 FROM triggers t WHERE t.id = s.trigger_id)
                           AND NOT EXISTS (SELECT 1 FROM schedule_occurrences n
                                           WHERE n.trigger_id = s.trigger_id
                                             AND n.outcome = 'started'
                                             AND n.scheduled_at > s.scheduled_at))
                LIMIT $2
                FOR UPDATE SKIP LOCKED
            )
            DELETE FROM schedule_occurrences o USING doomed
            WHERE o.trigger_id = doomed.trigger_id AND o.scheduled_at = doomed.scheduled_at",
        )
        .bind(cutoff)
        .bind(limit)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Commit the terminal record and its failure streak or skip audit together.
    /// A failed transaction leaves the occurrence claimable again.
    pub async fn finish_fire(
        &self,
        org: Uuid,
        id: Uuid,
        pending: Option<PendingFire>,
        outcome: Option<&FireOutcome>,
    ) -> StoreResult<()> {
        let (mut tx, scheduled) = match pending {
            Some(p) => (p.tx, Some(p.scheduled_at)),
            None => (self.pool.begin().await?, None),
        };
        let (status, reason, run) = match outcome {
            Some(FireOutcome::Started(run)) => {
                sqlx::query("UPDATE triggers SET consecutive_failures=0, updated_at=now() WHERE id=$1 AND org_id=$2").bind(id).bind(org).execute(&mut *tx).await?;
                ("started", None, Some(*run))
            }
            Some(FireOutcome::Skipped(reason)) => {
                sqlx::query("INSERT INTO audit_logs (org_id,actor_type,action,target_type,target_id,metadata) VALUES ($1,'system','trigger.skipped','trigger',$2,$3)")
                .bind(org).bind(id).bind(json!({"reason":reason,"scheduledAt":scheduled})).execute(&mut *tx).await?;
                ("skipped", Some(*reason), None)
            }
            None => {
                sqlx::query("UPDATE triggers SET consecutive_failures=consecutive_failures+1, enabled=enabled AND consecutive_failures+1 < max_failures, updated_at=now() WHERE id=$1 AND org_id=$2").bind(id).bind(org).execute(&mut *tx).await?;
                ("failed", Some("start_failed"), None)
            }
        };
        if let Some(at) = scheduled {
            sqlx::query("UPDATE schedule_occurrences SET outcome=$4,reason=$5,run_id=$6,finished_at=clock_timestamp() WHERE org_id=$1 AND trigger_id=$2 AND scheduled_at=$3 AND outcome IS NULL")
            .bind(org).bind(id).bind(at).bind(status).bind(reason).bind(run).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
