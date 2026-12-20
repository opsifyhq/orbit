//! Holds on queue items and the operator resolutions that lift them (#663, #702).
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::{Store, StoreError, StoreResult};

/// An operator's decision about an attempt that wrote to its code host without
/// completing.
#[derive(Debug, Clone, Serialize, sqlx::FromRow, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamRunResolution {
    pub team_run_id: Uuid,
    #[serde(skip)]
    pub org_id: Uuid,
    #[serde(skip)]
    pub team_id: Uuid,
    pub queue_item_id: Option<Uuid>,
    /// `reconciled`: the existing change request was accepted as the delivery.
    /// `absence`: the code host held nothing of the attempt, so new work was allowed.
    /// `closed`: an operator dealt with the attempt outside ORBIT. Nothing was
    /// verified and no new work is allowed.
    pub kind: String,
    pub actor_user_id: Option<Uuid>,
    pub reason: String,
    /// What the code host showed when the decision was recorded. For `closed` this
    /// is recorded as it was, also when nothing could be read.
    pub verification: Value,
    pub outcome: Value,
    /// When the one new start an absence resolution allows was used.
    pub consumed_at: Option<DateTime<Utc>>,
    pub consumed_by_run_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

pub struct NewResolution<'a> {
    pub org_id: Uuid,
    pub team_id: Uuid,
    pub team_run_id: Uuid,
    pub queue_item_id: Option<Uuid>,
    pub kind: &'a str,
    pub actor_user_id: Uuid,
    pub reason: &'a str,
    pub verification: &'a Value,
    pub outcome: &'a Value,
}

/// Lock the queue item of a run for the rest of the transaction, so that the next
/// statement reads what a concurrent resolution of that item has committed.
async fn lock_item_of(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    team_run_id: Uuid,
) -> StoreResult<()> {
    sqlx::query("SELECT 1 FROM team_queue_items WHERE team_run_id = $1 FOR UPDATE")
        .bind(team_run_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Why a cancelled item's claim is not given up (#700). An attempt that wrote to the
/// code host and is not resolved may have left something there, so the issue stays
/// this item's until the attempt is reconciled or shown to have left nothing.
pub const CLAIM_KEPT_WHILE_HELD: &str = "The last attempt wrote to the code host and is not resolved. The issue stays with this team until the attempt is reconciled or shown to have left nothing.";

impl Store {
    /// Hold the item of `team_run_id` until that attempt is resolved. Applies to an item
    /// in any status but `succeeded`, so an item cancelled while its run was pushing is
    /// held too.
    ///
    /// The item is locked first. A resolution is recorded in a transaction that also
    /// changes the item. Without the lock, this statement could find no resolution,
    /// wait for that transaction's lock on the item, and then write over what it had
    /// just committed: a closure became a hold again, with the resolution cleared.
    pub async fn hold_team_queue_item(&self, team_run_id: Uuid, hold: &str) -> StoreResult<bool> {
        let mut tx = self.pool.begin().await?;
        lock_item_of(&mut tx, team_run_id).await?;
        // A cancelled source item says why its claim stays (#700).
        let held = sqlx::query(
            "UPDATE team_queue_items q
             SET recovery_hold = $2, held_run_id = $1, resolution = NULL, updated_at = now(),
                 release_state = CASE WHEN q.status = 'cancelled' AND q.claim_state IS NOT NULL THEN 'kept' ELSE q.release_state END,
                 release_error = CASE WHEN q.status = 'cancelled' AND q.claim_state IS NOT NULL THEN $3 ELSE q.release_error END,
                 release_next_at = CASE WHEN q.status = 'cancelled' AND q.claim_state IS NOT NULL THEN NULL ELSE q.release_next_at END
             WHERE q.team_run_id = $1 AND q.status <> 'succeeded'
               AND NOT EXISTS (SELECT 1 FROM team_run_resolutions r WHERE r.team_run_id = $1)",
        )
        .bind(team_run_id)
        .bind(hold)
        .bind(CLAIM_KEPT_WHILE_HELD)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(held.rows_affected() == 1)
    }

    /// Hold the item of a policy run from its first write to the code host on (#663,
    /// and #702 for runs bound by version 2), before the write is made. The result is
    /// decided later and may take minutes; a restart in between would not see what
    /// the run left. No effect for runs without a completion policy, which cannot be
    /// verified.
    pub async fn hold_team_queue_item_for_write(&self, team_run_id: Uuid) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        lock_item_of(&mut tx, team_run_id).await?;
        sqlx::query(
            "UPDATE team_queue_items q
             SET recovery_hold = 'write_unconfirmed', held_run_id = $1, resolution = NULL,
                 release_state = CASE WHEN q.status = 'cancelled' AND q.claim_state IS NOT NULL THEN 'kept' ELSE q.release_state END,
                 release_error = CASE WHEN q.status = 'cancelled' AND q.claim_state IS NOT NULL THEN $2 ELSE q.release_error END,
                 release_next_at = CASE WHEN q.status = 'cancelled' AND q.claim_state IS NOT NULL THEN NULL ELSE q.release_next_at END
             FROM team_runs r
             WHERE r.id = $1 AND q.team_run_id = $1 AND q.status <> 'succeeded'
               AND (r.input ? 'completionSnapshot' OR r.input ? 'deliveryBinding')
               AND q.recovery_hold IS NULL
               AND NOT EXISTS (SELECT 1 FROM team_run_resolutions s WHERE s.team_run_id = $1)",
        )
        .bind(team_run_id)
        .bind(CLAIM_KEPT_WHILE_HELD)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Lift the hold of a run whose delivery completed. A resolved attempt is not
    /// touched: its hold is already gone, or it is an operator's closure, which only
    /// a verified absence replaces.
    pub async fn release_team_queue_hold(&self, team_run_id: Uuid) -> StoreResult<()> {
        // The reason a cancelled item kept its claim no longer applies.
        sqlx::query(
            "UPDATE team_queue_items SET recovery_hold = NULL, held_run_id = NULL,
                 release_state = CASE WHEN release_error = $2 THEN NULL ELSE release_state END,
                 release_error = CASE WHEN release_error = $2 THEN NULL ELSE release_error END
             WHERE held_run_id = $1 AND recovery_hold IS NOT NULL
               AND recovery_hold <> 'operator_closed'",
        )
        .bind(team_run_id)
        .bind(CLAIM_KEPT_WHILE_HELD)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn team_run_resolution(
        &self,
        org_id: Uuid,
        team_run_id: Uuid,
    ) -> StoreResult<Option<TeamRunResolution>> {
        Ok(sqlx::query_as(
            "SELECT * FROM team_run_resolutions WHERE org_id = $1 AND team_run_id = $2",
        )
        .bind(org_id)
        .bind(team_run_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Record a resolution and change the item's hold in one transaction. One
    /// resolution per run: a second caller, or a caller whose view of the item is
    /// stale, gets a conflict and nothing changes.
    ///
    /// `reconciled` closes the item as `succeeded`. `absence` leaves its status and
    /// lifts the hold; for a queue item that is the one start it allows, so the
    /// resolution is marked used at once and cannot also unlock a direct rerun.
    /// `closed` verifies nothing, so it lifts nothing: the hold becomes
    /// `operator_closed` and every start stays refused. The one resolution that may
    /// follow a closure is an `absence`: it replaces the closure and keeps it in
    /// `outcome.closed`.
    pub async fn resolve_team_run(
        &self,
        new: &NewResolution<'_>,
    ) -> StoreResult<TeamRunResolution> {
        let mut tx = self.pool.begin().await?;
        let mut stored: Option<TeamRunResolution> = None;
        if new.kind == "absence" {
            stored = sqlx::query_as(
                "UPDATE team_run_resolutions
                 SET kind = 'absence', actor_user_id = $2, reason = $3, verification = $4,
                     outcome = $5::jsonb || jsonb_build_object('closed', jsonb_build_object(
                         'actorUserId', actor_user_id, 'reason', reason, 'at', created_at,
                         'verification', verification, 'outcome', outcome)),
                     consumed_at = CASE WHEN queue_item_id IS NOT NULL THEN now() END,
                     created_at = now()
                 WHERE team_run_id = $1 AND kind = 'closed'
                 RETURNING *",
            )
            .bind(new.team_run_id)
            .bind(new.actor_user_id)
            .bind(new.reason)
            .bind(new.verification)
            .bind(new.outcome)
            .fetch_optional(&mut *tx)
            .await?;
        }
        if stored.is_none() {
            stored = sqlx::query_as(
                "INSERT INTO team_run_resolutions
                     (team_run_id, org_id, team_id, queue_item_id, kind, actor_user_id, reason,
                      verification, outcome, consumed_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,
                         CASE WHEN $5 = 'absence' AND $4::uuid IS NOT NULL THEN now() END)
                 ON CONFLICT (team_run_id) DO NOTHING
                 RETURNING *",
            )
            .bind(new.team_run_id)
            .bind(new.org_id)
            .bind(new.team_id)
            .bind(new.queue_item_id)
            .bind(new.kind)
            .bind(new.actor_user_id)
            .bind(new.reason)
            .bind(new.verification)
            .bind(new.outcome)
            .fetch_optional(&mut *tx)
            .await?;
        }
        let Some(stored) = stored else {
            return Err(StoreError::Conflict(
                "this attempt was already resolved".into(),
            ));
        };
        if let Some(item) = new.queue_item_id {
            // A closure keeps the claim: it verifies nothing about the code host.
            let lifted = sqlx::query(
                "UPDATE team_queue_items
                 SET recovery_hold = CASE WHEN $3 = 'closed' THEN 'operator_closed' END,
                     resolution = $3, updated_at = now(),
                     status = CASE WHEN $3 = 'reconciled' THEN 'succeeded' ELSE status END,
                     error = CASE WHEN $3 = 'reconciled' THEN NULL ELSE error END,
                     team_run_id = CASE WHEN $3 = 'reconciled' THEN $2 ELSE team_run_id END,
                     release_state = CASE WHEN $3 <> 'closed' AND release_error = $4 THEN NULL ELSE release_state END,
                     release_error = CASE WHEN $3 <> 'closed' AND release_error = $4 THEN NULL ELSE release_error END
                 WHERE id = $1 AND held_run_id = $2 AND recovery_hold IS NOT NULL
                   AND (recovery_hold <> 'operator_closed' OR $3 = 'absence')
                   AND status IN ('failed', 'cancelled', 'pending')",
            )
            .bind(item)
            .bind(new.team_run_id)
            .bind(new.kind)
            .bind(CLAIM_KEPT_WHILE_HELD)
            .execute(&mut *tx)
            .await?;
            if lifted.rows_affected() != 1 {
                return Err(StoreError::Conflict(
                    "the item changed meanwhile; read its recovery view again".into(),
                ));
            }
        }
        tx.commit().await?;
        Ok(stored)
    }

    /// Use the one new start an absence resolution of a run without a queue item
    /// allows. `false` when there is none left.
    pub async fn consume_absence_resolution(&self, team_run_id: Uuid) -> StoreResult<bool> {
        let used = sqlx::query(
            "UPDATE team_run_resolutions SET consumed_at = now()
             WHERE team_run_id = $1 AND kind = 'absence' AND consumed_at IS NULL",
        )
        .bind(team_run_id)
        .execute(&self.pool)
        .await?;
        Ok(used.rows_affected() == 1)
    }

    /// The queue points to the latest attempt. Older attempts (including
    /// historical direct reruns) still name the same item in their frozen input.
    pub async fn belongs_to_completed_item(&self, run: &crate::TeamRun) -> StoreResult<bool> {
        let item = run.input["queueItemId"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok());
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM team_queue_items
             WHERE org_id = $1 AND team_id = $2 AND status = 'succeeded'
               AND (team_run_id = $3 OR id = $4))",
        )
        .bind(run.org_id)
        .bind(run.team_id)
        .bind(run.id)
        .bind(item)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether a queue item currently answers for this run: it is the item's attempt
    /// or the attempt the item is held for. A rerun of an item's earlier run is not.
    pub async fn team_run_is_queue_attempt(&self, team_run_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM team_queue_items
             WHERE team_run_id = $1 OR held_run_id = $1)",
        )
        .bind(team_run_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Give back a start that was used and then did not happen.
    pub async fn restore_absence_resolution(&self, team_run_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE team_run_resolutions SET consumed_at = NULL
             WHERE team_run_id = $1 AND kind = 'absence' AND queue_item_id IS NULL",
        )
        .bind(team_run_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Earlier and current attempts of a queue item, oldest first. A run records its
    /// item in its input, so the link survives retry and requeue. `input ? 'queueItemId'`
    /// repeats the predicate of the partial index `team_runs_queue_item`, without which
    /// the planner cannot use it.
    pub async fn team_queue_item_runs(
        &self,
        org_id: Uuid,
        item_id: Uuid,
    ) -> StoreResult<Vec<crate::TeamRun>> {
        Ok(sqlx::query_as(
            "SELECT * FROM team_runs WHERE org_id = $1 AND input ? 'queueItemId'
               AND input->>'queueItemId' = $2
             ORDER BY created_at",
        )
        .bind(org_id)
        .bind(item_id.to_string())
        .fetch_all(&self.pool)
        .await?)
    }
}
