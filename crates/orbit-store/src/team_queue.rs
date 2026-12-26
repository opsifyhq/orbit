//! Durable Agent Team work queue.

use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

use crate::{Store, StoreError, StoreResult};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamQueueItem {
    pub id: Uuid,
    pub org_id: Uuid,
    pub team_id: Uuid,
    pub external_key: String,
    pub repository: Option<String>,
    pub payload: Value,
    pub status: String,
    pub team_run_id: Option<Uuid>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub attempts: i32,
    pub max_attempts: i32,
    /// Delivery result of the last attempt under a completion policy (#658).
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<orbit_domain::completion::Delivery>)]
    pub delivery: Option<String>,
    /// Why new work is held until an operator resolves the last attempt (#663).
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<orbit_domain::recovery::RecoveryHold>)]
    pub recovery_hold: Option<String>,
    /// The attempt the hold, or the last resolution, is about.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_run_id: Option<Uuid>,
    /// How that attempt was resolved: `reconciled`, `absence` or `closed`.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    /// Whether the source issue shows the outcome yet (#662). Separate from delivery.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<orbit_contracts::issue_sync::SyncState>)]
    pub sync_state: Option<String>,
    /// What an operator can safely do next for that result.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<orbit_domain::completion::NextAction>)]
    pub next_action: Option<String>,
    /// The claim at the work source (#661): `claiming` (the label write is not
    /// confirmed), `claimed`, or `ambiguous` (an operator must decide). Absent for
    /// items without a source claim. Only absent and `claimed` items can start.
    pub claim_state: Option<String>,
    /// Failed attempts to confirm the claim.
    pub claim_attempts: i32,
    /// When the claim is checked again.
    pub claim_next_at: Option<DateTime<Utc>>,
    /// Why the claim is not confirmed.
    pub claim_error: Option<String>,
    /// The connection the item was claimed through.
    pub source_connection_id: Option<Uuid>,
    /// Giving up the claim label of an item that was cancelled before it ran (#700):
    /// `pending`, `released` (the label is off, or was never on) or `kept` (the label
    /// stays; `releaseError` says why). Absent when there was nothing to give up.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_state: Option<String>,
    /// The claim label on the issue is this item's to remove: its write was confirmed
    /// and neither a release nor a run has taken the label over since. Internal.
    #[sqlx(default)]
    #[serde(skip)]
    pub claim_held: bool,
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_error: Option<String>,
}

/// Minutes between attempts to remove a claim label after a cancellation. After the
/// last one the label is `kept` and the operator is told.
pub const RELEASE_BACKOFF_MINUTES: [i32; 4] = [1, 5, 30, 120];

/// Minutes between attempts to confirm a source claim. After the last one the claim
/// becomes `ambiguous`.
pub const CLAIM_BACKOFF_MINUTES: [i32; 4] = [1, 5, 30, 120];

/// Result of [`Store::enqueue_source_item`].
#[derive(Debug)]
pub enum SourceEnqueue {
    /// Stored with claim state `claiming`. The caller now writes the claim.
    Stored(Box<TeamQueueItem>),
    /// This team already has an item for the key.
    AlreadyQueued,
    /// Another team holds an unfinished item for the same connection and key.
    OwnedElsewhere,
    /// An item reached through another address holds the issue of the instance that
    /// reports the same address of its own (#700). Nothing was stored.
    OwnedThroughAnotherAddress,
}

/// Where the item that holds a piece of work was reached (see
/// [`Store::source_work_holder`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceHolder {
    /// Under the same owner key: the same address of the instance.
    SameAddress,
    /// Under another owner key with the same declared key: another address of the
    /// instance that reports the same address of its own.
    OtherAddress,
}

/// How long an outcome lease lasts when its holder never releases it.
pub const OUTCOME_LEASE_SECS: i64 = 60;

/// A manual queue item to insert (see [`Store::enqueue_team_items`]).
pub struct NewQueueItem<'a> {
    pub external_key: &'a str,
    pub repository: Option<&'a str>,
    pub payload: &'a Value,
}

/// Facts from the entire team run, including steps before the final summary.
#[derive(Default, sqlx::FromRow)]
pub struct GithubQueueEvidence {
    pub rejected: Option<String>,
    // A worker predating pullUrl still confirmed a PR.
    pub pulls: Vec<Option<String>>,
}

impl Store {
    /// Some(false) means all attempted writes were acknowledged. Even then a
    /// failed run must not repeat a push or PR creation on automatic retry.
    pub async fn github_write_uncertain(&self, run: Uuid) -> StoreResult<Option<bool>> {
        github_write_state(&self.pool, run).await
    }

    pub async fn github_queue_evidence(&self, run: Uuid) -> StoreResult<GithubQueueEvidence> {
        Ok(sqlx::query_as(
            r#"SELECT (
                SELECT lower(a.requested_action->>'capability')
                FROM approvals a JOIN executions e ON e.id=a.execution_id
                WHERE e.team_run_id=$1 AND a.status='rejected'
                  AND ((a.requested_action->>'connector'='github'
                        AND a.requested_action->>'capability' IN ('repo.commit','repo.push','pulls.create','repo.deliver'))
                    OR (a.requested_action->>'connector'='harness'
                        AND lower(a.requested_action->>'capability') IN ('bash','shell','edit','write','apply_patch')))
                ORDER BY a.created_at DESC, a.id DESC LIMIT 1
            ) AS rejected, ARRAY(
                SELECT receipt.data->>'pullUrl'
                FROM executions e JOIN execution_events receipt ON receipt.execution_id=e.id
                WHERE e.team_run_id=$1 AND receipt.kind='tool_call' AND receipt.message=$3
                  AND receipt.data->>'capability'='pulls.create'
                  AND EXISTS (
                      SELECT FROM execution_events intent
                      WHERE intent.execution_id=e.id AND intent.kind='tool_call' AND intent.message=$2
                        AND intent.seq<receipt.seq AND intent.data->>'capability'='pulls.create'
                        AND intent.data->>'writeId'=receipt.data->>'writeId')
                ORDER BY e.created_at, e.id, receipt.seq
            ) AS pulls
            FROM team_queue_items q WHERE q.team_run_id=$1"#,
        )
        .bind(run)
        .bind(orbit_contracts::GITHUB_WRITE_START)
        .bind(orbit_contracts::GITHUB_WRITE_OK)
        .fetch_optional(&self.pool)
        .await?.unwrap_or_default())
    }

    /// The newest `limit` items, oldest first. With `before`, the newest items created
    /// before that item, so older items stay reachable page by page (#432).
    pub async fn list_team_queue(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        limit: i64,
        before: Option<Uuid>,
    ) -> StoreResult<Vec<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            SELECT * FROM (
                SELECT * FROM team_queue_items
                WHERE org_id = $1 AND team_id = $2
                  AND ($4::uuid IS NULL OR (created_at, id) < (
                      SELECT created_at, id FROM team_queue_items
                      WHERE id = $4 AND team_id = $2
                  ))
                ORDER BY created_at DESC, id DESC
                LIMIT $3
            ) recent
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .bind(org_id)
        .bind(team_id)
        .bind(limit.clamp(1, 1000))
        .bind(before)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Insert manual queue items in one transaction: all or nothing. An item whose key is
    /// already queued is returned unchanged (payload and timestamps kept) with
    /// `created = false` (#432).
    pub async fn enqueue_team_items(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        items: &[NewQueueItem<'_>],
    ) -> StoreResult<Vec<(TeamQueueItem, bool)>> {
        let mut tx = self.pool.begin().await?;
        let mut stored = Vec::with_capacity(items.len());
        for item in items {
            let inserted = sqlx::query_as::<_, TeamQueueItem>(
                r#"
                INSERT INTO team_queue_items (id, org_id, team_id, external_key, repository, payload)
                VALUES ($1, $2, $3, $4, $5, $6)
                ON CONFLICT (team_id, external_key) DO NOTHING
                RETURNING *
                "#,
            )
            .bind(orbit_domain::new_id())
            .bind(org_id)
            .bind(team_id)
            .bind(item.external_key)
            .bind(item.repository)
            .bind(item.payload)
            .fetch_optional(&mut *tx)
            .await?;
            match inserted {
                Some(row) => stored.push((row, true)),
                None => {
                    let existing = sqlx::query_as::<_, TeamQueueItem>(
                        "SELECT * FROM team_queue_items WHERE team_id = $1 AND external_key = $2",
                    )
                    .bind(team_id)
                    .bind(item.external_key)
                    .fetch_one(&mut *tx)
                    .await?;
                    stored.push((existing, false));
                }
            }
        }
        tx.commit().await?;
        Ok(stored)
    }

    /// Oldest pending items first; what the auto-run loop needs. Items whose source
    /// claim is not confirmed are left out (#661).
    pub async fn list_pending_team_queue(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        limit: i64,
    ) -> StoreResult<Vec<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            SELECT * FROM team_queue_items
            WHERE org_id = $1 AND team_id = $2 AND status = 'pending'
              AND (claim_state IS NULL OR claim_state = 'claimed')
            ORDER BY created_at ASC, id ASC
            LIMIT $3
            "#,
        )
        .bind(org_id)
        .bind(team_id)
        .bind(limit.clamp(1, 1000))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Insert a work-source item only when the dedupe key is not already present.
    /// Returns `None` when the item already exists, so callers can skip cleanly.
    #[allow(clippy::too_many_arguments)]
    pub async fn try_enqueue_team_item(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        external_key: &str,
        repository: Option<&str>,
        payload: &Value,
        max_attempts: i32,
    ) -> StoreResult<Option<TeamQueueItem>> {
        sqlx::query_as::<_, TeamQueueItem>(
            r#"
            INSERT INTO team_queue_items
                (id, org_id, team_id, external_key, repository, payload, max_attempts)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            ON CONFLICT (team_id, external_key) DO NOTHING
            RETURNING *
            "#,
        )
        .bind(orbit_domain::new_id())
        .bind(org_id)
        .bind(team_id)
        .bind(external_key)
        .bind(repository)
        .bind(payload)
        .bind(max_attempts)
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    /// Store an item found at a work source, with its claim still to be written
    /// (`claiming`). Nothing is stored when this team already has the key, or when
    /// another team of the organization holds an unfinished source item for the same
    /// issue: under `owner_key` whatever connection reached it (#700), and under the
    /// same connection and key for items stored before owner keys existed (#661).
    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_source_item(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        connection_id: Uuid,
        external_key: &str,
        owner_key: &str,
        repository: Option<&str>,
        payload: &Value,
        max_attempts: i32,
    ) -> StoreResult<SourceEnqueue> {
        self.enqueue_source_item_declared(
            org_id,
            team_id,
            connection_id,
            external_key,
            owner_key,
            None,
            repository,
            payload,
            max_attempts,
        )
        .await
    }

    /// [`Self::enqueue_source_item`] with the key that names the instance by the
    /// address it reports itself (#700). An item that holds the same declared key
    /// under another owner key is the same issue reached through another address of
    /// one instance: nothing is stored.
    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_source_item_declared(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        connection_id: Uuid,
        external_key: &str,
        owner_key: &str,
        declared_key: Option<&str>,
        repository: Option<&str>,
        payload: &Value,
        max_attempts: i32,
    ) -> StoreResult<SourceEnqueue> {
        // No conflict target: the per-team key and both owner indexes count.
        let stored = sqlx::query_as::<_, TeamQueueItem>(
            r#"
            INSERT INTO team_queue_items
                (id, org_id, team_id, external_key, repository, payload, max_attempts,
                 claim_state, source_connection_id, owner_key, declared_key)
            SELECT $1, $2, $3, $4, $5, $6, $7, 'claiming', $8, $9, $10
            -- An item that is no longer unfinished still owns the issue while its last
            -- attempt's write is not resolved (#700). The owner index does not cover
            -- it, so it is looked for here.
            WHERE NOT EXISTS (
                SELECT 1 FROM team_queue_items held
                WHERE (held.owner_key = $9 OR held.declared_key = $10)
                  AND held.claim_state IS NOT NULL
                  AND held.recovery_hold IS NOT NULL)
            ON CONFLICT DO NOTHING
            RETURNING *
            "#,
        )
        .bind(orbit_domain::new_id())
        .bind(org_id)
        .bind(team_id)
        .bind(external_key)
        .bind(repository)
        .bind(payload)
        .bind(max_attempts)
        .bind(connection_id)
        .bind(owner_key)
        .bind(declared_key)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(item) = stored {
            return Ok(SourceEnqueue::Stored(Box::new(item)));
        }
        let own: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM team_queue_items WHERE team_id = $1 AND external_key = $2)",
        )
        .bind(team_id)
        .bind(external_key)
        .fetch_one(&self.pool)
        .await?;
        if own {
            return Ok(SourceEnqueue::AlreadyQueued);
        }
        // The holder ended in between: nothing to report, the next poll stores it.
        Ok(
            match self.source_work_holder(owner_key, declared_key).await? {
                Some(SourceHolder::OtherAddress) => SourceEnqueue::OwnedThroughAnotherAddress,
                Some(SourceHolder::SameAddress) | None => SourceEnqueue::OwnedElsewhere,
            },
        )
    }

    /// Which item of this organization holds the work, if any: one under this owner
    /// key (the same address), or one under another owner key with this declared key
    /// (the same instance through another address, #700). The same address wins when
    /// both exist.
    pub async fn source_work_holder(
        &self,
        owner_key: &str,
        declared_key: Option<&str>,
    ) -> StoreResult<Option<SourceHolder>> {
        let same: Option<bool> = sqlx::query_scalar(
            "SELECT owner_key IS NOT DISTINCT FROM $1 FROM team_queue_items
             WHERE (owner_key = $1 OR declared_key = $2)
               AND claim_state IS NOT NULL
               AND (status IN ('pending', 'running', 'failed') OR recovery_hold IS NOT NULL)
             ORDER BY 1 DESC LIMIT 1",
        )
        .bind(owner_key)
        .bind(declared_key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(same.map(|same| {
            if same {
                SourceHolder::SameAddress
            } else {
                SourceHolder::OtherAddress
            }
        }))
    }

    /// Whether a source item of this organization holds the work: an unfinished one,
    /// or one whose last attempt wrote to the code host and is not resolved, whatever
    /// its status (#700). The key names the organization, so another organization's
    /// items never match.
    pub async fn source_work_is_held(&self, owner_key: &str) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM team_queue_items WHERE owner_key = $1
               AND claim_state IS NOT NULL
               AND (status IN ('pending', 'running', 'failed') OR recovery_hold IS NOT NULL))",
        )
        .bind(owner_key)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether another unfinished source item holds the work this item held. Its
    /// claim label is then the other item's, not this one's to remove.
    pub async fn source_work_passed_on(&self, item_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM team_queue_items mine
               JOIN team_queue_items other ON other.owner_key = mine.owner_key
              WHERE mine.id = $1 AND other.id <> mine.id AND other.claim_state IS NOT NULL
                AND (other.status IN ('pending', 'running', 'failed')
                     OR other.recovery_hold IS NOT NULL))",
        )
        .bind(item_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Cancelled items of a team whose claim label is still to be given up.
    pub async fn due_claim_releases(
        &self,
        team_id: Uuid,
        limit: i64,
    ) -> StoreResult<Vec<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            SELECT * FROM team_queue_items
            WHERE team_id = $1 AND status = 'cancelled' AND release_state = 'pending'
              AND (release_next_at IS NULL OR release_next_at <= now())
            ORDER BY updated_at ASC, id ASC
            LIMIT $2
            "#,
        )
        .bind(team_id)
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?)
    }

    /// The release ended: `released` (the label is off, or was never on) or `kept`
    /// with the reason. Only a release that is still pending on a cancelled item
    /// changes, so an item that was requeued meanwhile keeps its claim.
    pub async fn finish_claim_release(
        &self,
        item_id: Uuid,
        released: bool,
        note: Option<&str>,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET release_state = CASE WHEN $2 THEN 'released' ELSE 'kept' END,
                -- Released: the label is no longer this item's, whoever puts one on later.
                claim_held = claim_held AND NOT $2,
                release_error = $3, release_next_at = NULL, updated_at = now()
            WHERE id = $1 AND status = 'cancelled' AND release_state = 'pending'
            "#,
        )
        .bind(item_id)
        .bind(released)
        .bind(note)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// The release could not be decided or written now. It is tried again after a
    /// growing wait; after the last attempt the label is `kept` for an operator.
    pub async fn defer_claim_release(&self, item_id: Uuid, error: &str) -> StoreResult<bool> {
        let waits: Vec<i32> = RELEASE_BACKOFF_MINUTES.to_vec();
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET release_attempts = release_attempts + 1,
                release_error = $2,
                release_state = CASE WHEN release_attempts >= cardinality($3::int[])
                    THEN 'kept' ELSE 'pending' END,
                release_next_at = CASE WHEN release_attempts >= cardinality($3::int[])
                    THEN NULL
                    ELSE now() + make_interval(mins => ($3::int[])[release_attempts + 1]) END,
                updated_at = now()
            WHERE id = $1 AND status = 'cancelled' AND release_state = 'pending'
            "#,
        )
        .bind(item_id)
        .bind(error)
        .bind(waits)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// The source confirmed the claim: the item may start.
    pub async fn confirm_source_claim(&self, item_id: Uuid) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET claim_state = 'claimed', claim_next_at = NULL, claim_error = NULL,
                claim_held = true, updated_at = now(),
                -- The item was cancelled while its claim was being written: the label
                -- that just landed is given up at the next poll (#700).
                release_state = CASE WHEN status = 'cancelled' THEN 'pending' ELSE release_state END,
                release_attempts = CASE WHEN status = 'cancelled' THEN 0 ELSE release_attempts END,
                release_error = CASE WHEN status = 'cancelled' THEN NULL ELSE release_error END,
                release_next_at = CASE WHEN status = 'cancelled' THEN now() ELSE release_next_at END
            WHERE id = $1 AND claim_state = 'claiming'
            "#,
        )
        .bind(item_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// The claim could not be confirmed this time. It is checked again after the next
    /// step of [`CLAIM_BACKOFF_MINUTES`]; after the last step it becomes `ambiguous`.
    pub async fn defer_source_claim(
        &self,
        item_id: Uuid,
        error: &str,
    ) -> StoreResult<Option<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            UPDATE team_queue_items
            SET claim_attempts = claim_attempts + 1,
                claim_state = CASE WHEN claim_attempts >= cardinality($3::int[])
                                   THEN 'ambiguous' ELSE 'claiming' END,
                claim_next_at = CASE WHEN claim_attempts >= cardinality($3::int[]) THEN NULL
                    ELSE now() + make_interval(mins => ($3::int[])[claim_attempts + 1]) END,
                claim_error = $2, updated_at = now()
            WHERE id = $1 AND claim_state = 'claiming'
            RETURNING *
            "#,
        )
        .bind(item_id)
        .bind(error)
        .bind(&CLAIM_BACKOFF_MINUTES[..])
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The source's state does not say whose the issue is: an operator decides.
    pub async fn mark_source_claim_ambiguous(
        &self,
        item_id: Uuid,
        reason: &str,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET claim_state = 'ambiguous', claim_next_at = NULL, claim_error = $2,
                updated_at = now()
            WHERE id = $1 AND claim_state = 'claiming'
            "#,
        )
        .bind(item_id)
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Pending items of a team whose claim is due for a check, oldest first.
    pub async fn due_source_claims(
        &self,
        team_id: Uuid,
        limit: i64,
    ) -> StoreResult<Vec<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            SELECT * FROM team_queue_items
            WHERE team_id = $1 AND status = 'pending' AND claim_state = 'claiming'
              AND (claim_next_at IS NULL OR claim_next_at <= now())
            ORDER BY created_at ASC, id ASC
            LIMIT $2
            "#,
        )
        .bind(team_id)
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Pending items of a team that wait for an operator's decision on their claim.
    pub async fn count_ambiguous_source_claims(&self, team_id: Uuid) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM team_queue_items WHERE team_id = $1 AND status = 'pending' AND claim_state = 'ambiguous'",
        )
        .bind(team_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// An operator's decision on an unconfirmed claim of a pending item: `confirm`
    /// vouches that the issue is this team's, anything else has it checked again from
    /// the start. `None` when the item has no unconfirmed claim.
    pub async fn resolve_source_claim(
        &self,
        org_id: Uuid,
        item_id: Uuid,
        confirm: bool,
    ) -> StoreResult<Option<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            UPDATE team_queue_items
            SET claim_state = CASE WHEN $3 THEN 'claimed' ELSE 'claiming' END,
                claim_attempts = 0, claim_next_at = NULL,
                claim_error = CASE WHEN $3 THEN NULL ELSE claim_error END,
                -- The operator vouches that the claim on the issue is this team's.
                claim_held = $3,
                updated_at = now()
            WHERE org_id = $1 AND id = $2 AND status = 'pending'
              AND claim_state IN ('claiming', 'ambiguous')
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(item_id)
        .bind(confirm)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Most recent external keys, so a poll skips issues already queued. Bounded; the
    /// insert of [`Self::enqueue_source_item_declared`] (`ON CONFLICT DO NOTHING`)
    /// remains the authoritative dedupe.
    pub async fn list_team_queue_external_keys(
        &self,
        team_id: Uuid,
        limit: i64,
    ) -> StoreResult<Vec<String>> {
        Ok(sqlx::query_scalar::<_, String>(
            "SELECT external_key FROM team_queue_items WHERE team_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2",
        )
        .bind(team_id)
        .bind(limit.clamp(1, 20_000))
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_team_queue_item_by_run(
        &self,
        team_run_id: Uuid,
    ) -> StoreResult<Option<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            "SELECT * FROM team_queue_items WHERE team_run_id = $1",
        )
        .bind(team_run_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn get_team_queue_item(
        &self,
        org_id: Uuid,
        item_id: Uuid,
    ) -> StoreResult<TeamQueueItem> {
        sqlx::query_as::<_, TeamQueueItem>(
            "SELECT * FROM team_queue_items WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(item_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("team queue item".into()))
    }

    /// Atomically claim a `pending`/`failed` item for starting a run. Exactly one caller wins.
    pub async fn claim_team_queue_item(
        &self,
        org_id: Uuid,
        item_id: Uuid,
    ) -> StoreResult<Option<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            UPDATE team_queue_items
            SET status = 'running', error = NULL, team_run_id = NULL, updated_at = now(),
                -- The resolution belonged to the earlier attempt, which keeps its record.
                resolution = NULL, held_run_id = NULL
            WHERE org_id = $1 AND id = $2 AND status IN ('pending', 'failed')
              -- An unresolved GitHub write of the last attempt (#663).
              AND recovery_hold IS NULL
              -- An unconfirmed source claim is no proof the issue is ours (#661).
              AND (claim_state IS NULL OR claim_state = 'claimed')
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(item_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Attach the run created for a claimed item. False when the claim was lost
    /// (cancelled, or already attached).
    pub async fn attach_team_run_to_queue_item(
        &self,
        org_id: Uuid,
        item_id: Uuid,
        team_run_id: Uuid,
    ) -> StoreResult<bool> {
        Self::link_team_run(&self.pool, org_id, item_id, team_run_id).await
    }

    pub(crate) async fn link_team_run(
        executor: impl sqlx::PgExecutor<'_>,
        org_id: Uuid,
        item_id: Uuid,
        team_run_id: Uuid,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET team_run_id = $3, updated_at = now(),
                -- From here on the issue's labels follow the run's outcome (#700).
                claim_held = false
            WHERE org_id = $1 AND id = $2 AND status = 'running' AND team_run_id IS NULL
            "#,
        )
        .bind(org_id)
        .bind(item_id)
        .bind(team_run_id)
        .execute(executor)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// A claimed item whose run could not be started: detach and make it retryable.
    pub async fn fail_claimed_team_queue_item(
        &self,
        org_id: Uuid,
        item_id: Uuid,
        error: &str,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET status = 'failed', error = $3, team_run_id = NULL, updated_at = now()
            WHERE org_id = $1 AND id = $2 AND status = 'running'
            "#,
        )
        .bind(org_id)
        .bind(item_id)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// A claimed item whose start could not be prepared for a reason that may pass,
    /// before any run existed (#695): back to `pending` with the reason, consuming an
    /// attempt, or `failed` when that was the last one. Nothing ran, so nothing is held.
    pub async fn requeue_unstarted_team_queue_item(
        &self,
        org_id: Uuid,
        item_id: Uuid,
        error: &str,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET status = CASE WHEN attempts + 1 < max_attempts THEN 'pending' ELSE 'failed' END,
                attempts = attempts + 1, error = $3, team_run_id = NULL, updated_at = now()
            WHERE org_id = $1 AND id = $2 AND status = 'running' AND team_run_id IS NULL
            "#,
        )
        .bind(org_id)
        .bind(item_id)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// A claimed item whose start has to wait although nothing about it is wrong: back to
    /// `pending` as it was before the claim, with the reason and without spending an
    /// attempt. `run` is the run made for it, which the caller took away or cancelled.
    /// `false` when anything of that run was started, or the claim is no longer held.
    pub async fn release_unstarted_team_queue_item(
        &self,
        item: &TeamQueueItem,
        run: Option<Uuid>,
        error: &str,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET status = 'pending', error = $4, team_run_id = NULL, claim_held = $5,
                updated_at = now()
            WHERE org_id = $1 AND id = $2 AND status = 'running'
              AND (team_run_id IS NULL OR team_run_id = $3)
              AND NOT EXISTS (SELECT 1 FROM executions e WHERE e.team_run_id = $3
                              AND (e.status <> 'cancelled' OR e.started_at IS NOT NULL))
            "#,
        )
        .bind(item.org_id)
        .bind(item.id)
        .bind(run)
        .bind(error)
        .bind(item.claim_held)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Items claimed (`running`) that never got a run attached, e.g. the process died
    /// between the claim and run creation. Returns them to `pending`.
    pub async fn release_stale_team_queue_claims(
        &self,
        older_than_secs: i64,
        org_id: Option<Uuid>,
    ) -> StoreResult<u64> {
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET status = 'pending', error = 'start interrupted; re-queued', updated_at = now()
            WHERE status = 'running' AND team_run_id IS NULL
              AND updated_at < now() - make_interval(secs => $1::double precision)
              AND ($2::uuid IS NULL OR org_id = $2)
            "#,
        )
        .bind(older_than_secs as f64)
        .bind(org_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Close a `running` item once its run's outcome has been applied.
    pub async fn close_team_queue_item_by_run(
        &self,
        team_run_id: Uuid,
        status: &str,
        error: Option<&str>,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            "UPDATE team_queue_items SET status = $2, error = $3, updated_at = now() WHERE team_run_id = $1 AND status = 'running'",
        )
        .bind(team_run_id)
        .bind(status)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// A run failed and attempts remain: back to `pending`, consuming an attempt.
    ///
    /// An item held for recovery (#663) is never queued again by itself, whatever the
    /// caller decided: it becomes `failed` and waits for the operator.
    pub async fn release_team_queue_item_for_retry(
        &self,
        team_run_id: Uuid,
        error: Option<&str>,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE team_queue_items
            SET status = CASE WHEN recovery_hold IS NULL THEN 'pending' ELSE 'failed' END,
                error = $2,
                attempts = attempts + CASE WHEN recovery_hold IS NULL THEN 1 ELSE 0 END,
                sync_state = CASE WHEN recovery_hold IS NULL THEN NULL ELSE sync_state END,
                team_run_id = CASE WHEN recovery_hold IS NULL THEN NULL ELSE team_run_id END,
                updated_at = now()
            WHERE team_run_id = $1 AND status = 'running'
            "#,
        )
        .bind(team_run_id)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// The earliest failed execution of `run_id` whose error code is one of `codes`.
    ///
    /// The API passes the codes of executions the platform ended because their worker went
    /// away (#343): their side effects are unknown, so the run must be neither continued
    /// nor retried. Reading this from the execution rows, not from whichever code path saw
    /// the failure first, keeps that decision across races and API restarts (#394).
    pub async fn team_run_execution_failed_with(
        &self,
        run_id: Uuid,
        codes: &[&str],
    ) -> StoreResult<Option<crate::ExecutionRecord>> {
        Ok(sqlx::query_as::<_, crate::ExecutionRecord>(
            r#"
            SELECT * FROM executions
            WHERE team_run_id = $1 AND status = 'failed' AND error->>'code' = ANY($2)
            ORDER BY finished_at ASC NULLS LAST, created_at ASC
            LIMIT 1
            "#,
        )
        .bind(run_id)
        .bind(codes)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Store the delivery result of a run. A final result is written once: a later
    /// call returns the stored one unchanged. A pending result may be replaced.
    pub async fn save_team_run_delivery(
        &self,
        run_id: Uuid,
        result: &orbit_contracts::delivery::DeliveryResult,
    ) -> StoreResult<orbit_contracts::delivery::DeliveryResult> {
        let value = serde_json::to_value(result).map_err(|e| StoreError::Invalid(e.to_string()))?;
        let stored: Value = sqlx::query_scalar(
            // A pending result moves the run to the back of the reconciler's oldest-first
            // window, so runs waiting on GitHub never hold up other outcomes.
            r#"UPDATE team_runs SET
                   updated_at = CASE WHEN $2->>'result' = 'pending' THEN now() ELSE updated_at END,
                   delivery = CASE
                   WHEN delivery IS NULL OR delivery->>'result' = 'pending' THEN $2
                   ELSE delivery END
               WHERE id = $1 RETURNING delivery"#,
        )
        .bind(run_id)
        .bind(value)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("team run".into()))?;
        serde_json::from_value(stored).map_err(|e| StoreError::Invalid(e.to_string()))
    }

    /// Take the lease for applying one run's outcome. The finalizer and the reconciler,
    /// or two replicas, may reach the same run at once; the second must see what the
    /// first decided and wrote. Holds no connection. A lease left by a crashed holder
    /// expires after `OUTCOME_LEASE_SECS`. The run goes behind the others whose outcome is
    /// due, so outcomes that keep failing cannot hold back the rest.
    ///
    /// Returns the lease's token, for [`Self::release_team_run_outcome`]; `None` while
    /// another caller holds it.
    pub async fn claim_team_run_outcome(&self, run_id: Uuid) -> StoreResult<Option<DateTime<Utc>>> {
        Ok(sqlx::query_scalar(
            "UPDATE team_runs SET outcome_claimed_at = clock_timestamp(), outcome_due_at = now()
             WHERE id = $1
             AND (outcome_claimed_at IS NULL
                  OR outcome_claimed_at < now() - make_interval(secs => $2))
             RETURNING outcome_claimed_at",
        )
        .bind(run_id)
        .bind(OUTCOME_LEASE_SECS as f64)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Release the outcome lease, but only if `claimed_at` (the token returned by
    /// [`Self::claim_team_run_outcome`]) is still the current lease. A holder whose
    /// lease expired and was taken over must not clear the new holder's lease.
    ///
    /// `applied`: the outcome was applied, so nothing is due any more unless the delivery
    /// result is still pending. One that failed is due again in a minute: a code host that
    /// refuses is not asked every two seconds by every replica.
    pub async fn release_team_run_outcome(
        &self,
        run_id: Uuid,
        claimed_at: DateTime<Utc>,
        applied: bool,
    ) -> StoreResult<bool> {
        let released = sqlx::query(
            "UPDATE team_runs SET outcome_claimed_at = NULL, \
                 outcome_due_at = CASE \
                     WHEN delivery->>'result' = 'pending' THEN outcome_due_at \
                     WHEN $3 THEN NULL \
                     ELSE now() + interval '1 minute' END \
             WHERE id = $1 AND outcome_claimed_at = $2",
        )
        .bind(run_id)
        .bind(claimed_at)
        .bind(applied)
        .execute(&self.pool)
        .await?;
        Ok(released.rows_affected() > 0)
    }

    /// Whether the completion comment of a run without a delivery policy was posted.
    pub async fn team_run_outcome_comment_posted(&self, run_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT outcome_comment_posted_at IS NOT NULL FROM team_runs WHERE id = $1",
        )
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or(false))
    }

    /// Record that the run's completion comment was posted, so a retry of the outcome
    /// writes only the labels. The first time is kept.
    pub async fn record_team_run_outcome_comment(&self, run_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE team_runs SET outcome_comment_posted_at = now() \
             WHERE id = $1 AND outcome_comment_posted_at IS NULL",
        )
        .bind(run_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Terminal runs whose outcome is due or whose delivery result is still pending, and
    /// that no open queue item brings back to the reconciler, such as a direct rerun. The
    /// one that waits longest since its last try comes first.
    pub async fn list_team_runs_pending_delivery(
        &self,
        limit: i64,
        org_id: Option<Uuid>,
    ) -> StoreResult<Vec<crate::TeamRun>> {
        Ok(sqlx::query_as::<_, crate::TeamRun>(
            r#"SELECT r.* FROM team_runs r
               WHERE (r.outcome_due_at <= now() OR r.delivery->>'result' = 'pending')
                 AND r.status IN ('succeeded', 'failed', 'cancelled')
                 AND NOT EXISTS (SELECT 1 FROM team_queue_items q
                                 WHERE q.team_run_id = r.id AND q.status = 'running')
                 AND ($2::uuid IS NULL OR r.org_id = $2)
               ORDER BY COALESCE(r.outcome_due_at, r.updated_at) ASC LIMIT $1"#,
        )
        .bind(limit.clamp(1, 500))
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Mirror the run's delivery result onto its queue item before the item closes.
    pub async fn set_team_queue_delivery(
        &self,
        team_run_id: Uuid,
        delivery: &str,
        next_action: &str,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE team_queue_items SET delivery = $2, next_action = $3 WHERE team_run_id = $1",
        )
        .bind(team_run_id)
        .bind(delivery)
        .bind(next_action)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Reviewer decisions of the run, oldest first: (status, connector, capability).
    /// A superseded request is stored as `expired` and is not a refusal.
    pub async fn team_run_decisions(
        &self,
        run: Uuid,
    ) -> StoreResult<Vec<(String, String, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT a.status, COALESCE(a.requested_action->>'connector', ''),
                      lower(COALESCE(a.requested_action->>'capability', ''))
               FROM approvals a JOIN executions e ON e.id = a.execution_id
               WHERE e.team_run_id = $1 AND a.status IN ('approved', 'rejected')
               ORDER BY a.created_at, a.id"#,
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Every check receipt of the run's executions, oldest first.
    pub async fn team_run_checks(
        &self,
        run: Uuid,
    ) -> StoreResult<Vec<sqlx::types::Json<orbit_contracts::checks::CheckReport>>> {
        Ok(sqlx::query_scalar(
            r#"SELECT c.report FROM execution_checks c JOIN executions e ON e.id = c.execution_id
               WHERE e.team_run_id = $1 ORDER BY c.dispatched_at, c.captured_at, c.check_id"#,
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Statuses of the run's executions.
    pub async fn team_run_execution_statuses(&self, run: Uuid) -> StoreResult<Vec<String>> {
        Ok(
            sqlx::query_scalar("SELECT status FROM executions WHERE team_run_id = $1")
                .bind(run)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// Terminal runs whose queue item is still `running`: the outcome was never
    /// (fully) applied and must be retried. The one that waits longest since its last
    /// try comes first.
    pub async fn list_team_runs_pending_outcome(
        &self,
        limit: i64,
        org_id: Option<Uuid>,
    ) -> StoreResult<Vec<crate::TeamRun>> {
        Ok(sqlx::query_as::<_, crate::TeamRun>(
            r#"
            SELECT r.* FROM team_runs r
            JOIN team_queue_items q ON q.team_run_id = r.id
            WHERE q.status = 'running' AND r.status IN ('succeeded', 'failed', 'cancelled')
              AND (r.outcome_due_at IS NULL OR r.outcome_due_at <= now())
              AND ($2::uuid IS NULL OR r.org_id = $2)
            ORDER BY COALESCE(r.outcome_due_at, r.updated_at) ASC
            LIMIT $1
            "#,
        )
        .bind(limit.clamp(1, 500))
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn set_team_queue_status(
        &self,
        org_id: Uuid,
        item_id: Uuid,
        status: &str,
        error: Option<&str>,
    ) -> StoreResult<()> {
        let result = sqlx::query(
            "UPDATE team_queue_items SET status = $3, error = $4, updated_at = now() WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(item_id)
        .bind(status)
        .bind(error)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound("team queue item".into()));
        }
        Ok(())
    }

    /// Delete an item that is still pending (used to undo an enqueue whose source claim failed).
    pub async fn delete_pending_team_queue_item(
        &self,
        org_id: Uuid,
        item_id: Uuid,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            "DELETE FROM team_queue_items WHERE org_id = $1 AND id = $2 AND status = 'pending'",
        )
        .bind(org_id)
        .bind(item_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Manual retry of a `failed`/`cancelled` item, consuming an attempt.
    /// `None` when the item is not retryable (wrong status or attempts exhausted).
    pub async fn retry_team_queue_item(
        &self,
        org_id: Uuid,
        item_id: Uuid,
        error: Option<&str>,
    ) -> StoreResult<Option<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            UPDATE team_queue_items q
            SET status = 'pending', error = $3, attempts = attempts + 1, sync_state = NULL,
                team_run_id = NULL, updated_at = now(),
                release_state = NULL, release_error = NULL, release_attempts = 0,
                release_next_at = NULL
            WHERE q.org_id = $1 AND q.id = $2
              AND q.status IN ('failed', 'cancelled')
              AND q.attempts < q.max_attempts
              AND q.recovery_hold IS NULL
              -- Never start a second run while the previous run's execution is live.
              AND NOT EXISTS (
                  SELECT 1 FROM executions e
                  WHERE q.team_run_id IS NOT NULL AND e.team_run_id = q.team_run_id
                    AND e.status IN ('queued', 'dispatched', 'running', 'awaiting_approval')
              )
            RETURNING q.*
            "#,
        )
        .bind(org_id)
        .bind(item_id)
        .bind(error)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Manual requeue: pending again without consuming an attempt. Never revives
    /// `succeeded` or `running` items.
    pub async fn requeue_team_queue_item(
        &self,
        org_id: Uuid,
        item_id: Uuid,
    ) -> StoreResult<Option<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            UPDATE team_queue_items q
            SET status = 'pending', error = NULL, team_run_id = NULL, updated_at = now(), sync_state = NULL,
                release_state = NULL, release_error = NULL, release_attempts = 0,
                release_next_at = NULL
            WHERE q.org_id = $1 AND q.id = $2 AND q.status IN ('pending', 'failed', 'cancelled')
              AND q.recovery_hold IS NULL
              -- Never start a second run while the previous run's execution is live.
              AND NOT EXISTS (
                  SELECT 1 FROM executions e
                  WHERE q.team_run_id IS NOT NULL AND e.team_run_id = q.team_run_id
                    AND e.status IN ('queued', 'dispatched', 'running', 'awaiting_approval')
              )
            RETURNING q.*
            "#,
        )
        .bind(org_id)
        .bind(item_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Cancel a pending/running/failed item. The run link is kept so that
    /// [`Self::requeue_team_queue_item`] can refuse while that run's execution is still
    /// stopping; outcome handling ignores items that are no longer `running`.
    /// `None` when it is already terminal (`succeeded`/`cancelled`).
    pub async fn cancel_team_queue_item(
        &self,
        org_id: Uuid,
        item_id: Uuid,
        error: Option<&str>,
    ) -> StoreResult<Option<TeamQueueItem>> {
        Ok(sqlx::query_as::<_, TeamQueueItem>(
            r#"
            UPDATE team_queue_items
            SET status = 'cancelled', error = $3, updated_at = now(),
                claim_held = claim_held OR (
                    status = 'running' AND recovery_hold IS NULL AND claim_state = 'claimed'
                    AND EXISTS (SELECT 1 FROM team_runs r
                                WHERE r.id = team_run_id AND r.finished_at IS NOT NULL)),
                -- An item cancelled before it ran may have left its claim label at the
                -- source. A running item's labels are written with its outcome, and a
                -- failed item's were written when it failed. A confirmed claim whose
                -- label was released or handed to a run before has nothing left to
                -- give up: a claim label on the issue now is somebody else's. When the run
                -- of a running item ended before its outcome was written, nobody writes
                -- that outcome any more, so the label is the item's to give up again.
                --
                -- An item whose last attempt wrote to the code host and is not resolved
                -- gives nothing up: the claim stays, with the reason, until the attempt
                -- is reconciled or shown to have left nothing.
                release_state = CASE
                    WHEN recovery_hold IS NOT NULL AND claim_state IS NOT NULL THEN 'kept'
                    WHEN status = 'pending' AND claim_state IS NOT NULL
                        AND (claim_held OR claim_state <> 'claimed')
                    THEN 'pending'
                    WHEN status = 'running' AND claim_state = 'claimed'
                        AND EXISTS (SELECT 1 FROM team_runs r
                                    WHERE r.id = team_run_id AND r.finished_at IS NOT NULL)
                    THEN 'pending' ELSE release_state END,
                release_attempts = 0,
                release_error = CASE WHEN recovery_hold IS NOT NULL AND claim_state IS NOT NULL
                    THEN $4 END,
                release_next_at = CASE WHEN recovery_hold IS NULL
                        AND (status = 'running' OR status = 'pending' AND claim_state IS NOT NULL
                             AND (claim_held OR claim_state <> 'claimed'))
                    THEN now() ELSE NULL END
            WHERE org_id = $1 AND id = $2 AND status IN ('pending', 'running', 'failed')
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(item_id)
        .bind(error)
        .bind(crate::recovery::CLAIM_KEPT_WHILE_HELD)
        .fetch_optional(&self.pool)
        .await?)
    }
}

pub(crate) async fn github_write_state<'a>(
    db: impl sqlx::Executor<'a, Database = sqlx::Postgres>,
    scope: Uuid,
) -> StoreResult<Option<bool>> {
    Ok(sqlx::query_scalar(
        r#"SELECT bool_or(NOT EXISTS (
               SELECT 1 FROM execution_events receipt
               WHERE receipt.execution_id = intent.execution_id AND receipt.kind = 'tool_call'
                 AND receipt.message = $3 AND receipt.seq > intent.seq
                 AND receipt.data->>'writeId' = intent.data->>'writeId'
           ))
           FROM executions e JOIN execution_events intent ON e.id = intent.execution_id
           WHERE (e.team_run_id = $1 OR e.id = $1)
             AND intent.kind = 'tool_call' AND intent.message = $2"#,
    )
    .bind(scope)
    .bind(orbit_contracts::GITHUB_WRITE_START)
    .bind(orbit_contracts::GITHUB_WRITE_OK)
    .fetch_one(db)
    .await?)
}
