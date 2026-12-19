//! Typed artifacts (#740, ADR 0029): identity rows that are never changed, content
//! that can only be removed, and revocations that are only added.

use chrono::{DateTime, Utc};
use orbit_contracts::artifact::{MAX_BYTES_PER_EXECUTION, MAX_PER_EXECUTION};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{Store, StoreResult};

/// One stored artifact: what it is, where it came from, and whether it was revoked.
/// The content is read separately.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    pub id: Uuid,
    #[serde(skip)]
    pub org_id: Uuid,
    pub execution_id: Uuid,
    pub agent_id: Uuid,
    pub team_run_id: Option<Uuid>,
    /// The workflow node of the producing step, when its team has a workflow.
    pub step_node: Option<String>,
    /// Which try of the producing step this was, from 1.
    pub step_attempt: Option<i32>,
    /// The piece of work in the ledger, for a run started from a work contract.
    pub work_id: Option<Uuid>,
    /// The work contract's attempt, with `workId`.
    pub work_attempt: Option<Uuid>,
    /// The responsibility the work was held to, when one started it.
    pub responsibility_id: Option<Uuid>,
    /// The version of that responsibility the work ran under, with `responsibilityId`.
    pub responsibility_version: Option<i32>,
    pub name: String,
    pub kind: String,
    pub version: i32,
    /// SHA-256 of the stored content, lowercase hex.
    pub digest: String,
    pub size_bytes: i32,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub revoked_by: Option<Uuid>,
    pub revoked_reason: Option<String>,
    /// When its content was removed because of its age. It was not revoked for that.
    pub expired_at: Option<DateTime<Utc>>,
}

/// An artifact to store. Every field but the name and the content's own was read
/// from the execution by the caller.
#[derive(Debug, Clone)]
pub struct NewArtifact<'a> {
    pub org_id: Uuid,
    pub execution_id: Uuid,
    pub agent_id: Uuid,
    pub team_run_id: Option<Uuid>,
    pub step_node: Option<&'a str>,
    pub step_attempt: Option<i32>,
    /// The work and its contract's attempt.
    pub work: Option<(WorkOfRun, Uuid)>,
    pub name: &'a str,
    pub kind: &'a str,
    pub version: i32,
    pub digest: &'a str,
    pub content: &'a str,
}

/// The piece of work a run belongs to, and the version of the responsibility that
/// the work is held to when one started it. Both are the ledger's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRow)]
pub struct WorkOfRun {
    pub work_id: Uuid,
    pub responsibility_id: Option<Uuid>,
    pub responsibility_version: Option<i32>,
}

/// Artifacts expired per transaction by [`Store::expire_artifacts`].
const EXPIRE_BATCH: i64 = 500;
/// Advisory lock key ("artif" in ASCII) so only one replica expires at a time.
const EXPIRE_LOCK_KEY: i64 = 0x61_7274_6966;

/// What became of a request to store an artifact.
#[derive(Debug, Clone)]
pub enum ArtifactWrite {
    Stored(Artifact),
    /// The name was already stored with the same kind, version and digest.
    Repeated(Artifact),
    /// The name is taken by other content.
    NameTaken(Artifact),
    /// The name was stored and revoked. It is not stored again, also not with the
    /// content it had.
    Revoked(Artifact),
    /// The execution is not running, or was asked to stop: only a running
    /// execution stores artifacts.
    NotRunning,
    /// The execution already holds its number or its bytes of artifacts.
    OverLimit,
}

/// An artifact with its revocation, when it has one, followed by `$tail`. A macro,
/// so that every statement is a literal.
macro_rules! select {
    ($tail:literal) => {
        concat!(
            "SELECT a.id, a.org_id, a.execution_id, a.agent_id, a.team_run_id, ",
            "a.step_node, a.step_attempt, a.work_id, a.work_attempt, a.responsibility_id, ",
            "a.responsibility_version, a.name, a.kind, ",
            "a.version, a.digest, a.size_bytes, a.created_at, r.revoked_at, r.revoked_by, ",
            "r.reason AS revoked_reason, x.expired_at ",
            "FROM artifacts a LEFT JOIN artifact_revocations r ON r.artifact_id = a.id ",
            "LEFT JOIN artifact_expirations x ON x.artifact_id = a.id ",
            $tail
        )
    };
}

impl Store {
    /// Store an artifact for a running execution, once for each name. The
    /// execution's row is locked for the write, so its limits hold between
    /// replicas, and an execution that ended stores nothing more.
    pub async fn store_artifact(&self, new: &NewArtifact<'_>) -> StoreResult<ArtifactWrite> {
        let mut tx = self.pool.begin().await?;
        let running: Option<bool> = sqlx::query_scalar(
            "SELECT status = 'running' AND NOT cancel_requested FROM executions \
             WHERE id = $1 AND org_id = $2 FOR UPDATE",
        )
        .bind(new.execution_id)
        .bind(new.org_id)
        .fetch_optional(&mut *tx)
        .await?;
        if running != Some(true) {
            return Ok(ArtifactWrite::NotRunning);
        }
        let existing =
            sqlx::query_as::<_, Artifact>(select!("WHERE a.execution_id = $1 AND a.name = $2"))
                .bind(new.execution_id)
                .bind(new.name)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(existing) = existing {
            let same = existing.kind == new.kind
                && existing.version == new.version
                && existing.digest == new.digest;
            return Ok(if existing.revoked_at.is_some() {
                ArtifactWrite::Revoked(existing)
            } else if same {
                ArtifactWrite::Repeated(existing)
            } else {
                ArtifactWrite::NameTaken(existing)
            });
        }
        let (count, bytes): (i64, i64) = sqlx::query_as(
            "SELECT count(*), COALESCE(sum(size_bytes), 0)::bigint FROM artifacts \
             WHERE execution_id = $1",
        )
        .bind(new.execution_id)
        .fetch_one(&mut *tx)
        .await?;
        let size = new.content.len() as i64;
        if count >= MAX_PER_EXECUTION || bytes + size > MAX_BYTES_PER_EXECUTION {
            return Ok(ArtifactWrite::OverLimit);
        }
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO artifacts \
                 (id, org_id, execution_id, agent_id, team_run_id, step_node, step_attempt, \
                  work_id, work_attempt, name, kind, version, digest, size_bytes, \
                  responsibility_id, responsibility_version) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
        )
        .bind(id)
        .bind(new.org_id)
        .bind(new.execution_id)
        .bind(new.agent_id)
        .bind(new.team_run_id)
        .bind(new.step_node)
        .bind(new.step_attempt)
        .bind(new.work.map(|(work, _)| work.work_id))
        .bind(new.work.map(|(_, attempt)| attempt))
        .bind(new.name)
        .bind(new.kind)
        .bind(new.version)
        .bind(new.digest)
        .bind(size as i32)
        .bind(new.work.and_then(|(work, _)| work.responsibility_id))
        .bind(new.work.and_then(|(work, _)| work.responsibility_version))
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO artifact_contents (artifact_id, content) VALUES ($1, $2)")
            .bind(id)
            .bind(new.content)
            .execute(&mut *tx)
            .await?;
        let stored = sqlx::query_as::<_, Artifact>(select!("WHERE a.id = $1"))
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(ArtifactWrite::Stored(stored))
    }

    pub async fn get_artifact(&self, org_id: Uuid, id: Uuid) -> StoreResult<Option<Artifact>> {
        Ok(
            sqlx::query_as::<_, Artifact>(select!("WHERE a.org_id = $1 AND a.id = $2"))
                .bind(org_id)
                .bind(id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// The stored bytes, when the artifact still holds them.
    pub async fn artifact_content(&self, org_id: Uuid, id: Uuid) -> StoreResult<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT c.content FROM artifact_contents c \
             JOIN artifacts a ON a.id = c.artifact_id \
             WHERE a.org_id = $1 AND a.id = $2",
        )
        .bind(org_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The SHA-256 digest (lowercase hex, as `orbit_contracts::artifact::digest_of`
    /// writes it) of the content each artifact of one execution still holds, computed
    /// by the database so the content is not read: what a check that the content is
    /// intact needs. An artifact without content is not in it.
    pub async fn execution_artifact_content_digests(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<std::collections::HashMap<Uuid, String>> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT a.id, encode(sha256(convert_to(c.content, 'UTF8')), 'hex') \
             FROM artifacts a JOIN artifact_contents c ON c.artifact_id = a.id \
             WHERE a.org_id = $1 AND a.execution_id = $2",
        )
        .bind(org_id)
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// The artifacts one execution stored, oldest first.
    pub async fn list_execution_artifacts(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<Vec<Artifact>> {
        Ok(sqlx::query_as::<_, Artifact>(select!(
            "WHERE a.org_id = $1 AND a.execution_id = $2 ORDER BY a.created_at, a.id"
        ))
        .bind(org_id)
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Revoke an artifact: record who and why, and remove its content, in one
    /// transaction. `None` when there is no such artifact; a second revocation
    /// changes nothing and returns the first.
    pub async fn revoke_artifact(
        &self,
        org_id: Uuid,
        id: Uuid,
        by: Uuid,
        reason: &str,
    ) -> StoreResult<Option<Artifact>> {
        let mut tx = self.pool.begin().await?;
        let found: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM artifacts WHERE org_id = $1 AND id = $2 FOR SHARE")
                .bind(org_id)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        if found.is_none() {
            return Ok(None);
        }
        sqlx::query(
            "INSERT INTO artifact_revocations (artifact_id, org_id, revoked_by, reason) \
             VALUES ($1, $2, $3, $4) ON CONFLICT (artifact_id) DO NOTHING",
        )
        .bind(id)
        .bind(org_id)
        .bind(by)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM artifact_contents WHERE artifact_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let revoked = sqlx::query_as::<_, Artifact>(select!("WHERE a.id = $1"))
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(revoked))
    }

    /// Remove the content of artifacts stored before `before`, and record that it was
    /// removed. Returns how many. Driven by `ORBIT_ARTIFACT_RETENTION_DAYS`.
    ///
    /// Content that may still be read is kept, however old: that of an execution or a
    /// team run that has not ended, and that of work the ledger has not settled, whose
    /// decision reads it. Batches and locking are those of `prune_audit_logs`.
    pub async fn expire_artifacts(&self, before: DateTime<Utc>) -> StoreResult<u64> {
        let mut total = 0u64;
        loop {
            let mut tx = self.pool.begin().await?;
            let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
                .bind(EXPIRE_LOCK_KEY)
                .fetch_one(&mut *tx)
                .await?;
            if !locked {
                return Ok(total);
            }
            // The work is looked up by the attempt too: an artifact stored before the
            // ledger recorded its run does not name the work.
            let expired: Vec<Uuid> = sqlx::query_scalar(
                "INSERT INTO artifact_expirations (artifact_id) \
                 SELECT a.id FROM artifacts a \
                 JOIN artifact_contents c ON c.artifact_id = a.id \
                 JOIN executions e ON e.id = a.execution_id \
                 WHERE a.created_at < $1 \
                   AND e.status IN ('succeeded', 'failed', 'timed_out', 'cancelled', 'rejected') \
                   AND NOT EXISTS ( \
                       SELECT 1 FROM team_runs t WHERE t.id = a.team_run_id \
                       AND t.status NOT IN ('succeeded', 'failed', 'cancelled')) \
                   AND NOT EXISTS ( \
                       SELECT 1 FROM work_items w \
                       WHERE w.state <> 'settled' AND (w.id = a.work_id OR w.id IN ( \
                           SELECT t.work_id FROM work_attempts t \
                           WHERE t.execution_id = a.execution_id \
                              OR t.team_run_id = a.team_run_id))) \
                 ORDER BY a.created_at LIMIT $2 \
                 ON CONFLICT (artifact_id) DO NOTHING RETURNING artifact_id",
            )
            .bind(before)
            .bind(EXPIRE_BATCH)
            .fetch_all(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM artifact_contents WHERE artifact_id = ANY($1)")
                .bind(&expired)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            total += expired.len() as u64;
            if expired.len() < EXPIRE_BATCH as usize {
                return Ok(total);
            }
        }
    }

    /// The piece of work an execution is an attempt of, when it was started from a
    /// work contract: directly, or as a step of a team's run.
    pub async fn work_of_execution(&self, execution_id: Uuid) -> StoreResult<Option<WorkOfRun>> {
        Ok(sqlx::query_as(
            "SELECT a.work_id, w.responsibility_id, w.responsibility_version \
             FROM work_attempts a JOIN work_items w ON w.id = a.work_id \
             WHERE a.execution_id = $1 \
                OR a.team_run_id = (SELECT s.run_id FROM team_steps s WHERE s.execution_id = $1) \
             ORDER BY a.seq DESC LIMIT 1",
        )
        .bind(execution_id)
        .fetch_optional(&self.pool)
        .await?)
    }
}

impl Store {
    /// Caller checks execution access. Serialize with removal of content and
    /// return the original receipt even when two clients retry concurrently.
    pub async fn accept_report(
        &self,
        org: Uuid,
        id: Uuid,
        recipient: Uuid,
        digest: &str,
    ) -> StoreResult<Option<orbit_contracts::artifact::ReportAcceptance>> {
        let mut tx = self.pool.begin().await?;
        let content: Option<String> = sqlx::query_scalar(
            "SELECT c.content FROM artifacts a JOIN artifact_contents c ON c.artifact_id=a.id
             JOIN users u ON u.org_id=a.org_id AND u.id=$3 AND u.status='active'
             WHERE a.org_id=$1 AND a.id=$2 AND a.kind='report' AND a.version=1 AND a.digest=$4
             FOR SHARE OF c,u",
        )
        .bind(org)
        .bind(id)
        .bind(recipient)
        .bind(digest)
        .fetch_optional(&mut *tx)
        .await?;
        if !content.is_some_and(|c| orbit_contracts::artifact::digest_of(&c) == digest) {
            return Ok(None);
        }
        sqlx::query(
            "INSERT INTO report_acceptances (artifact_id, recipient_id) VALUES ($1,$2)
                     ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(recipient)
        .execute(&mut *tx)
        .await?;
        let accepted_at = sqlx::query_scalar(
            "SELECT accepted_at FROM report_acceptances
                     WHERE artifact_id=$1 AND recipient_id=$2",
        )
        .bind(id)
        .bind(recipient)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(orbit_contracts::artifact::ReportAcceptance {
            artifact_id: id,
            recipient_id: recipient,
            digest: digest.into(),
            accepted_at,
        }))
    }
}
