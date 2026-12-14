//! The ledger's record of work a team's queue runs (#739, ADR 0026).
//!
//! The queue claims, starts, retries, holds and closes its items with its own
//! statements, as before. This module writes none of that. It keeps one piece of
//! work per queue item in the ledger and moves it, by the ledger's own legal
//! transitions, to where the queue says the item stands
//! (`orbit_contracts::work::queue_move`). It reads `team_queue_items`, without locking a row of it, and writes
//! only `work_items`, `work_attempts` and `work_transitions`.
//!
//! The record is marked with the item's id (`work_items.queue_item_id`). The
//! ledger's dispatcher never claims, follows or recovers marked work, and marked
//! work never rests `queued` or `waiting`, so a replica from before the mark has
//! nothing to take either.

use serde_json::{json, Value};
use uuid::Uuid;

use orbit_contracts::work::{
    queue_move, Admit, AttemptEnd, Event, OpenAttempt, QueueMove, QueueStanding, QueueView,
    WorkKey, QUEUE_WORK_ATTEMPTS,
};
use orbit_contracts::work_contract::{SourceRef, SubjectRef};

use crate::models::WorkItem;
use crate::work::{admit_work_in, apply, close_attempt, position, Admitted, Extra, NewWork};
use crate::{Store, StoreError, StoreResult};

/// The holder named on the record of work a queue runs. It is a name, not a fence:
/// the queue's own statements decide who runs an item.
pub const QUEUE_HOLDER: &str = "team-queue";
/// Marked work is not recovered by its lease. The lease is kept far ahead so that a
/// replica from before the mark does not take a running item's record for lost.
const QUEUE_LEASE_SECS: i64 = 86_400;
/// More moves than any path of `queue_move` takes (its test allows eight).
const MOVES: u32 = 12;

/// What one pass over one queue item did to its record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueueProjection {
    pub admitted: bool,
    pub moves: u32,
    /// The record is final and says something else than the queue; it was left.
    pub diverged: bool,
}

#[derive(sqlx::FromRow)]
struct QueueRow {
    org_id: Uuid,
    external_key: String,
    payload: Value,
    status: String,
    team_run_id: Option<Uuid>,
    recovery_hold: Option<String>,
    resolution: Option<String>,
    error: Option<String>,
    owner_user_id: Option<Uuid>,
}

impl QueueRow {
    fn view(&self) -> StoreResult<QueueView> {
        // A hold is set from a run's first write on, while it is still running, and
        // the queue never holds an item that succeeded. So a hold says the item is
        // held only once it is neither.
        let standing = match (self.recovery_hold.is_some(), self.status.as_str()) {
            (_, "running") => QueueStanding::Running,
            (_, "succeeded") => QueueStanding::Succeeded,
            (true, _) => QueueStanding::Held,
            (false, "pending") => QueueStanding::Pending,
            (false, "failed") => QueueStanding::Failed,
            (false, "cancelled") => QueueStanding::Cancelled,
            (false, other) => {
                return Err(StoreError::Internal(format!(
                    "unknown queue item status {other}"
                )))
            }
        };
        Ok(QueueView {
            standing,
            run: self.team_run_id,
        })
    }
}

fn short(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

impl Store {
    /// Queue items whose record is missing or says something else than the queue.
    /// Records that are final and differ are not listed: they are left as they are.
    ///
    /// One arm per standing, so that each reads a partial index and none reads the
    /// queue's history: pending items (migration 0110), running items (0065) and
    /// held items (0110) and items that ended within the hour (0110). The next arm
    /// starts from the records still open. The
    /// last one walks every record that ended as failed or cancelled, to find an
    /// item that was started again and ended between two passes; it grows with
    /// history and is asked for only now and then (`ended_too`).
    pub async fn queue_work_out_of_step(
        &self,
        limit: i64,
        ended_too: bool,
    ) -> StoreResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar(
            r#"
            (SELECT q.id FROM team_queue_items q
             LEFT JOIN work_items w ON w.queue_item_id = q.id
             WHERE q.status = 'pending' AND q.recovery_hold IS NULL
               AND NOT COALESCE(w.outcome IN ('completed', 'refused'), false)
               AND (w.id IS NULL OR w.state <> 'blocked')
             LIMIT $1)
            UNION
            (SELECT q.id FROM team_queue_items q
             LEFT JOIN work_items w ON w.queue_item_id = q.id
             WHERE q.status = 'running'
               AND NOT COALESCE(w.outcome IN ('completed', 'refused'), false)
               AND (w.id IS NULL OR w.state <> 'active'
                    OR q.team_run_id IS DISTINCT FROM (
                        SELECT a.team_run_id FROM work_attempts a
                        WHERE a.work_id = w.id AND a.result IS NULL))
             LIMIT $1)
            UNION
            (SELECT q.id FROM team_queue_items q
             LEFT JOIN work_items w ON w.queue_item_id = q.id
             WHERE q.recovery_hold IS NOT NULL AND q.status NOT IN ('running', 'succeeded')
               AND NOT COALESCE(w.outcome IN ('completed', 'refused'), false)
               AND (w.id IS NULL OR w.state <> 'uncertain')
             LIMIT $1)
            UNION
            -- Items that ended within the hour and have no record: they came and
            -- ended between two passes. Older ones (from before this version) get
            -- none.
            (SELECT q.id FROM team_queue_items q
             WHERE q.status IN ('succeeded', 'failed', 'cancelled')
               AND q.updated_at > now() - interval '1 hour'
               AND NOT EXISTS (SELECT 1 FROM work_items w WHERE w.queue_item_id = q.id)
             ORDER BY q.updated_at LIMIT $1)
            UNION
            -- Records still open whose item ended or is gone.
            (SELECT w.queue_item_id FROM work_items w
             LEFT JOIN team_queue_items q ON q.id = w.queue_item_id
             WHERE w.queue_item_id IS NOT NULL AND w.state <> 'settled'
               AND ((q.id IS NULL AND w.state <> 'uncertain')
                 OR q.status = 'succeeded'
                 OR (q.recovery_hold IS NULL AND q.status IN ('failed', 'cancelled')))
             LIMIT $1)
            UNION
            (SELECT q.id FROM work_items w
             JOIN team_queue_items q ON q.id = w.queue_item_id
             WHERE $2 AND w.queue_item_id IS NOT NULL AND w.outcome IN ('failed', 'cancelled')
               AND (q.status = 'succeeded'
                    OR (q.recovery_hold IS NULL AND q.status IN ('failed', 'cancelled')))
               AND w.outcome <> CASE q.status WHEN 'succeeded' THEN 'completed' ELSE q.status END
             LIMIT $1)
            "#,
        )
        .bind(limit.clamp(1, 1000))
        .bind(ended_too)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Bring the record of one queue item in step with the item, admitting it when an
    /// open item has none. One transaction: nobody sees the record between two moves.
    /// An item that ended before it had a record gets none.
    pub async fn project_queue_work(&self, item_id: Uuid) -> StoreResult<QueueProjection> {
        let mut done = QueueProjection::default();
        let mut tx = self.pool.begin().await?;
        let queue = sqlx::query_as::<_, QueueRow>(
            "SELECT q.org_id, q.external_key, q.payload, q.status, q.team_run_id, \
                    q.recovery_hold, q.resolution, q.error, t.owner_user_id \
             FROM team_queue_items q JOIN agent_teams t ON t.id = q.team_id \
             WHERE q.id = $1",
        )
        .bind(item_id)
        .fetch_optional(&mut *tx)
        .await?;
        let view = match &queue {
            Some(queue) => queue.view()?,
            None => QueueView {
                standing: QueueStanding::Gone,
                run: None,
            },
        };
        let found = sqlx::query_as::<_, WorkItem>(
            "SELECT * FROM work_items WHERE queue_item_id = $1 FOR UPDATE",
        )
        .bind(item_id)
        .fetch_optional(&mut *tx)
        .await?;
        let mut work = match (found, &queue) {
            (Some(work), _) => work,
            (None, None) => return Ok(done),
            (None, Some(queue)) => {
                let source = SourceRef::Queue {
                    item: item_id,
                    external_key: queue.external_key.clone(),
                };
                let subject = SubjectRef::None {};
                let key = WorkKey::of(queue.org_id, &source, &subject, None)
                    .map_err(|refusal| StoreError::Internal(refusal.to_string()))?;
                let title = queue
                    .payload
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or(&queue.external_key);
                let admitted = admit_work_in(
                    &mut tx,
                    &NewWork {
                        key: &key,
                        source_ref: &json!(source),
                        subject: &json!(subject),
                        title: &short(title, 200),
                        owner_user_id: queue.owner_user_id,
                        responsibility: None,
                        request: None,
                        max_attempts: QUEUE_WORK_ATTEMPTS as i32,
                        admit: Admit::Queued,
                        reason: None,
                    },
                )
                .await?;
                let (Admitted::Stored(item) | Admitted::Duplicate(item)) = admitted else {
                    return Err(StoreError::Internal(
                        "a queue item's work was refused as open elsewhere".into(),
                    ));
                };
                done.admitted = true;
                sqlx::query_as::<_, WorkItem>(
                    "UPDATE work_items SET queue_item_id = $2 WHERE id = $1 RETURNING *",
                )
                .bind(item.id)
                .bind(item_id)
                .fetch_one(&mut *tx)
                .await?
            }
        };
        let said = queue.as_ref().and_then(|queue| queue.error.as_deref());
        let resolved = queue
            .as_ref()
            .and_then(|queue| queue.resolution.as_deref())
            .map(|resolution| format!("the queue's hold was resolved: {resolution}"));
        while done.moves < MOVES {
            let attempt: Option<Option<Uuid>> = sqlx::query_scalar(
                "SELECT team_run_id FROM work_attempts WHERE work_id = $1 AND result IS NULL",
            )
            .bind(work.id)
            .fetch_optional(&mut *tx)
            .await?;
            let next = queue_move(
                &position(&work)?,
                attempt.map(|run| OpenAttempt { run }),
                view,
            );
            let event = match next {
                None => break,
                Some(QueueMove::Diverged) => {
                    done.diverged = true;
                    break;
                }
                Some(QueueMove::Start(run)) => {
                    sqlx::query(
                        "UPDATE work_attempts \
                         SET started_at = COALESCE(started_at, clock_timestamp()), team_run_id = $2 \
                         WHERE work_id = $1 AND result IS NULL",
                    )
                    .bind(work.id)
                    .bind(run)
                    .execute(&mut *tx)
                    .await?;
                    done.moves += 1;
                    continue;
                }
                Some(QueueMove::Event(event)) => event,
            };
            let gone = view.standing == QueueStanding::Gone;
            let reason: Option<String> = match event {
                Event::Block => Some("waits in its team's queue".into()),
                Event::AttemptEnded(end) => {
                    let result = match end {
                        AttemptEnd::Succeeded => "succeeded",
                        AttemptEnd::Failed { .. } => "failed",
                        AttemptEnd::Stopped => "stopped",
                        AttemptEnd::EffectUnknown => "effect_unknown",
                    };
                    let why = match end {
                        AttemptEnd::Succeeded => None,
                        AttemptEnd::EffectUnknown => Some(
                            "the queue holds the item: what its last attempt wrote is not resolved"
                                .to_owned(),
                        ),
                        _ if gone => Some("its queue item was removed".to_owned()),
                        _ => said.map(|said| short(said, 500)),
                    };
                    close_attempt(&mut tx, work.id, result, why.as_deref()).await?;
                    why
                }
                Event::Cancel { .. } if gone => Some("its queue item was removed".into()),
                Event::Cancel { .. } => Some("cancelled in its team's queue".into()),
                Event::Reconciled(_) => resolved
                    .clone()
                    .or_else(|| Some("the queue released its hold".into())),
                _ => None,
            };
            let claim = event == Event::Claim;
            work = apply(
                &mut tx,
                &work,
                event,
                Extra {
                    holder: claim.then_some((QUEUE_HOLDER, QUEUE_LEASE_SECS)),
                    reason: reason.as_deref(),
                    note: Some("following its team's queue"),
                    actor: Some(QUEUE_HOLDER),
                    ..Extra::default()
                },
            )
            .await?;
            if claim {
                sqlx::query(
                    "INSERT INTO work_attempts (work_id, seq, org_id, generation, holder) \
                     SELECT $1, COALESCE(MAX(seq), 0) + 1, $2, $3, $4 \
                     FROM work_attempts WHERE work_id = $1",
                )
                .bind(work.id)
                .bind(work.org_id)
                .bind(work.generation)
                .bind(QUEUE_HOLDER)
                .execute(&mut *tx)
                .await?;
            }
            done.moves += 1;
        }
        tx.commit().await?;
        Ok(done)
    }

    /// Keep the lease of every running item's record far ahead. See
    /// [`QUEUE_LEASE_SECS`]: only a replica from before the mark reads it.
    pub async fn renew_queue_work(&self) -> StoreResult<u64> {
        Ok(sqlx::query(
            "UPDATE work_items SET lease_until = now() + make_interval(secs => $1::bigint) \
             WHERE queue_item_id IS NOT NULL AND state = 'active' \
               AND lease_until < now() + make_interval(secs => $1::bigint / 2)",
        )
        .bind(QUEUE_LEASE_SECS)
        .execute(&self.pool)
        .await?
        .rows_affected())
    }
}
