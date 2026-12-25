use serde_json::json;
use uuid::Uuid;

use crate::access::{binds, ResourceAccess};
use crate::models::{DashboardCounters, DashboardSummary, ExecutionRecord};
use crate::{Store, StoreResult};

/// Standard visibility predicate (see `access::binds`) for rows aliased `alias`.
/// Expects `$2..$5` = privileged, user id, team ids, team isolation.
pub(crate) fn visible(alias: &str) -> String {
    format!(
        "($2::bool OR {a}.owner_user_id = $3 \
           OR CASE WHEN $5::bool AND {a}.owner_team_id IS NOT NULL \
                THEN {a}.owner_team_id = ANY($4) \
                ELSE {a}.visibility = 'org' \
                     OR ({a}.visibility = 'team' AND {a}.owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = {a}.owner_team_id AND lm.user_id = $3 AND lm.role = 'lead') END)",
        a = alias
    )
}

impl Store {
    /// Dashboard counts and recent executions, restricted to what `access` can see
    /// (`None` = platform/internal access, org-wide).
    pub async fn dashboard_summary(
        &self,
        org_id: Uuid,
        access: Option<&ResourceAccess>,
    ) -> StoreResult<DashboardSummary> {
        let (privileged, user_id, team_ids, isolation) = binds(access);
        let agent_ok = visible("a");

        let (total_agents, active_agents, paused_agents, draft_agents): (i64, i64, i64, i64) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"
                SELECT
                    COUNT(*) FILTER (WHERE a.status <> 'archived'),
                    COUNT(*) FILTER (WHERE a.status = 'active'),
                    COUNT(*) FILTER (WHERE a.status = 'paused'),
                    COUNT(*) FILTER (WHERE a.status = 'draft')
                FROM agents a WHERE a.org_id = $1 AND {agent_ok}
                "#
            )))
            .bind(org_id)
            .bind(privileged)
            .bind(user_id)
            .bind(&team_ids)
            .bind(isolation)
            .fetch_one(&self.pool)
            .await?;

        let (executions_24h, failed_executions_24h): (i64, i64) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"
                SELECT COUNT(*), COUNT(*) FILTER (WHERE e.status IN ('failed', 'timed_out'))
                FROM executions e JOIN agents a ON a.id = e.agent_id
                WHERE e.org_id = $1 AND {agent_ok}
                  AND e.created_at > now() - interval '24 hours'
                "#
            )))
            .bind(org_id)
            .bind(privileged)
            .bind(user_id)
            .bind(&team_ids)
            .bind(isolation)
            .fetch_one(&self.pool)
            .await?;

        let connection_ok = visible("c");
        let total_connections: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM connections c WHERE c.org_id = $1 AND c.status = 'active' AND {connection_ok}"
        )))
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_one(&self.pool)
        .await?;

        // As the trigger list: the caller must see the trigger and what it runs, since a
        // spec-managed or API-created trigger does not follow its agent's or team's access.
        let trigger_ok = visible("t");
        let target_agent_ok = visible("ta");
        let target_team_ok = visible("tg");
        let enabled_triggers: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"
            SELECT COUNT(*) FROM triggers t
            LEFT JOIN agents ta ON ta.org_id = t.org_id AND ta.id = t.agent_id
            LEFT JOIN agent_teams tg ON tg.org_id = t.org_id AND tg.id = t.agent_team_id
            WHERE t.org_id = $1 AND t.enabled AND {trigger_ok}
              AND (t.agent_id IS NULL OR {target_agent_ok})
              AND (t.agent_team_id IS NULL OR {target_team_ok})
            "#
        )))
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_one(&self.pool)
        .await?;

        let recent_executions = sqlx::query_as::<_, ExecutionRecord>(sqlx::AssertSqlSafe(format!(
            r#"
            SELECT e.*, EXISTS (SELECT 1 FROM approvals p WHERE p.execution_id = e.id
                                AND p.status = 'pending') AS waiting_for_approval
            FROM executions e JOIN agents a ON a.id = e.agent_id
            WHERE e.org_id = $1 AND {agent_ok}
            ORDER BY e.created_at DESC LIMIT 8
            "#
        )))
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_all(&self.pool)
        .await?;

        // Any age, so the setup checklist does not come back once the first run is old.
        // LATERAL with LIMIT looks at the runs of one visible agent after the other. As a
        // plain join it reads every succeeded run of the organization for a member whose
        // agents have none.
        let run_done = |harness: &str| {
            format!(
                "EXISTS (SELECT 1 FROM agents a CROSS JOIN LATERAL (\
                   SELECT 1 FROM executions e WHERE e.org_id = $1 AND e.agent_id = a.id \
                     AND e.status = 'succeeded' AND {harness} LIMIT 1) done \
                 WHERE a.org_id = $1 AND {agent_ok})"
            )
        };
        let real = run_done("e.harness_kind <> 'mock'");
        let simulated = run_done("e.harness_kind = 'mock'");
        let (real_run_done, simulated_run_done): (bool, bool) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {real}, {simulated}")))
                .bind(org_id)
                .bind(privileged)
                .bind(user_id)
                .bind(&team_ids)
                .bind(isolation)
                .fetch_one(&self.pool)
                .await?;

        let counters = self.dashboard_counters(org_id, access).await?;
        Ok(DashboardSummary {
            total_agents,
            active_agents,
            paused_agents,
            draft_agents,
            executions_24h,
            failed_executions_24h,
            running_executions: counters.running_executions,
            queued_executions: counters.queued_executions,
            waiting_executions: counters.waiting_executions,
            total_connections,
            enabled_triggers,
            recent_executions,
            real_run_done,
            simulated_run_done,
            pending_approvals: counters.pending_approvals,
            pending_changes: counters.pending_changes,
        })
    }

    /// What needs attention now, restricted to what `access` can see. Every open page asks
    /// for it every few seconds, so it reads only runs that have not ended.
    pub async fn dashboard_counters(
        &self,
        org_id: Uuid,
        access: Option<&ResourceAccess>,
    ) -> StoreResult<DashboardCounters> {
        let (privileged, user_id, team_ids, isolation) = binds(access);
        let agent_ok = visible("a");
        let (running_executions, queued_executions, waiting_executions, pending_approvals): (
            i64,
            i64,
            i64,
            i64,
        ) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"
            SELECT
                COUNT(*) FILTER (WHERE e.status IN ('dispatched', 'running') AND NOT w.waits),
                COUNT(*) FILTER (WHERE e.status = 'queued'),
                COUNT(*) FILTER (WHERE e.status = 'awaiting_approval'
                                  OR (e.status IN ('dispatched', 'running') AND w.waits)),
                (SELECT COUNT(*) FROM approvals p
                 JOIN executions e ON e.id = p.execution_id
                 JOIN agents a ON a.id = e.agent_id
                 WHERE p.org_id = $1 AND p.status = 'pending' AND {agent_ok})
            FROM executions e JOIN agents a ON a.id = e.agent_id
            CROSS JOIN LATERAL (
                SELECT e.status IN ('dispatched', 'running') AND EXISTS (
                    SELECT 1 FROM approvals p
                    WHERE p.execution_id = e.id AND p.status = 'pending') AS waits
            ) w
            WHERE e.org_id = $1 AND {agent_ok}
              AND e.status IN ('queued', 'dispatched', 'running', 'awaiting_approval')
            "#
        )))
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .fetch_one(&self.pool)
        .await?;
        Ok(DashboardCounters {
            running_executions,
            queued_executions,
            waiting_executions,
            pending_approvals,
            pending_changes: self.count_pending_change_proposals(org_id, access).await?,
        })
    }

    /// Lightweight usage rollup used by the dashboard and future quota enforcement.
    pub async fn usage_rollup(
        &self,
        org_id: Uuid,
        days: i64,
        access: Option<&ResourceAccess>,
    ) -> StoreResult<serde_json::Value> {
        let (privileged, user_id, team_ids, isolation) = binds(access);
        let agent_ok = visible("a");
        let rows: Vec<(String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"
            SELECT to_char(date_trunc('day', e.created_at), 'YYYY-MM-DD') AS day, COUNT(*)
            FROM executions e JOIN agents a ON a.id = e.agent_id
            WHERE e.org_id = $1 AND e.created_at > now() - ($6 || ' days')::interval
              AND {agent_ok}
            GROUP BY 1 ORDER BY 1
            "#
        )))
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(days.to_string())
        .fetch_all(&self.pool)
        .await?;
        Ok(json!({
            "days": rows.into_iter().map(|(day, count)| json!({ "day": day, "executions": count })).collect::<Vec<_>>()
        }))
    }
}
