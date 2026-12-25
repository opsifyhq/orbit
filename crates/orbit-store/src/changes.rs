//! Change lifecycle for agents and skills (#86): skill versions, change proposals and
//! the per-organization review policy.
//!
//! A proposal holds a candidate agent definition or skill content. It becomes a version
//! only when approved, and only if the resource is still at the version the proposal was
//! written against: approval never overwrites a newer version.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Postgres, Transaction};
use utoipa::ToSchema;
use uuid::Uuid;

use orbit_domain::AgentDefinition;

use crate::models::{AgentVersion, Skill};
use crate::{Store, StoreError, StoreResult};

/// Composed only from these constants, never from input (hence `AssertSqlSafe`).
/// SQL that computes a skill version's checksum from a `skills` row aliased `s`. Used by
/// the backfill migration and every insert, so the value is comparable across versions.
/// A tool requirement is appended only when there is one, so every version saved before
/// requirements existed keeps its checksum.
const SKILL_CHECKSUM_SQL: &str = "encode(sha256(convert_to(s.name || E'\\n' || s.description || E'\\n' || s.content || E'\\n' || COALESCE(s.files, '{}'::jsonb)::text || CASE WHEN cardinality(s.required_tools) > 0 THEN E'\\ntools:' || array_to_string(s.required_tools, ' ') ELSE '' END, 'UTF8')), 'hex')";

/// One immutable skill version.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkillVersion {
    pub id: Uuid,
    pub org_id: Uuid,
    pub skill_id: Uuid,
    pub version: i32,
    pub name: String,
    pub description: String,
    pub content: String,
    pub files: serde_json::Value,
    #[sqlx(default)]
    #[serde(default)]
    pub required_tools: Vec<String>,
    pub checksum: String,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// A skill version without its content, for lists.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkillVersionSummary {
    pub id: Uuid,
    pub version: i32,
    pub name: String,
    pub checksum: String,
    /// Number of bundled files besides `SKILL.md`.
    pub file_count: i32,
    /// Size of `SKILL.md` in bytes.
    pub content_bytes: i32,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// The fields a skill save may change. `None` keeps the stored value.
#[derive(Debug, Clone, Default)]
pub struct SkillChange<'a> {
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    pub content: Option<&'a str>,
    pub files: Option<&'a serde_json::Value>,
    pub required_tools: Option<&'a [String]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeProposal {
    pub id: Uuid,
    pub org_id: Uuid,
    /// `agent` or `skill`.
    pub resource_type: String,
    pub resource_id: Uuid,
    /// The version the proposal was written against.
    pub base_version: i32,
    /// Agent: the proposed `AgentDefinition`. Skill:
    /// `{ name, description, content, files, requiredTools }`.
    pub proposed: serde_json::Value,
    pub reason: String,
    /// `edit` or `restore`.
    pub kind: String,
    pub restore_from: Option<i32>,
    /// `pending`, `approved`, `rejected`, `withdrawn` or `superseded`.
    pub status: String,
    /// `user` or `api_token`.
    pub author_type: String,
    pub author_user_id: Option<Uuid>,
    pub author_email: Option<String>,
    pub author_token_id: Option<Uuid>,
    /// The client the author reported (`User-Agent`); informational only.
    pub client: Option<String>,
    pub decided_by: Option<Uuid>,
    pub decided_by_email: Option<String>,
    pub decided_at: Option<DateTime<Utc>>,
    pub decision_note: Option<String>,
    /// The version created when the proposal was approved.
    pub result_version: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The agent or skill name; filled in lists only.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewChangeProposal<'a> {
    pub org_id: Uuid,
    pub resource_type: &'a str,
    pub resource_id: Uuid,
    pub base_version: i32,
    pub proposed: &'a serde_json::Value,
    pub reason: &'a str,
    pub kind: &'a str,
    pub restore_from: Option<i32>,
    pub author_type: &'a str,
    pub author_user_id: Option<Uuid>,
    pub author_email: Option<&'a str>,
    pub author_token_id: Option<Uuid>,
    pub client: Option<&'a str>,
}

#[derive(Debug, Clone, Default)]
pub struct ChangeProposalFilter<'a> {
    pub status: Option<&'a str>,
    pub resource_type: Option<&'a str>,
    pub resource_id: Option<Uuid>,
}

/// Who must have a change reviewed.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChangeReviewPolicy {
    /// `off`, `api_tokens` or `all`.
    pub mode: String,
    /// The approver must not be the person (or token owner) who proposed the change.
    pub require_different_reviewer: bool,
    pub updated_by: Option<Uuid>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl Default for ChangeReviewPolicy {
    fn default() -> Self {
        Self {
            mode: "off".into(),
            require_different_reviewer: true,
            updated_by: None,
            updated_at: None,
        }
    }
}

pub const CHANGE_REVIEW_MODES: [&str; 3] = ["off", "api_tokens", "all"];

impl Store {
    // ---- skill versions ------------------------------------------------------------

    /// Create a skill and its version 1 together.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_skill_by(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        slug: &str,
        name: &str,
        description: &str,
        content: &str,
        files: &serde_json::Value,
        required_tools: &[String],
    ) -> StoreResult<Skill> {
        let mut tx = self.begin().await?;
        let mut skill = sqlx::query_as::<_, Skill>(
            r#"
            INSERT INTO skills (id, org_id, slug, name, description, content, files, required_tools,
                                owner_user_id, visibility, owner_team_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            RETURNING *
            "#,
        )
        .bind(Uuid::now_v7())
        .bind(org_id)
        .bind(slug)
        .bind(name)
        .bind(description)
        .bind(content)
        .bind(files)
        .bind(required_tools)
        .bind(actor)
        .bind(self.new_item_visibility())
        .bind(self.new_item_team())
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .map(|d| d.is_unique_violation())
                .unwrap_or(false)
            {
                StoreError::Conflict(format!("skill '{slug}' already exists"))
            } else {
                e.into()
            }
        })?;
        self.keep_new_item_team(&mut tx, "skills", skill.id, &mut skill.owner_team_id)
            .await?;
        insert_skill_version(&mut tx, skill.id, actor).await?;
        tx.commit().await?;
        Ok(skill)
    }

    /// Save a skill as a new version. With `expected_version`, a skill that has moved on
    /// is a `Conflict` and nothing is written. A save that changes nothing returns the
    /// skill unchanged and `false`.
    pub async fn update_skill_versioned(
        &self,
        org_id: Uuid,
        skill_id: Uuid,
        actor: Option<Uuid>,
        change: &SkillChange<'_>,
        expected_version: Option<i32>,
    ) -> StoreResult<(Skill, bool)> {
        let mut tx = self.begin().await?;
        let written =
            update_skill_tx(&mut tx, org_id, skill_id, actor, change, expected_version).await?;
        tx.commit().await?;
        Ok(written)
    }

    pub async fn list_skill_versions(
        &self,
        org_id: Uuid,
        skill_id: Uuid,
    ) -> StoreResult<Vec<SkillVersionSummary>> {
        Ok(sqlx::query_as::<_, SkillVersionSummary>(
            r#"
            SELECT id, version, name, checksum,
                   (SELECT count(*)::int FROM jsonb_object_keys(
                        CASE WHEN jsonb_typeof(files) = 'object' THEN files ELSE '{}'::jsonb END)) AS file_count,
                   octet_length(content) AS content_bytes,
                   created_by, created_at
            FROM skill_versions
            WHERE org_id = $1 AND skill_id = $2
            ORDER BY version DESC
            "#,
        )
        .bind(org_id)
        .bind(skill_id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_skill_version(
        &self,
        org_id: Uuid,
        skill_id: Uuid,
        version: i32,
    ) -> StoreResult<SkillVersion> {
        sqlx::query_as::<_, SkillVersion>(
            "SELECT * FROM skill_versions WHERE org_id = $1 AND skill_id = $2 AND version = $3",
        )
        .bind(org_id)
        .bind(skill_id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("skill version".into()))
    }

    // ---- proposals -----------------------------------------------------------------

    pub async fn create_change_proposal(
        &self,
        new: &NewChangeProposal<'_>,
    ) -> StoreResult<ChangeProposal> {
        Self::insert_change_proposal(&self.pool, new).await
    }

    pub(crate) async fn insert_change_proposal(
        db: impl sqlx::PgExecutor<'_>,
        new: &NewChangeProposal<'_>,
    ) -> StoreResult<ChangeProposal> {
        Ok(sqlx::query_as::<_, ChangeProposal>(
            r#"
            INSERT INTO change_proposals (
                id, org_id, resource_type, resource_id, base_version, proposed, reason, kind,
                restore_from, author_type, author_user_id, author_email, author_token_id, client)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
            RETURNING *
            "#,
        )
        .bind(Uuid::now_v7())
        .bind(new.org_id)
        .bind(new.resource_type)
        .bind(new.resource_id)
        .bind(new.base_version)
        .bind(new.proposed)
        .bind(new.reason)
        .bind(new.kind)
        .bind(new.restore_from)
        .bind(new.author_type)
        .bind(new.author_user_id)
        .bind(new.author_email)
        .bind(new.author_token_id)
        .bind(new.client)
        .fetch_one(db)
        .await?)
    }

    pub async fn get_change_proposal(&self, org_id: Uuid, id: Uuid) -> StoreResult<ChangeProposal> {
        sqlx::query_as::<_, ChangeProposal>(
            "SELECT * FROM change_proposals WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("change proposal".into()))
    }

    /// Proposals the caller may view (view access on the agent or skill), newest first.
    /// `cursor` is the last proposal id of the previous page.
    pub async fn list_change_proposals(
        &self,
        org_id: Uuid,
        filter: &ChangeProposalFilter<'_>,
        cursor: Option<Uuid>,
        limit: i64,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<(Vec<ChangeProposal>, Option<String>, i64)> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        let rows = sqlx::query_as::<_, ChangeProposal>(sqlx::AssertSqlSafe(format!(
            r#"
            SELECT p.*, COALESCE(a.name, s.name) AS resource_name FROM change_proposals p
            {VISIBLE_RESOURCE_JOIN}
            WHERE p.org_id = $1
              AND ($6::text IS NULL OR p.status = $6)
              AND ($7::text IS NULL OR p.resource_type = $7)
              AND ($8::uuid IS NULL OR p.resource_id = $8)
              AND ($9::uuid IS NULL OR p.id < $9)
              AND {VISIBLE_RESOURCE_PREDICATE}
            ORDER BY p.id DESC
            LIMIT $10
            "#
        )))
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(filter.status)
        .bind(filter.resource_type)
        .bind(filter.resource_id)
        .bind(cursor)
        .bind(limit + 1)
        .fetch_all(&self.pool)
        .await?;
        let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"
            SELECT count(*) FROM change_proposals p
            {VISIBLE_RESOURCE_JOIN}
            WHERE p.org_id = $1
              AND ($6::text IS NULL OR p.status = $6)
              AND ($7::text IS NULL OR p.resource_type = $7)
              AND ($8::uuid IS NULL OR p.resource_id = $8)
              AND {VISIBLE_RESOURCE_PREDICATE}
            "#
        )))
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(filter.status)
        .bind(filter.resource_type)
        .bind(filter.resource_id)
        .fetch_one(&self.pool)
        .await?;
        let mut rows = rows;
        let next = if rows.len() as i64 > limit {
            rows.truncate(limit as usize);
            rows.last().map(|row| row.id.to_string())
        } else {
            None
        };
        Ok((rows, next, total))
    }

    /// Pending proposals the caller may view and that wait for them: their own do not count
    /// while the organization asks for a different reviewer.
    pub async fn count_pending_change_proposals(
        &self,
        org_id: Uuid,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<i64> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"
            SELECT count(*) FROM change_proposals p
            {VISIBLE_RESOURCE_JOIN}
            WHERE p.org_id = $1 AND p.status = 'pending' AND {VISIBLE_RESOURCE_PREDICATE}
              AND NOT (p.author_user_id IS NOT DISTINCT FROM $3 AND COALESCE(
                  (SELECT r.require_different_reviewer FROM change_review_policies r
                   WHERE r.org_id = $1), true))
            "#
        )))
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Reject or withdraw a pending proposal. A proposal that is no longer pending is a
    /// `Conflict`.
    pub async fn close_change_proposal(
        &self,
        org_id: Uuid,
        id: Uuid,
        status: &str,
        decided_by: Uuid,
        decided_by_email: &str,
        note: Option<&str>,
    ) -> StoreResult<ChangeProposal> {
        if !matches!(status, "rejected" | "withdrawn") {
            return Err(StoreError::Invalid(format!(
                "cannot close a proposal as {status}"
            )));
        }
        sqlx::query_as::<_, ChangeProposal>(
            r#"
            UPDATE change_proposals
            SET status = $3, decided_by = $4, decided_by_email = $5, decided_at = now(),
                decision_note = $6, updated_at = now()
            WHERE org_id = $1 AND id = $2 AND status = 'pending'
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(id)
        .bind(status)
        .bind(decided_by)
        .bind(decided_by_email)
        .bind(note)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::Conflict("this proposal is no longer pending".into()))
    }

    /// Approve an agent proposal: create the version (expecting the proposal's base
    /// version) and mark the proposal approved in one transaction. Other pending
    /// proposals for the agent are superseded, since they can no longer apply. A stale
    /// proposal is a `Conflict` and stays pending.
    pub async fn approve_agent_change(
        &self,
        org_id: Uuid,
        proposal_id: Uuid,
        definition: &AgentDefinition,
        approver: Option<Uuid>,
        approver_email: &str,
        note: Option<&str>,
    ) -> StoreResult<(ChangeProposal, AgentVersion)> {
        let mut tx = self.begin().await?;
        let proposal = lock_pending(&mut tx, org_id, proposal_id, "agent").await?;
        let (_, version) = crate::agents::add_agent_version_tx(
            &mut tx,
            org_id,
            proposal.resource_id,
            proposal.author_user_id,
            definition,
            Some(proposal.base_version),
        )
        .await?;
        let approved = finish_approval(
            &mut tx,
            &proposal,
            version.version,
            approver,
            approver_email,
            note,
        )
        .await?;
        tx.commit().await?;
        Ok((approved, version))
    }

    /// Approve a skill proposal; see [`Self::approve_agent_change`].
    pub async fn approve_skill_change(
        &self,
        org_id: Uuid,
        proposal_id: Uuid,
        change: &SkillChange<'_>,
        approver: Option<Uuid>,
        approver_email: &str,
        note: Option<&str>,
    ) -> StoreResult<(ChangeProposal, Skill)> {
        let mut tx = self.begin().await?;
        let proposal = lock_pending(&mut tx, org_id, proposal_id, "skill").await?;
        let (skill, changed) = update_skill_tx(
            &mut tx,
            org_id,
            proposal.resource_id,
            proposal.author_user_id,
            change,
            Some(proposal.base_version),
        )
        .await?;
        if !changed {
            return Err(StoreError::Conflict(
                "nothing changed: this content is already the current version".into(),
            ));
        }
        let approved = finish_approval(
            &mut tx,
            &proposal,
            skill.version,
            approver,
            approver_email,
            note,
        )
        .await?;
        tx.commit().await?;
        Ok((approved, skill))
    }

    // ---- policy --------------------------------------------------------------------

    pub async fn get_change_review_policy(&self, org_id: Uuid) -> StoreResult<ChangeReviewPolicy> {
        Ok(sqlx::query_as::<_, ChangeReviewPolicy>(
            "SELECT mode, require_different_reviewer, updated_by, updated_at::timestamptz AS updated_at FROM change_review_policies WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or_default())
    }

    pub async fn set_change_review_policy(
        &self,
        org_id: Uuid,
        mode: &str,
        require_different_reviewer: bool,
        updated_by: Uuid,
    ) -> StoreResult<ChangeReviewPolicy> {
        if !CHANGE_REVIEW_MODES.contains(&mode) {
            return Err(StoreError::Invalid(format!("unknown review mode '{mode}'")));
        }
        Ok(sqlx::query_as::<_, ChangeReviewPolicy>(
            r#"
            INSERT INTO change_review_policies (org_id, mode, require_different_reviewer, updated_by, updated_at)
            VALUES ($1, $2, $3, $4, now())
            ON CONFLICT (org_id) DO UPDATE
            SET mode = EXCLUDED.mode,
                require_different_reviewer = EXCLUDED.require_different_reviewer,
                updated_by = EXCLUDED.updated_by,
                updated_at = now()
            RETURNING mode, require_different_reviewer, updated_by, updated_at
            "#,
        )
        .bind(org_id)
        .bind(mode)
        .bind(require_different_reviewer)
        .bind(updated_by)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// Joins a proposal (`p`) to its agent or skill. Proposals whose resource is gone are
/// left out by the predicate.
const VISIBLE_RESOURCE_JOIN: &str = r#"
    LEFT JOIN agents a ON p.resource_type = 'agent' AND a.id = p.resource_id AND a.org_id = p.org_id
    LEFT JOIN skills s ON p.resource_type = 'skill' AND s.id = p.resource_id AND s.org_id = p.org_id
"#;

/// View access on the joined resource, with `$2..$5` = privileged, user id, team ids,
/// team isolation (see `crate::access::binds`).
const VISIBLE_RESOURCE_PREDICATE: &str = r#"
    (a.id IS NOT NULL OR s.id IS NOT NULL)
    AND ($2::bool
         OR COALESCE(a.owner_user_id, s.owner_user_id) = $3
         OR CASE WHEN $5::bool AND COALESCE(a.owner_team_id, s.owner_team_id) IS NOT NULL
              THEN COALESCE(a.owner_team_id, s.owner_team_id) = ANY($4)
              ELSE COALESCE(a.visibility, s.visibility) = 'org'
                   OR (COALESCE(a.visibility, s.visibility) = 'team'
                       AND COALESCE(a.owner_team_id, s.owner_team_id) = ANY($4))
                   OR EXISTS (SELECT 1 FROM team_members lm
                              WHERE lm.team_id = COALESCE(a.owner_team_id, s.owner_team_id)
                                AND lm.user_id = $3 AND lm.role = 'lead') END)
"#;

async fn insert_skill_version(
    tx: &mut Transaction<'_, Postgres>,
    skill_id: Uuid,
    actor: Option<Uuid>,
) -> StoreResult<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"
        INSERT INTO skill_versions (id, org_id, skill_id, version, name, description, content, files, required_tools, checksum, created_by)
        SELECT $1, s.org_id, s.id, s.version, s.name, s.description, s.content,
               COALESCE(s.files, '{{}}'::jsonb), s.required_tools, {SKILL_CHECKSUM_SQL}, $2
        FROM skills s WHERE s.id = $3
        "#
    )))
    .bind(Uuid::now_v7())
    .bind(actor)
    .bind(skill_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn update_skill_tx(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    skill_id: Uuid,
    actor: Option<Uuid>,
    change: &SkillChange<'_>,
    expected_version: Option<i32>,
) -> StoreResult<(Skill, bool)> {
    let current =
        sqlx::query_as::<_, Skill>("SELECT * FROM skills WHERE org_id = $1 AND id = $2 FOR UPDATE")
            .bind(org_id)
            .bind(skill_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| StoreError::NotFound("skill".into()))?;
    if let Some(expected) = expected_version {
        if expected != current.version {
            return Err(StoreError::Conflict(format!(
                "the skill has changed since version {expected}; it is now at version {}. Reload and try again",
                current.version
            )));
        }
    }
    let unchanged = change.name.is_none_or(|name| name == current.name)
        && change
            .description
            .is_none_or(|description| description == current.description)
        && change
            .content
            .is_none_or(|content| content == current.content)
        && change.files.is_none_or(|files| *files == current.files)
        && change
            .required_tools
            .is_none_or(|tools| tools == current.required_tools.as_slice());
    if unchanged {
        return Ok((current, false));
    }
    let skill = sqlx::query_as::<_, Skill>(
        r#"
        UPDATE skills
        SET name = COALESCE($3, name),
            description = COALESCE($4, description),
            content = COALESCE($5, content),
            files = COALESCE($6, files),
            required_tools = COALESCE($7, required_tools),
            version = version + 1,
            updated_at = now()
        WHERE org_id = $1 AND id = $2
        RETURNING *
        "#,
    )
    .bind(org_id)
    .bind(skill_id)
    .bind(change.name)
    .bind(change.description)
    .bind(change.content)
    .bind(change.files)
    .bind(change.required_tools)
    .fetch_one(&mut **tx)
    .await?;
    insert_skill_version(tx, skill.id, actor).await?;
    Ok((skill, true))
}

async fn lock_pending(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    proposal_id: Uuid,
    resource_type: &str,
) -> StoreResult<ChangeProposal> {
    // Lock the agent or skill before the proposal. Approving one proposal supersedes the
    // others for the same resource, so two approvals that each locked their own proposal
    // first would deadlock waiting for each other's row.
    let table = match resource_type {
        "agent" => "agents",
        "skill" => "skills",
        other => {
            return Err(StoreError::Invalid(format!(
                "unknown resource type '{other}'"
            )))
        }
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT r.id FROM {table} r
         JOIN change_proposals p ON p.resource_id = r.id AND p.resource_type = $3
         WHERE p.org_id = $1 AND p.id = $2 AND r.org_id = $1
         FOR UPDATE OF r"
    )))
    .bind(org_id)
    .bind(proposal_id)
    .bind(resource_type)
    .fetch_optional(&mut **tx)
    .await?;
    let proposal = sqlx::query_as::<_, ChangeProposal>(
        "SELECT * FROM change_proposals WHERE org_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(org_id)
    .bind(proposal_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StoreError::NotFound("change proposal".into()))?;
    if proposal.resource_type != resource_type {
        return Err(StoreError::Invalid(format!(
            "this proposal changes a {}, not a {resource_type}",
            proposal.resource_type
        )));
    }
    if proposal.status != "pending" {
        return Err(StoreError::Conflict(format!(
            "this proposal is {}, not pending",
            proposal.status
        )));
    }
    Ok(proposal)
}

async fn finish_approval(
    tx: &mut Transaction<'_, Postgres>,
    proposal: &ChangeProposal,
    result_version: i32,
    approver: Option<Uuid>,
    approver_email: &str,
    note: Option<&str>,
) -> StoreResult<ChangeProposal> {
    let approved = sqlx::query_as::<_, ChangeProposal>(
        r#"
        UPDATE change_proposals
        SET status = 'approved', decided_by = $3, decided_by_email = $4, decided_at = now(),
            decision_note = $5, result_version = $6, updated_at = now()
        WHERE org_id = $1 AND id = $2
        RETURNING *
        "#,
    )
    .bind(proposal.org_id)
    .bind(proposal.id)
    .bind(approver)
    .bind(approver_email)
    .bind(note)
    .bind(result_version)
    .fetch_one(&mut **tx)
    .await?;
    // Every other pending proposal was written against an older version and can no
    // longer be approved.
    sqlx::query(
        r#"
        UPDATE change_proposals
        SET status = 'superseded', decided_at = now(), updated_at = now(),
            decision_note = 'superseded by version ' || $4::text
        WHERE org_id = $1 AND resource_type = $2 AND resource_id = $3
          AND status = 'pending' AND id <> $5
        "#,
    )
    .bind(proposal.org_id)
    .bind(&proposal.resource_type)
    .bind(proposal.resource_id)
    .bind(result_version)
    .bind(proposal.id)
    .execute(&mut **tx)
    .await?;
    Ok(approved)
}
