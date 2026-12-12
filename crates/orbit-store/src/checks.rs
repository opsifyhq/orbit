use crate::{ExecutionRecord, Store, StoreError, StoreResult};
use orbit_contracts::checks::{CheckPlan, CheckReport};
use uuid::Uuid;

impl Store {
    pub async fn check_plan(&self, execution: &ExecutionRecord) -> StoreResult<Option<CheckPlan>> {
        let Some(id) = execution.team_run_id else {
            return Ok(None);
        };
        let run = self.get_team_run(execution.org_id, id).await?;
        CheckPlan::from_run(&run.input).map_err(|e| StoreError::Invalid(e.into()))
    }

    /// The authenticated worker never chooses the repository, run or expected check list.
    pub async fn record_check(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        report: &CheckReport,
    ) -> StoreResult<()> {
        let plan = self
            .check_plan(execution)
            .await?
            .filter(|p| report.valid_for(p))
            .ok_or_else(|| StoreError::Invalid("unexpected check receipt".into()))?;
        let mut tx = self.pool.begin().await?;
        let valid:Option<Uuid>=sqlx::query_scalar("SELECT id FROM executions WHERE id=$1 AND org_id=$2 AND worker_token_id=$3 AND started_at=$4 AND team_run_id=$5 FOR UPDATE")
            .bind(execution.id).bind(execution.org_id).bind(token).bind(report.dispatched_at).bind(execution.team_run_id)
            .fetch_optional(&mut *tx).await?;
        if valid.is_none() {
            return Err(StoreError::Conflict("stale dispatch".into()));
        }
        let value = sqlx::types::Json(report);
        let inserted=sqlx::query("INSERT INTO execution_checks (execution_id,dispatched_at,repository,report)
            SELECT id,started_at,$2,$3 FROM executions WHERE id=$1 AND status IN ('running','awaiting_approval')
            ON CONFLICT DO NOTHING").bind(execution.id).bind(&plan.repository).bind(value).execute(&mut *tx).await?;
        if inserted.rows_affected() == 0 {
            let same:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM execution_checks WHERE execution_id=$1 AND dispatched_at=$2 AND report=$3)")
                .bind(execution.id).bind(report.dispatched_at).bind(value).fetch_one(&mut *tx).await?;
            if !same {
                return Err(StoreError::Conflict(
                    "check already recorded or dispatch ended".into(),
                ));
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn execution_checks(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<Vec<(String, sqlx::types::Json<CheckReport>)>> {
        Ok(sqlx::query_as("SELECT c.repository,c.report FROM execution_checks c JOIN executions e ON e.id=c.execution_id
         WHERE e.org_id=$1 AND e.id=$2 ORDER BY c.dispatched_at,c.captured_at,c.check_id").bind(org_id).bind(execution_id).fetch_all(&self.pool).await?)
    }
}
