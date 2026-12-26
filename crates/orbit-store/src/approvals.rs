use uuid::Uuid;

use orbit_domain::{new_id, ExecutionStatus};

use crate::models::{Approval, ApprovalWithExecution};
use crate::{Store, StoreError, StoreResult};

impl Store {
    pub async fn create_approval(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
        requested_action: serde_json::Value,
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> StoreResult<Approval> {
        // Reconnecting a pending approval is safe only for the same dispatch and
        // complete proposal. Serialize competing requests with cancellation.
        // Preserve the ability to record and replay historical refusals without
        // a proposal. Such a record can never be approved or consumed.
        let bound = if requested_action.get("proposal").is_some() {
            orbit_contracts::proposal::Proposal::read(&requested_action)
                .map_err(|e| StoreError::Invalid(e.into()))?
        } else {
            None
        };
        if let Some(proposal) = bound {
            let mut tx = self.pool.begin().await?;
            let active: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM executions WHERE id=$1 AND org_id=$2 AND started_at=$3
                 AND NOT cancel_requested AND status IN ('running','awaiting_approval') FOR UPDATE",
            )
            .bind(execution_id)
            .bind(org_id)
            .bind(proposal.git().dispatched_at)
            .fetch_optional(&mut *tx)
            .await?;
            if active.is_none() {
                return Err(StoreError::Conflict("inactive dispatch".into()));
            }
            if let Some(existing) = sqlx::query_as::<_, Approval>(
                "SELECT * FROM approvals WHERE org_id=$1 AND execution_id=$2 AND status='pending'
                  AND expires_at>clock_timestamp() AND requested_action=$3 LIMIT 1 FOR UPDATE",
            )
            .bind(org_id)
            .bind(execution_id)
            .bind(&requested_action)
            .fetch_optional(&mut *tx)
            .await?
            {
                tx.commit().await?;
                return Ok(existing);
            }
            sqlx::query(
                "UPDATE approvals SET status='expired',decided_at=clock_timestamp()
                WHERE org_id=$1 AND execution_id=$2 AND status='pending'
                AND requested_action->>'capability'=$3 AND requested_action->>'connector'=$4
                AND requested_action->'connectionId' IS NOT DISTINCT FROM $5->'connectionId'
                AND requested_action#>'{proposal,repository}'
                    IS NOT DISTINCT FROM $5#>'{proposal,repository}'
                AND requested_action#>'{proposal,instance}'
                    IS NOT DISTINCT FROM $5#>'{proposal,instance}'
                AND requested_action#>'{proposal,repositoryId}'
                    IS NOT DISTINCT FROM $5#>'{proposal,repositoryId}'",
            )
            .bind(org_id)
            .bind(execution_id)
            .bind(&proposal.git().operation)
            .bind(proposal.connector())
            .bind(&requested_action)
            .execute(&mut *tx)
            .await?;
            let created = sqlx::query_as::<_, Approval>(
                "INSERT INTO approvals(id,org_id,execution_id,status,requested_action,expires_at)
                 VALUES($1,$2,$3,'pending',$4,$5) RETURNING *",
            )
            .bind(new_id())
            .bind(org_id)
            .bind(execution_id)
            .bind(requested_action)
            .bind(expires_at)
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(created);
        }
        sqlx::query_as::<_, Approval>(
            r#"
            INSERT INTO approvals (id, org_id, execution_id, status, requested_action, expires_at)
            VALUES ($1, $2, $3, 'pending', $4, $5)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(execution_id)
        .bind(requested_action)
        .bind(expires_at)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    /// One-shot grant. Lock the execution first, in the same order as cancellation.
    /// Never retry an unknown consume result. The proposal itself remains immutable.
    pub async fn consume_git_approval(
        &self,
        approval: &Approval,
        token: Uuid,
        digest: &str,
    ) -> StoreResult<()> {
        use orbit_contracts::proposal::Proposal;
        let conflict =
            || StoreError::Conflict("approval is unavailable or the proposal changed".into());
        let p = Proposal::read(&approval.requested_action)
            .ok()
            .flatten()
            .ok_or_else(conflict)?;
        if p.digest() != digest {
            return Err(conflict());
        }
        let mut tx = self.pool.begin().await?;
        let active:Option<Uuid>=sqlx::query_scalar(
            "SELECT id FROM executions WHERE id=$1 AND org_id=$2 AND serving_token(worker_token_id, contract_worker_token_id)=$3
              AND started_at=$4 AND NOT cancel_requested AND status IN ('running','awaiting_approval') FOR UPDATE")
            .bind(approval.execution_id).bind(approval.org_id).bind(token).bind(p.git().dispatched_at)
            .fetch_optional(&mut *tx).await?;
        if active.is_none() {
            return Err(conflict());
        }
        let consumed=sqlx::query(
            "UPDATE approvals SET requested_action=requested_action || jsonb_build_object('consumedAt',clock_timestamp())
             WHERE id=$1 AND org_id=$2 AND execution_id=$3 AND status='approved'
               AND expires_at>clock_timestamp() AND comment=$4 AND requested_action=$5
               AND NOT requested_action ? 'consumedAt'")
            .bind(approval.id).bind(approval.org_id).bind(approval.execution_id)
            .bind(p.review_comment()).bind(&approval.requested_action)
            .execute(&mut *tx).await?;
        if consumed.rows_affected() != 1 {
            return Err(conflict());
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn get_approval(&self, org_id: Uuid, approval_id: Uuid) -> StoreResult<Approval> {
        sqlx::query_as::<_, Approval>(
            "SELECT ap.*, (SELECT u.email FROM users u WHERE u.id = ap.decided_by) AS decided_by_email \
             FROM approvals ap WHERE ap.org_id = $1 AND ap.id = $2",
        )
            .bind(org_id)
            .bind(approval_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("approval".into()))
    }

    /// Approvals for the current org, newest first. `status` is one stored status, or
    /// `decided` for every status but `pending` (newest decision first).
    pub async fn list_approvals(
        &self,
        org_id: Uuid,
        status: Option<&str>,
        execution_id: Option<Uuid>,
        limit: i64,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<Vec<ApprovalWithExecution>> {
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        // Each its own text, so that both are served by an index in the order they need.
        let (with_status, order) = if status == Some("decided") {
            (
                "($2::text IS NOT NULL AND ap.status <> 'pending')",
                "ap.decided_at DESC NULLS LAST, ",
            )
        } else {
            ("($2::text IS NULL OR ap.status = $2)", "")
        };
        Ok(sqlx::query_as::<_, ApprovalWithExecution>(sqlx::AssertSqlSafe(format!(
            r#"
            SELECT ap.*, e.agent_name, e.status AS execution_status, e.agent_id, e.team_run_id,
                   e.input->>'task' AS task, e.trigger_source, e.requested_by,
                   (SELECT v.version FROM agent_versions v WHERE v.id = e.agent_version_id) AS agent_version,
                   (SELECT u.email FROM users u WHERE u.id = e.requested_by) AS requested_by_email,
                   (SELECT u.email FROM users u WHERE u.id = ap.decided_by) AS decided_by_email
            FROM approvals ap
            JOIN executions e ON e.id = ap.execution_id
            JOIN agents a ON a.id = e.agent_id
            WHERE ap.org_id = $1
              AND {with_status}
              AND ($8::uuid IS NULL OR ap.execution_id = $8)
              AND ($4::bool OR a.owner_user_id = $5
                   OR CASE WHEN $7::bool AND a.owner_team_id IS NOT NULL
                        THEN a.owner_team_id = ANY($6)
                        ELSE a.visibility = 'org'
                             OR (a.visibility = 'team' AND a.owner_team_id = ANY($6)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = a.owner_team_id AND lm.user_id = $5 AND lm.role = 'lead') END)
            ORDER BY {order}ap.created_at DESC, ap.id DESC
            LIMIT $3
            "#,
        )))
        .bind(org_id)
        .bind(status)
        .bind(limit)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Decide a pending approval. Only `approved`/`rejected` are accepted.
    pub async fn decide_approval(
        &self,
        org_id: Uuid,
        approval_id: Uuid,
        decision: &str,
        decided_by: Uuid,
        comment: Option<&str>,
    ) -> StoreResult<Approval> {
        self.decide_approval_noted(org_id, approval_id, decision, decided_by, comment, None)
            .await
    }

    /// [`Self::decide_approval`] with the reviewer's own note, stored with the decision.
    pub async fn decide_approval_noted(
        &self,
        org_id: Uuid,
        approval_id: Uuid,
        decision: &str,
        decided_by: Uuid,
        comment: Option<&str>,
        note: Option<&str>,
    ) -> StoreResult<Approval> {
        if !matches!(decision, "approved" | "rejected") {
            return Err(StoreError::Invalid(
                "decision must be approved or rejected".into(),
            ));
        }
        if decision == "approved" {
            let original = self.get_approval(org_id, approval_id).await?;
            if let Some(proposal) =
                orbit_contracts::proposal::Proposal::read(&original.requested_action)
                    .map_err(|e| StoreError::Conflict(e.into()))?
            {
                if comment != Some(proposal.review_comment().as_str()) {
                    return Err(StoreError::Conflict("review confirmation required".into()));
                }
            }
        }
        // A pending approval of a run that already ended is dead: expire it so the UI stops
        // showing it, then refuse the decision. `finish_execution` and cancel normally do
        // this in their own transaction; this covers rows written by older versions.
        let terminal: Vec<String> = ExecutionStatus::ALL
            .into_iter()
            .filter(|status| status.is_terminal())
            .map(|status| status.as_str().to_string())
            .collect();
        let ended = sqlx::query(
            r#"
            UPDATE approvals
            SET status = 'expired', decided_at = now()
            WHERE org_id = $1 AND id = $2 AND status = 'pending'
              AND EXISTS (
                  SELECT 1 FROM executions e
                  WHERE e.id = approvals.execution_id AND e.status = ANY($3)
              )
            "#,
        )
        .bind(org_id)
        .bind(approval_id)
        .bind(&terminal)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if ended > 0 {
            return Err(StoreError::Conflict("execution is terminal".into()));
        }
        // An approval past its deadline can no longer be decided: mark it expired first
        // so the UI does not keep showing a dead request, then try the decision.
        let expired = sqlx::query(
            r#"
            UPDATE approvals
            SET status = 'expired', decided_at = now()
            WHERE org_id = $1 AND id = $2 AND status = 'pending'
              AND expires_at IS NOT NULL AND expires_at <= now()
            "#,
        )
        .bind(org_id)
        .bind(approval_id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if expired > 0 {
            return Err(StoreError::Conflict("approval expired".into()));
        }
        let active: Vec<String> = ExecutionStatus::ALL
            .into_iter()
            .filter(|status| !status.is_terminal())
            .map(|status| status.as_str().to_string())
            .collect();
        sqlx::query_as::<_, Approval>(
            r#"
            UPDATE approvals ap
            SET status = $3, decided_by = $4, decided_at = now(), comment = $5,
                review_note = $7
            WHERE ap.org_id = $1 AND ap.id = $2 AND ap.status = 'pending'
              AND (ap.expires_at IS NULL OR ap.expires_at > now())
              AND EXISTS (
                  SELECT 1 FROM executions e
                  WHERE e.id = ap.execution_id AND e.status = ANY($6)
                    AND NOT e.cancel_requested
              )
            RETURNING ap.*,
                (SELECT u.email FROM users u WHERE u.id = ap.decided_by) AS decided_by_email
            "#,
        )
        .bind(org_id)
        .bind(approval_id)
        .bind(decision)
        .bind(decided_by)
        .bind(comment)
        .bind(&active)
        .bind(note)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| {
            StoreError::Conflict("approval is not pending (already decided or expired)".into())
        })
    }

    /// Number of still-pending approvals for an execution (caps broker requests).
    pub async fn count_pending_approvals(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM approvals WHERE org_id = $1 AND execution_id = $2 AND status = 'pending'",
        )
        .bind(org_id)
        .bind(execution_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Broker helper: wait until an approval is decided or its own deadline passes.
    /// `timeout` only bounds this one call: an approval that outlives it is returned still
    /// pending, and the worker asks again. Only a request without a deadline of its own
    /// expires with the call.
    pub async fn await_approval(
        &self,
        org_id: Uuid,
        approval_id: Uuid,
        timeout: std::time::Duration,
    ) -> StoreResult<Approval> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let approval = self.get_approval(org_id, approval_id).await?;
            if approval.status != "pending" {
                return Ok(approval);
            }
            let out_of_time = tokio::time::Instant::now() >= deadline;
            let expired = match approval.expires_at {
                Some(at) => at <= chrono::Utc::now(),
                None => out_of_time,
            };
            if out_of_time && !expired {
                return Ok(approval);
            }
            if expired {
                // Expire it so the UI does not show a dead request forever.
                let expired = sqlx::query_as::<_, Approval>(
                    r#"
                    UPDATE approvals
                    SET status = 'expired', decided_at = now()
                    WHERE org_id = $1 AND id = $2 AND status = 'pending'
                    RETURNING *
                    "#,
                )
                .bind(org_id)
                .bind(approval_id)
                .fetch_optional(&self.pool)
                .await?;
                return Ok(expired.unwrap_or(approval));
            }
            tokio::time::sleep(std::time::Duration::from_millis(750)).await;
        }
    }
}
