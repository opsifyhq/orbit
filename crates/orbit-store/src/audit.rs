use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::models::{AuditLogEntry, AuditLogRecord};
use crate::{Store, StoreResult};

/// Rows deleted per transaction by [`Store::prune_audit_logs`].
const AUDIT_PRUNE_BATCH: i64 = 5000;
/// Advisory lock key ("audit" in ASCII) so only one replica prunes at a time.
const AUDIT_PRUNE_LOCK_KEY: i64 = 0x0061_7564_6974;

/// Narrowing of the audit log. Every field is optional and all are ANDed.
#[derive(Debug, Clone, Copy, Default)]
pub struct AuditFilter<'a> {
    /// Exact action, for example `agent.deleted`.
    pub action: Option<&'a str>,
    /// Action family: the part before the first dot.
    pub area: Option<&'a str>,
    /// Literal, case-insensitive part of the actor's email address.
    pub actor: Option<&'a str>,
    /// Recorded at or after.
    pub since: Option<DateTime<Utc>>,
    /// Recorded before.
    pub until: Option<DateTime<Utc>>,
}

/// One entry, on the pool or in the transaction of the change it is about.
pub(crate) async fn insert_audit_log<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    org_id: Uuid,
    entry: &AuditLogEntry,
) -> StoreResult<()> {
    sqlx::query(
        r#"
        INSERT INTO audit_logs (org_id, actor_type, actor_id, actor_email, action,
                                target_type, target_id, metadata, request_id, ip_address)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        "#,
    )
    .bind(org_id)
    .bind(&entry.actor_type)
    .bind(entry.actor_id)
    .bind(&entry.actor_email)
    .bind(&entry.action)
    .bind(&entry.target_type)
    .bind(entry.target_id)
    .bind(&entry.metadata)
    .bind(&entry.request_id)
    .bind(&entry.ip_address)
    .execute(executor)
    .await?;
    Ok(())
}

impl Store {
    pub async fn count_audit_logs_for_actor_since(
        &self,
        org_id: Uuid,
        action: &str,
        actor_user_id: Option<Uuid>,
        since: chrono::DateTime<chrono::Utc>,
    ) -> StoreResult<i64> {
        Ok(sqlx::query_scalar::<_, i64>(
            r#"
            SELECT count(*) FROM audit_logs
            WHERE org_id = $1 AND action = $2
              AND ($3::uuid IS NULL OR actor_id = $3)
              AND created_at >= $4
            "#,
        )
        .bind(org_id)
        .bind(action)
        .bind(actor_user_id)
        .bind(since)
        .fetch_one(&self.pool)
        .await?)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn append_audit_log(
        &self,
        org_id: Uuid,
        actor_type: &str,
        actor_id: Option<Uuid>,
        actor_email: Option<&str>,
        action: &str,
        target_type: Option<&str>,
        target_id: Option<Uuid>,
        metadata: serde_json::Value,
        request_id: Option<&str>,
        ip_address: Option<&str>,
    ) -> StoreResult<()> {
        let entry = AuditLogEntry {
            actor_type: actor_type.into(),
            actor_id,
            actor_email: actor_email.map(Into::into),
            action: action.into(),
            target_type: target_type.map(Into::into),
            target_id,
            metadata,
            request_id: request_id.map(Into::into),
            ip_address: ip_address.map(Into::into),
        };
        insert_audit_log(&self.pool, org_id, &entry).await
    }

    /// Audit logs use a bigserial id cursor (append-only, monotonic).
    pub async fn list_audit_logs(
        &self,
        org_id: Uuid,
        limit: i64,
        before_id: Option<i64>,
        action: Option<&str>,
    ) -> StoreResult<(Vec<AuditLogRecord>, Option<i64>)> {
        self.list_audit_log_page(
            org_id,
            limit,
            before_id,
            &AuditFilter {
                action,
                ..Default::default()
            },
        )
        .await
    }

    /// One page of audit rows, newest first, with the names of what each is about. `area`
    /// matches every action of one family (`agent` matches `agent.created`, not `agent_x.y`).
    /// The next cursor is the id of the last row when more rows follow.
    pub async fn list_audit_log_page(
        &self,
        org_id: Uuid,
        limit: i64,
        before_id: Option<i64>,
        filter: &AuditFilter<'_>,
    ) -> StoreResult<(Vec<AuditLogRecord>, Option<i64>)> {
        let mut rows = sqlx::query_as::<_, AuditLogRecord>(
            r#"
            WITH page AS (
                SELECT * FROM audit_logs
                WHERE org_id = $1
                  AND ($2::text IS NULL OR action = $2)
                  AND ($3::bigint IS NULL OR id < $3)
                  AND ($5::text IS NULL OR split_part(action, '.', 1) = $5)
                  AND ($6::text IS NULL OR position(lower($6) IN lower(actor_email)) > 0)
                  AND ($7::timestamptz IS NULL OR created_at >= $7)
                  AND ($8::timestamptz IS NULL OR created_at < $8)
                ORDER BY id DESC
                LIMIT $4
            )
            SELECT l.*, e.id AS execution_id, e.agent_name,
                   CASE l.target_type WHEN 'connection' THEN c.name ELSE e.agent_name END AS target_name
            FROM page l
            LEFT JOIN connections c
              ON l.target_type = 'connection' AND c.id = l.target_id AND c.org_id = l.org_id
            LEFT JOIN approvals p
              ON l.target_type = 'approval' AND p.id = l.target_id AND p.org_id = l.org_id
            LEFT JOIN executions e
              ON e.org_id = l.org_id
             AND e.id = CASE l.target_type
                            WHEN 'execution' THEN l.target_id
                            WHEN 'approval' THEN p.execution_id
                            -- What a worker records names its run since #966.
                            WHEN 'connection' THEN CASE WHEN l.actor_type = 'worker'
                                 AND l.metadata->>'executionId' ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
                                THEN (l.metadata->>'executionId')::uuid END
                        END
            ORDER BY l.id DESC
            "#,
        )
        .bind(org_id)
        .bind(filter.action)
        .bind(before_id)
        .bind(limit + 1)
        .bind(filter.area)
        .bind(filter.actor)
        .bind(filter.since)
        .bind(filter.until)
        .fetch_all(&self.pool)
        .await?;
        let has_more = rows.len() as i64 > limit;
        if has_more {
            rows.truncate(limit as usize);
        }
        let next = if has_more {
            rows.last().map(|r| r.id)
        } else {
            None
        };
        Ok((rows, next))
    }

    /// Total rows visible to the same filters as `list_audit_log_page`, for the shared
    /// `{items,nextCursor,total}` list envelope.
    pub async fn count_audit_logs(
        &self,
        org_id: Uuid,
        filter: &AuditFilter<'_>,
    ) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(
            r#"
            SELECT count(*) FROM audit_logs
            WHERE org_id = $1
              AND ($2::text IS NULL OR action = $2)
              AND ($3::text IS NULL OR split_part(action, '.', 1) = $3)
              AND ($4::text IS NULL OR position(lower($4) IN lower(actor_email)) > 0)
              AND ($5::timestamptz IS NULL OR created_at >= $5)
              AND ($6::timestamptz IS NULL OR created_at < $6)
            "#,
        )
        .bind(org_id)
        .bind(filter.action)
        .bind(filter.area)
        .bind(filter.actor)
        .bind(filter.since)
        .bind(filter.until)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Delete audit log rows created before `before`; returns the number removed.
    /// Driven by `ORBIT_AUDIT_RETENTION_DAYS` in the API background loop.
    ///
    /// Rows go in batches of [`AUDIT_PRUNE_BATCH`], one short transaction each, so a first
    /// run over a large table never holds one huge transaction. Each batch takes a
    /// transaction-scoped advisory lock: while another replica is pruning this call stops
    /// early (deletes are idempotent, and the next daily run continues). The lock is
    /// released with the transaction, so a cancelled or panicking task cannot leak it.
    pub async fn prune_audit_logs(&self, before: DateTime<Utc>) -> StoreResult<u64> {
        let mut total = 0u64;
        loop {
            let mut tx = self.pool.begin().await?;
            let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
                .bind(AUDIT_PRUNE_LOCK_KEY)
                .fetch_one(&mut *tx)
                .await?;
            if !locked {
                return Ok(total);
            }
            let removed = sqlx::query(
                r#"
                DELETE FROM audit_logs
                WHERE id IN (
                    SELECT id FROM audit_logs
                    WHERE created_at < $1
                    ORDER BY created_at
                    LIMIT $2
                )
                "#,
            )
            .bind(before)
            .bind(AUDIT_PRUNE_BATCH)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            tx.commit().await?;
            total += removed;
            if removed < AUDIT_PRUNE_BATCH as u64 {
                return Ok(total);
            }
        }
    }
}
