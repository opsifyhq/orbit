use uuid::Uuid;

use crate::models::WorkerProfile;
use crate::{Store, StoreError, StoreResult};

/// The end of a worker setup's fields: the tool permissions alone, or with what belongs to
/// the setup but is not in its form's first part, written in the same transaction.
pub struct ProfileRest<'a> {
    pub native_tool_permissions: &'a serde_json::Value,
    pub attached: Option<ProfileAttached<'a>>,
}

pub struct ProfileAttached<'a> {
    pub replicas: i32,
    pub tools: &'a [String],
    pub env_mapping_ids: &'a [Uuid],
}

impl<'a> From<&'a serde_json::Value> for ProfileRest<'a> {
    fn from(native_tool_permissions: &'a serde_json::Value) -> Self {
        Self {
            native_tool_permissions,
            attached: None,
        }
    }
}

async fn attach_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    profile: &mut WorkerProfile,
    attached: &ProfileAttached<'_>,
) -> StoreResult<()> {
    *profile = sqlx::query_as::<_, WorkerProfile>(
        "UPDATE worker_profiles SET replicas = $2, tools = $3 WHERE id = $1 RETURNING *",
    )
    .bind(profile.id)
    .bind(attached.replicas)
    .bind(attached.tools)
    .fetch_one(&mut **tx)
    .await?;
    crate::env_mappings::set_profile_mappings_tx(
        tx,
        profile.org_id,
        profile.id,
        attached.env_mapping_ids,
    )
    .await
}

impl Store {
    pub async fn list_worker_profiles(
        &self,
        org_id: Uuid,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<Vec<WorkerProfile>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        Ok(sqlx::query_as::<_, WorkerProfile>(
            r#"
            SELECT p.*, ARRAY(SELECT j.env_mapping_id FROM worker_profile_env_mappings j
                              WHERE j.profile_id = p.id) AS env_mapping_ids
            FROM worker_profiles p
            WHERE org_id = $1
              AND ($2::bool OR owner_user_id = $3
                   OR CASE WHEN $5::bool AND owner_team_id IS NOT NULL
                        THEN owner_team_id = ANY($4)
                        ELSE visibility = 'org'
                             OR (visibility = 'team' AND owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = owner_team_id AND lm.user_id = $3 AND lm.role = 'lead') END)
            ORDER BY name ASC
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

    pub async fn get_worker_profile(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
    ) -> StoreResult<WorkerProfile> {
        sqlx::query_as::<_, WorkerProfile>(
            "SELECT * FROM worker_profiles WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("worker setup".into()))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_worker_profile(
        &self,
        org_id: Uuid,
        owner: Option<Uuid>,
        name: &str,
        harness_kind: &str,
        target: &str,
        execution_driver: &str,
        image: &str,
        image_tag: &str,
        agent_scope: &str,
        agent_ids: &[Uuid],
        auth_secret_name: Option<&str>,
        env: &serde_json::Value,
        env_mappings: &serde_json::Value,
        resources: &serde_json::Value,
        allow_web_search: bool,
        allow_web_fetch: bool,
        allow_glab: bool,
        allow_gh: bool,
        rest: impl Into<ProfileRest<'_>>,
    ) -> StoreResult<WorkerProfile> {
        let rest = rest.into();
        let mut tx = self.begin().await?;
        let mut profile = sqlx::query_as::<_, WorkerProfile>(
            r#"
            INSERT INTO worker_profiles (id, org_id, name, harness_kind, target, execution_driver,
                image, image_tag, agent_scope, agent_ids, auth_secret_name, env, env_mappings, resources,
                allow_web_search, allow_web_fetch, allow_glab, allow_gh, native_tool_permissions,
                owner_user_id, visibility, owner_team_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22)
            RETURNING *
            "#,
        )
        .bind(Uuid::now_v7())
        .bind(org_id)
        .bind(name)
        .bind(harness_kind)
        .bind(target)
        .bind(execution_driver)
        .bind(image)
        .bind(image_tag)
        .bind(agent_scope)
        .bind(agent_ids)
        .bind(auth_secret_name)
        .bind(env)
        .bind(env_mappings)
        .bind(resources)
        .bind(allow_web_search)
        .bind(allow_web_fetch)
        .bind(allow_glab)
        .bind(allow_gh)
        .bind(rest.native_tool_permissions)
        .bind(owner)
        .bind(self.new_item_visibility())
        .bind(self.new_item_team())
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            if e.as_database_error().map(|d| d.is_unique_violation()).unwrap_or(false) {
                StoreError::Conflict(format!("worker setup '{name}' already exists"))
            } else {
                e.into()
            }
        })?;
        self.keep_new_item_team(
            &mut tx,
            "worker_profiles",
            profile.id,
            &mut profile.owner_team_id,
        )
        .await?;
        if let Some(attached) = &rest.attached {
            attach_tx(&mut tx, &mut profile, attached).await?;
        }
        tx.commit().await?;
        Ok(profile)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_worker_profile(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
        name: &str,
        harness_kind: &str,
        target: &str,
        execution_driver: &str,
        image: &str,
        image_tag: &str,
        agent_scope: &str,
        agent_ids: &[Uuid],
        auth_secret_name: Option<&str>,
        env: &serde_json::Value,
        env_mappings: &serde_json::Value,
        resources: &serde_json::Value,
        allow_web_search: bool,
        allow_web_fetch: bool,
        allow_glab: bool,
        allow_gh: bool,
        rest: impl Into<ProfileRest<'_>>,
    ) -> StoreResult<WorkerProfile> {
        let rest = rest.into();
        let mut tx = self.begin().await?;
        let mut profile = sqlx::query_as::<_, WorkerProfile>(
            r#"
            UPDATE worker_profiles
            SET name = $3, harness_kind = $4, target = $5, execution_driver = $6,
                image = $7, image_tag = $8, agent_scope = $9, agent_ids = $10,
                auth_secret_name = $11,
                env = $12, env_mappings = $13, resources = $14,
                allow_web_search = $15, allow_web_fetch = $16,
                allow_glab = $17, allow_gh = $18,
                native_tool_permissions = $19, updated_at = now()
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(profile_id)
        .bind(name)
        .bind(harness_kind)
        .bind(target)
        .bind(execution_driver)
        .bind(image)
        .bind(image_tag)
        .bind(agent_scope)
        .bind(agent_ids)
        .bind(auth_secret_name)
        .bind(env)
        .bind(env_mappings)
        .bind(resources)
        .bind(allow_web_search)
        .bind(allow_web_fetch)
        .bind(allow_glab)
        .bind(allow_gh)
        .bind(rest.native_tool_permissions)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("worker setup".into()))?;
        if let Some(attached) = &rest.attached {
            attach_tx(&mut tx, &mut profile, attached).await?;
        }
        tx.commit().await?;
        Ok(profile)
    }

    /// Replace the catalog tools of a profile. Callers validate the slugs.
    pub async fn set_worker_profile_tools(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
        tools: &[String],
    ) -> StoreResult<WorkerProfile> {
        sqlx::query_as::<_, WorkerProfile>(
            "UPDATE worker_profiles SET tools = $3 WHERE org_id = $1 AND id = $2 RETURNING *",
        )
        .bind(org_id)
        .bind(profile_id)
        .bind(tools)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("worker setup".into()))
    }

    pub async fn set_worker_profile_replicas(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
        replicas: i32,
    ) -> StoreResult<WorkerProfile> {
        sqlx::query_as::<_, WorkerProfile>(
            "UPDATE worker_profiles SET replicas = $3, updated_at = now() WHERE org_id = $1 AND id = $2 RETURNING *",
        )
        .bind(org_id)
        .bind(profile_id)
        .bind(replicas)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("worker setup".into()))
    }

    pub async fn set_worker_profile_enabled(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
        enabled: bool,
    ) -> StoreResult<WorkerProfile> {
        sqlx::query_as::<_, WorkerProfile>(
            "UPDATE worker_profiles SET enabled = $3, updated_at = now() WHERE org_id = $1 AND id = $2 RETURNING *",
        )
        .bind(org_id)
        .bind(profile_id)
        .bind(enabled)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("worker setup".into()))
    }

    /// Refused while one of its workers runs or still has to be removed: the delete takes the
    /// launch rows along, and without them nothing stops the container, Job or Deployment.
    pub async fn delete_worker_profile(&self, org_id: Uuid, profile_id: Uuid) -> StoreResult<()> {
        let mut tx = self.begin().await?;
        // A launch that starts now takes FOR KEY SHARE on this row, so it waits.
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM worker_profiles WHERE org_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(org_id)
        .bind(profile_id)
        .fetch_optional(&mut *tx)
        .await?;
        if found.is_none() {
            return Err(StoreError::NotFound("worker setup".into()));
        }
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM worker_launches WHERE profile_id = $1
               AND (status IN ('pending', 'starting', 'running') OR removal_due_at IS NOT NULL))",
        )
        .bind(profile_id)
        .fetch_one(&mut *tx)
        .await?;
        if live {
            return Err(StoreError::Conflict(
                "stop the workers of this setup before deleting it".into(),
            ));
        }
        sqlx::query("DELETE FROM worker_profiles WHERE id = $1")
            .bind(profile_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

impl Store {
    /// Enabled profiles that follow the platform image tag (empty imageTag).
    pub async fn list_platform_follow_profiles(&self) -> StoreResult<Vec<WorkerProfile>> {
        Ok(sqlx::query_as::<_, WorkerProfile>(
            "SELECT * FROM worker_profiles WHERE enabled AND image_tag = '' ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await?)
    }
}
