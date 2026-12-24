//! Worker launches: durable records of launcher-managed worker instances.

use chrono::Utc;
use uuid::Uuid;

use crate::models::WorkerLaunch;
use crate::{Store, StoreError, StoreResult};

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub async fn create_worker_launch(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
        name: &str,
        target: &str,
        image: &str,
        worker_token_id: Option<Uuid>,
        created_by: Option<Uuid>,
        single_execution: bool,
    ) -> StoreResult<WorkerLaunch> {
        self.create_worker_launch_with_replicas(
            org_id,
            profile_id,
            name,
            target,
            image,
            worker_token_id,
            created_by,
            single_execution,
            1,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_worker_launch_with_replicas(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
        name: &str,
        target: &str,
        image: &str,
        worker_token_id: Option<Uuid>,
        created_by: Option<Uuid>,
        single_execution: bool,
        replicas: i32,
    ) -> StoreResult<WorkerLaunch> {
        sqlx::query_as::<_, WorkerLaunch>(
            r#"
            INSERT INTO worker_launches
                (id, org_id, profile_id, name, target, image, worker_token_id, created_by,
                 single_execution, replicas)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            RETURNING *
            "#,
        )
        .bind(orbit_domain::new_id())
        .bind(org_id)
        .bind(profile_id)
        .bind(name)
        .bind(target)
        .bind(image)
        .bind(worker_token_id)
        .bind(created_by)
        .bind(single_execution)
        .bind(replicas)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    /// Mark a launch as existing for exactly one execution.
    pub async fn set_worker_launch_single_execution(
        &self,
        launch_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<()> {
        sqlx::query("UPDATE worker_launches SET single_execution_id = $2 WHERE id = $1")
            .bind(launch_id)
            .bind(execution_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Whether a worker was ever launched for exactly this execution.
    pub async fn execution_has_launch(&self, execution_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM worker_launches WHERE single_execution_id = $1)",
        )
        .bind(execution_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Revoke the worker tokens of single-execution launches whose execution ended at least
    /// three minutes ago; until then the worker may repeat a report whose answer was lost.
    /// Returns the revoked token ids.
    pub async fn revoke_finished_single_execution_tokens(&self) -> StoreResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar::<_, Uuid>(
            r#"
            UPDATE worker_tokens t
            SET revoked_at = now()
            FROM worker_launches l
            JOIN executions e ON e.id = l.single_execution_id
            WHERE l.worker_token_id = t.id
              AND t.revoked_at IS NULL
              AND e.status IN ('succeeded', 'failed', 'timed_out', 'cancelled', 'rejected')
              AND COALESCE(e.finished_at, e.updated_at) < now() - interval '3 minutes'
            RETURNING t.id
            "#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_worker_launch(
        &self,
        org_id: Uuid,
        launch_id: Uuid,
    ) -> StoreResult<WorkerLaunch> {
        sqlx::query_as::<_, WorkerLaunch>(
            "SELECT * FROM worker_launches WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(launch_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("worker launch".into()))
    }

    /// The live (pending/starting/running, not archived) long-lived launch of a profile.
    /// Exact lookup: not subject to any list cap. Single-execution launches are excluded.
    pub async fn find_live_launch_for_profile(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
    ) -> StoreResult<Option<WorkerLaunch>> {
        Ok(sqlx::query_as::<_, WorkerLaunch>(
            r#"
            SELECT * FROM worker_launches
            WHERE org_id = $1 AND profile_id = $2
              AND single_execution = false
              AND archived_at IS NULL
              AND status IN ('pending', 'starting', 'running')
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(org_id)
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The newest non-single launch of a profile (any terminal or live status), used to
    /// recover a profile whose old-version launch failed before it could be upgraded.
    pub async fn latest_worker_launch_for_profile(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
    ) -> StoreResult<Option<WorkerLaunch>> {
        Ok(sqlx::query_as::<_, WorkerLaunch>(
            r#"
            SELECT * FROM worker_launches
            WHERE org_id = $1 AND profile_id = $2
              AND single_execution = false
              AND archived_at IS NULL
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(org_id)
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Ended launches whose container, Job or Deployment is still to be removed, the longest
    /// due first.
    pub async fn worker_launches_to_remove(
        &self,
        org_id: Option<Uuid>,
        limit: i64,
    ) -> StoreResult<Vec<WorkerLaunch>> {
        Ok(sqlx::query_as::<_, WorkerLaunch>(
            r#"
            SELECT * FROM worker_launches
            WHERE removal_due_at <= now()
              AND ($2::uuid IS NULL OR org_id = $2)
            ORDER BY removal_due_at
            LIMIT $1
            "#,
        )
        .bind(limit)
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Note whether the workload of an ended launch was removed. If not, it is due again
    /// after as long as the launch has been over, at most a day: soon at first, and seldom
    /// for a launcher that no longer reaches it.
    pub async fn record_worker_launch_removal(
        &self,
        launch_id: Uuid,
        removed: bool,
    ) -> StoreResult<()> {
        sqlx::query(
            r#"
            UPDATE worker_launches
            SET removal_due_at = CASE WHEN $2 THEN NULL
                ELSE now() + LEAST(now() - COALESCE(stopped_at, created_at), interval '1 day') END
            WHERE id = $1
            "#,
        )
        .bind(launch_id)
        .bind(removed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Every live (pending/starting/running, not archived) launch of a profile, including
    /// single-execution launches. Uncapped.
    pub async fn active_launches_for_profile(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
    ) -> StoreResult<Vec<WorkerLaunch>> {
        Ok(sqlx::query_as::<_, WorkerLaunch>(
            r#"
            SELECT * FROM worker_launches
            WHERE org_id = $1 AND profile_id = $2
              AND archived_at IS NULL
              AND status IN ('pending', 'starting', 'running')
            ORDER BY created_at DESC
            "#,
        )
        .bind(org_id)
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn list_worker_launches(
        &self,
        org_id: Uuid,
        archived: Option<bool>,
    ) -> StoreResult<Vec<WorkerLaunch>> {
        Ok(sqlx::query_as::<_, WorkerLaunch>(
            "SELECT * FROM worker_launches WHERE org_id = $1 AND ($2::boolean IS NULL OR ($2 = FALSE AND archived_at IS NULL) OR ($2 = TRUE AND archived_at IS NOT NULL)) ORDER BY created_at DESC LIMIT 100",
        )
        .bind(org_id)
        .bind(archived)
        .fetch_all(&self.pool)
        .await?)
    }

    /// One page of the launches `access` may see, newest first, and how many there are.
    /// A launch is as visible as its worker profile (the standard predicate of
    /// [`crate::access::binds`]); a launch whose profile is gone only to privileged
    /// callers. Without `include_inactive`, only live launches that are not archived.
    pub async fn list_visible_worker_launches(
        &self,
        org_id: Uuid,
        access: Option<&crate::access::ResourceAccess>,
        include_inactive: bool,
        limit: i64,
        offset: i64,
    ) -> StoreResult<(Vec<WorkerLaunch>, i64)> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        let total: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM worker_launches l
            LEFT JOIN worker_profiles p ON p.id = l.profile_id AND p.org_id = l.org_id
            WHERE l.org_id = $1
              AND ($6::bool
                   OR (l.archived_at IS NULL AND l.status IN ('pending', 'starting', 'running')))
              AND ($2::bool OR (p.id IS NOT NULL AND (p.owner_user_id = $3
                   OR CASE WHEN $5::bool AND p.owner_team_id IS NOT NULL
                        THEN p.owner_team_id = ANY($4)
                        ELSE p.visibility = 'org'
                             OR (p.visibility = 'team' AND p.owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = p.owner_team_id AND lm.user_id = $3 AND lm.role = 'lead') END)))
            "#,
        )
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(include_inactive)
        .fetch_one(&self.pool)
        .await?;
        let launches = sqlx::query_as::<_, WorkerLaunch>(
            r#"
            SELECT l.* FROM worker_launches l
            LEFT JOIN worker_profiles p ON p.id = l.profile_id AND p.org_id = l.org_id
            WHERE l.org_id = $1
              AND ($6::bool
                   OR (l.archived_at IS NULL AND l.status IN ('pending', 'starting', 'running')))
              AND ($2::bool OR (p.id IS NOT NULL AND (p.owner_user_id = $3
                   OR CASE WHEN $5::bool AND p.owner_team_id IS NOT NULL
                        THEN p.owner_team_id = ANY($4)
                        ELSE p.visibility = 'org'
                             OR (p.visibility = 'team' AND p.owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = p.owner_team_id AND lm.user_id = $3 AND lm.role = 'lead') END)))
            ORDER BY l.created_at DESC, l.id DESC
            LIMIT $7 OFFSET $8
            "#,
        )
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(include_inactive)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        Ok((launches, total))
    }

    /// Archive terminal worker launches whose last activity predates `cutoff`.
    pub async fn archive_worker_launches_before(
        &self,
        cutoff: chrono::DateTime<Utc>,
    ) -> StoreResult<u64> {
        let result = sqlx::query(
            r#"
            UPDATE worker_launches
            SET archived_at = now(), updated_at = now()
            WHERE archived_at IS NULL
              AND stopped_at IS NOT NULL
              AND stopped_at < $1
              AND status IN ('stopped', 'failed')
            "#,
        )
        .bind(cutoff)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Update a launch's status. A launch that is already `stopped`/`failed` is never moved
    /// back to a live status (a poll refresh can race a stop); in that case the current row
    /// is returned unchanged. `error` is only overwritten when a new value is provided, and
    /// `started_at` and `stopped_at` keep their first value. A launch that fails may have left
    /// a workload behind, which is due for removal from then on.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_worker_launch(
        &self,
        org_id: Uuid,
        launch_id: Uuid,
        status: &str,
        runtime_id: Option<&str>,
        worker_id: Option<&str>,
        error: Option<&str>,
        started: bool,
        stopped: bool,
    ) -> StoreResult<WorkerLaunch> {
        let started_at = started.then(Utc::now);
        let stopped_at = stopped.then(Utc::now);
        let updated = sqlx::query_as::<_, WorkerLaunch>(
            r#"
            UPDATE worker_launches
            SET status = $3,
                runtime_id = COALESCE($4, runtime_id),
                worker_id = COALESCE($5, worker_id),
                error = COALESCE($6, error),
                started_at = COALESCE(started_at, $7),
                stopped_at = COALESCE(stopped_at, $8),
                removal_due_at = CASE
                    WHEN $3 = 'failed' AND status NOT IN ('stopped', 'failed') THEN now()
                    ELSE removal_due_at END,
                updated_at = now()
            WHERE org_id = $1 AND id = $2
              AND (status NOT IN ('stopped', 'failed') OR $3 IN ('stopped', 'failed'))
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(launch_id)
        .bind(status)
        .bind(runtime_id)
        .bind(worker_id)
        .bind(error)
        .bind(started_at)
        .bind(stopped_at)
        .fetch_optional(&self.pool)
        .await?;
        match updated {
            Some(launch) => Ok(launch),
            // Guarded out (already terminal) or missing: return the current row / NotFound.
            None => self.get_worker_launch(org_id, launch_id).await,
        }
    }
}

impl Store {
    /// Delete a launch that has ended. A live launch keeps its row: without it the stop
    /// endpoint can no longer reach the container or Job, which would keep running with
    /// its worker token (#306).
    pub async fn delete_worker_launch(&self, org_id: Uuid, launch_id: Uuid) -> StoreResult<()> {
        let result = sqlx::query(
            "DELETE FROM worker_launches WHERE org_id = $1 AND id = $2 AND status IN ('stopped', 'failed')",
        )
        .bind(org_id)
        .bind(launch_id)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() > 0 {
            return Ok(());
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM worker_launches WHERE org_id = $1 AND id = $2)",
        )
        .bind(org_id)
        .bind(launch_id)
        .fetch_one(&self.pool)
        .await?;
        if exists {
            Err(StoreError::Conflict(
                "stop the worker launch before deleting it".into(),
            ))
        } else {
            Err(StoreError::NotFound("worker launch".into()))
        }
    }
}

impl Store {
    /// Claim a queued execution for a launch and bind it to the launch's worker token in a
    /// single statement. `None` when the execution is no longer queued; a conflict when its
    /// agent already runs as many executions as it may (ADR 0032).
    pub async fn claim_execution_for_launch(
        &self,
        execution_id: Uuid,
        worker_id: &str,
        worker_token_id: Uuid,
    ) -> StoreResult<Option<crate::models::ExecutionRecord>> {
        let mut tx = self.begin().await?;
        let claimed = sqlx::query_as::<_, crate::models::ExecutionRecord>(
            r#"
            UPDATE executions
            SET status = 'dispatched', worker_id = $2, worker_token_id = $3,
                started_at = COALESCE(started_at, now()), updated_at = now(),
                -- See `claim_next_queued_declared` and migration 0111.
                narrowing_claimed_at = clock_timestamp()
            WHERE id = $1 AND status = 'queued'
            RETURNING *
            "#,
        )
        .bind(execution_id)
        .bind(worker_id)
        .bind(worker_token_id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(claimed) = &claimed {
            if !Self::claim_is_within_agent_limit(&mut tx, claimed).await? {
                return Err(StoreError::Conflict(
                    "the agent already runs as many executions as its limit allows".into(),
                ));
            }
        }
        tx.commit().await?;
        Ok(claimed)
    }

    pub async fn archive_worker_launch(
        &self,
        org_id: Uuid,
        launch_id: Uuid,
    ) -> StoreResult<WorkerLaunch> {
        let row = sqlx::query_as::<_, WorkerLaunch>(
            r#"
            UPDATE worker_launches
            SET archived_at = COALESCE(archived_at, now()), updated_at = now()
            WHERE org_id = $1 AND id = $2 AND status IN ('stopped', 'failed')
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(launch_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(launch) = row {
            return Ok(launch);
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM worker_launches WHERE org_id = $1 AND id = $2)",
        )
        .bind(org_id)
        .bind(launch_id)
        .fetch_one(&self.pool)
        .await?;
        if exists {
            Err(StoreError::Conflict(
                "stop the launch before archiving it".into(),
            ))
        } else {
            Err(StoreError::NotFound("worker launch".into()))
        }
    }

    /// Put an archived launch back into the launch history. `updated_at` is left alone:
    /// it says when the launch last changed state, and restoring a record is not that
    /// (an old failure must not read as a fresh one).
    pub async fn unarchive_worker_launch(
        &self,
        org_id: Uuid,
        launch_id: Uuid,
    ) -> StoreResult<WorkerLaunch> {
        sqlx::query_as::<_, WorkerLaunch>(
            r#"
            UPDATE worker_launches
            SET archived_at = NULL
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(launch_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("worker launch".into()))
    }
}

impl Store {
    /// Whether this API replica (`holder`) is the one that updates workers to its image.
    /// The one that started last is: while a rollout runs, replicas of two releases would
    /// otherwise undo each other's updates. One that has not renewed for five minutes is gone.
    pub async fn lead_worker_updates(&self, holder: Uuid, starting: bool) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            INSERT INTO platform_settings (key, value)
            VALUES ('worker_updates_holder', to_jsonb($1::text))
            ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()
            WHERE $2 OR platform_settings.value = EXCLUDED.value
               OR platform_settings.updated_at < now() - interval '5 minutes'
            "#,
        )
        .bind(holder.to_string())
        .bind(starting)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}

impl Store {
    /// Flag every live launch of a profile as needing a relaunch after a profile update.
    pub async fn mark_profile_launches_relaunch_required(
        &self,
        org_id: Uuid,
        profile_id: Uuid,
    ) -> StoreResult<u64> {
        let result = sqlx::query(
            r#"
            UPDATE worker_launches
            SET relaunch_required = true, updated_at = now()
            WHERE org_id = $1 AND profile_id = $2
              AND status IN ('pending', 'starting', 'running')
            "#,
        )
        .bind(org_id)
        .bind(profile_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

impl Store {
    /// Launches currently in flight. Terminal/stopped launches are history and are hidden
    /// from the default Workers view.
    pub async fn list_active_worker_launches(
        &self,
        org_id: Uuid,
    ) -> StoreResult<Vec<WorkerLaunch>> {
        Ok(sqlx::query_as::<_, WorkerLaunch>(
            r#"
            SELECT * FROM worker_launches
            WHERE org_id = $1
              AND archived_at IS NULL
              AND status IN ('pending', 'starting', 'running')
            ORDER BY created_at DESC
            LIMIT 100
            "#,
        )
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// One page of the installation-wide live launches for the background termination
    /// poller, oldest first; `after` is the creation time and id of the last one read.
    pub async fn list_active_worker_launches_installation(
        &self,
        org_id: Option<Uuid>,
        after: Option<(chrono::DateTime<Utc>, Uuid)>,
        limit: i64,
    ) -> StoreResult<Vec<WorkerLaunch>> {
        Ok(sqlx::query_as::<_, WorkerLaunch>(
            r#"
            SELECT * FROM worker_launches
            WHERE archived_at IS NULL
              AND status IN ('pending', 'starting', 'running')
              AND ($2::uuid IS NULL OR org_id = $2)
              AND ($3::timestamptz IS NULL OR (created_at, id) > ($3, $4))
            ORDER BY created_at, id
            LIMIT $1
            "#,
        )
        .bind(limit)
        .bind(org_id)
        .bind(after.map(|(created_at, _)| created_at))
        .bind(after.map(|(_, id)| id))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Installation-wide count of workers actually in flight, counting each replica of a
    /// multi-replica launch. Disabled/enabled profiles are configuration, not running
    /// workers, so they do not consume worker seats.
    pub async fn count_active_worker_launches_installation(&self) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(
            r#"
            SELECT COALESCE(SUM(replicas), 0)::bigint FROM worker_launches
            WHERE archived_at IS NULL
              AND status IN ('pending', 'starting', 'running')
            "#,
        )
        .fetch_one(&self.pool)
        .await?)
    }
}
