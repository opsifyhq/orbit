//! Progress of showing a finished run's outcome on its source issue (#662, #701).
use chrono::{DateTime, Utc};
use orbit_contracts::issue_sync::{
    IssueSync, MarkerHold, SyncOperation, SyncState, SYNC_BACKOFF_MINUTES,
};
use uuid::Uuid;

use crate::{Store, StoreError, StoreResult};

/// The run and the issue a plan is for.
#[derive(Clone, Copy)]
pub struct IssueSyncTarget<'a> {
    pub org_id: Uuid,
    pub team_id: Uuid,
    pub team_run_id: Uuid,
    pub queue_item_id: Uuid,
    /// The code host the issue is on: `github` or `gitlab`.
    pub provider: &'a str,
    /// The origin of that code host's instance, when it is known at planning time.
    pub instance: Option<&'a str>,
    /// The code host's stable id of the repository, when the run is bound to one.
    pub repository_id: Option<u64>,
    pub repository: &'a str,
    pub issue: u64,
    /// Replace the run's earlier plan in the same transaction. Only for an attempt an
    /// operator reconciled (#663), whose earlier plan showed a failed result. Refused
    /// while an attempt holds one of its operations, so nothing is written twice.
    pub replace: bool,
}

/// One operation to plan when a run's outcome is decided.
pub struct NewIssueSync<'a> {
    pub operation: SyncOperation,
    pub outcome: &'a str,
    pub marker: Uuid,
    pub body: Option<&'a str>,
    pub add_labels: &'a [String],
    pub remove_labels: &'a [String],
}

/// A claimed operation with what it has to write.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct IssueSyncRow {
    pub team_run_id: Uuid,
    pub operation: String,
    pub org_id: Uuid,
    pub team_id: Uuid,
    pub queue_item_id: Uuid,
    pub repository: String,
    pub issue: i64,
    pub outcome: String,
    pub state: String,
    pub marker: Uuid,
    pub body: Option<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub attempts: i32,
    pub write_sent_at: Option<DateTime<Utc>>,
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub next_attempt_at: Option<DateTime<Utc>>,
    pub reason: Option<String>,
    pub remote_id: Option<i64>,
    pub claim: Option<Uuid>,
    pub provider: String,
    pub instance: Option<String>,
    pub repository_id: Option<i64>,
    /// The code host's ids of the accounts the write requests went out as.
    pub writer_ids: Vec<i64>,
    /// A request went out with a credential whose account was not revealed.
    pub writer_unknown: bool,
    pub hold: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The account a write request is about to go out as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SentAs {
    /// The operation has no author to compare later (labels).
    NoAuthor,
    Account(u64),
    /// The code host did not say which account the credential belongs to.
    Unknown,
}

impl IssueSyncRow {
    pub fn view(&self) -> StoreResult<IssueSync> {
        let invalid = |what: &str| StoreError::Invalid(format!("stored issue sync {what}"));
        Ok(IssueSync {
            team_run_id: self.team_run_id,
            operation: match self.operation.as_str() {
                "comment" => SyncOperation::Comment,
                "labels" => SyncOperation::Labels,
                _ => return Err(invalid("operation")),
            },
            outcome: self.outcome.clone(),
            repository: self.repository.clone(),
            issue: self.issue as u64,
            state: match self.state.as_str() {
                "pending" => SyncState::Pending,
                "synchronized" => SyncState::Synchronized,
                "failed" => SyncState::Failed,
                "needs_review" => SyncState::NeedsReview,
                _ => return Err(invalid("state")),
            },
            attempts: self.attempts,
            last_attempt_at: self.last_attempt_at,
            next_attempt_at: self.next_attempt_at,
            reason: self.reason.clone(),
            remote_id: self.remote_id.map(|id| id as u64),
            hold: self.hold.as_deref().and_then(MarkerHold::parse),
            updated_at: self.updated_at,
        })
    }
}

/// How one attempt ended.
pub enum SyncAttempt<'a> {
    /// A read confirmed the issue shows the expected state.
    Synchronized {
        remote_id: Option<u64>,
        note: Option<&'a str>,
    },
    /// Not done. `nothing_written` is a definite answer that the write did not
    /// happen, which clears the mark of a write in flight.
    Retry {
        reason: &'a str,
        nothing_written: bool,
    },
    /// A condition that waiting does not change: stop now.
    Stop { reason: &'a str },
    /// The issue shows this run's marker in a comment that is not taken for ORBIT's
    /// own. Nothing is written until an operator retries, whether or not a write was
    /// ever sent.
    Review { hold: MarkerHold },
}

const COLUMNS: &str = "team_run_id, operation, org_id, team_id, queue_item_id, repository, issue, \
    outcome, state, marker, body, add_labels, remove_labels, attempts, write_sent_at, \
    last_attempt_at, next_attempt_at, reason, remote_id, claim, provider, instance, repository_id, \
    writer_ids, \
    writer_unknown, hold, created_at, updated_at";

impl Store {
    /// Record the operations for a run's outcome. Planning again changes nothing.
    pub async fn plan_issue_sync(
        &self,
        target: &IssueSyncTarget<'_>,
        operations: &[NewIssueSync<'_>],
    ) -> StoreResult<()> {
        let IssueSyncTarget {
            org_id,
            team_id,
            team_run_id,
            queue_item_id,
            provider,
            instance,
            repository_id,
            repository,
            issue,
            replace,
        } = *target;
        let mut tx = self.pool.begin().await?;
        if replace {
            let busy: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM team_issue_sync
                 WHERE org_id = $1 AND team_run_id = $2 AND claimed_until > now())",
            )
            .bind(org_id)
            .bind(team_run_id)
            .fetch_one(&mut *tx)
            .await?;
            if busy {
                return Err(StoreError::Conflict(
                    "the issue is being updated right now; try again in a moment".into(),
                ));
            }
            sqlx::query("DELETE FROM team_issue_sync WHERE org_id = $1 AND team_run_id = $2")
                .bind(org_id)
                .bind(team_run_id)
                .execute(&mut *tx)
                .await?;
        }
        for op in operations {
            sqlx::query(
                // Not due yet: the caller attempts it at once, whatever the schedule
                // says, and a scheduled pass elsewhere must not take it in between.
                // If the caller never gets that far, the schedule picks it up.
                "INSERT INTO team_issue_sync (team_run_id, operation, org_id, team_id, queue_item_id,
                     repository, issue, outcome, marker, body, add_labels, remove_labels,
                     provider, instance, repository_id, next_attempt_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,
                         now() + interval '1 minute')
                 ON CONFLICT (team_run_id, operation) DO NOTHING",
            )
            .bind(team_run_id)
            .bind(op.operation.as_str())
            .bind(org_id)
            .bind(team_id)
            .bind(queue_item_id)
            .bind(repository)
            .bind(issue as i64)
            .bind(op.outcome)
            .bind(op.marker)
            .bind(op.body)
            .bind(op.add_labels)
            .bind(op.remove_labels)
            .bind(provider)
            .bind(instance)
            .bind(repository_id.map(|id| id as i64))
            .execute(&mut *tx)
            .await?;
        }
        mirror(&mut tx, team_run_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Whether an attempt holds one of the run's operations right now.
    pub async fn issue_sync_claimed(&self, org_id: Uuid, team_run_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM team_issue_sync
             WHERE org_id = $1 AND team_run_id = $2 AND claimed_until > now())",
        )
        .bind(org_id)
        .bind(team_run_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Operations due for an automatic attempt, oldest first. `org_id` limits the
    /// pass to one organization; the scheduler passes none.
    pub async fn due_issue_sync(
        &self,
        limit: i64,
        org_id: Option<Uuid>,
    ) -> StoreResult<Vec<(Uuid, String)>> {
        Ok(sqlx::query_as(
            "SELECT team_run_id, operation FROM team_issue_sync
             WHERE state = 'pending' AND next_attempt_at <= now()
               AND (claimed_until IS NULL OR claimed_until < now())
               AND ($2::uuid IS NULL OR org_id = $2)
             ORDER BY next_attempt_at LIMIT $1",
        )
        .bind(limit.clamp(1, 200))
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Take one pending operation for an attempt. Only one caller gets it; the claim
    /// lapses after five minutes if its holder never reports. `now` ignores the schedule.
    pub async fn claim_issue_sync(
        &self,
        team_run_id: Uuid,
        operation: &str,
        now: bool,
    ) -> StoreResult<Option<IssueSyncRow>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE team_issue_sync SET claim = $3, claimed_until = now() + interval '5 minutes',
                 attempts = attempts + 1, last_attempt_at = now(), updated_at = now()
             WHERE team_run_id = $1 AND operation = $2 AND state = 'pending'
               AND (claimed_until IS NULL OR claimed_until < now())
               AND ($4 OR next_attempt_at <= now())
             RETURNING {COLUMNS}"
        )))
        .bind(team_run_id)
        .bind(operation)
        .bind(Uuid::now_v7())
        .bind(now)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Written before a request that changes the issue is sent, with the account the
    /// request goes out as and the instance it goes to. Accounts accumulate, so a
    /// comment an earlier credential posted is still recognised after a rotation.
    pub async fn mark_issue_sync_write(
        &self,
        row: &IssueSyncRow,
        sent_as: SentAs,
        instance: Option<&str>,
    ) -> StoreResult<bool> {
        let account = match sent_as {
            SentAs::Account(id) => Some(id as i64),
            _ => None,
        };
        let marked = sqlx::query(
            "UPDATE team_issue_sync SET write_sent_at = now(),
                 writer_ids = CASE WHEN $4::bigint IS NULL OR $4 = ANY(writer_ids) THEN writer_ids
                                   ELSE array_append(writer_ids, $4) END,
                 writer_unknown = writer_unknown OR $5,
                 instance = COALESCE(instance, $6)
             WHERE team_run_id = $1 AND operation = $2 AND claim = $3 AND claimed_until > now()",
        )
        .bind(row.team_run_id)
        .bind(&row.operation)
        .bind(row.claim)
        .bind(account)
        .bind(sent_as == SentAs::Unknown)
        .bind(instance)
        .execute(&self.pool)
        .await?;
        Ok(marked.rows_affected() == 1)
    }

    /// Record how the claimed attempt ended. A stale claim changes nothing.
    pub async fn finish_issue_sync(
        &self,
        row: &IssueSyncRow,
        attempt: SyncAttempt<'_>,
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        let base = "UPDATE team_issue_sync SET claim = NULL, claimed_until = NULL, \
                    updated_at = now(), hold = NULL,";
        let scope = "WHERE team_run_id = $1 AND operation = $2 AND claim = $3";
        match attempt {
            SyncAttempt::Synchronized { remote_id, note } => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "{base} state = 'synchronized', next_attempt_at = NULL, write_sent_at = NULL,
                     reason = $5, remote_id = COALESCE($4, remote_id) {scope}"
                )))
                .bind(row.team_run_id)
                .bind(&row.operation)
                .bind(row.claim)
                .bind(remote_id.map(|id| id as i64))
                .bind(note)
                .execute(&mut *tx)
                .await?;
            }
            SyncAttempt::Retry {
                reason,
                nothing_written,
            } => {
                // `attempts` already counts this one. The first try plus one per backoff
                // step; after that it stops, as needs_review when a write may have landed.
                let wait = SYNC_BACKOFF_MINUTES.get((row.attempts - 1).max(0) as usize);
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "{base} reason = $4,
                     write_sent_at = CASE WHEN $5 THEN NULL ELSE write_sent_at END,
                     next_attempt_at = now() + make_interval(mins => $6),
                     state = CASE WHEN $6::int IS NOT NULL THEN 'pending'
                                  WHEN write_sent_at IS NOT NULL AND NOT $5 THEN 'needs_review'
                                  ELSE 'failed' END {scope}"
                )))
                .bind(row.team_run_id)
                .bind(&row.operation)
                .bind(row.claim)
                .bind(reason)
                .bind(nothing_written)
                .bind(wait.map(|minutes| *minutes as i32))
                .execute(&mut *tx)
                .await?;
            }
            SyncAttempt::Stop { reason } => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "{base} reason = $4, next_attempt_at = NULL,
                     state = CASE WHEN write_sent_at IS NOT NULL THEN 'needs_review' ELSE 'failed' END
                     {scope}"
                )))
                .bind(row.team_run_id)
                .bind(&row.operation)
                .bind(row.claim)
                .bind(reason)
                .execute(&mut *tx)
                .await?;
            }
            SyncAttempt::Review { hold } => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "UPDATE team_issue_sync SET claim = NULL, claimed_until = NULL,
                         updated_at = now(), hold = $5, reason = $4, next_attempt_at = NULL,
                         state = 'needs_review' {scope}"
                )))
                .bind(row.team_run_id)
                .bind(&row.operation)
                .bind(row.claim)
                .bind(hold.reason())
                .bind(hold.as_str())
                .execute(&mut *tx)
                .await?;
            }
        }
        mirror(&mut tx, row.team_run_id).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn issue_sync(&self, org_id: Uuid, team_run_id: Uuid) -> StoreResult<Vec<IssueSync>> {
        let rows: Vec<IssueSyncRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM team_issue_sync WHERE org_id = $1 AND team_run_id = $2
             ORDER BY operation"
        )))
        .bind(org_id)
        .bind(team_run_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(IssueSyncRow::view).collect()
    }

    /// An operator asks for the outstanding operations again: everything not yet
    /// synchronized becomes due now with a fresh retry budget. A write that may have
    /// landed stays marked, so the next attempt still reads before it writes.
    pub async fn retry_issue_sync(
        &self,
        org_id: Uuid,
        team_run_id: Uuid,
    ) -> StoreResult<Vec<String>> {
        let mut tx = self.pool.begin().await?;
        let operations: Vec<String> = sqlx::query_scalar(
            // Not due yet, as for a new plan: the caller attempts it at once.
            "UPDATE team_issue_sync SET state = 'pending', attempts = 0, hold = NULL,
                 next_attempt_at = now() + interval '1 minute', updated_at = now()
             WHERE org_id = $1 AND team_run_id = $2 AND state <> 'synchronized'
               AND (claimed_until IS NULL OR claimed_until < now())
             RETURNING operation",
        )
        .bind(org_id)
        .bind(team_run_id)
        .fetch_all(&mut *tx)
        .await?;
        mirror(&mut tx, team_run_id).await?;
        tx.commit().await?;
        Ok(operations)
    }

    /// The run a queue item belongs to now. An operation of an earlier run must not
    /// change labels under a newer attempt.
    pub async fn queue_item_current_run(&self, queue_item_id: Uuid) -> StoreResult<Option<Uuid>> {
        Ok(
            sqlx::query_scalar("SELECT team_run_id FROM team_queue_items WHERE id = $1")
                .bind(queue_item_id)
                .fetch_optional(&self.pool)
                .await?
                .flatten(),
        )
    }
}

/// Mirror the state that most needs attention onto the queue item, while the item
/// still belongs to this run. A later attempt of the task shows its own state.
///
/// The item is locked first, in a statement of its own. Two operations of one run can
/// end at once, each in its own transaction: without the lock each derives the state
/// from rows that do not show the other's change yet, and the item keeps `pending`
/// although both are synchronized. With it, the second waits for the first to commit
/// and then reads both rows.
async fn mirror(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    team_run_id: Uuid,
) -> StoreResult<()> {
    sqlx::query("SELECT 1 FROM team_queue_items WHERE team_run_id = $1 FOR UPDATE")
        .bind(team_run_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE team_queue_items q SET sync_state = s.state
         FROM (SELECT queue_item_id,
                      (ARRAY['synchronized','pending','failed','needs_review'])[max(
                          CASE state WHEN 'needs_review' THEN 4 WHEN 'failed' THEN 3
                                     WHEN 'pending' THEN 2 ELSE 1 END)] AS state
               FROM team_issue_sync WHERE team_run_id = $1 GROUP BY queue_item_id) s
         WHERE q.id = s.queue_item_id AND q.team_run_id = $1",
    )
    .bind(team_run_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
