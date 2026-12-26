use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

use orbit_domain::{new_id, ExecutionStatus, HarnessKind, LogLevel, TriggerSource};

use crate::models::{ExecutionEventRecord, ExecutionRecord};
use crate::{decode_cursor, page_of, Store, StoreError, StoreResult};

/// Expire an execution's outstanding approvals in the same transaction that ends the run.
/// A human must never be able to authorise work for a run that is already over.
pub(crate) async fn expire_pending_approvals(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    execution_id: Uuid,
) -> StoreResult<()> {
    sqlx::query(
        "UPDATE approvals SET status = 'expired', decided_at = now() \
         WHERE execution_id = $1 AND status = 'pending'",
    )
    .bind(execution_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// How many different targets of one run the search knows. A run that touches more is
/// still found by its first ones.
const MAX_ACTION_TARGETS: i32 = 50;

/// Keep what a connector call says about itself where it is read: its target on the run,
/// for the search, and a failed call's outcome on the approval that allowed it and, when it
/// may have been applied, on the run. An event without an outcome this build knows (an older
/// or newer worker) changes nothing.
async fn record_call(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    execution_id: Uuid,
    data: &Value,
) -> StoreResult<()> {
    use orbit_contracts::CallOutcome;
    if let Some(target) = orbit_contracts::call_target(&data["arguments"]) {
        sqlx::query(
            "UPDATE executions SET action_targets = array_append(action_targets, $2)
             WHERE id = $1 AND NOT ($2 = ANY(action_targets))
               AND cardinality(action_targets) < $3",
        )
        .bind(execution_id)
        .bind(target.chars().take(300).collect::<String>())
        .bind(MAX_ACTION_TARGETS)
        .execute(&mut **tx)
        .await?;
    }
    let Some(outcome) = data[orbit_contracts::CALL_OUTCOME]
        .as_str()
        .and_then(CallOutcome::parse)
    else {
        return Ok(());
    };
    if outcome == CallOutcome::Unknown {
        sqlx::query("UPDATE executions SET action_unknown = true WHERE id = $1")
            .bind(execution_id)
            .execute(&mut **tx)
            .await?;
    }
    // Only an approval of this same run.
    let approval = data["approvalId"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok());
    if let Some(approval) = approval {
        sqlx::query("UPDATE approvals SET call_outcome = $1 WHERE id = $2 AND execution_id = $3")
            .bind(outcome.as_str())
            .bind(approval)
            .bind(execution_id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Narrowing of the executions list. Every field is optional and all are ANDed.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExecutionFilter<'a> {
    /// One status or a comma-separated set.
    pub status: Option<&'a str>,
    pub agent_id: Option<Uuid>,
    pub archived: Option<bool>,
    /// Literal, case-insensitive text in the agent's name, the run's own name, the task or
    /// a target of its connector calls; or the run's ID, whole or from 8 characters on.
    pub q: Option<&'a str>,
    /// Created at or after.
    pub since: Option<DateTime<Utc>>,
    /// Created before.
    pub until: Option<DateTime<Utc>>,
    /// Whether the run waits for a person to decide an action.
    pub waiting: Option<bool>,
}

/// Optional, presentation-driven narrowing of the event list. All fields are ANDed;
/// text fields are literal case-insensitive substrings (no SQL wildcard injection).
#[derive(Debug, Clone, Default)]
pub struct EventFilter {
    pub kinds: Vec<String>,
    pub tool: Option<String>,
    pub q: Option<String>,
}

/// One worker's claim, with what the control plane credits it (#703).
#[derive(Debug, Clone, Copy)]
pub struct WorkerClaim<'a> {
    pub org_id: Uuid,
    pub worker_id: &'a str,
    pub harnesses: &'a [String],
    pub target: &'a str,
    pub agent_ids: &'a [Uuid],
    /// A profile's worker sees only agents visible to the profile's team.
    pub profile_scoped: bool,
    pub team_id: Option<Uuid>,
    pub token_id: Option<Uuid>,
    pub connectors: &'a [String],
    pub version: Option<&'a str>,
    pub tools: &'a [String],
    /// `host:guarantee` entries the worker is credited with.
    pub guarantees: &'a [String],
    /// The credited declaration, stored on the execution the worker takes.
    pub declaration: Option<&'a Value>,
}

pub struct NewExecution<'a> {
    pub org_id: Uuid,
    pub agent_id: Uuid,
    pub agent_version_id: Uuid,
    pub agent_name: &'a str,
    pub harness_kind: HarnessKind,
    pub trigger_source: TriggerSource,
    pub placement: &'a str,
    pub trigger_id: Option<Uuid>,
    pub input: Value,
    /// Resume an existing harness session when supplied.
    pub session_ref: Option<&'a str>,
    pub skills: &'a [String],
    pub timeout_seconds: u64,
    pub requested_by: Option<Uuid>,
    pub idempotency_key: Option<&'a str>,
    pub team_run_id: Option<Uuid>,
    pub team_step_index: Option<i32>,
}

/// `total` for [`Store::list_executions`]. `$1` org, `$2` comma-separated statuses,
/// `$3` agent, `$4` archived filter, `$5..$8` the access binds, `$9` text, `$10` and `$11`
/// the period, `$12` whether it waits for a person. For the default list
/// (`$4 = false`) the partial index `executions_unarchived_idx` (migration 0067) answers
/// it with an index-only scan, so the cost follows the retention window rather than
/// all history. `archived = true` or unset still counts every matching row (#209).
pub const LIST_EXECUTIONS_TOTAL_SQL: &str = r#"
    SELECT COUNT(*) FROM executions e
    JOIN agents a ON a.id = e.agent_id
    WHERE e.org_id = $1
      AND ($2::text IS NULL OR e.status = ANY(string_to_array($2, ',')))
      AND ($3::uuid IS NULL OR e.agent_id = $3)
      AND ($4::boolean IS NULL OR ($4 = FALSE AND e.archived_at IS NULL) OR ($4 = TRUE AND e.archived_at IS NOT NULL))
      AND ($5::bool OR a.owner_user_id = $6
           OR CASE WHEN $8::bool AND a.owner_team_id IS NOT NULL
                THEN a.owner_team_id = ANY($7)
                ELSE a.visibility = 'org'
                     OR (a.visibility = 'team' AND a.owner_team_id = ANY($7)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = a.owner_team_id AND lm.user_id = $6 AND lm.role = 'lead') END)
      AND ($9::text IS NULL OR position(lower($9) IN lower(e.agent_name || ' ' || COALESCE(e.input->>'name', '') || ' ' || COALESCE(e.input->>'task', '') || ' ' || array_to_string(e.action_targets, ' '))) > 0
           OR (length($9) >= 8 AND starts_with(e.id::text, lower($9))))
      AND ($10::timestamptz IS NULL OR e.created_at >= $10)
      AND ($11::timestamptz IS NULL OR e.created_at < $11)
      AND ($12::boolean IS NULL OR $12 = (e.status = 'awaiting_approval' OR (
           e.status IN ('dispatched', 'running') AND EXISTS (
               SELECT 1 FROM approvals p WHERE p.execution_id = e.id AND p.status = 'pending'))))
"#;

/// The retention job's archive step (`$1` cutoff), across all organizations. The partial
/// index `executions_archive_due_idx` (migration 0067) finds the due rows (#209).
pub const ARCHIVE_EXECUTIONS_SQL: &str = r#"
    UPDATE executions
    SET archived_at = now(), updated_at = now()
    WHERE archived_at IS NULL
      AND finished_at IS NOT NULL
      AND finished_at < $1
      AND status IN ('succeeded', 'failed', 'timed_out', 'cancelled', 'rejected')
"#;

/// Whether the agent of the row `executions` (with its version as `v`) may have one more
/// run with a worker. Team steps and the ticks of a 24/7 runtime have no such limit, so
/// they always pass and are not counted. The row itself is left out of the count.
pub(crate) const AGENT_HAS_ROOM: &str = r#"(
    executions.team_run_id IS NOT NULL
    OR executions.input #>> '{provenance,source}' IS NOT DISTINCT FROM 'runtime'
    OR (
        SELECT COUNT(*) FROM executions other
        WHERE other.org_id = executions.org_id
          AND other.agent_id = executions.agent_id
          AND other.id <> executions.id
          AND other.status IN ('dispatched', 'running', 'awaiting_approval')
          AND other.team_run_id IS NULL
          AND other.input #>> '{provenance,source}' IS DISTINCT FROM 'runtime'
    ) < COALESCE((v.spec #>> '{resources,maxConcurrentExecutions}')::int, 1)
)"#;

/// SQL for `action_not_done` in every UPDATE that ends a run of `executions e`, evaluated
/// before its open approvals are expired. An unanswered request counts; one withdrawn
/// because the run ended does not.
pub(crate) const ACTION_NOT_DONE: &str = r#"EXISTS (
        SELECT 1 FROM approvals p WHERE p.execution_id = e.id
          AND (p.status = 'rejected'
               OR (p.status = 'expired' AND p.decided_at >= p.expires_at)
               OR (p.status = 'pending' AND p.expires_at <= now())))
      OR EXISTS (
        SELECT 1 FROM execution_events ev WHERE ev.execution_id = e.id
          AND ev.kind = 'tool_call' AND ev.data->>'decision' = 'deny')
      -- A failed call counts unless the same call worked later. One that ended
      -- with its approval is counted by the approval above.
      OR EXISTS (
        SELECT 1 FROM execution_events ev WHERE ev.execution_id = e.id
          AND ev.kind = 'tool_call' AND ev.data->>'callOutcome' = 'not_applied'
          AND NOT ev.data ? 'approvalRefused'
          AND NOT EXISTS (
            SELECT 1 FROM execution_events done
            WHERE done.execution_id = ev.execution_id AND done.seq > ev.seq
              AND done.kind = 'tool_call'
              AND done.data->>'callHash' = ev.data->>'callHash'
              AND NOT done.data ? 'callOutcome'))"#;

impl Store {
    /// Insert a queued execution. When `idempotency_key` is supplied, a duplicate request
    /// returns the previously created execution instead of creating another one.
    pub async fn create_execution(&self, new: NewExecution<'_>) -> StoreResult<ExecutionRecord> {
        if let Some(key) = new.idempotency_key {
            if let Some(existing) = self
                .get_execution_by_idempotency_key(new.org_id, key)
                .await?
            {
                return Ok(existing);
            }
        }

        let id = new_id();
        let inserted = sqlx::query_as::<_, ExecutionRecord>(
            r#"
            INSERT INTO executions (id, org_id, agent_id, agent_version_id, agent_name, harness_kind,
                                    trigger_id, trigger_source, placement, status, input, skills,
                                    timeout_seconds, idempotency_key, requested_by,
                                    team_run_id, team_step_index, session_ref, required_guarantees,
                                    required_tools)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'queued', $10, $11, $12, $13, $14, $15, $16, $17,
                    -- What the run's frozen policy asks of a worker (#703). The run
                    -- exists before its executions, so there is no moment at which the
                    -- execution is queued without it.
                    COALESCE(
                        (SELECT ARRAY(SELECT jsonb_array_elements_text(r.input->'workerRequirement'))
                         FROM team_runs r
                         WHERE r.id = $15
                           AND jsonb_typeof(r.input->'workerRequirement') = 'array'),
                        '{}'::text[])
                    -- A run from a work contract is served only by an API that narrows
                    -- it to the contract (#739). Written with the row, so there is no
                    -- moment at which an earlier API replica could claim it.
                    || CASE WHEN jsonb_exists($10::jsonb, 'workContract')
                            THEN ARRAY['control-plane:narrows-work-contract']::text[]
                            ELSE '{}'::text[] END
                    -- A step of a team's run from a work contract: only an API that
                    -- narrows a run whose contract names a team may serve it.
                    || CASE WHEN jsonb_exists($10::jsonb, 'workContract') AND $15::uuid IS NOT NULL
                            THEN ARRAY['control-plane:narrows-team-work']::text[]
                            ELSE '{}'::text[] END
                    -- One agent's run from a contract that asks for a stored artifact:
                    -- only a worker whose broker has the tool for it may take it (#740).
                    -- A team's step declares its own artifacts and asks for no such tool.
                    || CASE WHEN $15::uuid IS NULL
                                 AND $10::jsonb->'workContract'->'evidence'
                                     @> '[{"evaluator": "artifact_stored.v1"}]'::jsonb
                            THEN ARRAY['worker:stores-evidence']::text[]
                            ELSE '{}'::text[] END,
                    -- The agent version's own requirement plus those of every skill the run
                    -- uses (the version's skills and the run's extra ones), sorted once.
                    ARRAY(
                        SELECT DISTINCT tool FROM (
                            SELECT jsonb_array_elements_text(
                                       COALESCE(v.spec->'requiredTools', '[]'::jsonb)) AS tool
                            FROM agent_versions v WHERE v.id = $4
                            UNION
                            SELECT unnest(s.required_tools)
                            FROM skills s
                            WHERE s.org_id = $2
                              AND (s.slug = ANY($11)
                                   OR s.slug IN (
                                       SELECT jsonb_array_elements_text(
                                                  COALESCE(v.spec->'skills', '[]'::jsonb))
                                       FROM agent_versions v WHERE v.id = $4))
                        ) needed
                        ORDER BY tool
                    ))
            ON CONFLICT (org_id, idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING
            RETURNING *
            "#,
        )
        .bind(id)
        .bind(new.org_id)
        .bind(new.agent_id)
        .bind(new.agent_version_id)
        .bind(new.agent_name)
        .bind(new.harness_kind.as_str())
        .bind(new.trigger_id)
        .bind(new.trigger_source.as_str())
        .bind(new.placement)
        .bind(&new.input)
        .bind(new.skills)
        .bind(new.timeout_seconds as i32)
        .bind(new.idempotency_key)
        .bind(new.requested_by)
        .bind(new.team_run_id)
        .bind(new.team_step_index)
        .bind(new.session_ref)
        .fetch_optional(&self.pool)
        .await?;

        match inserted {
            Some(record) => {
                self.observe_created(&record);
                Ok(record)
            }
            None => {
                let key = new.idempotency_key.ok_or_else(|| {
                    StoreError::Internal("insert conflict without idempotency key".into())
                })?;
                self.get_execution_by_idempotency_key(new.org_id, key)
                    .await?
                    .ok_or_else(|| {
                        StoreError::Internal("idempotent execution lookup failed".into())
                    })
            }
        }
    }

    pub async fn get_execution(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<ExecutionRecord> {
        sqlx::query_as::<_, ExecutionRecord>(
            "SELECT e.*, EXISTS (SELECT 1 FROM approvals p WHERE p.execution_id = e.id \
             AND p.status = 'pending') AS waiting_for_approval, \
             (SELECT v.version FROM agent_versions v WHERE v.id = e.agent_version_id) AS agent_version, \
             (SELECT u.email FROM users u WHERE u.id = e.requested_by) AS requested_by_email \
             FROM executions e WHERE e.org_id = $1 AND e.id = $2",
        )
        .bind(org_id)
        .bind(execution_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("execution".into()))
    }

    /// Only the status, for loops that wait for a run to end: its input and output can be
    /// large. `None` is a status this build does not know. `org_id` is for callers that
    /// answer for one organization.
    /// The run's status and the number of its last event, as they were at one moment.
    pub async fn execution_progress(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<(Option<ExecutionStatus>, i64)> {
        let (status, last_seq): (String, i64) = sqlx::query_as(
            "SELECT e.status, COALESCE((SELECT max(v.seq) FROM execution_events v \
                                        WHERE v.execution_id = e.id), 0) \
             FROM executions e WHERE e.id = $1 AND e.org_id = $2",
        )
        .bind(execution_id)
        .bind(org_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("execution".into()))?;
        Ok((ExecutionStatus::parse(&status), last_seq))
    }

    pub async fn execution_status(
        &self,
        org_id: Option<Uuid>,
        execution_id: Uuid,
    ) -> StoreResult<Option<ExecutionStatus>> {
        sqlx::query_scalar::<_, String>(
            "SELECT status FROM executions WHERE id = $1 AND ($2::uuid IS NULL OR org_id = $2)",
        )
        .bind(execution_id)
        .bind(org_id)
        .fetch_optional(&self.pool)
        .await?
        .map(|status| ExecutionStatus::parse(&status))
        .ok_or_else(|| StoreError::NotFound("execution".into()))
    }

    pub async fn get_execution_by_idempotency_key(
        &self,
        org_id: Uuid,
        key: &str,
    ) -> StoreResult<Option<ExecutionRecord>> {
        Ok(sqlx::query_as::<_, ExecutionRecord>(
            "SELECT * FROM executions WHERE org_id = $1 AND idempotency_key = $2",
        )
        .bind(org_id)
        .bind(key)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Keyset-paginated execution list with optional filters. Visibility is applied in SQL
    /// via the owning agent (`access = None` means org-wide/internal). The returned total
    /// uses the same predicate, so it is the visible total for the filter.
    /// `status` is one status or a comma-separated set (`failed,timed_out`).
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    pub async fn list_executions(
        &self,
        org_id: Uuid,
        limit: i64,
        cursor: Option<&str>,
        status: Option<&str>,
        agent_id: Option<Uuid>,
        archived: Option<bool>,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<(Vec<ExecutionRecord>, Option<String>, i64)> {
        self.list_executions_matching(
            org_id,
            limit,
            cursor,
            &ExecutionFilter {
                status,
                agent_id,
                archived,
                ..Default::default()
            },
            access,
        )
        .await
    }

    /// [`Self::list_executions`] with every filter of the executions list.
    pub async fn list_executions_matching(
        &self,
        org_id: Uuid,
        limit: i64,
        cursor: Option<&str>,
        filter: &ExecutionFilter<'_>,
        access: Option<&crate::access::ResourceAccess>,
    ) -> StoreResult<(Vec<ExecutionRecord>, Option<String>, i64)> {
        let ExecutionFilter {
            status,
            agent_id,
            archived,
            q,
            since,
            until,
            waiting,
        } = *filter;
        let (cursor_ts, cursor_id) = match cursor {
            Some(raw) => match decode_cursor(raw)? {
                Some((ts, id)) => (Some(ts), Some(id)),
                None => (None, None),
            },
            None => (None, None),
        };
        let (privileged, user_id, team_ids, isolation) = crate::access::binds(access);
        let rows = sqlx::query_as::<_, ExecutionRecord>(
            r#"
            SELECT e.*, EXISTS (SELECT 1 FROM approvals p WHERE p.execution_id = e.id
                                AND p.status = 'pending') AS waiting_for_approval,
                   (SELECT v.version FROM agent_versions v WHERE v.id = e.agent_version_id) AS agent_version,
                   (SELECT u.email FROM users u WHERE u.id = e.requested_by) AS requested_by_email
            FROM executions e
            JOIN agents a ON a.id = e.agent_id
            WHERE e.org_id = $1
              AND ($2::text IS NULL OR e.status = ANY(string_to_array($2, ',')))
              AND ($3::uuid IS NULL OR e.agent_id = $3)
              AND ($4::timestamptz IS NULL OR (e.created_at, e.id) < ($4::timestamptz, $5::uuid))
              AND ($6::boolean IS NULL OR ($6 = FALSE AND e.archived_at IS NULL) OR ($6 = TRUE AND e.archived_at IS NOT NULL))
              AND ($8::bool OR a.owner_user_id = $9
                   OR CASE WHEN $11::bool AND a.owner_team_id IS NOT NULL
                        THEN a.owner_team_id = ANY($10)
                        ELSE a.visibility = 'org'
                             OR (a.visibility = 'team' AND a.owner_team_id = ANY($10)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = a.owner_team_id AND lm.user_id = $9 AND lm.role = 'lead') END)
              AND ($12::text IS NULL OR position(lower($12) IN lower(e.agent_name || ' ' || COALESCE(e.input->>'name', '') || ' ' || COALESCE(e.input->>'task', '') || ' ' || array_to_string(e.action_targets, ' '))) > 0
                   OR (length($12) >= 8 AND starts_with(e.id::text, lower($12))))
              AND ($13::timestamptz IS NULL OR e.created_at >= $13)
              AND ($14::timestamptz IS NULL OR e.created_at < $14)
              AND ($15::boolean IS NULL OR $15 = (e.status = 'awaiting_approval' OR (
                   e.status IN ('dispatched', 'running') AND EXISTS (
                       SELECT 1 FROM approvals p WHERE p.execution_id = e.id AND p.status = 'pending'))))
            ORDER BY e.created_at DESC, e.id DESC
            LIMIT $7
            "#,
        )
        .bind(org_id)
        .bind(status)
        .bind(agent_id)
        .bind(cursor_ts)
        .bind(cursor_id)
        .bind(archived)
        .bind(limit + 1)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(q)
        .bind(since)
        .bind(until)
        .bind(waiting)
        .fetch_all(&self.pool)
        .await?;

        let total: i64 = sqlx::query_scalar(LIST_EXECUTIONS_TOTAL_SQL)
            .bind(org_id)
            .bind(status)
            .bind(agent_id)
            .bind(archived)
            .bind(privileged)
            .bind(user_id)
            .bind(&team_ids)
            .bind(isolation)
            .bind(q)
            .bind(since)
            .bind(until)
            .bind(waiting)
            .fetch_one(&self.pool)
            .await?;

        let (rows, next) = page_of(rows, limit, |e| (e.created_at, e.id));
        Ok((rows, next, total))
    }

    /// Archive terminal executions whose last activity predates `cutoff`.
    pub async fn archive_executions_before(
        &self,
        cutoff: chrono::DateTime<Utc>,
    ) -> StoreResult<u64> {
        let result = sqlx::query(ARCHIVE_EXECUTIONS_SQL)
            .bind(cutoff)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    /// Atomically claim a queued execution. Returns `None` if another worker won.
    pub async fn claim_execution(
        &self,
        execution_id: Uuid,
        worker_id: &str,
    ) -> StoreResult<Option<ExecutionRecord>> {
        Ok(sqlx::query_as::<_, ExecutionRecord>(
            r#"
            UPDATE executions
            SET status = 'dispatched', worker_id = $2, started_at = COALESCE(started_at, now()), updated_at = now(),
                -- What lets a run from a work contract out of the queue (migration 0111).
                narrowing_claimed_at = clock_timestamp()
            WHERE id = $1 AND status = 'queued'
            RETURNING *
            "#,
        )
        .bind(execution_id)
        .bind(worker_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn mark_execution_running(
        &self,
        execution_id: Uuid,
        session_ref: Option<&str>,
    ) -> StoreResult<Option<ExecutionRecord>> {
        let updated = sqlx::query_as::<_, ExecutionRecord>(
            r#"
            UPDATE executions
            SET status = 'running',
                session_ref = COALESCE($2, session_ref),
                started_at = COALESCE(started_at, now()),
                running_started_at = COALESCE(running_started_at, now()),
                updated_at = now()
            WHERE id = $1 AND status IN ('dispatched', 'awaiting_approval')
            RETURNING *
            "#,
        )
        .bind(execution_id)
        .bind(session_ref)
        .fetch_optional(&self.pool)
        .await?;
        // `now()` is the statement's transaction time, so the two timestamps are equal
        // only on the first start; a resume after an approval keeps the older one.
        if let Some(record) = &updated {
            if record.running_started_at == Some(record.updated_at) {
                self.observe_started(record);
            }
        }
        Ok(updated)
    }

    /// Move an execution to a terminal state. Terminal states are never overwritten,
    /// cancellation always wins over a late harness result, and only transitions allowed by
    /// `ExecutionStatus::can_transition_to` are accepted (`None` otherwise).
    pub async fn finish_execution(
        &self,
        execution_id: Uuid,
        status: ExecutionStatus,
        output: Option<&Value>,
        error: Option<&Value>,
        usage: Option<&Value>,
        session_ref: Option<&str>,
    ) -> StoreResult<Option<ExecutionRecord>> {
        if !status.is_terminal() {
            return Err(StoreError::Invalid(
                "finish_execution requires a terminal status".into(),
            ));
        }
        // The source states come from the domain transition table, so e.g.
        // queued -> succeeded is rejected (returns None) instead of fabricating a result.
        let from: Vec<String> = ExecutionStatus::sources_for(status)
            .iter()
            .map(|s| s.as_str().to_string())
            .collect();
        let mut tx = self.pool.begin().await?;
        let finished = sqlx::query_as::<_, ExecutionRecord>(sqlx::AssertSqlSafe(format!(
            r#"
            UPDATE executions e
            SET status = CASE WHEN cancel_requested THEN 'cancelled' ELSE $2 END,
                output = COALESCE($3, output),
                error = COALESCE($4, error),
                usage = COALESCE($5, usage),
                session_ref = COALESCE($6, session_ref),
                finished_at = now(),
                updated_at = now(),
                execution_lease_until = NULL,
                action_not_done = {ACTION_NOT_DONE}
            WHERE id = $1
              AND status = ANY($7)
            RETURNING *
            "#,
        )))
        .bind(execution_id)
        .bind(status.as_str())
        .bind(output)
        .bind(error)
        .bind(usage)
        .bind(session_ref)
        .bind(&from)
        .fetch_optional(&mut *tx)
        .await?;
        if finished.is_some() {
            expire_pending_approvals(&mut tx, execution_id).await?;
        }
        tx.commit().await?;
        if let Some(record) = &finished {
            self.observe_finished(record, crate::observe::FinishCause::Reported);
        }
        Ok(finished)
    }

    /// Request cancellation. Queued executions are cancelled immediately; running ones
    /// are flagged for the worker to abort the harness.
    pub async fn request_execution_cancel(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<ExecutionRecord> {
        let mut tx = self.pool.begin().await?;
        let cancelled = sqlx::query_as::<_, ExecutionRecord>(
            r#"
            UPDATE executions
            SET status = 'cancelled', finished_at = now(), cancel_requested = true, updated_at = now()
            WHERE org_id = $1 AND id = $2 AND status = 'queued'
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(execution_id)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(record) = cancelled {
            expire_pending_approvals(&mut tx, execution_id).await?;
            tx.commit().await?;
            self.observe_finished(&record, crate::observe::FinishCause::CancelledWhileQueued);
            return Ok(record);
        }

        let flagged = sqlx::query_as::<_, ExecutionRecord>(
            r#"
            UPDATE executions
            SET cancel_requested = true, updated_at = now()
            WHERE org_id = $1 AND id = $2
              AND status IN ('dispatched', 'running', 'awaiting_approval')
            RETURNING *
            "#,
        )
        .bind(org_id)
        .bind(execution_id)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(record) = flagged {
            // The run is not terminal yet, but a cancel means nobody may decide its
            // approvals from here on; expire them with the cancel flag in one commit.
            expire_pending_approvals(&mut tx, execution_id).await?;
            tx.commit().await?;
            return Ok(record);
        }
        tx.commit().await?;

        let existing = self.get_execution(org_id, execution_id).await?;
        if existing.status == "cancelled" {
            Ok(existing)
        } else {
            // A terminal state is a conflict with the requested transition, not a
            // malformed request (#443).
            Err(StoreError::Conflict(format!(
                "execution in status '{}' cannot be cancelled",
                existing.status
            )))
        }
    }

    /// Latest resumable session for an A2A context on one agent. Context ids are opaque
    /// strings supplied by the A2A client and scoped to the agent. A rerun is a
    /// conversation of its own that the client never saw.
    pub async fn find_a2a_context_session(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        context_id: &str,
    ) -> StoreResult<Option<String>> {
        Ok(sqlx::query_scalar(
            r#"
            SELECT session_ref FROM executions
            WHERE org_id = $1 AND agent_id = $2
              AND input->'payload'->'a2a'->>'contextId' = $3
              -- For executions_a2a_context_idx.
              AND md5(input->'payload'->'a2a'->>'contextId') = md5($3)
              AND session_ref IS NOT NULL
              AND NOT input ? 'rerunOf'
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(org_id)
        .bind(agent_id)
        .bind(context_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn is_cancel_requested(&self, execution_id: Uuid) -> StoreResult<bool> {
        let flag: Option<bool> =
            sqlx::query_scalar("SELECT cancel_requested FROM executions WHERE id = $1")
                .bind(execution_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(flag.unwrap_or(false))
    }

    /// The worker cancel poll in one query: the cancel flag of an execution in `org_id`
    /// that is bound to `token_id`. `Ok(None)` when no such row exists (another org,
    /// another token, or a legacy row claimed before token binding, which callers check
    /// the slow way).
    pub async fn cancel_requested_for_worker_token(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
        token_id: Uuid,
    ) -> StoreResult<Option<bool>> {
        Ok(sqlx::query_scalar(
            "SELECT cancel_requested FROM executions WHERE id = $1 AND org_id = $2 AND serving_token(worker_token_id, contract_worker_token_id)=$3",
        )
        .bind(execution_id)
        .bind(org_id)
        .bind(token_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn append_execution_event(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
        kind: &str,
        level: LogLevel,
        message: &str,
        data: &Value,
    ) -> StoreResult<ExecutionEventRecord> {
        let (record, _) = self
            .append_execution_event_once(org_id, execution_id, None, kind, level, message, data)
            .await?;
        Ok(record)
    }

    /// Append an event, recognising a repeat of the same `event_key` (#433). A worker
    /// retries a post whose response was lost; with a key, the repeat returns the stored
    /// row and `false` instead of adding the event again. Without a key every call appends.
    #[allow(clippy::too_many_arguments)]
    pub async fn append_execution_event_once(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
        event_key: Option<Uuid>,
        kind: &str,
        level: LogLevel,
        message: &str,
        data: &Value,
    ) -> StoreResult<(ExecutionEventRecord, bool)> {
        // seq is MAX+1 per execution. Under READ COMMITTED concurrent appends would read the
        // same MAX and collide on UNIQUE (execution_id, seq), so serialize allocation per
        // execution with a transaction-scoped advisory lock. An advisory lock (rather than
        // `SELECT ... FOR UPDATE` on the execution row) never blocks claim/finish/cancel
        // updates, and it is released automatically on commit/rollback.
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('execution_events:' || $1::text, 0))",
        )
        .bind(execution_id)
        .execute(&mut *tx)
        .await?;
        // Under the per-execution lock a repeat cannot race the first insert; the partial
        // unique index on (execution_id, event_key) is the backstop.
        if let Some(key) = event_key {
            let existing = sqlx::query_as::<_, ExecutionEventRecord>(
                "SELECT * FROM execution_events WHERE execution_id = $1 AND event_key = $2",
            )
            .bind(execution_id)
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(record) = existing {
                tx.commit().await?;
                return Ok((record, false));
            }
        }
        if kind == "tool_call" && message == orbit_contracts::GITHUB_WRITE_START {
            // Serialize sibling steps too. Refuse late writes after cancellation or reaping.
            let scope = sqlx::query_scalar::<_, Uuid>(
                "SELECT coalesce(team_run_id, id) FROM executions WHERE id=$1 AND org_id=$2
                 AND status IN ('running','awaiting_approval') AND NOT cancel_requested FOR UPDATE",
            )
            .bind(execution_id)
            .bind(org_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StoreError::Conflict("inactive execution".into()))?;
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('github:' || $1::text,0))")
                .bind(scope)
                .execute(&mut *tx)
                .await?;
            if crate::team_queue::github_write_state(&mut *tx, scope).await? == Some(true) {
                return Err(StoreError::Conflict("GitHub write outcome unknown".into()));
            }
        }
        let record = sqlx::query_as::<_, ExecutionEventRecord>(
            r#"
            WITH next_seq AS (
                SELECT COALESCE(MAX(seq), 0) + 1 AS seq
                FROM execution_events
                WHERE execution_id = $1
            )
            INSERT INTO execution_events
                (org_id, execution_id, seq, kind, level, message, data, event_key)
            SELECT $2, $1, next_seq.seq, $3, $4, $5, $6, $7 FROM next_seq
            RETURNING *
            "#,
        )
        .bind(execution_id)
        .bind(org_id)
        .bind(kind)
        .bind(level.as_str())
        .bind(message)
        .bind(data)
        .bind(event_key)
        .fetch_one(&mut *tx)
        .await?;
        if kind == "tool_call" {
            record_call(&mut tx, execution_id, data).await?;
        }
        tx.commit().await?;
        Ok((record, true))
    }

    /// Calls and token usage consumed by the Layer 5 auto-mode classifier for an execution.
    pub async fn decision_budget_used(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<(i64, i64)> {
        let row: (i64, i64) = sqlx::query_as(
            r#"
            SELECT
                COUNT(*)::bigint,
                COALESCE(SUM(COALESCE((data->>'tokens')::bigint, 0)), 0)::bigint
            FROM execution_events
            WHERE org_id = $1 AND execution_id = $2
              AND data->>'source' = 'auto_mode'
              AND data->>'decisionSource' IN ('model', 'fallback')
            "#,
        )
        .bind(org_id)
        .bind(execution_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn list_execution_events(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
        after_seq: i64,
        limit: i64,
    ) -> StoreResult<Vec<ExecutionEventRecord>> {
        self.list_execution_events_filtered(
            org_id,
            execution_id,
            after_seq,
            limit,
            &EventFilter::default(),
        )
        .await
    }

    /// Filter in SQL, before `limit`, so a filtered timeline is not restricted to
    /// whatever page happened to be loaded. Event rows and their order are unchanged.
    pub async fn list_execution_events_filtered(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
        after_seq: i64,
        limit: i64,
        filter: &EventFilter,
    ) -> StoreResult<Vec<ExecutionEventRecord>> {
        let mut query = sqlx::QueryBuilder::new("SELECT * FROM execution_events WHERE org_id = ");
        query
            .push_bind(org_id)
            .push(" AND execution_id = ")
            .push_bind(execution_id)
            .push(" AND seq > ")
            .push_bind(after_seq);

        if !filter.kinds.is_empty() {
            query
                .push(" AND kind = ANY(")
                .push_bind(&filter.kinds)
                .push(")");
        }
        if let Some(tool) = &filter.tool {
            query.push(" AND ");
            push_contains(
                &mut query,
                tool,
                &[
                    "coalesce(data->>'tool', '')",
                    "coalesce(data->>'capability', '')",
                    "coalesce(data->>'connector', '')",
                    "coalesce(data->>'connectorName', '')",
                    "coalesce(data->>'connection', '')",
                    "coalesce(data->>'connectionName', '')",
                    "coalesce(data->'arguments'->>'connector', '')",
                    "coalesce(data->'arguments'->>'connectionName', '')",
                ],
            );
        }
        if let Some(term) = &filter.q {
            query.push(" AND ");
            push_contains(
                &mut query,
                term,
                &[
                    "message",
                    "coalesce(data->>'tool', '')",
                    "coalesce(data->>'capability', '')",
                    "coalesce(data->>'connector', '')",
                    "coalesce(data->>'connectionName', '')",
                ],
            );
        }
        query.push(" ORDER BY seq ASC LIMIT ").push_bind(limit);
        Ok(query.build_query_as().fetch_all(&self.pool).await?)
    }

    /// The agent's unfinished runs, split by whether an online worker has them or can take
    /// them (ADR 0032). "Can take" follows the claim's own conditions, except those on a
    /// worker's guarantees: when only those are missing the run still counts as active.
    pub async fn agent_load(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        live_worker_secs: i64,
    ) -> StoreResult<orbit_domain::AgentLoad> {
        let broker_connectors: Vec<String> = orbit_contracts::BROKER_CONNECTORS
            .iter()
            .map(|connector| (*connector).to_string())
            .collect();
        let (active, without_worker): (i64, i64) = sqlx::query_as(
            r#"
            SELECT COUNT(*) FILTER (WHERE NOT stranded), COUNT(*) FILTER (WHERE stranded)
            FROM (
                SELECT e.status = 'queued' AND NOT EXISTS (
                    SELECT 1 FROM worker_heartbeats h
                    LEFT JOIN worker_tokens t ON t.id = h.token_id
                    LEFT JOIN worker_profiles p ON p.id = t.profile_id
                    WHERE h.org_id = e.org_id
                      AND h.last_heartbeat_at > now() - make_interval(secs => $3::float8)
                      AND t.revoked_at IS NULL
                      AND (t.expires_at IS NULL OR t.expires_at > now())
                      AND e.harness_kind = ANY(h.harnesses)
                      AND (e.placement = 'auto' OR e.placement = h.target)
                      AND NOT EXISTS (
                          SELECT 1
                          FROM jsonb_array_elements(
                              COALESCE(v.spec->'connectors', '[]'::jsonb)
                          ) AS binding
                          WHERE binding->>'connector' = ANY($4::text[])
                            AND NOT (binding->>'connector' = ANY(h.connectors))
                      )
                      AND e.required_tools <@ ARRAY(
                          SELECT tool->>'slug' FROM jsonb_array_elements(h.tools) AS tool
                      )
                      AND (p.id IS NULL OR (
                          p.enabled
                          AND (p.agent_scope <> 'selected' OR e.agent_id = ANY(p.agent_ids))
                          AND (a.visibility = 'org' OR a.owner_team_id = p.owner_team_id)
                      ))
                      -- A worker started for one other run never asks for work.
                      AND NOT EXISTS (
                          SELECT 1 FROM worker_launches l
                          WHERE l.worker_token_id = h.token_id
                            AND l.single_execution_id <> e.id
                      )
                ) AS stranded
                FROM executions e
                JOIN agents a ON a.id = e.agent_id
                JOIN agent_versions v ON v.id = e.agent_version_id
                WHERE e.org_id = $1 AND e.agent_id = $2
                  AND e.status IN ('queued', 'dispatched', 'running', 'awaiting_approval')
            ) runs
            "#,
        )
        .bind(org_id)
        .bind(agent_id)
        .bind(live_worker_secs as f64)
        .bind(broker_connectors)
        .fetch_one(&self.pool)
        .await?;
        Ok(orbit_domain::AgentLoad {
            active,
            without_worker,
        })
    }

    /// Whether anything waits in the queue for one of these harnesses. Most claims find
    /// nothing, so this is asked before the claim's costlier questions.
    pub async fn has_queued_execution(
        &self,
        org_id: Uuid,
        harnesses: &[String],
    ) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM executions
                            WHERE org_id = $1 AND status = 'queued' AND harness_kind = ANY($2))",
        )
        .bind(org_id)
        .bind(harnesses)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether a run this trigger started is still in the queue.
    pub async fn trigger_run_is_queued(&self, trigger_id: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM executions WHERE trigger_id = $1 AND status = 'queued')",
        )
        .bind(trigger_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Keep an agent at its limit where a run leaves the queue: several runs may have
    /// waited while no worker was online (ADR 0032). Called in the transaction that has
    /// just claimed `execution`; `false` means the caller must roll the claim back.
    /// Claims for one agent take turns on the lock, and the count that follows sees what
    /// the previous claim committed.
    pub(crate) async fn claim_is_within_agent_limit(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        execution: &ExecutionRecord,
    ) -> StoreResult<bool> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('agent-claims:' || $1::text), 0)")
            .bind(execution.agent_id)
            .execute(&mut **tx)
            .await?;
        let sql = format!(
            "SELECT {AGENT_HAS_ROOM} FROM executions
             JOIN agent_versions v ON v.id = executions.agent_version_id
             WHERE executions.id = $1"
        );
        // Safe: the fragment is a constant; the value is bound.
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(execution.id)
            .fetch_one(&mut **tx)
            .await?)
    }

    pub async fn count_executions_since(
        &self,
        org_id: Uuid,
        agent_id: Uuid,
        since: DateTime<Utc>,
    ) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(
            "SELECT COUNT(*) FROM executions WHERE org_id = $1 AND agent_id = $2 AND created_at >= $3",
        )
        .bind(org_id)
        .bind(agent_id)
        .bind(since)
        .fetch_one(&self.pool)
        .await?)
    }
}

impl Store {
    /// Claim the oldest queued execution atomically. `profile_team_id` restricts the claim to
    /// agents visible to that access team; `None` applies no visibility filter (tokens that
    /// are not bound to a worker profile). Profile-bound workers use
    /// [`Self::claim_next_queued_for_profile`], which also covers org-level profiles.
    #[allow(clippy::too_many_arguments)]
    pub async fn claim_next_queued(
        &self,
        org_id: Uuid,
        worker_id: &str,
        harnesses: &[String],
        worker_target: &str,
        agent_ids: &[Uuid],
        profile_team_id: Option<Uuid>,
        worker_token_id: Option<Uuid>,
    ) -> StoreResult<Option<ExecutionRecord>> {
        self.claim_next_queued_inner(
            org_id,
            worker_id,
            harnesses,
            worker_target,
            agent_ids,
            profile_team_id.is_some(),
            profile_team_id,
            worker_token_id,
            None,
            None,
            None,
            &[],
            None,
        )
        .await
    }

    /// Claim for a worker bound to a profile. Mirrors the visibility rule the worker API
    /// enforces afterwards (`ensure_execution`): org-visible agents, plus the profile's own
    /// team's agents when the profile has an owner team. An org-level profile (no owner
    /// team) therefore never claims team-private executions it would then be refused.
    #[allow(clippy::too_many_arguments)]
    pub async fn claim_next_queued_for_profile(
        &self,
        org_id: Uuid,
        worker_id: &str,
        harnesses: &[String],
        worker_target: &str,
        agent_ids: &[Uuid],
        profile_owner_team_id: Option<Uuid>,
        worker_token_id: Option<Uuid>,
    ) -> StoreResult<Option<ExecutionRecord>> {
        self.claim_next_queued_inner(
            org_id,
            worker_id,
            harnesses,
            worker_target,
            agent_ids,
            true,
            profile_owner_team_id,
            worker_token_id,
            None,
            None,
            None,
            &[],
            None,
        )
        .await
    }

    /// Claim only when the worker advertises every broker connector the execution's
    /// agent version binds, and only when it reported every command-line tool the execution
    /// requires (ADR 0018). For tests: the worker API claims with
    /// [`Self::claim_next_queued_declared`].
    #[allow(clippy::too_many_arguments)]
    pub async fn claim_next_queued_with_capabilities(
        &self,
        org_id: Uuid,
        worker_id: &str,
        harnesses: &[String],
        worker_target: &str,
        agent_ids: &[Uuid],
        profile_team_id: Option<Uuid>,
        worker_token_id: Option<Uuid>,
        worker_connectors: &[String],
        worker_version: Option<&str>,
        worker_tools: &[String],
    ) -> StoreResult<Option<ExecutionRecord>> {
        self.claim_next_queued_inner(
            org_id,
            worker_id,
            harnesses,
            worker_target,
            agent_ids,
            profile_team_id.is_some(),
            profile_team_id,
            worker_token_id,
            Some(worker_connectors),
            worker_version,
            Some(worker_tools),
            &[],
            None,
        )
        .await
    }

    /// The worker API's claim (#703): as [`Self::claim_next_queued_with_capabilities`],
    /// and only an execution whose `required_guarantees` the worker's credited
    /// declaration covers. The declaration is stored on the execution it takes.
    pub async fn claim_next_queued_declared(
        &self,
        claim: WorkerClaim<'_>,
    ) -> StoreResult<Option<ExecutionRecord>> {
        self.claim_next_queued_inner(
            claim.org_id,
            claim.worker_id,
            claim.harnesses,
            claim.target,
            claim.agent_ids,
            claim.profile_scoped,
            claim.team_id,
            claim.token_id,
            Some(claim.connectors),
            claim.version,
            Some(claim.tools),
            claim.guarantees,
            claim.declaration,
        )
        .await
    }

    /// What each worker that took an execution of this run was credited with when it
    /// took it (#703): one entry per execution a worker picked up, `None` where the
    /// worker declared nothing.
    pub async fn team_run_worker_guarantees(&self, run: Uuid) -> StoreResult<Vec<Option<Value>>> {
        Ok(sqlx::query_scalar(
            "SELECT worker_guarantees FROM executions
             WHERE team_run_id = $1 AND worker_id IS NOT NULL ORDER BY created_at",
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Store the declaration of a worker that was started for one execution and so
    /// never sent a claim (#703). Written once.
    pub async fn record_worker_guarantees(
        &self,
        execution_id: Uuid,
        declaration: &Value,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE executions SET worker_guarantees = $2
             WHERE id = $1 AND worker_guarantees IS NULL",
        )
        .bind(execution_id)
        .bind(declaration)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn claim_next_queued_inner(
        &self,
        org_id: Uuid,
        worker_id: &str,
        harnesses: &[String],
        worker_target: &str,
        agent_ids: &[Uuid],
        visibility_scoped: bool,
        team_id: Option<Uuid>,
        worker_token_id: Option<Uuid>,
        worker_connectors: Option<&[String]>,
        worker_version: Option<&str>,
        worker_tools: Option<&[String]>,
        worker_guarantees: &[String],
        declaration: Option<&Value>,
    ) -> StoreResult<Option<ExecutionRecord>> {
        let broker_connectors: Vec<String> = orbit_contracts::BROKER_CONNECTORS
            .iter()
            .map(|connector| (*connector).to_string())
            .collect();
        let team_filter = match (visibility_scoped, team_id.is_some()) {
            (true, true) => {
                r#"
                  AND EXISTS (
                      SELECT 1 FROM agents a
                      WHERE a.id = executions.agent_id
                        AND (a.visibility = 'org' OR a.owner_team_id = $13)
                  )
            "#
            }
            (true, false) => {
                r#"
                  AND EXISTS (
                      SELECT 1 FROM agents a
                      WHERE a.id = executions.agent_id AND a.visibility = 'org'
                  )
            "#
            }
            (false, _) => "",
        };
        let sql = format!(
            r#"
            UPDATE executions
            SET status = 'dispatched', worker_id = $2, worker_token_id = $6,
                worker_version = $8, worker_guarantees = $12,
                started_at = COALESCE(started_at, now()), updated_at = now(),
                -- This API narrows a run to its work contract where it builds the
                -- context. Only a claim that says so takes such a run out of the
                -- queue (migration 0111); a release from before does not write this.
                narrowing_claimed_at = clock_timestamp()
            WHERE id = (
                SELECT executions.id FROM executions
                JOIN agent_versions v ON v.id = executions.agent_version_id
                WHERE executions.org_id = $1
                  AND executions.status = 'queued'
                  AND executions.harness_kind = ANY($3)
                  AND (executions.placement = 'auto' OR executions.placement = $4)
                  AND (cardinality($5::uuid[]) = 0 OR executions.agent_id = ANY($5))
                  AND (
                      $7::text[] IS NULL
                      OR NOT EXISTS (
                          SELECT 1
                          FROM jsonb_array_elements(
                              COALESCE(v.spec->'connectors', '[]'::jsonb)
                          ) AS binding
                          WHERE binding->>'connector' = ANY($9::text[])
                            AND NOT (binding->>'connector' = ANY($7::text[]))
                      )
                  )
                  -- A worker that reported no tools (older versions) claims only runs
                  -- that need none.
                  AND executions.required_tools <@ COALESCE($10::text[], '{{}}'::text[])
                  -- Work under a completion policy waits for a worker that declared
                  -- what the policy asks of it (ADR 0020, #703). Work without one has
                  -- no requirement and every worker covers it.
                  AND executions.required_guarantees <@ $11::text[]
                  -- The agent's own limit; checked again under a lock below.
                  AND {AGENT_HAS_ROOM}
                  {team_filter}
                ORDER BY executions.created_at ASC
                LIMIT 1
                -- Only the run: a lock on its agent's version would hide the agent's other
                -- runs from every worker that asks at the same time.
                FOR UPDATE OF executions SKIP LOCKED
            )
            RETURNING *
            "#
        );
        // A claim that another worker's claim for the same agent overtook is rolled back;
        // the next round no longer sees that agent's queue. A few rounds find other work.
        for _ in 0..4 {
            let mut tx = self.begin().await?;
            // Safe: `team_filter` is one of three static strings and the limit a constant;
            // all values are bound.
            let mut query = sqlx::query_as::<_, ExecutionRecord>(sqlx::AssertSqlSafe(sql.clone()))
                .bind(org_id)
                .bind(worker_id)
                .bind(harnesses)
                .bind(worker_target)
                .bind(agent_ids)
                .bind(worker_token_id)
                .bind(worker_connectors)
                .bind(worker_version)
                .bind(&broker_connectors)
                .bind(worker_tools)
                .bind(worker_guarantees)
                .bind(declaration);
            if visibility_scoped {
                if let Some(team_id) = team_id {
                    query = query.bind(team_id);
                }
            }
            let Some(claimed) = query.fetch_optional(&mut *tx).await? else {
                return Ok(None);
            };
            if Self::claim_is_within_agent_limit(&mut tx, &claimed).await? {
                tx.commit().await?;
                return Ok(Some(claimed));
            }
            tx.rollback().await?;
        }
        Ok(None)
    }

    /// Undo a claim the API could not hand to the worker because of a transient error
    /// (#436): the execution goes back to `queued` with no worker, so the next claim picks
    /// it up. Only a still-`dispatched` row owned by `worker_id` moves; returns whether it
    /// did.
    pub async fn release_claimed_execution(
        &self,
        execution_id: Uuid,
        worker_id: &str,
    ) -> StoreResult<bool> {
        let result = sqlx::query(
            r#"
            UPDATE executions
            SET status = 'queued', worker_id = NULL, worker_token_id = NULL,
                started_at = NULL, execution_lease_until = NULL,
                last_execution_heartbeat_at = NULL, worker_boot_id = NULL,
                worker_boot_started_at = NULL, updated_at = now()
            WHERE id = $1 AND status = 'dispatched' AND worker_id = $2
            "#,
        )
        .bind(execution_id)
        .bind(worker_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}

impl Store {
    /// The execution whatever its organization: the caller checks that.
    pub async fn get_execution_by_id(&self, execution_id: Uuid) -> StoreResult<ExecutionRecord> {
        sqlx::query_as::<_, ExecutionRecord>("SELECT * FROM executions WHERE id = $1")
            .bind(execution_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("execution".into()))
    }

    /// Record which worker token owns a claimed execution. Claims bind the token
    /// themselves (`claim_next_queued*`); this is for tests that claim through
    /// `claim_execution` and then act as a worker.
    pub async fn bind_execution_worker_token(
        &self,
        execution_id: Uuid,
        worker_token_id: Uuid,
    ) -> StoreResult<()> {
        sqlx::query("UPDATE executions SET worker_token_id = $2 WHERE id = $1")
            .bind(execution_id)
            .bind(worker_token_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The execution and the token that claimed it (`None` for unclaimed or pre-binding
    /// legacy rows), in one read: every worker call on an execution needs both.
    pub async fn get_execution_with_worker_token(
        &self,
        execution_id: Uuid,
    ) -> StoreResult<(ExecutionRecord, Option<Uuid>)> {
        #[derive(sqlx::FromRow)]
        struct Row {
            #[sqlx(flatten)]
            execution: ExecutionRecord,
            serving_token: Option<Uuid>,
        }
        let row = sqlx::query_as::<_, Row>(
            "SELECT *, serving_token(worker_token_id, contract_worker_token_id) AS serving_token \
                 FROM executions WHERE id = $1",
        )
        .bind(execution_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("execution".into()))?;
        Ok((row.execution, row.serving_token))
    }
}

impl Store {
    /// Executions still in flight on a worker (claimed, running or awaiting approval).
    /// Used to fail them when the worker container is terminated by the runtime and the
    /// process cannot report its own failure.
    pub async fn active_executions_for_worker(
        &self,
        org_id: Uuid,
        worker_id: &str,
    ) -> StoreResult<Vec<ExecutionRecord>> {
        Ok(sqlx::query_as::<_, ExecutionRecord>(
            r#"
            SELECT * FROM executions
            WHERE org_id = $1 AND worker_id = $2
              AND status IN ('dispatched', 'running', 'awaiting_approval')
            ORDER BY created_at ASC
            "#,
        )
        .bind(org_id)
        .bind(worker_id)
        .fetch_all(&self.pool)
        .await?)
    }
}

impl Store {
    /// Installation-wide daily execution count used for the license limit.
    pub async fn count_all_executions_since_installation(
        &self,
        since: DateTime<Utc>,
    ) -> StoreResult<i64> {
        Ok(
            sqlx::query_scalar("SELECT COUNT(*) FROM executions WHERE created_at >= $1")
                .bind(since)
                .fetch_one(&self.pool)
                .await?,
        )
    }
}

/// Adds `(position(lower(needle) in lower(column)) > 0 OR …)` to a query.
/// `position` treats `%` and `_` literally, unlike `LIKE`.
fn push_contains(query: &mut sqlx::QueryBuilder<sqlx::Postgres>, needle: &str, columns: &[&str]) {
    query.push("(");
    for (index, column) in columns.iter().enumerate() {
        if index > 0 {
            query.push(" OR ");
        }
        query
            .push("position(lower(")
            .push_bind(needle)
            .push(") in lower(")
            .push(*column)
            .push(")) > 0");
    }
    query.push(")");
}

#[derive(serde::Serialize, utoipa::ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct RecordedDispatch {
    pub dispatched_at: chrono::DateTime<chrono::Utc>,
    pub captured_at: chrono::DateTime<chrono::Utc>,
    #[sqlx(json)]
    pub manifest: orbit_contracts::manifest::DispatchManifest,
}

impl Store {
    pub async fn record_dispatch(
        &self,
        execution: &ExecutionRecord,
        manifest: &orbit_contracts::manifest::DispatchManifest,
    ) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO dispatch_manifests (execution_id,dispatched_at,manifest)
            SELECT id,started_at,$4 FROM executions WHERE org_id=$1 AND id=$2 AND started_at=$3
            AND status IN ('dispatched','running','awaiting_approval')
            ON CONFLICT (execution_id,dispatched_at) DO NOTHING",
        )
        .bind(execution.org_id)
        .bind(execution.id)
        .bind(execution.started_at)
        .bind(sqlx::types::Json(manifest))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn dispatches(
        &self,
        org_id: Uuid,
        execution_id: Uuid,
    ) -> StoreResult<Vec<RecordedDispatch>> {
        Ok(sqlx::query_as("SELECT m.dispatched_at,m.captured_at,m.manifest FROM dispatch_manifests m
          JOIN executions e ON e.id=m.execution_id WHERE e.org_id=$1 AND e.id=$2 ORDER BY m.dispatched_at DESC")
        .bind(org_id).bind(execution_id).fetch_all(&self.pool).await?)
    }
}
