//! Agent teams and sequential team runs.

use chrono::Utc;
use serde_json::Value;
use uuid::Uuid;

use crate::executions::expire_pending_approvals;
use crate::models::{AgentTeam, TeamRun, TeamStep};
use crate::observe::FinishCause;
use crate::{decode_cursor, like_literal, page_of, Store, StoreError, StoreResult};

/// What [`Store::settle_step_of_ended_run`] changed for a step whose run had ended.
#[derive(Debug)]
pub struct SettledStep {
    /// The step after closing it; `None` when it no longer exists (team deleted).
    pub step: Option<TeamStep>,
    /// The execution, when it was cancelled or asked to stop.
    pub execution: Option<crate::models::ExecutionRecord>,
}

/// A step of a workflow run to create.
pub struct NewWorkflowStep<'a> {
    pub run_id: Uuid,
    pub org_id: Uuid,
    pub step_index: i32,
    pub name: &'a str,
    pub agent_id: Uuid,
    pub agent_version_id: Uuid,
    pub skills: &'a [String],
    pub input: &'a Value,
    pub execution_id: Option<Uuid>,
    pub node_id: &'a str,
    pub attempt: i32,
    pub activated_by: &'a Value,
}

/// How far ahead `team_runs.advance_claimed_at` must lie for a run to count as shut
/// to replicas that do not apply a work contract to steps. The row is written 100
/// years ahead; anything a replica writes when it takes a turn is in the past.
pub const WORK_RUN_GATE_YEARS: i64 = 50;

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub async fn create_agent_team(
        &self,
        org_id: Uuid,
        name: &str,
        description: &str,
        definition: &Value,
        created_by: Option<Uuid>,
    ) -> StoreResult<AgentTeam> {
        let mut tx = self.begin().await?;
        let mut team = sqlx::query_as::<_, AgentTeam>(
            r#"
            INSERT INTO agent_teams (id, org_id, name, description, definition, created_by, owner_user_id,
                                     visibility, owner_team_id)
            VALUES ($1, $2, $3, $4, $5, $6, $6, $7, $8)
            RETURNING *
            "#,
        )
        .bind(orbit_domain::new_id())
        .bind(org_id)
        .bind(name)
        .bind(description)
        .bind(definition)
        .bind(created_by)
        .bind(self.new_item_visibility())
        .bind(self.new_item_team())
        .fetch_one(&mut *tx)
        .await?;
        self.keep_new_item_team(&mut tx, "agent_teams", team.id, &mut team.owner_team_id)
            .await?;
        tx.commit().await?;
        Ok(team)
    }

    pub async fn list_agent_teams(
        &self,
        org_id: Uuid,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<Vec<AgentTeam>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        Ok(sqlx::query_as::<_, AgentTeam>(
            r#"
            SELECT * FROM agent_teams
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

    /// Teams with an enabled work source, for the background dispatcher.
    pub async fn list_agent_teams_with_enabled_work_source(
        &self,
        org_id: Option<Uuid>,
    ) -> StoreResult<Vec<AgentTeam>> {
        Ok(sqlx::query_as::<_, AgentTeam>(
            "SELECT * FROM agent_teams WHERE definition -> 'workSource' ->> 'enabled' = 'true'
               AND ($1::uuid IS NULL OR org_id = $1)",
        )
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Leaves `updated_at` alone, as `set_team_scan_progress` does: it tells an open form
    /// whether a person changed the team.
    pub async fn set_team_poll_status(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        last_error: Option<&str>,
    ) -> StoreResult<AgentTeam> {
        sqlx::query_as::<_, AgentTeam>(
            r#"
            UPDATE agent_teams
            SET last_poll_at = now(), last_poll_error = $3
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(team_id)
        .bind(last_error)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("agent team".into()))
    }

    /// Record a finished work source scan: its note for the operator and the page
    /// the next poll resumes at.
    pub async fn set_team_scan_progress(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        last_error: Option<&str>,
        next_page: i32,
        not_before: Option<chrono::DateTime<chrono::Utc>>,
    ) -> StoreResult<AgentTeam> {
        sqlx::query_as::<_, AgentTeam>(
            r#"
            UPDATE agent_teams
            SET last_poll_at = now(), last_poll_error = $3, work_source_page = $4,
                work_source_not_before = $5
            WHERE org_id = $1 AND id = $2
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(team_id)
        .bind(last_error)
        .bind(next_page.max(1))
        .bind(not_before)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("agent team".into()))
    }

    pub async fn get_agent_team(&self, org_id: Uuid, team_id: Uuid) -> StoreResult<AgentTeam> {
        sqlx::query_as::<_, AgentTeam>("SELECT * FROM agent_teams WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(team_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("agent team".into()))
    }

    /// Replace a team's name, description and definition. With `expected_updated_at`, the
    /// write only happens when the team was not changed since the caller read it; a stale
    /// write is a conflict (#432).
    pub async fn update_agent_team(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        name: &str,
        description: &str,
        definition: &Value,
        expected_updated_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> StoreResult<AgentTeam> {
        let updated = sqlx::query_as::<_, AgentTeam>(
            r#"
            UPDATE agent_teams
            SET name = $3, description = $4, definition = $5, updated_at = now()
            WHERE org_id = $1 AND id = $2
              AND ($6::timestamptz IS NULL OR updated_at = $6)
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(team_id)
        .bind(name)
        .bind(description)
        .bind(definition)
        .bind(expected_updated_at)
        .fetch_optional(&self.pool)
        .await?;
        match updated {
            Some(team) => Ok(team),
            None if expected_updated_at.is_some()
                && self.get_agent_team(org_id, team_id).await.is_ok() =>
            {
                Err(StoreError::Conflict(
                    "the agent team was changed after you loaded it; reload it and save again"
                        .into(),
                ))
            }
            None => Err(StoreError::NotFound("agent team".into())),
        }
    }

    pub async fn delete_agent_team(&self, org_id: Uuid, team_id: Uuid) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        Self::delete_agent_team_in(&mut tx, org_id, team_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Whether `delete_agent_team` would go through, by the same SQL and rolled back.
    pub async fn check_delete_agent_team(&self, org_id: Uuid, team_id: Uuid) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        Self::delete_agent_team_in(&mut tx, org_id, team_id).await?;
        tx.rollback().await?;
        Ok(())
    }

    async fn delete_agent_team_in(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        org_id: Uuid,
        team_id: Uuid,
    ) -> StoreResult<()> {
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM agent_teams WHERE org_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(org_id)
        .bind(team_id)
        .fetch_optional(&mut **tx)
        .await?;
        if found.is_none() {
            return Err(StoreError::NotFound("agent team".into()));
        }
        // A responsibility that acts through the team would be left with nobody to
        // act and no schedule (#738). Retire it or give it another actor first.
        let used_by = crate::in_use::team_used_by(tx, org_id, team_id).await?;
        StoreError::refuse_in_use("agent team", used_by)?;
        sqlx::query("DELETE FROM agent_teams WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(team_id)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// Mark every running run of a team `cancelled` (closing their running steps), before
    /// the team is deleted. A step start that races the delete then sees its run ended
    /// and stops its own execution (#393). Returns how many runs changed.
    pub async fn cancel_running_team_runs(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        error: &str,
    ) -> StoreResult<u64> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            WITH runs AS (
                UPDATE team_runs
                SET status = 'cancelled', error = $3, finished_at = now(), updated_at = now()
                WHERE org_id = $1 AND team_id = $2 AND status = 'running'
                RETURNING id
            ), closed AS (
                UPDATE team_steps
                SET status = 'cancelled', finished_at = now(), updated_at = now()
                WHERE run_id IN (SELECT id FROM runs) AND status IN ('running', 'needs_attention')
            )
            SELECT id FROM runs
            "#,
        )
        .bind(org_id)
        .bind(team_id)
        .bind(error)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.len() as u64)
    }

    pub async fn create_team_run(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        input: &Value,
        requested_by: Option<Uuid>,
    ) -> StoreResult<TeamRun> {
        self.create_team_run_with_key(org_id, team_id, input, requested_by, None)
            .await
    }

    /// Like [`Self::create_team_run`], with an optional client idempotency key. A key
    /// already used in the organization fails with a unique violation; callers look the
    /// existing run up with [`Self::get_team_run_by_idempotency_key`].
    pub async fn create_team_run_with_key(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        input: &Value,
        requested_by: Option<Uuid>,
        idempotency_key: Option<&str>,
    ) -> StoreResult<TeamRun> {
        self.create_team_run_as(
            org_id,
            team_id,
            orbit_domain::new_id(),
            input,
            requested_by,
            idempotency_key,
        )
        .await
    }

    /// Like [`Self::create_team_run_with_key`], with the id chosen by the caller. A
    /// version 2 delivery binding names its attempt (ADR 0020), so the run's id has to
    /// be known when its input is written.
    pub async fn create_team_run_as(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        id: Uuid,
        input: &Value,
        requested_by: Option<Uuid>,
        idempotency_key: Option<&str>,
    ) -> StoreResult<TeamRun> {
        Self::insert_team_run(
            &self.pool,
            org_id,
            team_id,
            id,
            input,
            requested_by,
            idempotency_key,
        )
        .await
    }

    /// The run a claimed queue item starts, created together with the item's link to it.
    /// `None` when the claim was lost (cancelled, or claimed elsewhere): no run exists
    /// then. In one transaction, so a stop in between cannot leave a run whose item is
    /// given back to the queue and started a second time.
    pub async fn create_team_run_for_queue_item(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        id: Uuid,
        input: &Value,
        requested_by: Option<Uuid>,
        item_id: Uuid,
    ) -> StoreResult<Option<TeamRun>> {
        let mut tx = self.pool.begin().await?;
        let run =
            Self::insert_team_run(&mut *tx, org_id, team_id, id, input, requested_by, None).await?;
        if !Self::link_team_run(&mut *tx, org_id, item_id, id).await? {
            tx.rollback().await?;
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(run))
    }

    async fn insert_team_run(
        executor: impl sqlx::PgExecutor<'_>,
        org_id: Uuid,
        team_id: Uuid,
        id: Uuid,
        input: &Value,
        requested_by: Option<Uuid>,
        idempotency_key: Option<&str>,
    ) -> StoreResult<TeamRun> {
        sqlx::query_as::<_, TeamRun>(
            r#"
            INSERT INTO team_runs (id, org_id, team_id, status, input, requested_by,
                                   idempotency_key, advance_claimed_at)
            VALUES ($1, $2, $3, 'running', $4, $5, $6,
                    -- A run from a work contract is advanced only by an API that applies
                    -- the contract to every step (#739). Written with the row, so there
                    -- is no moment at which an earlier replica could take its turn: that
                    -- replica waits for this time to lie in the past.
                    CASE WHEN jsonb_exists($4::jsonb, 'workContract')
                         THEN now() + interval '100 years' END)
            RETURNING *
            "#,
        )
        .bind(id)
        .bind(org_id)
        .bind(team_id)
        .bind(input)
        .bind(requested_by)
        .bind(idempotency_key)
        .fetch_one(executor)
        .await
        .map_err(Into::into)
    }

    pub async fn get_team_run_by_idempotency_key(
        &self,
        org_id: Uuid,
        key: &str,
    ) -> StoreResult<Option<TeamRun>> {
        sqlx::query_as::<_, TeamRun>(
            "SELECT * FROM team_runs WHERE org_id = $1 AND idempotency_key = $2",
        )
        .bind(org_id)
        .bind(key)
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn get_team_run(&self, org_id: Uuid, run_id: Uuid) -> StoreResult<TeamRun> {
        sqlx::query_as::<_, TeamRun>(
            "SELECT r.*, EXISTS (SELECT 1 FROM approvals p JOIN executions e ON e.id = p.execution_id \
             WHERE e.team_run_id = r.id AND p.status = 'pending') AS waiting_for_approval \
             FROM team_runs r WHERE r.org_id = $1 AND r.id = $2",
        )
            .bind(org_id)
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("team run".into()))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn list_team_runs(
        &self,
        org_id: Uuid,
        archived: Option<bool>,
        team_id: Option<Uuid>,
        cursor: Option<&str>,
        query: Option<&str>,
        limit: i64,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<(Vec<TeamRun>, Option<String>, i64)> {
        self.list_team_runs_filtered(
            org_id, None, archived, team_id, cursor, query, limit, access,
        )
        .await
    }

    /// [`Self::list_team_runs`], with `ids` only the named runs. One that does not exist or
    /// that `access` does not reach is left out.
    #[allow(clippy::too_many_arguments)]
    pub async fn list_team_runs_filtered(
        &self,
        org_id: Uuid,
        ids: Option<&[Uuid]>,
        archived: Option<bool>,
        team_id: Option<Uuid>,
        cursor: Option<&str>,
        query: Option<&str>,
        limit: i64,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<(Vec<TeamRun>, Option<String>, i64)> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        let (cursor_ts, cursor_id) = match cursor {
            Some(raw) => match decode_cursor(raw)? {
                Some((ts, id)) => (Some(ts), Some(id)),
                None => (None, None),
            },
            None => (None, None),
        };
        let query = query.map(like_literal);
        let rows = sqlx::query_as::<_, TeamRun>(
            r#"
            SELECT r.*, EXISTS (SELECT 1 FROM approvals p JOIN executions e ON e.id = p.execution_id
                                WHERE e.team_run_id = r.id AND p.status = 'pending') AS waiting_for_approval
            FROM team_runs r
            JOIN agent_teams t ON t.id = r.team_id AND t.org_id = r.org_id
            WHERE r.org_id = $1
              AND ($7::uuid IS NULL OR r.team_id = $7)
              AND ($12::uuid[] IS NULL OR r.id = ANY($12))
              AND ($2::boolean IS NULL
                   OR ($2 = FALSE AND r.archived_at IS NULL)
                   OR ($2 = TRUE AND r.archived_at IS NOT NULL))
              AND ($9::text IS NULL
                   OR r.input ->> 'task' ILIKE '%' || $9 || '%'
                   OR t.name ILIKE '%' || $9 || '%'
                   OR r.status ILIKE '%' || $9 || '%')
              AND ($10::timestamptz IS NULL OR (r.created_at, r.id) < ($10::timestamptz, $11::uuid))
              AND ($3::bool OR t.owner_user_id = $4
                   OR CASE WHEN $6::bool AND t.owner_team_id IS NOT NULL
                        THEN t.owner_team_id = ANY($5)
                        ELSE t.visibility = 'org'
                             OR (t.visibility = 'team' AND t.owner_team_id = ANY($5)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = t.owner_team_id AND lm.user_id = $4 AND lm.role = 'lead') END)
            ORDER BY r.created_at DESC, r.id DESC
            LIMIT $8
            "#,
        )
        .bind(org_id)
        .bind(archived)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(team_id)
        .bind(limit + 1)
        .bind(&query)
        .bind(cursor_ts)
        .bind(cursor_id)
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        let total: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM team_runs r
            JOIN agent_teams t ON t.id = r.team_id AND t.org_id = r.org_id
            WHERE r.org_id = $1
              AND ($7::uuid IS NULL OR r.team_id = $7)
              AND ($9::uuid[] IS NULL OR r.id = ANY($9))
              AND ($2::boolean IS NULL
                   OR ($2 = FALSE AND r.archived_at IS NULL)
                   OR ($2 = TRUE AND r.archived_at IS NOT NULL))
              AND ($8::text IS NULL
                   OR r.input ->> 'task' ILIKE '%' || $8 || '%'
                   OR t.name ILIKE '%' || $8 || '%'
                   OR r.status ILIKE '%' || $8 || '%')
              AND ($3::bool OR t.owner_user_id = $4
                   OR CASE WHEN $6::bool AND t.owner_team_id IS NOT NULL
                        THEN t.owner_team_id = ANY($5)
                        ELSE t.visibility = 'org'
                             OR (t.visibility = 'team' AND t.owner_team_id = ANY($5)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = t.owner_team_id AND lm.user_id = $4 AND lm.role = 'lead') END)
            "#,
        )
        .bind(org_id)
        .bind(archived)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(team_id)
        .bind(query)
        .bind(ids)
        .fetch_one(&self.pool)
        .await?;
        let (rows, next) = page_of(rows, limit, |row| (row.created_at, row.id));
        Ok((rows, next, total))
    }

    /// Archive terminal team runs whose last activity predates `cutoff`.
    pub async fn archive_team_runs_before(
        &self,
        cutoff: chrono::DateTime<Utc>,
    ) -> StoreResult<u64> {
        let result = sqlx::query(
            r#"
            UPDATE team_runs
            SET archived_at = now(), updated_at = now()
            WHERE archived_at IS NULL
              AND finished_at IS NOT NULL
              AND finished_at < $1
              AND status IN ('succeeded', 'failed', 'cancelled')
            "#,
        )
        .bind(cutoff)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// One page of running team runs with `id > after`, ordered by id. Callers page with
    /// the last id until a page comes back empty, so every running run is visited and
    /// none is starved by older ones.
    pub async fn list_running_team_runs(
        &self,
        after: Option<Uuid>,
        limit: i64,
    ) -> StoreResult<Vec<TeamRun>> {
        Ok(sqlx::query_as::<_, TeamRun>(
            "SELECT * FROM team_runs WHERE status = 'running' AND ($1::uuid IS NULL OR id > $1) ORDER BY id ASC LIMIT $2",
        )
        .bind(after)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Take the advance lease for a running run. Only one caller (replica) holds it at a
    /// time; an expired lease (crashed holder) can be taken over.
    ///
    /// A run from a work contract keeps `advance_claimed_at` far in the future, which
    /// shuts out replicas from before the contract was applied to steps
    /// ([`WORK_RUN_GATE_YEARS`]). It is written with the run and never changed here;
    /// the run's turns are taken on `work_advance_claimed_at`.
    pub async fn claim_team_run_advance(
        &self,
        run_id: Uuid,
        lease_secs: i64,
    ) -> StoreResult<Option<(TeamRun, chrono::DateTime<chrono::Utc>)>> {
        let row = sqlx::query(
            r#"
            UPDATE team_runs
            SET advance_claimed_at = CASE WHEN jsonb_exists(input, 'workContract')
                    THEN advance_claimed_at
                    ELSE clock_timestamp() END,
                work_advance_claimed_at = CASE WHEN jsonb_exists(input, 'workContract')
                    THEN clock_timestamp() ELSE work_advance_claimed_at END
            WHERE id = $1 AND status = 'running'
              AND CASE WHEN jsonb_exists(input, 'workContract')
                  THEN work_advance_claimed_at IS NULL
                       OR work_advance_claimed_at < now() - make_interval(secs => $2::double precision)
                  ELSE advance_claimed_at IS NULL
                       OR advance_claimed_at < now() - make_interval(secs => $2::double precision)
                  END
            RETURNING *, COALESCE(work_advance_claimed_at, advance_claimed_at) AS turn_taken_at,
                      jsonb_exists(input, 'workContract') AS from_work
            "#,
        )
        .bind(run_id)
        .bind(lease_secs as f64)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else { return Ok(None) };
        // The token of the turn: the column the turn was taken on.
        let from_work: bool = sqlx::Row::try_get(&row, "from_work")?;
        let claimed_at: chrono::DateTime<chrono::Utc> = sqlx::Row::try_get(
            &row,
            if from_work {
                "turn_taken_at"
            } else {
                "advance_claimed_at"
            },
        )?;
        let run = <TeamRun as sqlx::FromRow<sqlx::postgres::PgRow>>::from_row(&row)?;
        Ok(Some((run, claimed_at)))
    }

    /// Release the advance lease, but only if `claimed_at` (the token returned by
    /// `claim_team_run_advance`) is still the current lease. A holder whose lease expired
    /// and was taken over must not clear the new holder's lease.
    pub async fn release_team_run_advance(
        &self,
        run_id: Uuid,
        claimed_at: chrono::DateTime<chrono::Utc>,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            "UPDATE team_runs SET \
                 advance_claimed_at = CASE WHEN jsonb_exists(input, 'workContract') \
                     THEN advance_claimed_at ELSE NULL END, \
                 work_advance_claimed_at = CASE WHEN jsonb_exists(input, 'workContract') \
                     THEN NULL ELSE work_advance_claimed_at END \
             WHERE id = $1 AND CASE WHEN jsonb_exists(input, 'workContract') \
                 THEN work_advance_claimed_at = $2 ELSE advance_claimed_at = $2 END",
        )
        .bind(run_id)
        .bind(claimed_at)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Request cancellation of every live execution of one team run. Queued executions
    /// are cancelled outright (no worker has them); claimed ones get `cancel_requested`
    /// and are stopped by their worker. Returns the executions that were changed.
    pub async fn request_team_run_cancel(
        &self,
        org_id: Uuid,
        run_id: Uuid,
    ) -> StoreResult<Vec<crate::models::ExecutionRecord>> {
        self.request_team_executions_cancel(org_id, Some(run_id), None)
            .await
    }

    /// Remove a running team run that has no step and no execution: one that was
    /// written and started nothing. `false` when it has either, or is gone.
    pub async fn delete_stepless_team_run(&self, run_id: Uuid) -> StoreResult<bool> {
        let result = sqlx::query(
            "DELETE FROM team_runs r WHERE r.id = $1 AND r.status = 'running' \
                   AND NOT EXISTS (SELECT 1 FROM team_steps s WHERE s.run_id = r.id) \
                   AND NOT EXISTS (SELECT 1 FROM executions e WHERE e.team_run_id = r.id)",
        )
        .bind(run_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Running team runs that were started for a piece of work which is settled or
    /// gone: nothing follows them, and while they stand the team counts as busy.
    ///
    /// The work id is compared as a uuid, so the primary key finds the work. Only the
    /// text a uuid prints as is cast, which is what the text comparison matched before;
    /// any other value matches no work and cannot fail the query.
    pub async fn team_work_runs_without_work(&self, limit: i64) -> StoreResult<Vec<TeamRun>> {
        Ok(sqlx::query_as::<_, TeamRun>(
            "SELECT r.* FROM team_runs r \
                 WHERE r.status = 'running' AND r.idempotency_key LIKE 'work:%' \
                   AND jsonb_exists(r.input, 'workContract') \
                   AND r.input->'payload'->>'workId' IS NOT NULL \
                   AND NOT EXISTS (SELECT 1 FROM work_items w \
                       WHERE w.id = CASE WHEN r.input->'payload'->>'workId' \
                               ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' \
                             THEN (r.input->'payload'->>'workId')::uuid END \
                         AND w.state <> 'settled') \
                 ORDER BY r.created_at LIMIT $1",
        )
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Like [`Self::request_team_run_cancel`] for every run of a team. Call it before the
    /// team is deleted: deleting it detaches the executions (`team_run_id` is
    /// `ON DELETE SET NULL`), and nothing would stop them afterwards.
    pub async fn request_team_cancel(
        &self,
        org_id: Uuid,
        team_id: Uuid,
    ) -> StoreResult<Vec<crate::models::ExecutionRecord>> {
        self.request_team_executions_cancel(org_id, None, Some(team_id))
            .await
    }

    async fn request_team_executions_cancel(
        &self,
        org_id: Uuid,
        run_id: Option<Uuid>,
        team_id: Option<Uuid>,
    ) -> StoreResult<Vec<crate::models::ExecutionRecord>> {
        let mut tx = self.pool.begin().await?;
        let mut changed = sqlx::query_as::<_, crate::models::ExecutionRecord>(
            r#"
            UPDATE executions
            SET status = 'cancelled', finished_at = now(), cancel_requested = true, updated_at = now()
            WHERE org_id = $1
              AND status = 'queued'
              AND team_run_id IN (
                  SELECT r.id FROM team_runs r
                  WHERE r.org_id = $1
                    AND ($2::uuid IS NULL OR r.id = $2)
                    AND ($3::uuid IS NULL OR r.team_id = $3)
              )
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(run_id)
        .bind(team_id)
        .fetch_all(&mut *tx)
        .await?;
        let flagged = sqlx::query_as::<_, crate::models::ExecutionRecord>(
            r#"
            UPDATE executions
            SET cancel_requested = true, updated_at = now()
            WHERE org_id = $1
              AND status IN ('dispatched', 'running', 'awaiting_approval')
              AND NOT cancel_requested
              AND team_run_id IN (
                  SELECT r.id FROM team_runs r
                  WHERE r.org_id = $1
                    AND ($2::uuid IS NULL OR r.id = $2)
                    AND ($3::uuid IS NULL OR r.team_id = $3)
              )
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(run_id)
        .bind(team_id)
        .fetch_all(&mut *tx)
        .await?;
        // A cancel means nobody may decide these runs' approvals from here on.
        for execution in changed.iter().chain(&flagged) {
            expire_pending_approvals(&mut tx, execution.id).await?;
        }
        tx.commit().await?;
        for execution in &changed {
            self.observe_finished(execution, FinishCause::CancelledWhileQueued);
        }
        changed.extend(flagged);
        Ok(changed)
    }

    /// True while any execution of the run is not terminal.
    pub async fn team_run_has_live_executions(&self, run_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            r#"
            SELECT EXISTS (
                SELECT 1 FROM executions
                WHERE team_run_id = $1
                  AND status IN ('queued', 'dispatched', 'running', 'awaiting_approval')
            )
            "#,
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Move a `running` run to a terminal status. `None` when it was no longer running.
    /// Steps still `running` are closed in the same statement (#431): a finished run
    /// must never show a live step, whichever path ended it. The run's outcome is due from
    /// here on, until [`Self::release_team_run_outcome`] settles it.
    pub async fn finish_team_run(
        &self,
        run_id: Uuid,
        status: &str,
        output: Option<&Value>,
        error: Option<&str>,
    ) -> StoreResult<Option<TeamRun>> {
        Ok(sqlx::query_as::<_, TeamRun>(
            r#"
            WITH run AS (
                UPDATE team_runs
                SET status = $2, output = COALESCE($3, output), error = $4,
                    finished_at = now(), updated_at = now(), outcome_due_at = now()
                WHERE id = $1 AND status = 'running'
                RETURNING *
            ), closed AS (
                UPDATE team_steps
                SET status = 'cancelled',
                    error = CASE WHEN $2 = 'cancelled' THEN error
                                 ELSE 'stopped because the run ended' END,
                    finished_at = now(), updated_at = now()
                WHERE run_id IN (SELECT id FROM run) AND status IN ('running', 'needs_attention')
            )
            SELECT * FROM run
            "#,
        )
        .bind(run_id)
        .bind(status)
        .bind(output)
        .bind(error)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn update_team_run(
        &self,
        run_id: Uuid,
        status: &str,
        output: Option<&Value>,
        error: Option<&str>,
    ) -> StoreResult<TeamRun> {
        let finished = matches!(status, "succeeded" | "failed" | "cancelled");
        // As in `finish_team_run`, a run that ends closes its running steps (#431).
        sqlx::query_as::<_, TeamRun>(
            r#"
            WITH run AS (
                UPDATE team_runs
                SET status = $2, output = COALESCE($3, output), error = $4,
                    finished_at = CASE WHEN $5 THEN now() ELSE finished_at END,
                    updated_at = now()
                WHERE id = $1
                  AND (status NOT IN ('succeeded', 'failed', 'cancelled') OR status = $2)
                RETURNING *
            ), closed AS (
                UPDATE team_steps
                SET status = 'cancelled',
                    error = CASE WHEN $2 = 'cancelled' THEN error
                                 ELSE 'stopped because the run ended' END,
                    finished_at = now(), updated_at = now()
                WHERE $5 AND run_id IN (SELECT id FROM run) AND status IN ('running', 'needs_attention')
            )
            SELECT * FROM run
            "#,
        )
        .bind(run_id)
        .bind(status)
        .bind(output)
        .bind(error)
        .bind(finished)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::Conflict("team run is already finished".into()))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_team_step(
        &self,
        run_id: Uuid,
        org_id: Uuid,
        step_index: i32,
        name: &str,
        agent_id: Uuid,
        agent_version_id: Uuid,
        skills: &[String],
        input: &Value,
        execution_id: Option<Uuid>,
    ) -> StoreResult<TeamStep> {
        sqlx::query_as::<_, TeamStep>(
            r#"
            INSERT INTO team_steps
                (id, run_id, org_id, step_index, name, agent_id, agent_version_id, skills,
                 status, input, execution_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'running', $9, $10)
            RETURNING *
            "#,
        )
        .bind(orbit_domain::new_id())
        .bind(run_id)
        .bind(org_id)
        .bind(step_index)
        .bind(name)
        .bind(agent_id)
        .bind(agent_version_id)
        .bind(skills)
        .bind(input)
        .bind(execution_id)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    /// Create a step of a workflow run. `step_index` is the order of creation; the
    /// unique `(run_id, step_index)` makes a repeated create a conflict instead of a twin.
    pub async fn create_workflow_step(&self, step: NewWorkflowStep<'_>) -> StoreResult<TeamStep> {
        sqlx::query_as::<_, TeamStep>(
            r#"
            INSERT INTO team_steps
                (id, run_id, org_id, step_index, name, agent_id, agent_version_id, skills,
                 status, input, execution_id, started_at, node_id, attempt, activated_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'running', $9, $10, now(), $11, $12, $13)
            RETURNING *
            "#,
        )
        .bind(orbit_domain::new_id())
        .bind(step.run_id)
        .bind(step.org_id)
        .bind(step.step_index)
        .bind(step.name)
        .bind(step.agent_id)
        .bind(step.agent_version_id)
        .bind(step.skills)
        .bind(step.input)
        .bind(step.execution_id)
        .bind(step.node_id)
        .bind(step.attempt)
        .bind(step.activated_by)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    /// Close the steps of a run that are still `running`, when the run itself is over
    /// (cancelled, or failed while other branches were still working). Without this a
    /// finished run would keep showing a step as running. Returns how many changed.
    pub async fn close_running_team_steps(
        &self,
        run_id: Uuid,
        status: &str,
        error: Option<&str>,
    ) -> StoreResult<u64> {
        let result = sqlx::query(
            r#"
            UPDATE team_steps
            SET status = $2,
                error = CASE WHEN status = 'needs_attention' THEN COALESCE(error, $3) ELSE $3 END,
                finished_at = now(), updated_at = now()
            WHERE run_id = $1 AND status IN ('running', 'needs_attention')
            "#,
        )
        .bind(run_id)
        .bind(status)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Called by the step creator right after it inserted a step and its execution:
    /// when the run is no longer `running` (cancelled or ended meanwhile, or the team was
    /// deleted), stop that execution and close that step. `None` while the run is running.
    ///
    /// Together with the second sweep the cancel paths run after marking the run (#393),
    /// this closes the race between a cancel and a step start: if this check still sees
    /// the run `running`, the insert committed before the run was marked, so the cancel's
    /// later sweep sees the execution; otherwise this check stops it.
    pub async fn settle_step_of_ended_run(
        &self,
        org_id: Uuid,
        run_id: Uuid,
        step_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<Option<SettledStep>> {
        let mut tx = self.pool.begin().await?;
        let running: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM team_runs WHERE id = $1 AND status = 'running')",
        )
        .bind(run_id)
        .fetch_one(&mut *tx)
        .await?;
        if running {
            tx.commit().await?;
            return Ok(None);
        }
        // Queued: no worker has it, cancel outright. Claimed: ask its worker to stop.
        let execution = sqlx::query_as::<_, crate::models::ExecutionRecord>(
            r#"
            UPDATE executions
            SET status = CASE WHEN status = 'queued' THEN 'cancelled' ELSE status END,
                finished_at = CASE WHEN status = 'queued' THEN now() ELSE finished_at END,
                cancel_requested = true, updated_at = now()
            WHERE org_id = $1 AND id = $2
              AND (status = 'queued'
                   OR (status IN ('dispatched', 'running', 'awaiting_approval')
                       AND NOT cancel_requested))
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(execution_id)
        .fetch_optional(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE team_steps
            SET status = 'cancelled', error = 'the run ended before this step started',
                finished_at = now(), updated_at = now()
            WHERE id = $1 AND status = 'running'
            "#,
        )
        .bind(step_id)
        .execute(&mut *tx)
        .await?;
        let step = sqlx::query_as::<_, TeamStep>("SELECT * FROM team_steps WHERE id = $1")
            .bind(step_id)
            .fetch_optional(&mut *tx)
            .await?;
        if let Some(execution) = &execution {
            expire_pending_approvals(&mut tx, execution.id).await?;
        }
        tx.commit().await?;
        if let Some(execution) = execution.as_ref().filter(|e| e.status == "cancelled") {
            self.observe_finished(execution, FinishCause::CancelledWhileQueued);
        }
        Ok(Some(SettledStep { step, execution }))
    }

    /// The step an execution belongs to, if it is a team step.
    pub async fn team_step_by_execution(
        &self,
        execution_id: Uuid,
    ) -> StoreResult<Option<TeamStep>> {
        Ok(sqlx::query_as::<_, TeamStep>(
            "SELECT * FROM team_steps WHERE execution_id = $1 ORDER BY step_index DESC LIMIT 1",
        )
        .bind(execution_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn list_team_steps(&self, run_id: Uuid) -> StoreResult<Vec<TeamStep>> {
        Ok(sqlx::query_as::<_, TeamStep>(
            "SELECT s.*, a.name AS agent_name, e.started_at AS execution_started_at, \
             EXISTS (SELECT 1 FROM approvals p WHERE p.execution_id = s.execution_id \
             AND p.status = 'pending') AS waiting_for_approval FROM team_steps s \
             LEFT JOIN agents a ON a.id = s.agent_id AND a.org_id = s.org_id \
             LEFT JOIN executions e ON e.id = s.execution_id \
             WHERE s.run_id = $1 ORDER BY s.step_index ASC",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn current_team_step(&self, run_id: Uuid) -> StoreResult<Option<TeamStep>> {
        Ok(sqlx::query_as::<_, TeamStep>(
            "SELECT * FROM team_steps WHERE run_id = $1 ORDER BY step_index DESC LIMIT 1",
        )
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Conditional on `status = 'running'`; `None` means another caller already finished it.
    pub async fn finish_team_step(
        &self,
        step_id: Uuid,
        status: &str,
        output: Option<&Value>,
        error: Option<&str>,
    ) -> StoreResult<Option<TeamStep>> {
        self.finish_team_step_with_outcome(step_id, status, output, error, None, None)
            .await
    }

    /// [`Self::finish_team_step`] that also records the outcome a workflow step reported.
    pub async fn finish_team_step_with_outcome(
        &self,
        step_id: Uuid,
        status: &str,
        output: Option<&Value>,
        error: Option<&str>,
        outcome: Option<&str>,
        reported_via: Option<&str>,
    ) -> StoreResult<Option<TeamStep>> {
        Ok(sqlx::query_as::<_, TeamStep>(
            r#"
            UPDATE team_steps
            SET status = $2, output = $3, error = $4, outcome = $5, reported_via = $6,
                finished_at = now(), updated_at = now()
            WHERE id = $1 AND status = 'running'
            RETURNING *
            "#,
        )
        .bind(step_id)
        .bind(status)
        .bind(output)
        .bind(error)
        .bind(outcome)
        .bind(reported_via)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Park a running step whose execution succeeded without what the workflow needs
    /// to go on (#610). Conditional on `status = 'running'`, like every settlement.
    pub async fn park_team_step(
        &self,
        step_id: Uuid,
        output: Option<&Value>,
        reason: &str,
    ) -> StoreResult<Option<TeamStep>> {
        self.finish_team_step_with_outcome(
            step_id,
            "needs_attention",
            output,
            Some(reason),
            None,
            None,
        )
        .await
    }

    /// A person's decision on a parked step: `Some(outcome)` settles it as succeeded
    /// with that outcome, `None` marks it retried so the run starts the step again.
    /// One statement: of two decisions one wins, and none lands once the run ended.
    /// `None` means nothing changed.
    pub async fn decide_parked_team_step(
        &self,
        org_id: Uuid,
        run_id: Uuid,
        step_id: Uuid,
        outcome: Option<&str>,
    ) -> StoreResult<Option<TeamStep>> {
        Ok(sqlx::query_as::<_, TeamStep>(
            r#"
            UPDATE team_steps s
            SET status = CASE WHEN $4::text IS NULL THEN 'retried' ELSE 'succeeded' END,
                outcome = $4,
                reported_via = CASE WHEN $4::text IS NULL THEN NULL ELSE 'operator' END,
                error = CASE WHEN $4::text IS NULL THEN s.error ELSE NULL END,
                updated_at = now()
            FROM team_runs r
            WHERE s.id = $3 AND s.run_id = $2 AND r.id = s.run_id AND r.org_id = $1
              AND r.status = 'running' AND s.status = 'needs_attention'
            RETURNING s.*
            "#,
        )
        .bind(org_id)
        .bind(run_id)
        .bind(step_id)
        .bind(outcome)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Fail the steps of a run that were parked for longer than `hours`, with the
    /// reason they were parked for. Returns how many.
    pub async fn expire_parked_team_steps(&self, run_id: Uuid, hours: i32) -> StoreResult<u64> {
        Ok(sqlx::query(
            r#"
            UPDATE team_steps
            SET status = 'failed',
                error = concat_ws(' ', error, '(nobody decided within the time a parked step waits)'),
                updated_at = now()
            WHERE run_id = $1 AND status = 'needs_attention'
              AND finished_at < now() - make_interval(hours => $2)
            "#,
        )
        .bind(run_id)
        .bind(hours)
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    /// Record the outcome a running step reported through the broker (#610). One
    /// statement decides: the first call is stored, and only while the step and its
    /// execution are running and nobody asked the execution to stop. Anything else
    /// stores nothing. `data` is the object the step hands on, stored with the label
    /// or not at all.
    pub async fn report_team_step_outcome(
        &self,
        execution_id: Uuid,
        outcome: &str,
        call_id: &str,
        data: Option<&serde_json::Value>,
    ) -> StoreResult<StepReportWrite> {
        let recorded = sqlx::query_scalar::<_, Uuid>(
            r#"
            UPDATE team_steps s
            SET reported_outcome = $2, reported_call_id = $3, reported_data = $4,
                reported_at = now(), updated_at = now()
            FROM executions e
            WHERE s.execution_id = $1 AND e.id = s.execution_id
              AND s.status = 'running' AND s.reported_outcome IS NULL
              AND e.status = 'running' AND NOT e.cancel_requested
            RETURNING s.id
            "#,
        )
        .bind(execution_id)
        .bind(outcome)
        .bind(call_id)
        .bind(data)
        .fetch_optional(&self.pool)
        .await?;
        if recorded.is_some() {
            return Ok(StepReportWrite::Recorded);
        }
        let stored = sqlx::query_as::<_, (Option<String>, Option<String>, Option<serde_json::Value>)>(
            "SELECT reported_outcome, reported_call_id, reported_data FROM team_steps WHERE execution_id = $1 ORDER BY step_index DESC LIMIT 1",
        )
        .bind(execution_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match stored {
            None => StepReportWrite::NotAStep,
            Some((Some(stored), Some(id), kept))
                if id == call_id && stored == outcome && kept.as_ref() == data =>
            {
                StepReportWrite::Repeated
            }
            Some((Some(stored), _, _)) => StepReportWrite::Already(stored),
            Some((None, _, _)) => StepReportWrite::NotRunning,
        })
    }
}

/// What [`Store::report_team_step_outcome`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepReportWrite {
    /// Stored: the first report of this step.
    Recorded,
    /// The same call was stored before (same call id, label and data). Nothing changed.
    Repeated,
    /// Another call was stored before, with this label. Nothing changed.
    Already(String),
    /// The step or its execution is not running, or the execution was asked to stop.
    NotRunning,
    /// No team step belongs to this execution.
    NotAStep,
}

impl Store {
    /// Whether this team already has a live run. Scheduled team triggers skip a tick
    /// instead of stacking overlapping runs.
    pub async fn has_running_team_run(&self, org_id: Uuid, team_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM team_runs WHERE org_id = $1 AND team_id = $2 AND status = 'running')",
        )
        .bind(org_id)
        .bind(team_id)
        .fetch_one(&self.pool)
        .await?)
    }
}

impl Store {
    pub async fn set_team_a2a_enabled(
        &self,
        org_id: Uuid,
        team_id: Uuid,
        enabled: bool,
    ) -> StoreResult<AgentTeam> {
        sqlx::query_as::<_, AgentTeam>(
            "UPDATE agent_teams SET a2a_enabled = $3, updated_at = now() WHERE org_id = $1 AND id = $2 RETURNING *",
        )
        .bind(org_id)
        .bind(team_id)
        .bind(enabled)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("agent team".into()))
    }
}
