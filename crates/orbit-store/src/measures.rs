//! The facts behind the measures of delegated tasks (#670), a reviewer's verdicts and
//! the operator's price list. `orbit_domain::measures` turns the facts into numbers.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use orbit_domain::measures::{
    ApprovalFacts, AttemptFacts, CostBasis, ExecutionFacts, Price, RemoteState, TaskFacts, Verdict,
};
use serde_json::Value;
use uuid::Uuid;

use crate::access::{binds, ResourceAccess};
use crate::{Store, StoreError, StoreResult};

/// A line of the price list as stored.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ModelPriceRow {
    pub id: Uuid,
    pub version: String,
    pub model: String,
    pub basis: String,
    pub currency: String,
    pub input_micros_per_million: i64,
    pub output_micros_per_million: i64,
    pub effective_from: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

impl ModelPriceRow {
    pub fn price(&self) -> Option<Price> {
        Some(Price {
            model: self.model.clone(),
            basis: CostBasis::parse(&self.basis)?,
            currency: self.currency.clone(),
            version: self.version.clone(),
            input_micros_per_million: self.input_micros_per_million,
            output_micros_per_million: self.output_micros_per_million,
            effective_from: self.effective_from,
        })
    }
}

/// One line of a new price list.
#[derive(Debug, Clone)]
pub struct NewModelPrice {
    pub model: String,
    pub basis: CostBasis,
    pub input_micros_per_million: i64,
    pub output_micros_per_million: i64,
}

/// The code host and instance an ownership key names:
/// `{organization}:{kind}:{origin}:{repository id}#{issue}`.
fn key_parts(owner_key: &str) -> Option<(String, String)> {
    let (_, rest) = owner_key.split_once(':')?;
    let (kind, rest) = rest.split_once(':')?;
    let (instance, _) = rest.rsplit_once(':')?;
    Some((kind.to_string(), instance.to_string()))
}

type ExecutionRow = (Uuid, DateTime<Utc>, String, Value, Option<Value>);
type ApprovalRow = (Uuid, DateTime<Utc>, Option<DateTime<Utc>>, bool, String);

#[derive(sqlx::FromRow)]
struct AttemptRow {
    item_id: Uuid,
    owner_key: Option<String>,
    provider: Option<String>,
    run_id: Uuid,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    result: Option<String>,
    started_by: Option<String>,
    included: bool,
}

impl Store {
    /// Keep what the code host said about a run's change request when it differs from
    /// what it said last. Saving the same read again adds nothing. The change request
    /// is the one the verification matched, or else the one the run's receipts name:
    /// a closed one does not verify, and its state is still what the measures need.
    pub(crate) async fn note_remote_state(
        &self,
        org_id: Uuid,
        run: Uuid,
        observed: &Value,
    ) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO task_remote_states (org_id, team_run_id, change_id, change_number, state)
             SELECT r.org_id, r.id, (c->>'id')::bigint, (c->>'number')::bigint, c->>'state'
             FROM team_runs r
             CROSS JOIN LATERAL jsonb_array_elements(
                 CASE WHEN jsonb_typeof($3->'remote'->'pulls') = 'array' THEN $3->'remote'->'pulls'
                      WHEN jsonb_typeof($3->'remote'->'requests') = 'array' THEN $3->'remote'->'requests'
                      ELSE '[]'::jsonb END
             ) c
             WHERE r.id = $2 AND r.org_id = $1
               AND c->>'number' = COALESCE($3->>'pull', (
                 SELECT COALESCE(x->'pull'->>'number', x->'changeRequest'->>'number')
                 FROM jsonb_array_elements(CASE WHEN jsonb_typeof($3->'receipts') = 'array'
                                                THEN $3->'receipts' ELSE '[]'::jsonb END) x
                 WHERE COALESCE(x->'pull'->>'number', x->'changeRequest'->>'number') IS NOT NULL
                 LIMIT 1))
               AND c->>'id' ~ '^[0-9]+$'
               AND c->>'state' IN ('open', 'merged', 'closed')
               AND (SELECT s.state FROM task_remote_states s WHERE s.team_run_id = r.id
                    ORDER BY s.id DESC LIMIT 1) IS DISTINCT FROM c->>'state'",
        )
        .bind(org_id)
        .bind(run)
        .bind(observed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A reviewer's verdict on the task of a queue item.
    pub async fn record_task_verdict(
        &self,
        org_id: Uuid,
        queue_item_id: Uuid,
        verdict: Verdict,
        actor: Option<Uuid>,
    ) -> StoreResult<DateTime<Utc>> {
        sqlx::query_scalar(
            "INSERT INTO task_verdicts (id, org_id, queue_item_id, verdict, actor_user_id)
             SELECT $1, q.org_id, q.id, $4, $5 FROM team_queue_items q
             WHERE q.id = $3 AND q.org_id = $2
             RETURNING created_at",
        )
        .bind(orbit_domain::new_id())
        .bind(org_id)
        .bind(queue_item_id)
        .bind(verdict.as_str())
        .bind(actor)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("queue item".into()))
    }

    pub async fn list_model_prices(&self, org_id: Uuid) -> StoreResult<Vec<ModelPriceRow>> {
        Ok(sqlx::query_as(
            "SELECT id, version, model, basis, currency, input_micros_per_million,
                    output_micros_per_million, effective_from, created_at
             FROM model_prices WHERE org_id = $1
             ORDER BY effective_from DESC, version DESC, model",
        )
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Add a price list. All lines or none; a version that already has a line for one
    /// of the models is refused, because a stored price is never changed.
    pub async fn add_model_prices(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        version: &str,
        currency: &str,
        effective_from: DateTime<Utc>,
        lines: &[NewModelPrice],
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        for line in lines {
            let inserted = sqlx::query(
                "INSERT INTO model_prices (id, org_id, version, model, basis, currency,
                     input_micros_per_million, output_micros_per_million, effective_from, created_by)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                 ON CONFLICT (org_id, version, model) DO NOTHING",
            )
            .bind(orbit_domain::new_id())
            .bind(org_id)
            .bind(version)
            .bind(&line.model)
            .bind(line.basis.as_str())
            .bind(currency)
            .bind(line.input_micros_per_million)
            .bind(line.output_micros_per_million)
            .bind(effective_from)
            .bind(actor)
            .execute(&mut *tx)
            .await?;
            if inserted.rows_affected() == 0 {
                return Err(StoreError::Conflict(format!(
                    "price list {version} already has a price for {}",
                    line.model
                )));
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// The facts of every task whose first attempt started in `[from, until)`, as far
    /// as `access` may see them. Only what happened before `until` is read, so a past
    /// window gives the same facts whenever it is asked for.
    ///
    /// A task is the issue an ownership key names, across queue items, teams and
    /// connections. An item without such a key is its own task. Attempts of teams the
    /// caller may not see, or outside `team_id`, are left out and the task is marked
    /// partial; nothing else about them is returned.
    pub async fn task_facts(
        &self,
        org_id: Uuid,
        access: Option<&ResourceAccess>,
        from: DateTime<Utc>,
        until: DateTime<Utc>,
        team_id: Option<Uuid>,
    ) -> StoreResult<Vec<TaskFacts>> {
        let (privileged, user_id, team_ids, isolation) = binds(access);
        // Only tasks with an attempt in the window can have started in it; for those,
        // every attempt before `until` is read, so the first one and the attempts the
        // caller may not see are known.
        let rows: Vec<AttemptRow> = sqlx::query_as(
            "WITH recent AS (
                 SELECT DISTINCT COALESCE(q.owner_key, 'item:' || q.id::text) AS task
                 FROM team_runs r
                 JOIN team_queue_items q ON q.id::text = r.input->>'queueItemId'
                                         AND q.org_id = r.org_id
                 WHERE r.org_id = $1 AND r.input ? 'queueItemId'
                   AND r.created_at >= $8 AND r.created_at < $6
             )
             SELECT q.id AS item_id, q.owner_key,
                    t.definition->'workSource'->>'provider' AS provider,
                    r.id AS run_id, r.created_at AS started_at,
                    CASE WHEN r.finished_at < $6 THEN r.finished_at END AS finished_at,
                    r.delivery->>'result' AS result,
                    CASE WHEN r.input ? 'rerunOf' THEN 'person' ELSE r.input->>'startedBy' END
                        AS started_by,
                    COALESCE(($7::uuid IS NULL OR q.team_id = $7)
                     AND ($2::bool OR t.owner_user_id = $3
                          OR CASE WHEN $5::bool AND t.owner_team_id IS NOT NULL
                                  THEN t.owner_team_id = ANY($4)
                                  ELSE t.visibility = 'org'
                                       OR (t.visibility = 'team' AND t.owner_team_id = ANY($4)) OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = t.owner_team_id AND lm.user_id = $3 AND lm.role = 'lead')
                             END), false) AS included
             FROM team_queue_items q
             JOIN agent_teams t ON t.id = q.team_id
             JOIN team_runs r ON r.input ? 'queueItemId'
                             AND r.input->>'queueItemId' = q.id::text AND r.org_id = q.org_id
             WHERE q.org_id = $1 AND r.created_at < $6
               AND COALESCE(q.owner_key, 'item:' || q.id::text) IN (SELECT task FROM recent)
             ORDER BY r.created_at, r.id",
        )
        .bind(org_id)
        .bind(privileged)
        .bind(user_id)
        .bind(&team_ids)
        .bind(isolation)
        .bind(until)
        .bind(team_id)
        .bind(from)
        .fetch_all(&self.pool)
        .await?;

        struct Building {
            facts: TaskFacts,
            runs: Vec<Uuid>,
            items: Vec<Uuid>,
        }
        let mut tasks: BTreeMap<String, Building> = BTreeMap::new();
        let mut hidden: Vec<String> = Vec::new();
        for row in rows {
            let key = row
                .owner_key
                .clone()
                .unwrap_or_else(|| format!("item:{}", row.item_id));
            if !row.included {
                hidden.push(key);
                continue;
            }
            let task = tasks.entry(key.clone()).or_insert_with(|| {
                let parts = row.owner_key.as_deref().and_then(key_parts);
                Building {
                    facts: TaskFacts {
                        key,
                        stable_key: row.owner_key.is_some(),
                        code_host: parts
                            .as_ref()
                            .map(|(kind, _)| kind.clone())
                            .or(row.provider.clone()),
                        instance: parts.map(|(_, instance)| instance),
                        ..Default::default()
                    },
                    runs: Vec::new(),
                    items: Vec::new(),
                }
            });
            task.runs.push(row.run_id);
            if !task.items.contains(&row.item_id) {
                task.items.push(row.item_id);
            }
            task.facts.attempts.push(AttemptFacts {
                started_at: row.started_at,
                finished_at: row.finished_at,
                by_person: row.started_by.as_deref() == Some("person"),
                produced_change: false,
                delivered: matches!(row.result.as_deref(), Some("completed" | "unverified")),
                ..Default::default()
            });
        }
        for key in hidden {
            if let Some(task) = tasks.get_mut(&key) {
                task.facts.partial = true;
            }
        }
        // The window holds the tasks that started in it.
        tasks.retain(|_, task| task.facts.attempts[0].started_at >= from);

        // Where each run's attempt is: (task key, index of the attempt).
        let mut place: HashMap<Uuid, (String, usize)> = HashMap::new();
        let mut item_task: HashMap<Uuid, String> = HashMap::new();
        for (key, task) in &tasks {
            for (index, run) in task.runs.iter().enumerate() {
                place.insert(*run, (key.clone(), index));
            }
            for item in &task.items {
                item_task.insert(*item, key.clone());
            }
        }
        let runs: Vec<Uuid> = place.keys().copied().collect();
        let items: Vec<Uuid> = item_task.keys().copied().collect();
        macro_rules! attempt {
            ($run:expr) => {{
                let (key, index) = &place[&$run];
                &mut tasks.get_mut(key).expect("task").facts.attempts[*index]
            }};
        }

        let executions: Vec<ExecutionRow> = sqlx::query_as(
            "SELECT e.team_run_id, e.created_at,
                    CASE WHEN ended.at < $2 THEN e.status ELSE 'running' END,
                    CASE WHEN ended.at < $2 THEN e.usage ELSE '{}'::jsonb END,
                    v.spec->'model'
             FROM executions e JOIN agent_versions v ON v.id = e.agent_version_id
             -- An execution cancelled before it started has no end time; its last change
             -- is when it ended.
             CROSS JOIN LATERAL (SELECT COALESCE(e.finished_at, CASE WHEN e.status IN
                 ('succeeded', 'failed', 'timed_out', 'cancelled', 'rejected')
                 THEN e.updated_at END) AS at) ended
             WHERE e.team_run_id = ANY($1) AND e.created_at < $2
             ORDER BY e.created_at, e.id",
        )
        .bind(&runs)
        .bind(until)
        .fetch_all(&self.pool)
        .await?;
        for (run, created_at, status, usage, model) in executions {
            // The model is known only where the platform chose it.
            let model = model.and_then(|model| {
                if model["management"] == "harness" {
                    return None;
                }
                Some(format!(
                    "{}/{}",
                    model["provider"].as_str()?,
                    model["model"].as_str()?
                ))
            });
            attempt!(run).executions.push(ExecutionFacts {
                created_at,
                failed: matches!(
                    status.as_str(),
                    "failed" | "timed_out" | "rejected" | "cancelled"
                ),
                input_tokens: usage["inputTokens"].as_i64(),
                output_tokens: usage["outputTokens"].as_i64(),
                model,
            });
        }

        let approvals: Vec<ApprovalRow> = sqlx::query_as(
            "SELECT e.team_run_id, a.created_at,
                        CASE WHEN a.status = 'pending' THEN NULL
                             ELSE COALESCE(a.decided_at, a.expires_at) END,
                        a.decided_by IS NOT NULL, a.status
                 FROM approvals a JOIN executions e ON e.id = a.execution_id
                 WHERE e.team_run_id = ANY($1) AND a.created_at < $2
                 ORDER BY a.created_at, a.id",
        )
        .bind(&runs)
        .bind(until)
        .fetch_all(&self.pool)
        .await?;
        for (run, requested_at, decided_at, by_person, status) in approvals {
            attempt!(run).approvals.push(ApprovalFacts {
                requested_at,
                decided_at,
                by_person,
                rejected: status == "rejected",
            });
        }

        // A person's other actions: what the audit log holds for the task's items and
        // runs, and the recovery resolutions. Automatic retries and the cancellation of
        // a start that failed are not audited as a person's. Nothing is said about an
        // item or a run before it existed, so the audit log is read from the earliest
        // of them.
        let actions: Vec<(Option<Uuid>, Option<Uuid>, DateTime<Utc>)> = sqlx::query_as(
            "WITH since AS (
                 SELECT LEAST(
                     (SELECT min(created_at) FROM team_queue_items
                      WHERE org_id = $1 AND id = ANY($3::text[]::uuid[])),
                     (SELECT min(created_at) FROM team_runs
                      WHERE org_id = $1 AND id = ANY($2))) AS at
             )
             SELECT (a.metadata->>'itemId')::uuid, NULL::uuid, a.created_at
             FROM audit_logs a, since
             WHERE a.org_id = $1 AND a.created_at < $4 AND a.created_at >= since.at
               AND a.actor_type IN ('user', 'api_token')
               AND a.action IN ('team_queue.retried', 'team_queue.requeued', 'team_queue.cancelled')
               AND a.metadata->>'itemId' = ANY($3::text[])
             UNION ALL
             SELECT NULL, a.target_id, a.created_at FROM audit_logs a, since
             WHERE a.org_id = $1 AND a.created_at < $4 AND a.created_at >= since.at
               AND a.actor_type IN ('user', 'api_token')
               AND a.action IN ('team_run.cancelled', 'team_run.issue_sync_retried')
               AND a.target_id = ANY($2)
             UNION ALL
             SELECT NULL, team_run_id, created_at FROM team_run_resolutions
             WHERE team_run_id = ANY($2) AND created_at < $4",
        )
        .bind(org_id)
        .bind(&runs)
        .bind(items.iter().map(Uuid::to_string).collect::<Vec<_>>())
        .bind(until)
        .fetch_all(&self.pool)
        .await?;
        for (item, run, at) in actions {
            let key = match (item, run) {
                (Some(item), _) => item_task.get(&item),
                (None, Some(run)) => place.get(&run).map(|(key, _)| key),
                _ => None,
            };
            if let Some(task) = key.cloned().and_then(|key| tasks.get_mut(&key)) {
                task.facts.actions.push(at);
            }
        }

        let states: Vec<(Uuid, i64, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT team_run_id, change_id, state, observed_at FROM task_remote_states
             WHERE team_run_id = ANY($1) AND observed_at < $2 ORDER BY id",
        )
        .bind(&runs)
        .bind(until)
        .fetch_all(&self.pool)
        .await?;
        for (run, change_id, state, observed_at) in states {
            attempt!(run).produced_change = true;
            let (key, _) = &place[&run];
            let facts = &mut tasks.get_mut(key).expect("task").facts;
            // The change request by the code host's own id, under its instance: a number
            // or a path would collide across instances and survive no rename.
            // Without a known instance the id cannot be compared across tasks, so the
            // change is this task's own.
            facts.change = Some(match &facts.instance {
                Some(instance) => format!(
                    "{}:{instance}:{change_id}",
                    facts.code_host.as_deref().unwrap_or("unknown")
                ),
                None => format!("{}:{change_id}", facts.key),
            });
            if let Some(state) = RemoteState::parse(&state) {
                facts.remote.push((state, observed_at));
            }
        }

        let verdicts: Vec<(Uuid, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT queue_item_id, verdict, created_at FROM task_verdicts
             WHERE queue_item_id = ANY($1) AND created_at < $2 ORDER BY created_at, id",
        )
        .bind(&items)
        .bind(until)
        .fetch_all(&self.pool)
        .await?;
        for (item, verdict, at) in verdicts {
            if let Some(verdict) = Verdict::parse(&verdict) {
                let facts = &mut tasks.get_mut(&item_task[&item]).expect("task").facts;
                facts.verdicts.push((verdict, at));
            }
        }

        Ok(tasks.into_values().map(|task| task.facts).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::key_parts;

    #[test]
    fn an_ownership_key_names_its_code_host_and_instance() {
        let org = "01a26df9-2606-7147-bf59-9d37f9759b7d";
        assert_eq!(
            key_parts(&format!("{org}:gitlab:https://gitlab.example:8443:4242#60")),
            Some(("gitlab".into(), "https://gitlab.example:8443".into()))
        );
        assert_eq!(
            key_parts(&format!("{org}:github:https://github.com:1#2")),
            Some(("github".into(), "https://github.com".into()))
        );
        assert_eq!(key_parts("no key"), None);
    }
}
