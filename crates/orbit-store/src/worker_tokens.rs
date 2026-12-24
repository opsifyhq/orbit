//! Scoped worker tokens for the execution plane.
//!
//! Only a SHA-256 hash is stored; the plaintext is returned once at issuance.

use chrono::Utc;
use uuid::Uuid;

use crate::models::WorkerTokenRecord;
use crate::{Store, StoreError, StoreResult};

/// How long a drain lasts without being renewed.
const DRAIN_MINUTES: i64 = 5;

impl WorkerTokenRecord {
    /// The worker finishes the runs it has and takes no new ones.
    pub fn is_draining(&self) -> bool {
        self.draining_at
            .is_some_and(|at| Utc::now() - at < chrono::Duration::minutes(DRAIN_MINUTES))
    }
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub async fn create_worker_token(
        &self,
        org_id: Uuid,
        profile_id: Option<Uuid>,
        name: &str,
        token_prefix: &str,
        token_hash: &str,
        harnesses: &[String],
    ) -> StoreResult<WorkerTokenRecord> {
        self.create_worker_token_with_expiry(
            org_id,
            profile_id,
            name,
            token_prefix,
            token_hash,
            harnesses,
            None,
        )
        .await
    }

    /// Create a token with an explicit expiry. `None` keeps it non-expiring (legacy
    /// callers and tests); the API always supplies a TTL.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_worker_token_with_expiry(
        &self,
        org_id: Uuid,
        profile_id: Option<Uuid>,
        name: &str,
        token_prefix: &str,
        token_hash: &str,
        harnesses: &[String],
        expires_at: Option<chrono::DateTime<Utc>>,
    ) -> StoreResult<WorkerTokenRecord> {
        sqlx::query_as::<_, WorkerTokenRecord>(
            r#"
            INSERT INTO worker_tokens
                (id, org_id, profile_id, name, token_prefix, token_hash, harnesses, expires_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            RETURNING *
            "#,
        )
        .bind(orbit_domain::new_id())
        .bind(org_id)
        .bind(profile_id)
        .bind(name)
        .bind(token_prefix)
        .bind(token_hash)
        .bind(harnesses)
        .bind(expires_at)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn find_worker_token_by_hash(
        &self,
        token_hash: &str,
    ) -> StoreResult<Option<WorkerTokenRecord>> {
        let record = sqlx::query_as::<_, WorkerTokenRecord>(
            "SELECT * FROM worker_tokens WHERE token_hash = $1 AND revoked_at IS NULL",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(record) = &record {
            if record
                .expires_at
                .is_some_and(|expires| expires < Utc::now())
            {
                return Ok(None);
            }
        }
        Ok(record)
    }

    /// Record that the token was used. Written at most once a minute: every worker
    /// request authenticates, and a running execution polls about once a second, so an
    /// unconditional write made this one row the hottest in the database (#447).
    /// Returns whether the row was written.
    pub async fn touch_worker_token(&self, token_id: Uuid) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE worker_tokens SET last_used_at = now()
            WHERE id = $1
              AND (last_used_at IS NULL OR last_used_at < now() - interval '60 seconds')
            "#,
        )
        .bind(token_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Let the worker of a token finish its runs without taking new ones. The caller renews
    /// this while it waits, so a drain that nobody goes on with (the release was rolled
    /// back, the setup changed) ends by itself. Returns whether it was draining already.
    pub async fn drain_worker_token(&self, token_id: Uuid) -> StoreResult<bool> {
        let already = sqlx::query_scalar::<_, bool>(
            r#"
            WITH before AS (SELECT id, draining_at FROM worker_tokens WHERE id = $1 FOR UPDATE)
            UPDATE worker_tokens t SET draining_at = now()
            FROM before WHERE t.id = before.id
            RETURNING COALESCE(before.draining_at > now() - make_interval(mins => $2), false)
            "#,
        )
        .bind(token_id)
        .bind(DRAIN_MINUTES as i32)
        .fetch_optional(&self.pool)
        .await?;
        // A token that no longer exists takes nothing either.
        Ok(already.unwrap_or(true))
    }

    /// Whether a run that was taken with this token has not ended yet.
    pub async fn worker_token_has_open_executions(
        &self,
        org_id: Uuid,
        token_id: Uuid,
    ) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            r#"
            SELECT EXISTS (
                SELECT 1 FROM executions
                WHERE org_id = $1
                  AND status IN ('dispatched', 'running', 'awaiting_approval')
                  AND serving_token(worker_token_id, contract_worker_token_id) = $2
            )
            "#,
        )
        .bind(org_id)
        .bind(token_id)
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn revoke_worker_token(&self, org_id: Uuid, token_id: Uuid) -> StoreResult<()> {
        let result = sqlx::query(
            "UPDATE worker_tokens SET revoked_at = now() WHERE org_id = $1 AND id = $2 AND revoked_at IS NULL",
        )
        .bind(org_id)
        .bind(token_id)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound("worker token".into()));
        }
        Ok(())
    }

    pub async fn revoke_profile_worker_tokens(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE worker_tokens SET revoked_at = now() WHERE org_id = $1 AND profile_id = $2 AND revoked_at IS NULL",
        )
        .bind(org_id)
        .bind(profile_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// One worker token of the organization, revoked or not.
    pub async fn get_worker_token(
        &self,
        org_id: Uuid,
        token_id: Uuid,
    ) -> StoreResult<WorkerTokenRecord> {
        sqlx::query_as::<_, WorkerTokenRecord>(
            "SELECT * FROM worker_tokens WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(token_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("worker token".into()))
    }

    /// Every launch issues a token, so the revoked ones are left to who asks for them.
    pub async fn list_worker_tokens(
        &self,
        org_id: Uuid,
        include_revoked: bool,
    ) -> StoreResult<Vec<WorkerTokenRecord>> {
        Ok(sqlx::query_as::<_, WorkerTokenRecord>(
            "SELECT * FROM worker_tokens WHERE org_id = $1 AND ($2 OR revoked_at IS NULL) \
             ORDER BY created_at DESC",
        )
        .bind(org_id)
        .bind(include_revoked)
        .fetch_all(&self.pool)
        .await?)
    }
}
