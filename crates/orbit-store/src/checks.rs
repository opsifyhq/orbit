use crate::{ExecutionRecord, Store, StoreError, StoreResult};
use orbit_contracts::checks::{BoundCheckPlan, BoundCheckReport, CheckPlan, CheckReport};
use uuid::Uuid;

impl Store {
    pub async fn check_plan(&self, execution: &ExecutionRecord) -> StoreResult<Option<CheckPlan>> {
        let Some(id) = execution.team_run_id else {
            return Ok(None);
        };
        let run = self.get_team_run(execution.org_id, id).await?;
        // A run from a work contract (ADR 0023) has no completion policy and so no
        // check plan. A receipt sent for it is refused as unexpected.
        if run
            .input
            .get(orbit_contracts::work_contract::RUN_INPUT_KEY)
            .is_some()
        {
            return Ok(None);
        }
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

    /// The delivery binding of the run an execution belongs to, if it has one. An
    /// invalid binding is an error, never "no binding".
    pub async fn delivery_binding(
        &self,
        execution: &ExecutionRecord,
    ) -> StoreResult<Option<orbit_contracts::binding::DeliveryBinding>> {
        let Some(id) = execution.team_run_id else {
            return Ok(None);
        };
        let run = self.get_team_run(execution.org_id, id).await?;
        // A run from a work contract carries no delivery binding (see `check_plan`).
        if run
            .input
            .get(orbit_contracts::work_contract::RUN_INPUT_KEY)
            .is_some()
        {
            return Ok(None);
        }
        orbit_contracts::binding::DeliveryBinding::from_run_input(run.id, &run.input)
            .map_err(|e| StoreError::Invalid(e.into()))
    }

    /// The plan of an execution whose run is held to a version 2 binding (#696).
    pub async fn bound_check_plan(
        &self,
        execution: &ExecutionRecord,
    ) -> StoreResult<Option<BoundCheckPlan>> {
        let Some(id) = execution.team_run_id else {
            return Ok(None);
        };
        let run = self.get_team_run(execution.org_id, id).await?;
        if run
            .input
            .get(orbit_contracts::work_contract::RUN_INPUT_KEY)
            .is_some()
        {
            return Ok(None);
        }
        BoundCheckPlan::from_run(run.id, &run.input).map_err(|e| StoreError::Invalid(e.into()))
    }

    /// Record a version 2 check receipt. As in version 1 the authenticated worker never
    /// chooses the repository, run or expected check list, and here not the attempt
    /// either: the digest it sends is compared with the one computed from the run.
    pub async fn record_bound_check(
        &self,
        execution: &ExecutionRecord,
        token: Uuid,
        receipt: &BoundCheckReport,
    ) -> StoreResult<()> {
        let plan = self
            .bound_check_plan(execution)
            .await?
            .filter(|p| receipt.valid_for(p))
            .ok_or_else(|| StoreError::Invalid("unexpected check receipt".into()))?;
        let report = &receipt.report;
        let mut tx = self.pool.begin().await?;
        let valid: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM executions WHERE id=$1 AND org_id=$2 AND worker_token_id=$3 AND started_at=$4 AND team_run_id=$5 FOR UPDATE",
        )
        .bind(execution.id)
        .bind(execution.org_id)
        .bind(token)
        .bind(report.dispatched_at)
        .bind(execution.team_run_id)
        .fetch_optional(&mut *tx)
        .await?;
        if valid.is_none() {
            return Err(StoreError::Conflict("stale dispatch".into()));
        }
        let value = sqlx::types::Json(report);
        let inserted = sqlx::query(
            "INSERT INTO execution_checks
                 (execution_id,dispatched_at,repository,report,attempt_digest,repository_id,instance)
             SELECT id,started_at,$2,$3,$4,$5,$6 FROM executions
             WHERE id=$1 AND status IN ('running','awaiting_approval')
             ON CONFLICT DO NOTHING",
        )
        .bind(execution.id)
        .bind(&plan.repository)
        .bind(value)
        .bind(&plan.attempt_digest)
        .bind(plan.repository_id as i64)
        .bind(&plan.instance.origin)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            let same: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM execution_checks WHERE execution_id=$1 AND dispatched_at=$2 AND report=$3 AND attempt_digest=$4)",
            )
            .bind(execution.id)
            .bind(report.dispatched_at)
            .bind(value)
            .bind(&plan.attempt_digest)
            .fetch_one(&mut *tx)
            .await?;
            if !same {
                return Err(StoreError::Conflict(
                    "check already recorded or dispatch ended".into(),
                ));
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Every version 2 check receipt of the run's executions, oldest first, with the
    /// attempt digest each was stored under.
    pub async fn team_run_bound_checks(&self, run: Uuid) -> StoreResult<Vec<BoundCheckReport>> {
        let rows: Vec<(String, sqlx::types::Json<CheckReport>)> = sqlx::query_as(
            "SELECT c.attempt_digest,c.report FROM execution_checks c JOIN executions e ON e.id=c.execution_id
             WHERE e.team_run_id=$1 AND c.attempt_digest IS NOT NULL
             ORDER BY c.dispatched_at,c.captured_at,c.check_id",
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(attempt_digest, report)| BoundCheckReport {
                version: orbit_contracts::checks::BOUND_CHECKS_VERSION,
                attempt_digest,
                report: report.0,
            })
            .collect())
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
