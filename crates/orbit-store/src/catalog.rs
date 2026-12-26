use serde_json::Value;
use uuid::Uuid;

use orbit_contracts::{ConnectorManifest, HarnessDescriptor};
use orbit_domain::new_id;

use crate::models::{
    Agent, Connection, ConnectionUsageRow, ConnectionWithConnector, ConnectorRecord, HarnessRecord,
    Provider,
};
use crate::{Store, StoreError, StoreResult};

impl Store {
    // -------------------------------------------------------------------- harnesses

    /// Upsert the built-in harness catalog from the adapter registry.
    pub async fn upsert_harness_descriptor(
        &self,
        descriptor: &HarnessDescriptor,
    ) -> StoreResult<HarnessRecord> {
        let capabilities = serde_json::to_value(&descriptor.capabilities)
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        let config_schema = descriptor.config_schema.clone();
        sqlx::query_as::<_, HarnessRecord>(
            r#"
            INSERT INTO harnesses (id, org_id, kind, name, description, enabled, implementation_status, capabilities, config)
            VALUES ($1, NULL, $2, $3, $4, true, $5, $6, $7)
            ON CONFLICT (kind) WHERE org_id IS NULL
            DO UPDATE SET
                name = EXCLUDED.name,
                description = EXCLUDED.description,
                implementation_status = EXCLUDED.implementation_status,
                capabilities = EXCLUDED.capabilities,
                config = EXCLUDED.config,
                updated_at = now()
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(descriptor.kind.as_str())
        .bind(&descriptor.name)
        .bind(&descriptor.description)
        .bind(descriptor.implementation_status.as_str())
        .bind(capabilities)
        .bind(config_schema)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn list_harnesses(&self, org_id: Uuid) -> StoreResult<Vec<HarnessRecord>> {
        Ok(sqlx::query_as::<_, HarnessRecord>(
            r#"
            SELECT * FROM harnesses
            WHERE org_id IS NULL OR org_id = $1
            ORDER BY kind ASC
            "#,
        )
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_harness_by_kind(
        &self,
        org_id: Uuid,
        kind: &str,
    ) -> StoreResult<Option<HarnessRecord>> {
        Ok(sqlx::query_as::<_, HarnessRecord>(
            r#"
            SELECT * FROM harnesses
            WHERE (org_id IS NULL OR org_id = $1) AND kind = $2
            ORDER BY org_id NULLS LAST
            LIMIT 1
            "#,
        )
        .bind(org_id)
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?)
    }

    // ------------------------------------------------------------------- providers

    #[allow(clippy::too_many_arguments)]
    pub async fn create_provider(
        &self,
        org_id: Uuid,
        owner: Option<Uuid>,
        name: &str,
        kind: &str,
        config: &Value,
        secret_ref: Option<&str>,
        enabled: bool,
    ) -> StoreResult<Provider> {
        let mut tx = self.begin().await?;
        let mut provider = sqlx::query_as::<_, Provider>(
            r#"
            INSERT INTO providers (id, org_id, name, kind, config, secret_ref, enabled, owner_user_id,
                                   visibility, owner_team_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(name)
        .bind(kind)
        .bind(config)
        .bind(secret_ref)
        .bind(enabled)
        .bind(owner)
        .bind(self.new_item_visibility())
        .bind(self.new_item_team())
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .map(|d| d.is_unique_violation())
                .unwrap_or(false)
            {
                StoreError::Conflict(format!("provider '{name}' already exists"))
            } else {
                e.into()
            }
        })?;
        self.keep_new_item_team(
            &mut tx,
            "providers",
            provider.id,
            &mut provider.owner_team_id,
        )
        .await?;
        tx.commit().await?;
        Ok(provider)
    }

    pub async fn list_providers(
        &self,
        org_id: Uuid,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<Vec<Provider>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        Ok(sqlx::query_as::<_, Provider>(
            r#"
            SELECT * FROM providers
            WHERE org_id = $1
              AND ($2::bool OR owner_user_id = $3
                   OR CASE WHEN $5::bool AND owner_team_id IS NOT NULL
                        THEN owner_team_id = ANY($4)
                        ELSE visibility = 'org'
                             OR (visibility = 'team' AND owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = owner_team_id AND lm.user_id = $3 AND lm.role = 'lead') END)
            ORDER BY created_at DESC
            "#,
        )
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_provider(&self, org_id: Uuid, provider_id: Uuid) -> StoreResult<Provider> {
        sqlx::query_as::<_, Provider>("SELECT * FROM providers WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(provider_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("provider".into()))
    }

    pub async fn get_provider_by_name(
        &self,
        org_id: Uuid,
        name: &str,
    ) -> StoreResult<Option<Provider>> {
        Ok(
            sqlx::query_as::<_, Provider>(
                "SELECT * FROM providers WHERE org_id = $1 AND name = $2",
            )
            .bind(org_id)
            .bind(name)
            .fetch_optional(&self.pool)
            .await?,
        )
    }

    /// The enabled harness-managed provider whose harness-side provider id
    /// (`config.provider`) is `key`, oldest first. Agent definitions written by the web app
    /// store that id rather than the ORBIT provider name.
    pub async fn find_harness_managed_provider(
        &self,
        org_id: Uuid,
        key: &str,
    ) -> StoreResult<Option<Provider>> {
        Ok(sqlx::query_as::<_, Provider>(
            r#"
            SELECT * FROM providers
            WHERE org_id = $1 AND kind = 'harness_managed' AND enabled
              AND config->>'provider' = $2
            ORDER BY created_at ASC
            LIMIT 1
            "#,
        )
        .bind(org_id)
        .bind(key)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn update_provider(
        &self,
        org_id: Uuid,
        provider_id: Uuid,
        name: Option<&str>,
        config: Option<&Value>,
        secret_ref: Option<&str>,
        enabled: Option<bool>,
    ) -> StoreResult<Provider> {
        let mut tx = self.begin().await?;
        let (old_name, old_config): (String, Value) = sqlx::query_as(
            "SELECT name, config FROM providers WHERE org_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(org_id)
        .bind(provider_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("provider".into()))?;
        let forget_test = secret_ref.is_some()
            || config.is_some_and(|config| tested_target(config) != tested_target(&old_config));
        let provider = sqlx::query_as::<_, Provider>(
            r#"
            UPDATE providers
            SET name = COALESCE($3, name),
                config = COALESCE($4, config),
                secret_ref = COALESCE($5, secret_ref),
                enabled = COALESCE($6, enabled),
                -- A test result describes the stored base URL and credential. Once either
                -- changes it says nothing about the provider any more.
                last_test_at = CASE WHEN $7 THEN NULL ELSE last_test_at END,
                last_test_ok = CASE WHEN $7 THEN NULL ELSE last_test_ok END,
                last_test_latency_ms = CASE WHEN $7 THEN NULL ELSE last_test_latency_ms END,
                last_test_model_count = CASE WHEN $7 THEN NULL ELSE last_test_model_count END,
                last_test_error = CASE WHEN $7 THEN NULL ELSE last_test_error END,
                updated_at = now()
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(provider_id)
        .bind(name)
        .bind(config)
        .bind(secret_ref)
        .bind(enabled)
        .bind(forget_test)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("provider".into()))?;
        if let Some(new_name) = name.map(str::trim).filter(|name| *name != old_name) {
            rename_provider_references(&mut tx, org_id, &old_name, new_name).await?;
        }
        tx.commit().await?;
        Ok(provider)
    }

    /// Store a probed model catalog in `config.settings.models`, and nothing else, but
    /// only while the provider still has the config (apart from that catalog) and the
    /// credential that were probed. Returns whether it was stored: an edit that landed
    /// while the probe ran keeps its values, and the old endpoint's models are dropped.
    pub async fn set_probed_provider_models(
        &self,
        org_id: Uuid,
        provider_id: Uuid,
        probed_config: &Value,
        probed_secret_ref: Option<&str>,
        models: &Value,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE providers
            SET config = jsonb_set(
                    CASE WHEN jsonb_typeof(config) = 'object' THEN config ELSE '{}'::jsonb END,
                    '{settings}',
                    CASE WHEN jsonb_typeof(config->'settings') = 'object'
                         THEN config->'settings' ELSE '{}'::jsonb END
                        || jsonb_build_object('models', $5::jsonb)
                ),
                updated_at = now()
            WHERE org_id = $1 AND id = $2
              AND config #- '{settings,models}' = $3::jsonb #- '{settings,models}'
              AND secret_ref IS NOT DISTINCT FROM $4
            "#,
        )
        .bind(org_id)
        .bind(provider_id)
        .bind(probed_config)
        .bind(probed_secret_ref)
        .bind(models)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Remember the outcome of a test of `probed`, unless its config (apart from the model
    /// catalog) or credential was changed while the test ran: the answer is about the old
    /// one. Does not touch `updated_at`: testing a provider does not change it.
    pub async fn record_provider_test(
        &self,
        probed: &Provider,
        ok: bool,
        latency_ms: i64,
        model_count: i32,
        error: Option<&str>,
    ) -> StoreResult<()> {
        let error = error.map(|message| message.chars().take(TEST_ERROR_MAX).collect::<String>());
        sqlx::query(
            r#"
            UPDATE providers
            SET last_test_at = now(),
                last_test_ok = $3,
                last_test_latency_ms = $4,
                last_test_model_count = $5,
                last_test_error = $6
            WHERE org_id = $1 AND id = $2
              AND config #- '{settings,models}' = $7::jsonb #- '{settings,models}'
              AND secret_ref IS NOT DISTINCT FROM $8
            "#,
        )
        .bind(probed.org_id)
        .bind(probed.id)
        .bind(ok)
        .bind(latency_ms)
        .bind(model_count)
        .bind(error)
        .bind(&probed.config)
        .bind(&probed.secret_ref)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The agents and agent teams that name the provider, whose runs fail while it is
    /// disabled: at most [`crate::IN_USE_LIMIT`] labels. The delete refusal also lists
    /// variable sets and worker setups with a mapping that names its credential.
    pub async fn provider_used_by(
        &self,
        org_id: Uuid,
        provider_id: Uuid,
    ) -> StoreResult<Vec<String>> {
        let mut tx = self.begin().await?;
        let used_by = crate::in_use::provider_used_by(&mut tx, org_id, provider_id, false).await?;
        tx.commit().await?;
        Ok(used_by)
    }

    /// Delete a provider. Refused with [`StoreError::InUse`] while an agent or agent team
    /// names it, or a mapping of a variable set or worker setup names its credential.
    pub async fn delete_provider(&self, org_id: Uuid, provider_id: Uuid) -> StoreResult<()> {
        let mut tx = self.begin().await?;
        // Lock the row first so a concurrent rename or delete waits for this one. Saves
        // that start naming the provider do not lock it (agent references are checked
        // on the pool before the save's transaction), so one that commits while this
        // check runs is not seen by it.
        let found: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM providers WHERE org_id = $1 AND id = $2 FOR UPDATE")
                .bind(org_id)
                .bind(provider_id)
                .fetch_optional(&mut *tx)
                .await?;
        if found.is_none() {
            return Err(StoreError::NotFound("provider".into()));
        }
        let used_by = crate::in_use::provider_used_by(&mut tx, org_id, provider_id, true).await?;
        StoreError::refuse_in_use("provider", used_by)?;
        sqlx::query("DELETE FROM providers WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(provider_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    // ------------------------------------------------------------------ connectors

    pub async fn upsert_connector_manifest(
        &self,
        manifest: &ConnectorManifest,
    ) -> StoreResult<ConnectorRecord> {
        let auth = serde_json::to_value(&manifest.auth).unwrap_or_default();
        let capabilities = serde_json::to_value(&manifest.capabilities).unwrap_or_default();
        sqlx::query_as::<_, ConnectorRecord>(
            r#"
            INSERT INTO connectors (id, org_id, slug, name, version, description, auth, capabilities,
                                    config_schema, webhooks, builtin, docs_url)
            VALUES ($1, NULL, $2, $3, $4, $5, $6, $7, $8, $9, true, $10)
            ON CONFLICT (slug) WHERE org_id IS NULL
            DO UPDATE SET
                name = EXCLUDED.name,
                version = EXCLUDED.version,
                description = EXCLUDED.description,
                auth = EXCLUDED.auth,
                capabilities = EXCLUDED.capabilities,
                config_schema = EXCLUDED.config_schema,
                webhooks = EXCLUDED.webhooks,
                docs_url = EXCLUDED.docs_url
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(&manifest.slug)
        .bind(&manifest.name)
        .bind(&manifest.version)
        .bind(&manifest.description)
        .bind(auth)
        .bind(capabilities)
        .bind(&manifest.config_schema)
        .bind(manifest.webhooks)
        .bind(&manifest.docs_url)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn list_connectors(&self, org_id: Uuid) -> StoreResult<Vec<ConnectorRecord>> {
        Ok(sqlx::query_as::<_, ConnectorRecord>(
            r#"
            SELECT * FROM connectors
            WHERE org_id IS NULL OR org_id = $1
            ORDER BY name ASC
            "#,
        )
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_connector_by_slug(
        &self,
        org_id: Uuid,
        slug: &str,
    ) -> StoreResult<Option<ConnectorRecord>> {
        Ok(sqlx::query_as::<_, ConnectorRecord>(
            r#"
            SELECT * FROM connectors
            WHERE (org_id IS NULL OR org_id = $1) AND slug = $2
            ORDER BY org_id NULLS LAST
            LIMIT 1
            "#,
        )
        .bind(org_id)
        .bind(slug)
        .fetch_optional(&self.pool)
        .await?)
    }

    // ----------------------------------------------------------------- connections

    #[allow(clippy::too_many_arguments)]
    pub async fn create_connection(
        &self,
        org_id: Uuid,
        connector_id: Uuid,
        name: &str,
        config: &Value,
        scopes: &[String],
        credential_ref: Option<&str>,
        created_by: Option<Uuid>,
    ) -> StoreResult<Connection> {
        let mut tx = self.begin().await?;
        let mut connection = sqlx::query_as::<_, Connection>(
            r#"
            INSERT INTO connections (id, org_id, connector_id, name, config, scopes, credential_ref, created_by, owner_user_id,
                                     visibility, owner_team_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8, $9, $10)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(connector_id)
        .bind(name)
        .bind(config)
        .bind(scopes)
        .bind(credential_ref)
        .bind(created_by)
        .bind(self.new_item_visibility())
        .bind(self.new_item_team())
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            if e.as_database_error().map(|d| d.is_unique_violation()).unwrap_or(false) {
                StoreError::Conflict(format!("connection '{name}' already exists"))
            } else {
                e.into()
            }
        })?;
        self.keep_new_item_team(
            &mut tx,
            "connections",
            connection.id,
            &mut connection.owner_team_id,
        )
        .await?;
        tx.commit().await?;
        Ok(connection)
    }

    /// Every connection of the organization to this service that has a credential:
    /// `(connection id, credential reference)`.
    pub async fn connection_credentials(
        &self,
        org_id: Uuid,
        connector_slug: &str,
    ) -> StoreResult<Vec<(Uuid, String)>> {
        Ok(sqlx::query_as(
            "SELECT c.id, c.credential_ref FROM connections c \
             JOIN connectors conn ON conn.id = c.connector_id \
             WHERE c.org_id = $1 AND conn.slug = $2 AND c.credential_ref IS NOT NULL",
        )
        .bind(org_id)
        .bind(connector_slug)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn list_connections(
        &self,
        org_id: Uuid,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<Vec<ConnectionWithConnector>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        Ok(sqlx::query_as::<_, ConnectionWithConnector>(
            r#"
            SELECT c.*, conn.slug AS connector_slug, conn.name AS connector_name
            FROM connections c
            JOIN connectors conn ON conn.id = c.connector_id
            WHERE c.org_id = $1
              AND ($2::bool OR c.owner_user_id = $3
                   OR CASE WHEN $5::bool AND c.owner_team_id IS NOT NULL
                        THEN c.owner_team_id = ANY($4)
                        ELSE c.visibility = 'org'
                             OR (c.visibility = 'team' AND c.owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = c.owner_team_id AND lm.user_id = $3 AND lm.role = 'lead') END)
            ORDER BY c.created_at DESC
            "#,
        )
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_all(&self.pool)
        .await?)
    }

    /// A new credential also clears the last check, which was about the old one.
    pub async fn update_connection(
        &self,
        org_id: Uuid,
        connection_id: Uuid,
        name: Option<&str>,
        config: Option<&Value>,
        scopes: Option<&[String]>,
        credential_ref: Option<&str>,
    ) -> StoreResult<Connection> {
        sqlx::query_as::<_, Connection>(
            r#"
            UPDATE connections
            SET name = COALESCE($3, name),
                config = COALESCE($4, config),
                scopes = COALESCE($5, scopes),
                credential_ref = COALESCE($6, credential_ref),
                status = CASE WHEN $6 IS NOT NULL AND status = 'error' THEN 'active' ELSE status END,
                last_checked_at = CASE WHEN $6 IS NULL THEN last_checked_at END,
                last_check_message = CASE WHEN $6 IS NULL THEN last_check_message END,
                updated_at = now()
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(connection_id)
        .bind(name)
        .bind(config)
        .bind(scopes)
        .bind(credential_ref)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("connection".into()))
    }

    pub async fn get_connection(
        &self,
        org_id: Uuid,
        connection_id: Uuid,
    ) -> StoreResult<Connection> {
        sqlx::query_as::<_, Connection>("SELECT * FROM connections WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(connection_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("connection".into()))
    }

    /// Includes aliases through a direct secret reference or another connection.
    pub async fn is_kubernetes_credential(
        &self,
        org_id: Uuid,
        reference: &str,
    ) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM connections c
           JOIN connectors k ON k.id=c.connector_id WHERE c.org_id=$1
           AND c.credential_ref=$2 AND k.slug='kubernetes')",
        )
        .bind(org_id)
        .bind(reference)
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn get_connection_with_connector(
        &self,
        org_id: Uuid,
        connection_id: Uuid,
    ) -> StoreResult<ConnectionWithConnector> {
        sqlx::query_as::<_, ConnectionWithConnector>(
            r#"
            SELECT c.*, conn.slug AS connector_slug, conn.name AS connector_name
            FROM connections c
            JOIN connectors conn ON conn.id = c.connector_id
            WHERE c.org_id = $1 AND c.id = $2
            "#,
        )
        .bind(org_id)
        .bind(connection_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("connection".into()))
    }

    /// Delete a connection. Refused with [`StoreError::InUse`] while an active execution, non-archived agent, agent
    /// team, environment mapping, worker profile or responsibility that is not retired still
    /// points at it (#434).
    pub async fn delete_connection(&self, org_id: Uuid, connection_id: Uuid) -> StoreResult<()> {
        let mut tx = self.begin().await?;
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM connections WHERE org_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(org_id)
        .bind(connection_id)
        .fetch_optional(&mut *tx)
        .await?;
        if found.is_none() {
            return Err(StoreError::NotFound("connection".into()));
        }
        let used_by = crate::in_use::connection_used_by(&mut tx, org_id, connection_id).await?;
        StoreError::refuse_in_use("connection", used_by)?;
        let secret: Option<String> = sqlx::query_scalar(
            "DELETE FROM connections WHERE org_id = $1 AND id = $2 RETURNING credential_ref",
        )
        .bind(org_id)
        .bind(connection_id)
        .fetch_one(&mut *tx)
        .await?;
        if let Some(reference) = secret {
            // Serialize simultaneous removal of two owners of the same secret.
            sqlx::query(
                "SELECT reference FROM secrets WHERE org_id=$1 AND reference=$2 FOR UPDATE",
            )
            .bind(org_id)
            .bind(&reference)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "DELETE FROM secrets WHERE org_id=$1 AND reference=$2
                   AND NOT EXISTS (SELECT FROM connections WHERE credential_ref=$2)
                   AND NOT EXISTS (SELECT FROM providers WHERE secret_ref=$2)
                   AND NOT EXISTS (SELECT FROM outputs WHERE secret_ref=$2)",
            )
            .bind(org_id)
            .bind(reference)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

impl Store {
    /// Record the outcome of a connection test. A pass returns the connection to
    /// `active` (the only status workers accept), so a failed check is recoverable
    /// by testing again; `expired` and `revoked` are never overwritten by a probe.
    ///
    /// `message` says why a failed check failed and is kept (at most 500 characters) for the
    /// Connectors list; a passing check clears it. Nothing is stored when the config or the
    /// credential of `checked` was changed meanwhile: the answer is about the old one.
    pub async fn set_connection_check(
        &self,
        checked: &Connection,
        ok: bool,
        message: &str,
    ) -> StoreResult<()> {
        let message: Option<String> = (!ok).then(|| message.chars().take(500).collect());
        sqlx::query(
            "UPDATE connections
             SET status = CASE WHEN status IN ('active', 'error') THEN $3 ELSE status END,
                 last_checked_at = now(), last_check_message = $4
             WHERE org_id = $1 AND id = $2 AND config = $5 AND credential_ref IS NOT DISTINCT FROM $6",
        )
        .bind(checked.org_id)
        .bind(checked.id)
        .bind(if ok { "active" } else { "error" })
        .bind(message)
        .bind(&checked.config)
        .bind(&checked.credential_ref)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Everything that refers to a connection in the organization, for every connection at
    /// once. Uses the same sources and matching as the delete check (`connection_used_by`),
    /// without its limit, so "not used" here means a delete will not be refused for it.
    pub async fn connection_usage(&self, org_id: Uuid) -> StoreResult<Vec<ConnectionUsageRow>> {
        let query = r#"
            SELECT c.id AS connection_id, u.kind, u.id, u.name, u.owner_user_id, u.owner_team_id, u.visibility,
                   CASE WHEN u.kind = 'agent' THEN ARRAY(
                       SELECT DISTINCT p.id FROM agents a
                       JOIN agent_versions v ON v.agent_id = a.id AND v.version = a.current_version
                       CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(v.spec -> 'connectors') = 'array' THEN v.spec -> 'connectors' ELSE '[]'::jsonb END) b
                       CROSS JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof(b -> 'capabilities') = 'array' THEN b -> 'capabilities' ELSE '[]'::jsonb END) p(id)
                       WHERE a.id = u.id AND b ->> 'connectionId' = c.id::text
                       ORDER BY p.id
                   ) ELSE '{}'::text[] END AS capabilities
            FROM connections c
            JOIN LATERAL (
                SELECT 'agent' AS kind, a.id, a.name, a.owner_user_id, a.owner_team_id, a.visibility
                FROM agents a
                JOIN agent_versions v ON v.agent_id = a.id AND v.version = a.current_version
                WHERE a.org_id = $1 AND a.status <> 'archived'
                  AND EXISTS (SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(v.spec -> 'connectors') = 'array' THEN v.spec -> 'connectors' ELSE '[]'::jsonb END) b WHERE b ->> 'connectionId' = c.id::text)
                UNION
                SELECT DISTINCT 'agent', a.id, a.name, a.owner_user_id, a.owner_team_id, a.visibility
                FROM executions x JOIN agent_versions v ON v.id=x.agent_version_id
                JOIN agents a ON a.id=x.agent_id
                WHERE x.org_id=$1 AND x.status IN ('queued','dispatched','running','awaiting_approval')
                  AND (x.input->'team'->'connectionIds' ? c.id::text
                    OR EXISTS (SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(v.spec->'connectors')='array'
                        THEN v.spec->'connectors' ELSE '[]'::jsonb END) b WHERE b->>'connectionId'=c.id::text))
                UNION ALL
                SELECT 'agent_team', tm.id, tm.name, tm.owner_user_id, tm.owner_team_id, tm.visibility
                FROM agent_teams tm
                WHERE tm.org_id = $1
                  AND (tm.definition -> 'connectionIds' ? c.id::text
                       OR tm.definition -> 'workSource' ->> 'connectionId' = c.id::text)
                UNION ALL
                SELECT 'environment', e.id, e.name, e.owner_user_id, e.owner_team_id, e.visibility
                FROM env_mappings e
                WHERE e.org_id = $1
                  AND EXISTS (SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(e.mappings) = 'array' THEN e.mappings ELSE '[]'::jsonb END) m
                    WHERE m ->> 'connectionId' = c.id::text
                       OR c.credential_ref IN (m->>'secretRef',m->>'secretKey'))
                UNION ALL
                SELECT 'worker_profile', p.id, p.name, p.owner_user_id, p.owner_team_id, p.visibility
                FROM worker_profiles p
                WHERE p.org_id = $1
                  AND EXISTS (SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(p.env_mappings) = 'array' THEN p.env_mappings ELSE '[]'::jsonb END) m
                    WHERE m ->> 'connectionId' = c.id::text
                       OR c.credential_ref IN (m->>'secretRef',m->>'secretKey'))
                UNION ALL
                -- No team or visibility of its own; the API applies the responsibility
                -- read rule, and 'private' keeps any other reader to owner and admins.
                SELECT 'responsibility', r.id, r.name, r.owner_user_id, NULL::uuid, 'private'
                FROM responsibilities r
                JOIN responsibility_versions rv ON rv.responsibility_id = r.id AND rv.version = r.current_version
                WHERE r.org_id = $1 AND r.state <> 'retired'
                  AND rv.spec -> 'connections' @> to_jsonb(c.id::text)
            ) u ON true
            WHERE c.org_id = $1
            ORDER BY c.id, u.kind, u.name
        "#;
        Ok(sqlx::query_as::<_, ConnectionUsageRow>(query)
            .bind(org_id)
            .fetch_all(&self.pool)
            .await?)
    }
}

/// Rename the provider name inside current agent specs and team model overrides. Historical
/// agent versions are deliberately left untouched.
async fn rename_provider_references(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
    old_name: &str,
    new_name: &str,
) -> StoreResult<()> {
    let agents: Vec<(Uuid, String, Value)> = sqlx::query_as(
        r#"
        SELECT av.id, av.definition_yaml, av.spec
        FROM agent_versions av
        JOIN agents a ON a.id = av.agent_id AND a.current_version = av.version
        WHERE av.org_id = $1 AND av.version = a.current_version
          AND av.spec -> 'model' ->> 'provider' = $2
        "#,
    )
    .bind(org_id)
    .bind(old_name)
    .fetch_all(&mut **tx)
    .await?;
    for (version_id, yaml, mut spec) in agents {
        if let Some(model) = spec.get_mut("model").and_then(Value::as_object_mut) {
            model.insert("provider".into(), Value::String(new_name.into()));
        }
        let definition_yaml = orbit_domain::AgentDefinition::from_yaml(&yaml)
            .ok()
            .and_then(|mut definition| {
                definition.spec.model.provider = Some(new_name.to_string());
                definition.to_yaml().ok()
            })
            .unwrap_or(yaml);
        let checksum = orbit_domain::AgentDefinition::from_yaml(&definition_yaml)
            .map(|definition| definition.checksum())
            .unwrap_or_default();
        sqlx::query(
            "UPDATE agent_versions SET spec = $2, definition_yaml = $3, checksum = $4 WHERE id = $1",
        )
        .bind(version_id)
        .bind(&spec)
        .bind(&definition_yaml)
        .bind(&checksum)
        .execute(&mut **tx)
        .await?;
    }

    let teams: Vec<(Uuid, Value)> =
        sqlx::query_as("SELECT id, definition FROM agent_teams WHERE org_id = $1")
            .bind(org_id)
            .fetch_all(&mut **tx)
            .await?;
    for (team_id, mut definition) in teams {
        let mut changed = false;
        if let Some(model) = definition.get_mut("model").and_then(Value::as_object_mut) {
            if model.get("provider").and_then(Value::as_str) == Some(old_name) {
                model.insert("provider".into(), Value::String(new_name.into()));
                changed = true;
            }
        }
        if let Some(steps) = definition.get_mut("steps").and_then(Value::as_array_mut) {
            for step in steps {
                if let Some(model) = step.get_mut("model").and_then(Value::as_object_mut) {
                    if model.get("provider").and_then(Value::as_str) == Some(old_name) {
                        model.insert("provider".into(), Value::String(new_name.into()));
                        changed = true;
                    }
                }
            }
        }
        if let Some(nodes) = definition
            .get_mut("workflow")
            .and_then(|workflow| workflow.get_mut("nodes"))
            .and_then(Value::as_array_mut)
        {
            for node in nodes {
                if let Some(model) = node.get_mut("model").and_then(Value::as_object_mut) {
                    if model.get("provider").and_then(Value::as_str) == Some(old_name) {
                        model.insert("provider".into(), Value::String(new_name.into()));
                        changed = true;
                    }
                }
            }
        }
        if changed {
            sqlx::query("UPDATE agent_teams SET definition = $2, updated_at = now() WHERE id = $1")
                .bind(team_id)
                .bind(&definition)
                .execute(&mut **tx)
                .await?;
        }
    }

    Ok(())
}

/// A stored test error is shown to everyone who can see the provider, so keep it short.
const TEST_ERROR_MAX: usize = 300;

/// What a connection test depends on in a provider config: where it points.
fn tested_target(config: &Value) -> String {
    config
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

impl Store {
    pub async fn set_agent_a2a_enabled(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        enabled: bool,
    ) -> StoreResult<Agent> {
        sqlx::query_as::<_, Agent>(
            "UPDATE agents SET a2a_enabled = $3, updated_at = now() WHERE org_id = $1 AND id = $2 RETURNING *",
        )
        .bind(org_id)
        .bind(agent_id)
        .bind(enabled)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("agent".into()))
    }
}
