use chrono::Utc;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use orbit_domain::{new_id, slugify, AgentDefinition, AgentStatus, ValidationReport};

use crate::models::{Agent, AgentActivity, AgentCounts, AgentVersion, AgentWithSpec};
use crate::triggers::sync_agent_triggers;
use crate::{decode_cursor, like_literal, page_of, Store, StoreError, StoreResult};

impl Store {
    /// Create an agent and its first immutable version.
    pub async fn create_agent(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        definition: &AgentDefinition,
    ) -> StoreResult<(Agent, AgentVersion)> {
        let mut tx = self.begin().await?;
        let slug = self
            .unique_agent_slug(&mut tx, org_id, &slugify(&definition.metadata.name))
            .await?;
        let checksum = definition.checksum();
        let spec_json = serde_json::to_value(&definition.spec)
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        let mut agent = sqlx::query_as::<_, Agent>(
            r#"
            INSERT INTO agents (id, org_id, slug, name, description, status, current_version, labels, created_by, owner_user_id,
                                visibility, owner_team_id)
            VALUES ($1, $2, $3, $4, $5, 'draft', 1, $6, $7, $7, $8, $9)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(&slug)
        .bind(&definition.metadata.name)
        .bind(&definition.metadata.description)
        .bind(serde_json::to_value(&definition.metadata.labels).unwrap_or_default())
        .bind(actor)
        .bind(self.new_item_visibility())
        .bind(self.new_item_team())
        .fetch_one(&mut *tx)
        .await?;
        self.keep_new_item_team(&mut tx, "agents", agent.id, &mut agent.owner_team_id)
            .await?;

        let version = sqlx::query_as::<_, AgentVersion>(
            r#"
            INSERT INTO agent_versions (id, org_id, agent_id, version, spec, definition_yaml, checksum, created_by)
            VALUES ($1, $2, $3, 1, $4, $5, $6, $7)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(agent.id)
        .bind(&spec_json)
        .bind(definition.to_yaml().unwrap_or_default())
        .bind(&checksum)
        .bind(actor)
        .fetch_one(&mut *tx)
        .await?;

        sync_agent_triggers(&mut tx, org_id, agent.id, &definition.spec.triggers).await?;
        tx.commit().await?;
        Ok((agent, version))
    }

    async fn unique_agent_slug(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        base: &str,
    ) -> StoreResult<String> {
        // Creates of one organization take turns, so two do not pick the same free slug.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('agent-slug:' || $1::text, 0))")
            .bind(org_id)
            .execute(&mut **tx)
            .await?;
        let mut candidate = base.to_string();
        for attempt in 2..100 {
            let exists: Option<(Uuid,)> =
                sqlx::query_as("SELECT id FROM agents WHERE org_id = $1 AND slug = $2")
                    .bind(org_id)
                    .bind(&candidate)
                    .fetch_optional(&mut **tx)
                    .await?;
            if exists.is_none() {
                return Ok(candidate);
            }
            candidate = format!("{base}-{attempt}");
        }
        Err(StoreError::Conflict(
            "could not allocate a unique agent slug".into(),
        ))
    }

    pub async fn get_agent(&self, org_id: Uuid, agent_id: Uuid) -> StoreResult<Agent> {
        sqlx::query_as::<_, Agent>("SELECT * FROM agents WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(agent_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("agent".into()))
    }

    pub async fn get_agent_version(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        version: i32,
    ) -> StoreResult<AgentVersion> {
        sqlx::query_as::<_, AgentVersion>(
            "SELECT * FROM agent_versions WHERE org_id = $1 AND agent_id = $2 AND version = $3",
        )
        .bind(org_id)
        .bind(agent_id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("agent version".into()))
    }

    pub async fn get_current_version(
        &self,
        org_id: Uuid,
        agent: &Agent,
    ) -> StoreResult<AgentVersion> {
        self.get_agent_version(org_id, agent.id, agent.current_version)
            .await
    }

    /// List agents with their current spec in one query.
    #[allow(clippy::type_complexity)]
    /// Agents matching `filter`, newest first. `filter.status` is an agent status, or
    /// `current` for every agent that is not archived (what a person means by "my agents").
    pub async fn list_agents(
        &self,
        org_id: Uuid,
        limit: i64,
        cursor: Option<&str>,
        filter: &AgentListFilter<'_>,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<(Vec<AgentWithSpec>, Option<String>, i64)> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        let (cursor_ts, cursor_id) = match cursor {
            Some(raw) => match decode_cursor(raw)? {
                Some((ts, id)) => (Some(ts), Some(id)),
                None => (None, None),
            },
            None => (None, None),
        };
        let terms = filter.terms();
        let filter_sql = agent_filter_sql();
        let sql = format!(
            r#"
            SELECT a.*, av.spec
            FROM agents a
            LEFT JOIN agent_versions av ON av.agent_id = a.id AND av.version = a.current_version
            WHERE {filter_sql}
              AND ($12::timestamptz IS NULL OR (a.created_at, a.id) < ($12::timestamptz, $13::uuid))
            ORDER BY a.created_at DESC, a.id DESC
            LIMIT $14
            "#
        );
        let rows = sqlx::query_as::<_, AgentWithSpec>(sqlx::AssertSqlSafe(sql))
            .bind(org_id)
            .bind(filter.status)
            .bind(&terms)
            .bind(filter.team.is_no_team())
            .bind(filter.team.team_id())
            .bind(filter.visibility)
            .bind(filter.attention)
            .bind(privileged)
            .bind(user_id)
            .bind(&team_ids)
            .bind(isolation)
            .bind(cursor_ts)
            .bind(cursor_id)
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await?;

        let count_sql = format!(
            r#"
            SELECT COUNT(*) FROM agents a
            LEFT JOIN agent_versions av ON av.agent_id = a.id AND av.version = a.current_version
            WHERE {filter_sql}
            "#
        );
        let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(count_sql))
            .bind(org_id)
            .bind(filter.status)
            .bind(&terms)
            .bind(filter.team.is_no_team())
            .bind(filter.team.team_id())
            .bind(filter.visibility)
            .bind(filter.attention)
            .bind(privileged)
            .bind(user_id)
            .bind(&team_ids)
            .bind(isolation)
            .fetch_one(&self.pool)
            .await?;

        let (rows, next) = page_of(rows, limit, |row| (row.agent.created_at, row.agent.id));
        Ok((rows, next, total))
    }

    /// How many agents each status filter would show under the other filters (search,
    /// team, visibility), and how many of the agents that are not archived need attention.
    /// `filter.status` and `filter.attention` are ignored.
    pub async fn count_agents(
        &self,
        org_id: Uuid,
        filter: &AgentListFilter<'_>,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<AgentCounts> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        let terms = filter.terms();
        let filter_sql = agent_filter_sql();
        let needs_attention = needs_attention_sql();
        let sql = format!(
            r#"
            SELECT
              COUNT(*) FILTER (WHERE a.status = 'draft') AS draft,
              COUNT(*) FILTER (WHERE a.status = 'active') AS active,
              COUNT(*) FILTER (WHERE a.status = 'paused') AS paused,
              COUNT(*) FILTER (WHERE a.status = 'archived') AS archived,
              COUNT(*) FILTER (WHERE a.status <> 'archived' AND {needs_attention}) AS attention
            FROM agents a
            LEFT JOIN agent_versions av ON av.agent_id = a.id AND av.version = a.current_version
            WHERE {filter_sql}
            "#
        );
        let counts = sqlx::query_as::<_, AgentCounts>(sqlx::AssertSqlSafe(sql))
            .bind(org_id)
            .bind(None::<&str>)
            .bind(&terms)
            .bind(filter.team.is_no_team())
            .bind(filter.team.team_id())
            .bind(filter.visibility)
            .bind(false)
            .bind(privileged)
            .bind(user_id)
            .bind(&team_ids)
            .bind(isolation)
            .fetch_one(&self.pool)
            .await?;
        Ok(counts)
    }

    /// What each agent is doing: its latest run that is not archived, how many runs are
    /// in flight or waiting for an approval, and when an enabled schedule fires next
    /// (only for active agents: schedules on other agents are skipped).
    pub async fn agent_activity(
        &self,
        org_id: Uuid,
        agent_ids: &[Uuid],
    ) -> StoreResult<Vec<AgentActivity>> {
        if agent_ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(
            sqlx::query_as::<_, AgentActivity>(sqlx::AssertSqlSafe(format!(
                r#"
            SELECT a.id AS agent_id,
                   last.id AS last_execution_id,
                   last.status AS last_status,
                   COALESCE(last.waits, false) AS last_waits,
                   COALESCE(last.finished_at, last.started_at, last.created_at) AS last_at,
                   (SELECT COUNT(*) FROM executions e
                     WHERE e.agent_id = a.id AND e.status IN ('queued', 'dispatched', 'running')
                       AND NOT {RUN_WAITS}) AS running,
                   (SELECT COUNT(*) FROM executions e
                     WHERE e.agent_id = a.id AND {RUN_WAITS}) AS awaiting_approval,
                   CASE WHEN a.status = 'active' THEN
                     (SELECT MIN(t.next_run_at) FROM triggers t
                       WHERE t.agent_id = a.id AND t.enabled AND t.kind = 'schedule')
                   END AS next_trigger_at
            FROM agents a
            LEFT JOIN LATERAL (
              SELECT e.id, e.status, e.created_at, e.started_at, e.finished_at,
                     {RUN_WAITS} AS waits
              FROM executions e
              WHERE e.agent_id = a.id AND e.archived_at IS NULL
              ORDER BY e.created_at DESC, e.id DESC
              LIMIT 1
            ) last ON true
            WHERE a.org_id = $1 AND a.id = ANY($2)
            "#,
            )))
            .bind(org_id)
            .bind(agent_ids)
            .fetch_all(&self.pool)
            .await?,
        )
    }

    pub async fn update_agent_metadata(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        name: Option<&str>,
        description: Option<&str>,
        labels: Option<&Value>,
    ) -> StoreResult<Agent> {
        sqlx::query_as::<_, Agent>(
            r#"
            UPDATE agents
            SET name = COALESCE($3, name),
                description = COALESCE($4, description),
                labels = COALESCE($5, labels),
                updated_at = now()
            WHERE org_id = $1 AND id = $2 AND status <> 'archived'
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(agent_id)
        .bind(name)
        .bind(description)
        .bind(labels)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("agent".into()))
    }

    /// Append an immutable version. Rejects a spec identical to the current version
    /// (same checksum); one identical to an older version is appended as the next
    /// version, so an agent can return to an earlier configuration.
    pub async fn add_agent_version(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        actor: Option<Uuid>,
        definition: &AgentDefinition,
    ) -> StoreResult<(Agent, AgentVersion)> {
        self.add_agent_version_expecting(org_id, agent_id, actor, definition, None)
            .await
    }

    /// [`Self::add_agent_version`] for an edit that started from a known version: when
    /// `expected_version` is given and the agent has moved on since, nothing is written
    /// and a `Conflict` says so. Checked under the row lock, so two people saving at the
    /// same moment cannot both win.
    pub async fn add_agent_version_expecting(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        actor: Option<Uuid>,
        definition: &AgentDefinition,
        expected_version: Option<i32>,
    ) -> StoreResult<(Agent, AgentVersion)> {
        let mut tx = self.begin().await?;
        let written = add_agent_version_tx(
            &mut tx,
            org_id,
            agent_id,
            actor,
            definition,
            expected_version,
        )
        .await?;
        tx.commit().await?;
        Ok(written)
    }
}

/// The version write of [`Store::add_agent_version_expecting`] inside a caller's
/// transaction, so approving a change proposal and creating its version commit together.
pub(crate) async fn add_agent_version_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
    agent_id: Uuid,
    actor: Option<Uuid>,
    definition: &AgentDefinition,
    expected_version: Option<i32>,
) -> StoreResult<(Agent, AgentVersion)> {
    {
        let current = sqlx::query_as::<_, Agent>(
            "SELECT * FROM agents WHERE org_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(org_id)
        .bind(agent_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("agent".into()))?;
        if current.status == "archived" {
            return Err(StoreError::Invalid(
                "archived agents cannot be modified".into(),
            ));
        }
        if let Some(expected) = expected_version {
            if expected != current.current_version {
                return Err(StoreError::Conflict(stale_version_message(
                    expected,
                    current.current_version,
                )));
            }
        }

        let checksum = definition.checksum();
        let unchanged: Option<(Uuid,)> = sqlx::query_as(
            "SELECT id FROM agent_versions WHERE agent_id = $1 AND version = $2 AND checksum = $3",
        )
        .bind(agent_id)
        .bind(current.current_version)
        .bind(&checksum)
        .fetch_optional(&mut **tx)
        .await?;
        if unchanged.is_some() {
            return Err(StoreError::Conflict(
                "nothing changed: this configuration is already the current version".into(),
            ));
        }

        let next_version = current.current_version + 1;
        let spec_json = serde_json::to_value(&definition.spec)
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        let version = sqlx::query_as::<_, AgentVersion>(
            r#"
            INSERT INTO agent_versions (id, org_id, agent_id, version, spec, definition_yaml, checksum, created_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(agent_id)
        .bind(next_version)
        .bind(&spec_json)
        .bind(definition.to_yaml().unwrap_or_default())
        .bind(&checksum)
        .bind(actor)
        .fetch_one(&mut **tx)
        .await?;

        let agent = sqlx::query_as::<_, Agent>(
            r#"
            UPDATE agents
            SET current_version = $3, name = $4, description = $5, labels = $6,
                updated_at = now()
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(agent_id)
        .bind(next_version)
        .bind(&definition.metadata.name)
        .bind(&definition.metadata.description)
        .bind(sqlx::types::Json(&definition.metadata.labels))
        .fetch_one(&mut **tx)
        .await?;

        sync_agent_triggers(tx, org_id, agent_id, &definition.spec.triggers).await?;
        Ok((agent, version))
    }
}

impl Store {
    pub async fn list_agent_versions(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
    ) -> StoreResult<Vec<AgentVersion>> {
        Ok(sqlx::query_as::<_, AgentVersion>(
            "SELECT * FROM agent_versions WHERE org_id = $1 AND agent_id = $2 ORDER BY version DESC",
        )
        .bind(org_id)
        .bind(agent_id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn set_agent_status(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        target: AgentStatus,
    ) -> StoreResult<Agent> {
        let current = self.get_agent(org_id, agent_id).await?;
        let current_status = AgentStatus::parse(&current.status).unwrap_or(AgentStatus::Draft);
        // Archiving an already-archived agent is idempotent (no error).
        if current_status == AgentStatus::Archived && target == AgentStatus::Archived {
            return Ok(current);
        }
        let allowed = match target {
            AgentStatus::Active => current_status.can_activate(),
            AgentStatus::Paused => current_status.can_pause(),
            AgentStatus::Archived => current_status.can_archive(),
            AgentStatus::Draft => false,
        };
        if !allowed {
            return Err(StoreError::Conflict(format!(
                "cannot transition agent from {} to {}",
                current_status.as_str(),
                target.as_str()
            )));
        }
        if target == AgentStatus::Active && current.current_version < 1 {
            return Err(StoreError::Invalid(
                "agent has no configuration version to activate".into(),
            ));
        }
        // `archived_at` is set on archive and cleared when the agent is restored.
        let archived_at = (target == AgentStatus::Archived).then(Utc::now);
        sqlx::query_as::<_, Agent>(
            r#"
            UPDATE agents
            SET status = $3, archived_at = $4, updated_at = now()
            WHERE org_id = $1 AND id = $2 AND status = $5
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(agent_id)
        .bind(target.as_str())
        .bind(archived_at)
        .bind(current_status.as_str())
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::Conflict("agent status changed concurrently; retry".into()))
    }

    /// Permanently delete an agent together with its versions, executions and other
    /// agent-owned history, and return what went with it (for the audit entry).
    ///
    /// Refused with [`StoreError::InUse`] while an agent team, worker profile or
    /// responsibility that is not retired still names the agent (#434) or one of its
    /// executions is active, and with a `Conflict` while team run steps reference it:
    /// that history belongs to the team, not to the agent.
    pub async fn delete_agent(&self, org_id: Uuid, agent_id: Uuid) -> StoreResult<Vec<String>> {
        let mut tx = self.begin().await?;
        let removes = Self::delete_agent_in(&mut tx, org_id, agent_id).await?;
        tx.commit().await?;
        Ok(removes)
    }

    /// Check delete eligibility using the same SQL (and therefore the same FK rules) as
    /// `delete_agent`, then roll back. Used by the bulk lifecycle preview so "cannot be
    /// deleted" reflects the real database constraints, not a hand-maintained copy.
    pub async fn check_delete_agent(&self, org_id: Uuid, agent_id: Uuid) -> StoreResult<()> {
        let mut tx = self.begin().await?;
        Self::delete_agent_in(&mut tx, org_id, agent_id).await?;
        tx.rollback().await?;
        Ok(())
    }

    async fn delete_agent_in(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        org_id: Uuid,
        agent_id: Uuid,
    ) -> StoreResult<Vec<String>> {
        let found: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM agents WHERE org_id = $1 AND id = $2 FOR UPDATE")
                .bind(org_id)
                .bind(agent_id)
                .fetch_optional(&mut **tx)
                .await?;
        if found.is_none() {
            return Err(StoreError::NotFound("agent".into()));
        }
        let used_by = crate::in_use::agent_used_by(tx, org_id, agent_id).await?;
        StoreError::refuse_in_use("agent", used_by)?;
        let removes = Self::agent_cascade_in(tx, org_id, agent_id).await?;
        // Proposals have no foreign key (they cover agents and skills).
        for sql in [
            "DELETE FROM change_proposals WHERE org_id = $1 AND resource_type = 'agent' AND resource_id = $2",
            "DELETE FROM self_learning_proposals WHERE org_id = $1 AND resource_type = 'agent' AND resource_id = $2",
        ] {
            sqlx::query(sql)
                .bind(org_id)
                .bind(agent_id)
                .execute(&mut **tx)
                .await?;
        }
        sqlx::query("DELETE FROM agents WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(agent_id)
            .execute(&mut **tx)
            .await
            .map_err(agent_delete_error)?;
        Ok(removes)
    }

    /// Validation report combining domain rules with store-level checks (provider and
    /// connector existence, connection ownership).
    pub async fn validate_agent_references(
        &self,
        org_id: Uuid,
        definition: &AgentDefinition,
    ) -> StoreResult<ValidationReport> {
        let mut report = definition.validate();
        for (idx, binding) in definition.spec.connectors.iter().enumerate() {
            let connector = self
                .get_connector_by_slug(org_id, &binding.connector)
                .await?;
            let Some(connector) = connector else {
                report.push(
                    format!("spec.connectors[{idx}].connector"),
                    format!("unknown connector '{}'", binding.connector),
                );
                continue;
            };
            // Capability ids must exist in the connector catalog with a parseable effect:
            // grants for anything else would be dropped at run time (fail closed).
            for (cap_idx, capability) in binding.capabilities.iter().enumerate() {
                let known = connector
                    .capabilities
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|item| item.get("id").and_then(|id| id.as_str()) == Some(capability))
                    .and_then(|item| item.get("effect").and_then(|effect| effect.as_str()))
                    .and_then(orbit_domain::CapabilityEffect::parse)
                    .is_some();
                if !known {
                    report.push(
                        format!("spec.connectors[{idx}].capabilities[{cap_idx}]"),
                        format!(
                            "unknown capability '{capability}' for connector '{}'",
                            binding.connector
                        ),
                    );
                }
            }
            if let Some(connection_id) = binding.connection_id {
                match self.get_connection(org_id, connection_id).await {
                    Ok(connection) => {
                        if connection.connector_id != connector.id {
                            report.push(
                                format!("spec.connectors[{idx}].connectionId"),
                                "connection does not belong to this connector",
                            );
                        }
                    }
                    Err(StoreError::NotFound(_)) => report.push(
                        format!("spec.connectors[{idx}].connectionId"),
                        "connection not found in this organization",
                    ),
                    Err(err) => return Err(err),
                }
            }
        }
        for (idx, skill_slug) in definition.spec.skills.iter().enumerate() {
            if self.get_skill_by_slug(org_id, skill_slug).await?.is_none() {
                report.push(
                    format!("spec.skills[{idx}]"),
                    format!("unknown skill '{skill_slug}'"),
                );
            }
        }
        if definition.spec.model.management == orbit_domain::ModelManagement::Platform {
            if let Some(provider_name) = &definition.spec.model.provider {
                if self
                    .get_provider_by_name(org_id, provider_name)
                    .await?
                    .is_none()
                {
                    report.push(
                        "spec.model.provider",
                        format!("unknown provider '{provider_name}'"),
                    );
                }
            }
        }
        Ok(report)
    }
}

impl Store {
    pub async fn get_agent_version_by_id(
        &self,
        org_id: Uuid,
        version_id: Uuid,
    ) -> StoreResult<AgentVersion> {
        sqlx::query_as::<_, AgentVersion>(
            "SELECT * FROM agent_versions WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(version_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("agent version".into()))
    }
}

impl Store {
    /// Installation-wide agent count used for the license limit.
    pub async fn count_agents_installation(&self) -> StoreResult<i64> {
        Ok(
            sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE status <> 'archived'")
                .fetch_one(&self.pool)
                .await?,
        )
    }
}

/// Translate the FK violation raised by an agent delete into an actionable conflict.
fn agent_delete_error(error: sqlx::Error) -> StoreError {
    let constraint = error
        .as_database_error()
        .filter(|db| db.is_foreign_key_violation())
        .and_then(|db| db.constraint().map(str::to_owned));
    match constraint.as_deref() {
        Some(name) if name.starts_with("team_steps_") => StoreError::Conflict(
            "agent is used by agent team runs; delete those runs or archive the agent instead"
                .into(),
        ),
        Some(_) => StoreError::Conflict(
            "agent is still referenced by other records; archive it instead".into(),
        ),
        None => error.into(),
    }
}

/// What a person sees when their edit started from an older version of the agent.
pub fn stale_version_message(expected: i32, current: i32) -> String {
    format!(
        "this agent changed while you were editing: you started from version {expected} and it is \
         now version {current}. Reload to see the latest configuration, then make your changes again"
    )
}

/// Whether the run `e` waits for a person. A worker keeps the run `running` while it waits,
/// so a pending approval counts too: the rule of the executions list and the Overview.
const RUN_WAITS: &str = r#"(e.status = 'awaiting_approval' OR (
    e.status IN ('dispatched', 'running') AND EXISTS (
        SELECT 1 FROM approvals p WHERE p.execution_id = e.id AND p.status = 'pending')))"#;

/// An agent that needs a person: a run is waiting for an approval, or its latest run that
/// is not archived failed or timed out. Kept next to `AgentActivity::needs_attention`,
/// which applies the same rule to one agent's activity.
fn needs_attention_sql() -> String {
    format!(
        r#"(
    EXISTS (SELECT 1 FROM executions e WHERE e.agent_id = a.id AND {RUN_WAITS})
    OR (SELECT e.status FROM executions e
        WHERE e.agent_id = a.id AND e.archived_at IS NULL
        ORDER BY e.created_at DESC, e.id DESC LIMIT 1) IN ('failed', 'timed_out')
)"#
    )
}

/// The list filter and access check shared by `list_agents` and `count_agents`. Binds:
/// $1 org, $2 status, $3 search terms, $4 no team, $5 team, $6 visibility, $7 attention,
/// $8-$11 access. Expects `agents a` joined with its current version as `av`.
fn agent_filter_sql() -> String {
    let needs_attention = needs_attention_sql();
    format!(
        r#"a.org_id = $1
  AND ($2::text IS NULL
       OR CASE WHEN $2 = 'current' THEN a.status <> 'archived' ELSE a.status = $2 END)
  AND NOT EXISTS (
    SELECT 1 FROM unnest($3::text[]) AS term
    WHERE NOT (a.name ILIKE '%' || term || '%' ESCAPE '\'
               OR a.description ILIKE '%' || term || '%' ESCAPE '\'
               OR a.slug ILIKE '%' || term || '%' ESCAPE '\'
               OR COALESCE(av.spec -> 'harness' ->> 'type', '') ILIKE '%' || term || '%' ESCAPE '\'))
  AND (NOT $4::bool OR a.owner_team_id IS NULL)
  AND ($5::uuid IS NULL OR a.owner_team_id = $5)
  AND ($6::text IS NULL OR a.visibility = $6)
  AND (NOT $7::bool OR (a.status <> 'archived' AND {needs_attention}))
  AND ($8::bool OR a.owner_user_id = $9
       OR CASE WHEN $11::bool AND a.owner_team_id IS NOT NULL
            THEN a.owner_team_id = ANY($10)
            ELSE a.visibility = 'org'
                 OR (a.visibility = 'team' AND a.owner_team_id = ANY($10)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = a.owner_team_id AND lm.user_id = $9 AND lm.role = 'lead') END)"#
    )
}

/// Which owning team to list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TeamFilter {
    #[default]
    Any,
    /// Agents without an owning team.
    None,
    Team(Uuid),
}

impl TeamFilter {
    fn is_no_team(self) -> bool {
        matches!(self, Self::None)
    }

    fn team_id(self) -> Option<Uuid> {
        match self {
            Self::Team(id) => Some(id),
            _ => None,
        }
    }
}

/// Filters for `list_agents` and `count_agents`.
#[derive(Debug, Clone, Default)]
pub struct AgentListFilter<'a> {
    /// An agent status, or `current` for every agent that is not archived.
    pub status: Option<&'a str>,
    /// Words that must each appear in the name, description, slug or harness.
    pub query: Option<&'a str>,
    pub team: TeamFilter,
    /// `private`, `team` or `org`.
    pub visibility: Option<&'a str>,
    /// Only agents that need attention (see `needs_attention_sql`).
    pub attention: bool,
}

impl AgentListFilter<'_> {
    /// The search words, with `LIKE` wildcards escaped so they match literally.
    fn terms(&self) -> Vec<String> {
        self.query
            .unwrap_or_default()
            .split_whitespace()
            .map(like_literal)
            .collect()
    }
}
