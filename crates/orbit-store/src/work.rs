//! Work: admission, ownership, attempts and history (#739, ADR 0026).
//!
//! Which state follows which is `orbit_contracts::work::step`; nothing here decides
//! it. This module makes each step one transaction:
//!
//! - **Admission is idempotent.** The same tenant, source, resource and occurrence
//!   is the same work for all time, and a source that reports on a resource has one
//!   open piece of work for it. Both are unique indexes, so two replicas that admit
//!   at once get one row.
//! - **Ownership is fenced.** A claim, a handoff and a lost lease each move the
//!   work's generation. Every write of a holder carries the generation it was given
//!   and is refused when the work has moved on.
//! - **Every transition is a row** in `work_transitions`, written in the transaction
//!   that makes it.
//!
//! The API's work-run loop (`orbit_api::work_runs`) claims work, starts its attempts
//! and follows them to their end with these functions.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use orbit_contracts::work::{
    step, Admit, AttemptEnd, Event, Found, Outcome, Position, WorkKey, WorkState,
};
use orbit_domain::new_id;

use crate::models::{WorkAttempt, WorkItem, WorkTransition};
use crate::{Store, StoreError, StoreResult};

/// Work to admit.
#[derive(Debug, Clone)]
pub struct NewWork<'a> {
    pub key: &'a WorkKey,
    /// `SourceRef` and `SubjectRef` as admitted.
    pub source_ref: &'a Value,
    pub subject: &'a Value,
    pub title: &'a str,
    pub owner_user_id: Option<Uuid>,
    pub responsibility: Option<(Uuid, i32)>,
    /// The frozen request and its digest, for work asked for once.
    pub request: Option<(&'a Value, &'a str)>,
    pub max_attempts: i32,
    pub admit: Admit,
    /// Why it was refused, when it was.
    pub reason: Option<&'a str>,
}

/// What admission answered.
#[derive(Debug, Clone)]
pub enum Admitted {
    /// New work.
    Stored(WorkItem),
    /// This occurrence was admitted before; nothing changed.
    Duplicate(WorkItem),
    /// Another occurrence already has open work for the resource; nothing was
    /// opened.
    AlreadyOpen(WorkItem),
}

impl Admitted {
    pub fn item(&self) -> &WorkItem {
        match self {
            Self::Stored(item) | Self::Duplicate(item) | Self::AlreadyOpen(item) => item,
        }
    }

    pub fn stored(&self) -> bool {
        matches!(self, Self::Stored(_))
    }
}

/// What a holder shows with every write: the work and the generation it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fence {
    pub work_id: Uuid,
    pub generation: i64,
}

/// A claim: the work as claimed and the attempt that began.
#[derive(Debug, Clone)]
pub struct Claimed {
    pub item: WorkItem,
    pub attempt: i32,
}

impl Claimed {
    pub fn fence(&self) -> Fence {
        Fence {
            work_id: self.item.id,
            generation: self.item.generation,
        }
    }
}

/// Work under attempt, with the run the attempt started.
#[derive(Debug, Clone)]
pub struct AttemptedWork {
    pub item: WorkItem,
    pub execution_id: Option<Uuid>,
    /// The team's run the attempt started, for work whose actor is a team.
    pub team_run_id: Option<Uuid>,
}

impl AttemptedWork {
    pub fn fence(&self) -> Fence {
        Fence {
            work_id: self.item.id,
            generation: self.item.generation,
        }
    }
}

/// One delivery of a run's output, as the control plane recorded it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeliveryState {
    pub id: Uuid,
    pub output_id: Uuid,
    pub status: String,
    pub response_status: Option<i32>,
    /// When the delivery loop last wrote the record.
    pub updated_at: DateTime<Utc>,
    /// What the record itself says it belongs to.
    pub org_id: Uuid,
    pub execution_id: Option<Uuid>,
    pub team_run_id: Option<Uuid>,
}

/// A decision to keep with the end of an attempt.
#[derive(Debug, Clone, Copy)]
pub struct NewDecision<'a> {
    pub version: i16,
    pub outcome: &'a str,
    pub reason: &'a str,
    pub evaluators: &'a [String],
    pub decision: &'a serde_json::Value,
    pub contract: &'a serde_json::Value,
    pub decided_at: DateTime<Utc>,
}

/// What an attempt points at once it started something.
#[derive(Debug, Clone, Copy, Default)]
pub struct Started {
    pub execution_id: Option<Uuid>,
    pub team_run_id: Option<Uuid>,
}

pub(crate) fn position(item: &WorkItem) -> StoreResult<Position> {
    let state = WorkState::parse(&item.state)
        .ok_or_else(|| StoreError::Internal(format!("unknown work state {}", item.state)))?;
    Ok(Position {
        state,
        outcome: item.outcome.as_deref().and_then(Outcome::parse),
        attempts: item.attempts as u32,
        max_attempts: item.max_attempts as u32,
        cancel_requested: item.cancel_requested,
    })
}

fn fenced() -> StoreError {
    StoreError::Conflict(
        "the work has another holder now; this holder's writes are no longer accepted".into(),
    )
}

async fn locked(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Option<Uuid>,
    id: Uuid,
) -> StoreResult<WorkItem> {
    sqlx::query_as::<_, WorkItem>(
        "SELECT * FROM work_items WHERE id = $1 AND ($2::uuid IS NULL OR org_id = $2) FOR UPDATE",
    )
    .bind(id)
    .bind(org_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StoreError::NotFound("work".into()))
}

/// Lock the work for its holder. Refused when the generation is not the current one
/// or the work is no longer active.
async fn held(tx: &mut Transaction<'_, Postgres>, fence: Fence) -> StoreResult<WorkItem> {
    let item = locked(tx, None, fence.work_id).await?;
    if item.generation != fence.generation || item.state != "active" {
        return Err(fenced());
    }
    Ok(item)
}

async fn record(
    tx: &mut Transaction<'_, Postgres>,
    item: &WorkItem,
    from: Option<&str>,
    event: &str,
    reason: Option<&str>,
    actor: Option<&str>,
) -> StoreResult<()> {
    sqlx::query(
        "INSERT INTO work_transitions \
             (work_id, seq, org_id, from_state, to_state, event, reason, generation, actor) \
         SELECT $1, COALESCE(MAX(seq), 0) + 1, $2, $3, $4, $5, $6, $7, $8 \
         FROM work_transitions WHERE work_id = $1",
    )
    .bind(item.id)
    .bind(item.org_id)
    .bind(from)
    .bind(&item.state)
    .bind(event)
    .bind(reason)
    .bind(item.generation)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// What a transition sets besides what `step` decides.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Extra<'a> {
    /// The holder and lease of work that becomes or stays active.
    pub(crate) holder: Option<(&'a str, i64)>,
    /// When waiting work goes on.
    pub(crate) next_at: Option<DateTime<Utc>>,
    pub(crate) reason: Option<&'a str>,
    /// Said in the transition only, not kept on the work.
    pub(crate) note: Option<&'a str>,
    pub(crate) actor: Option<&'a str>,
}

/// Apply one event to locked work: ask `step`, write the row and its transition.
pub(crate) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    item: &WorkItem,
    event: Event,
    extra: Extra<'_>,
) -> StoreResult<WorkItem> {
    let next = step(&position(item)?, event)
        .map_err(|refused| StoreError::Conflict(refused.to_string()))?;
    let active = next.state == WorkState::Active;
    // A holder is kept only by work that stays active without a new one named.
    let (holder, lease_secs) = match (active, extra.holder) {
        (true, Some((holder, secs))) => (Some(holder.to_owned()), Some(secs)),
        (true, None) => (item.holder.clone(), None),
        (false, _) => (None, None),
    };
    let updated = sqlx::query_as::<_, WorkItem>(
        "UPDATE work_items SET state = $2, outcome = $3, attempts = $4, cancel_requested = $5, \
             generation = generation + $6, holder = $7, \
             lease_until = CASE WHEN $2 <> 'active' THEN NULL \
                                WHEN $8::bigint IS NULL THEN lease_until \
                                ELSE now() + make_interval(secs => $8::bigint) END, \
             next_at = CASE WHEN $2 = 'waiting' THEN $9 ELSE NULL END, \
             reason = COALESCE($10, CASE WHEN $2 = state THEN reason END), \
             settled_at = CASE WHEN $2 = 'settled' THEN clock_timestamp() END, \
             updated_at = now() \
         WHERE id = $1 RETURNING *",
    )
    .bind(item.id)
    .bind(next.state.as_str())
    .bind(next.outcome.map(Outcome::as_str))
    .bind(next.attempts as i32)
    .bind(next.cancel_requested)
    .bind(i64::from(next.fence))
    .bind(holder)
    .bind(lease_secs)
    .bind(extra.next_at)
    .bind(extra.reason)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| {
        // The only unique rule a change of state can break: work that goes back to
        // the queue while other work for its resource is open.
        let error = StoreError::from(error);
        if error.is_unique_violation() {
            StoreError::Conflict(
                "other work for the same resource is open; settle that first".into(),
            )
        } else {
            error
        }
    })?;
    record(
        tx,
        &updated,
        Some(&item.state),
        event.name(),
        extra.reason.or(extra.note),
        extra.actor,
    )
    .await?;
    Ok(updated)
}

/// End the attempt that is in flight, if there is one.
pub(crate) async fn close_attempt(
    tx: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
    result: &str,
    error: Option<&str>,
) -> StoreResult<()> {
    sqlx::query(
        "UPDATE work_attempts SET result = $2, error = $3, ended_at = clock_timestamp() \
         WHERE work_id = $1 AND result IS NULL",
    )
    .bind(work_id)
    .bind(result)
    .bind(error)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Admit inside a transaction the caller holds, so that what led to the work and
/// the work commit together.
pub async fn admit_work_in(
    tx: &mut Transaction<'_, Postgres>,
    new: &NewWork<'_>,
) -> StoreResult<Admitted> {
    let key = new.key;
    let start = new.admit.position(new.max_attempts as u32);
    // Tried again when the work that was in the way settled or was not visible yet
    // between the two statements.
    for _ in 0..5 {
        let stored = sqlx::query_as::<_, WorkItem>(
            "INSERT INTO work_items \
                 (id, org_id, source, resource, occurrence, one_open_per_resource, source_ref, \
                  subject, title, owner_user_id, responsibility_id, responsibility_version, \
                  state, outcome, reason, max_attempts, settled_at, request, request_digest) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, \
                     CASE WHEN $13 = 'settled' THEN clock_timestamp() END, $17, $18) \
             ON CONFLICT DO NOTHING RETURNING *",
        )
        .bind(new_id())
        .bind(key.tenant)
        .bind(&key.source)
        .bind(&key.resource)
        .bind(&key.occurrence)
        .bind(key.one_open_per_resource)
        .bind(new.source_ref)
        .bind(new.subject)
        .bind(new.title)
        .bind(new.owner_user_id)
        .bind(new.responsibility.map(|(id, _)| id))
        .bind(new.responsibility.map(|(_, version)| version))
        .bind(start.state.as_str())
        .bind(start.outcome.map(Outcome::as_str))
        .bind(new.reason)
        .bind(new.max_attempts)
        .bind(new.request.map(|(request, _)| request))
        .bind(new.request.map(|(_, digest)| digest))
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(item) = stored {
            record(tx, &item, None, "admit", new.reason, None).await?;
            return Ok(Admitted::Stored(item));
        }
        let same = sqlx::query_as::<_, WorkItem>(
            "SELECT * FROM work_items \
             WHERE org_id = $1 AND source = $2 AND resource = $3 AND occurrence = $4",
        )
        .bind(key.tenant)
        .bind(&key.source)
        .bind(&key.resource)
        .bind(&key.occurrence)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(item) = same {
            return Ok(Admitted::Duplicate(item));
        }
        let open = sqlx::query_as::<_, WorkItem>(
            "SELECT * FROM work_items \
             WHERE org_id = $1 AND source = $2 AND resource = $3 \
               AND one_open_per_resource AND state <> 'settled'",
        )
        .bind(key.tenant)
        .bind(&key.source)
        .bind(&key.resource)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(item) = open {
            return Ok(Admitted::AlreadyOpen(item));
        }
    }
    Err(StoreError::Conflict(
        "the work could not be admitted while other work for its resource was closing; try again"
            .into(),
    ))
}

impl Store {
    pub async fn admit_work(&self, new: &NewWork<'_>) -> StoreResult<Admitted> {
        let mut tx = self.pool.begin().await?;
        let admitted = admit_work_in(&mut tx, new).await?;
        tx.commit().await?;
        Ok(admitted)
    }

    pub async fn get_work(&self, org_id: Uuid, id: Uuid) -> StoreResult<WorkItem> {
        sqlx::query_as::<_, WorkItem>("SELECT * FROM work_items WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("work".into()))
    }

    /// Newest first, only what `access` may see. Work is shown to who answers for it, and
    /// without team isolation to everybody; the record of a queue item only to who may also
    /// see the item's team, and once that is gone only to who answers for it. Who answers
    /// for a responsibility's work is the responsibility's owner now, not who owned it when
    /// the work was admitted.
    pub async fn list_work(
        &self,
        org_id: Uuid,
        access: Option<&crate::access::ResourceAccess>,
        state: Option<&str>,
        responsibility: Option<Uuid>,
        limit: i64,
    ) -> StoreResult<Vec<WorkItem>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        Ok(sqlx::query_as::<_, WorkItem>(
            r#"
            SELECT w.* FROM work_items w
            LEFT JOIN responsibilities d ON d.org_id = w.org_id AND d.id = w.responsibility_id
            LEFT JOIN team_queue_items q ON q.org_id = w.org_id AND q.id = w.queue_item_id
            LEFT JOIN agent_teams t ON t.org_id = w.org_id AND t.id = q.team_id
            CROSS JOIN LATERAL (SELECT
                COALESCE(d.owner_user_id, t.owner_user_id, w.owner_user_id) = $3 AS answers) o
            WHERE w.org_id = $1
              AND ($2::bool
                   OR (o.answers AND t.id IS NULL)
                   OR ((o.answers OR NOT $5::bool)
                       AND (w.queue_item_id IS NULL
                            OR t.owner_user_id = $3
                            OR CASE WHEN $5::bool AND t.owner_team_id IS NOT NULL
                                 THEN t.owner_team_id = ANY($4)
                                 ELSE t.visibility = 'org'
                                      OR (t.visibility = 'team' AND t.owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = t.owner_team_id AND lm.user_id = $3 AND lm.role = 'lead') END)))
              AND ($6::text IS NULL OR w.state = $6)
              AND ($7::uuid IS NULL OR w.responsibility_id = $7)
            ORDER BY w.created_at DESC, w.id DESC LIMIT $8
            "#,
        )
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(state)
        .bind(responsibility)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Oldest first.
    pub async fn list_work_transitions(
        &self,
        org_id: Uuid,
        id: Uuid,
    ) -> StoreResult<Vec<WorkTransition>> {
        Ok(sqlx::query_as::<_, WorkTransition>(
            "SELECT work_id, seq, from_state, to_state, event, reason, generation, actor, at \
             FROM work_transitions WHERE org_id = $1 AND work_id = $2 ORDER BY seq",
        )
        .bind(org_id)
        .bind(id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Oldest first.
    pub async fn list_work_attempts(
        &self,
        org_id: Uuid,
        id: Uuid,
    ) -> StoreResult<Vec<WorkAttempt>> {
        Ok(sqlx::query_as::<_, WorkAttempt>(
            "SELECT work_id, seq, generation, holder, started_at, execution_id, team_run_id, \
                    result, error, created_at, ended_at \
             FROM work_attempts WHERE org_id = $1 AND work_id = $2 ORDER BY seq",
        )
        .bind(org_id)
        .bind(id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Take the oldest queued work nobody else is taking, and begin an attempt.
    /// `org` limits it to one organization.
    pub async fn claim_work(
        &self,
        org: Option<Uuid>,
        holder: &str,
        lease_secs: i64,
    ) -> StoreResult<Option<Claimed>> {
        let mut tx = self.pool.begin().await?;
        let queued = sqlx::query_as::<_, WorkItem>(
            "SELECT * FROM work_items \
             WHERE state = 'queued' AND attempts < max_attempts AND NOT cancel_requested \
               AND queue_item_id IS NULL \
               AND ($1::uuid IS NULL OR org_id = $1) \
             ORDER BY created_at, id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .bind(org)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(queued) = queued else {
            return Ok(None);
        };
        let item = apply(
            &mut tx,
            &queued,
            Event::Claim,
            Extra {
                holder: Some((holder, lease_secs)),
                actor: Some(holder),
                ..Extra::default()
            },
        )
        .await?;
        let attempt: i32 = sqlx::query_scalar(
            "INSERT INTO work_attempts (work_id, seq, org_id, generation, holder) \
             SELECT $1, COALESCE(MAX(seq), 0) + 1, $2, $3, $4 FROM work_attempts WHERE work_id = $1 \
             RETURNING seq",
        )
        .bind(item.id)
        .bind(item.org_id)
        .bind(item.generation)
        .bind(holder)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(Claimed { item, attempt }))
    }

    /// Extend the leases of these attempts, in one statement for all of them. A fence that
    /// no longer holds is left alone: its work was moved on. Returns how many were renewed.
    pub async fn renew_work(&self, fences: &[Fence], lease_secs: i64) -> StoreResult<u64> {
        let (ids, generations): (Vec<Uuid>, Vec<i64>) = fences
            .iter()
            .map(|fence| (fence.work_id, fence.generation))
            .unzip();
        // Locked in the order of the ids, so two replicas renewing the same work wait for
        // each other instead of deadlocking.
        Ok(sqlx::query(
            "WITH held AS ( \
                 SELECT w.id FROM work_items w \
                 JOIN unnest($1::uuid[], $2::bigint[]) AS f(id, generation) \
                   ON w.id = f.id AND w.generation = f.generation \
                 WHERE w.state = 'active' ORDER BY w.id FOR UPDATE OF w) \
             UPDATE work_items w SET lease_until = now() + make_interval(secs => $3::bigint), \
                 updated_at = now() \
             FROM held WHERE w.id = held.id",
        )
        .bind(ids)
        .bind(generations)
        .bind(lease_secs)
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    /// Record that the attempt started something. From here on a lost lease means
    /// that what was changed is not known.
    pub async fn start_work_attempt(&self, fence: Fence, started: Started) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        held(&mut tx, fence).await?;
        sqlx::query(
            "UPDATE work_attempts SET started_at = COALESCE(started_at, clock_timestamp()), \
                 execution_id = COALESCE($2, execution_id), team_run_id = COALESCE($3, team_run_id) \
             WHERE work_id = $1 AND result IS NULL",
        )
        .bind(fence.work_id)
        .bind(started.execution_id)
        .bind(started.team_run_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The attempt ended. `retry_at` is when work that will be tried again goes on.
    pub async fn end_work_attempt(
        &self,
        fence: Fence,
        end: AttemptEnd,
        error: Option<&str>,
        retry_at: Option<DateTime<Utc>>,
    ) -> StoreResult<WorkItem> {
        self.end_work_attempt_decided(fence, end, error, retry_at, None)
            .await
    }

    /// [`Self::end_work_attempt`], with the decision the end rests on. The decision
    /// and the end commit together, under the fence: there is no attempt that ended
    /// on a decision that was not kept, and no decision for an attempt that goes on.
    pub async fn end_work_attempt_decided(
        &self,
        fence: Fence,
        end: AttemptEnd,
        error: Option<&str>,
        retry_at: Option<DateTime<Utc>>,
        decided: Option<&NewDecision<'_>>,
    ) -> StoreResult<WorkItem> {
        let mut tx = self.pool.begin().await?;
        let item = held(&mut tx, fence).await?;
        if let Some(decided) = decided {
            sqlx::query(
                "INSERT INTO work_decisions \
                     (work_id, attempt_seq, org_id, version, outcome, reason, evaluators, \
                      decision, contract, decided_at) \
                 SELECT a.work_id, a.seq, $2, $3, $4, $5, $6, $7, $8, $9 \
                 FROM work_attempts a WHERE a.work_id = $1 AND a.result IS NULL",
            )
            .bind(item.id)
            .bind(item.org_id)
            .bind(decided.version)
            .bind(decided.outcome)
            .bind(decided.reason)
            .bind(decided.evaluators)
            .bind(decided.decision)
            .bind(decided.contract)
            .bind(decided.decided_at)
            .execute(&mut *tx)
            .await?;
        }
        let result = match end {
            AttemptEnd::Succeeded => "succeeded",
            AttemptEnd::Failed { .. } => "failed",
            AttemptEnd::Stopped => "stopped",
            AttemptEnd::EffectUnknown => "effect_unknown",
        };
        close_attempt(&mut tx, item.id, result, error).await?;
        let updated = apply(
            &mut tx,
            &item,
            Event::AttemptEnded(end),
            Extra {
                next_at: Some(retry_at.unwrap_or_else(Utc::now)),
                reason: error,
                actor: item.holder.as_deref(),
                ..Extra::default()
            },
        )
        .await?;
        tx.commit().await?;
        Ok(updated)
    }

    /// The holder puts the work down until `until`. It costs no attempt. Work that
    /// was cancelled is not put down: it settles as cancelled.
    pub async fn wait_work(
        &self,
        fence: Fence,
        until: DateTime<Utc>,
        reason: &str,
    ) -> StoreResult<WorkItem> {
        let mut tx = self.pool.begin().await?;
        let item = held(&mut tx, fence).await?;
        close_attempt(&mut tx, item.id, "put_down", None).await?;
        let updated = apply(
            &mut tx,
            &item,
            Event::Wait,
            Extra {
                next_at: Some(until),
                reason: Some(reason),
                actor: item.holder.as_deref(),
                ..Extra::default()
            },
        )
        .await?;
        tx.commit().await?;
        Ok(updated)
    }

    /// Give the work, with its attempt, to another holder. The old holder is fenced
    /// from this moment.
    pub async fn hand_off_work(
        &self,
        fence: Fence,
        to: &str,
        lease_secs: i64,
    ) -> StoreResult<WorkItem> {
        let mut tx = self.pool.begin().await?;
        let item = held(&mut tx, fence).await?;
        let updated = apply(
            &mut tx,
            &item,
            Event::Handoff,
            Extra {
                holder: Some((to, lease_secs)),
                actor: item.holder.as_deref(),
                note: Some(to),
                ..Extra::default()
            },
        )
        .await?;
        sqlx::query(
            "UPDATE work_attempts SET generation = $2, holder = $3 \
             WHERE work_id = $1 AND result IS NULL",
        )
        .bind(item.id)
        .bind(updated.generation)
        .bind(to)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(updated)
    }

    async fn by_operator(
        &self,
        org_id: Uuid,
        id: Uuid,
        event: Event,
        reason: Option<&str>,
        actor: Option<&str>,
    ) -> StoreResult<WorkItem> {
        let mut tx = self.pool.begin().await?;
        let item = locked(&mut tx, Some(org_id), id).await?;
        let updated = apply(
            &mut tx,
            &item,
            event,
            Extra {
                reason,
                actor,
                ..Extra::default()
            },
        )
        .await?;
        tx.commit().await?;
        Ok(updated)
    }

    /// Cancel. Work nobody holds settles at once, unless it was put down by an
    /// attempt that had started something: then it becomes uncertain. Active work
    /// keeps its holder and settles when its attempt ends; uncertain work stays
    /// uncertain.
    pub async fn cancel_work(
        &self,
        org_id: Uuid,
        id: Uuid,
        reason: Option<&str>,
        actor: Option<&str>,
    ) -> StoreResult<WorkItem> {
        let mut tx = self.pool.begin().await?;
        let item = locked(&mut tx, Some(org_id), id).await?;
        // Was it last put down by an attempt that had started something?
        let parked: bool = sqlx::query_scalar(
            "SELECT COALESCE((SELECT result = 'put_down' AND started_at IS NOT NULL \
                              FROM work_attempts WHERE work_id = $1 \
                              ORDER BY seq DESC LIMIT 1), false)",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        let updated = apply(
            &mut tx,
            &item,
            Event::Cancel { parked },
            Extra {
                reason,
                actor,
                ..Extra::default()
            },
        )
        .await?;
        tx.commit().await?;
        Ok(updated)
    }

    pub async fn block_work(&self, org_id: Uuid, id: Uuid, reason: &str) -> StoreResult<WorkItem> {
        self.by_operator(org_id, id, Event::Block, Some(reason), None)
            .await
    }

    pub async fn unblock_work(&self, org_id: Uuid, id: Uuid) -> StoreResult<WorkItem> {
        self.by_operator(org_id, id, Event::Unblock, None, None)
            .await
    }

    /// Say what the last attempt of uncertain work changed.
    pub async fn reconcile_work(
        &self,
        org_id: Uuid,
        id: Uuid,
        found: Found,
        reason: &str,
        actor: Option<&str>,
    ) -> StoreResult<WorkItem> {
        self.by_operator(org_id, id, Event::Reconciled(found), Some(reason), actor)
            .await
    }

    /// Try failed or cancelled work again, with its attempts again.
    pub async fn reopen_work(
        &self,
        org_id: Uuid,
        id: Uuid,
        actor: Option<&str>,
    ) -> StoreResult<WorkItem> {
        self.by_operator(org_id, id, Event::Reopen, None, actor)
            .await
    }

    /// Work that is being attempted and the run its attempt started, oldest lease
    /// first: what a dispatcher follows to its end. `execution_id` is `None` for an
    /// attempt that was claimed and has not started anything yet.
    pub async fn list_attempted_work(&self, limit: i64) -> StoreResult<Vec<AttemptedWork>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            #[sqlx(flatten)]
            item: WorkItem,
            attempt_execution_id: Option<Uuid>,
            attempt_team_run_id: Option<Uuid>,
        }
        let rows = sqlx::query_as::<_, Row>(
            "SELECT w.*, a.execution_id AS attempt_execution_id, \
                    a.team_run_id AS attempt_team_run_id \
             FROM work_items w \
             JOIN work_attempts a ON a.work_id = w.id AND a.result IS NULL \
             WHERE w.state = 'active' AND w.queue_item_id IS NULL \
             ORDER BY w.lease_until LIMIT $1",
        )
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| AttemptedWork {
                item: row.item,
                execution_id: row.attempt_execution_id,
                team_run_id: row.attempt_team_run_id,
            })
            .collect())
    }

    /// The decisions made for a piece of work's attempts, oldest first.
    pub async fn list_work_decisions(
        &self,
        org_id: Uuid,
        work_id: Uuid,
    ) -> StoreResult<Vec<crate::models::WorkDecision>> {
        Ok(sqlx::query_as::<_, crate::models::WorkDecision>(
            "SELECT work_id, attempt_seq, version, outcome, reason, evaluators, decision, \
                    decided_at \
             FROM work_decisions WHERE org_id = $1 AND work_id = $2 ORDER BY attempt_seq",
        )
        .bind(org_id)
        .bind(work_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// How many of the work's ended attempts started a run. One more than this
    /// numbers the run of the attempt in flight: it does not grow when a claim is
    /// given back before it started anything, and it does not start over when
    /// settled work is opened again.
    pub async fn work_runs_started(&self, work_id: Uuid) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM work_attempts \
             WHERE work_id = $1 AND result IS NOT NULL \
               AND (execution_id IS NOT NULL OR team_run_id IS NOT NULL)",
        )
        .bind(work_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Where the deliveries of one run's output stand: the status of each, for the
    /// evaluator `output_delivered.v1`. Empty when no output covers the run.
    pub async fn output_delivery_states(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<Vec<DeliveryState>> {
        Ok(sqlx::query_as::<_, DeliveryState>(
            "SELECT d.id, d.output_id, d.status, d.response_status, d.updated_at, \
                    d.org_id, d.execution_id, d.team_run_id \
             FROM output_deliveries d \
             WHERE d.org_id = $1 AND d.execution_id = $2 ORDER BY d.created_at, d.id",
        )
        .bind(org_id)
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// [`Self::output_delivery_states`] for a team's run.
    pub async fn team_output_delivery_states(
        &self,
        org_id: Uuid,
        team_run_id: Uuid,
    ) -> StoreResult<Vec<DeliveryState>> {
        Ok(sqlx::query_as::<_, DeliveryState>(
            "SELECT d.id, d.output_id, d.status, d.response_status, d.updated_at, \
                    d.org_id, d.execution_id, d.team_run_id \
             FROM output_deliveries d \
             WHERE d.org_id = $1 AND d.team_run_id = $2 ORDER BY d.created_at, d.id",
        )
        .bind(org_id)
        .bind(team_run_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Whether an enabled output delivers this team's successful runs.
    pub async fn team_output_exists(&self, org_id: Uuid, team_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM outputs o \
             WHERE o.org_id = $1 AND o.enabled AND o.team_id = $2 \
               AND 'succeeded' = ANY(o.events))",
        )
        .bind(org_id)
        .bind(team_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether an enabled output delivers this agent's successful runs. A report whose
    /// evidence is a delivery cannot be completed without one.
    pub async fn agent_output_exists(&self, org_id: Uuid, agent_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM outputs o \
             WHERE o.org_id = $1 AND o.enabled AND o.team_id IS NULL \
               AND 'succeeded' = ANY(o.events) \
               AND (cardinality(o.agent_ids) = 0 OR $2 = ANY(o.agent_ids)))",
        )
        .bind(org_id)
        .bind(agent_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The replay from PostgreSQL: [`Store::recover_lost_work`], then
    /// [`Store::queue_due_work`]. Returns how many of each. Needs no event; safe on
    /// every replica.
    pub async fn recover_work(&self, org: Option<Uuid>) -> StoreResult<(u64, u64)> {
        Ok((
            self.recover_lost_work(org, Some(&[])).await?,
            self.queue_due_work(org).await?,
        ))
    }

    /// Take back work whose holder's lease ran out. Of the attempts that started a run,
    /// not those in `except`, and none for `None`: the caller could not follow them.
    pub async fn recover_lost_work(
        &self,
        org: Option<Uuid>,
        except: Option<&[Uuid]>,
    ) -> StoreResult<u64> {
        let mut tx = self.pool.begin().await?;
        let expired = sqlx::query_as::<_, WorkItem>(
            "SELECT * FROM work_items \
             WHERE state = 'active' AND lease_until < now() AND ($1::uuid IS NULL OR org_id = $1) \
               AND queue_item_id IS NULL \
               AND (id <> ALL($2) OR NOT EXISTS (SELECT 1 FROM work_attempts a \
                    WHERE a.work_id = work_items.id AND a.result IS NULL \
                      AND a.started_at IS NOT NULL)) \
             ORDER BY lease_until LIMIT 200 FOR UPDATE SKIP LOCKED",
        )
        .bind(org)
        .bind(except)
        .fetch_all(&mut *tx)
        .await?;
        let lost = expired.len() as u64;
        for item in expired {
            let started: Option<bool> = sqlx::query_scalar(
                "SELECT started_at IS NOT NULL FROM work_attempts \
                 WHERE work_id = $1 AND result IS NULL",
            )
            .bind(item.id)
            .fetch_optional(&mut *tx)
            .await?;
            close_attempt(&mut tx, item.id, "lease_lost", None).await?;
            apply(
                &mut tx,
                &item,
                Event::LeaseLost {
                    started: started.unwrap_or(false),
                },
                Extra {
                    reason: Some("the holder's lease ran out"),
                    ..Extra::default()
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(lost)
    }

    /// Put waiting work whose time came back in the queue.
    pub async fn queue_due_work(&self, org: Option<Uuid>) -> StoreResult<u64> {
        let mut tx = self.pool.begin().await?;
        let waiting = sqlx::query_as::<_, WorkItem>(
            "SELECT * FROM work_items \
             WHERE state = 'waiting' AND next_at <= now() AND ($1::uuid IS NULL OR org_id = $1) \
               AND queue_item_id IS NULL \
             ORDER BY next_at LIMIT 200 FOR UPDATE SKIP LOCKED",
        )
        .bind(org)
        .fetch_all(&mut *tx)
        .await?;
        let due = waiting.len() as u64;
        for item in waiting {
            apply(&mut tx, &item, Event::Due, Extra::default()).await?;
        }
        tx.commit().await?;
        Ok(due)
    }
}
