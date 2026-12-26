use std::sync::Arc;

use base64::Engine;
use orbit_domain::{
    AgentDefinition, AgentMetadata, AgentSpec, AgentStatus, AutonomySpec, ConnectorBinding,
    ExecutionMode, ExecutionStatus, HarnessKind, HarnessSpec, Instructions, LogLevel, MemorySpec,
    ModelSpec, ResourceLimits, TriggerSource, TriggerSpec, UserRole,
};
use orbit_security::{SecretCipher, SecretValue};
use orbit_store::executions::{EventFilter, NewExecution};
use orbit_store::{Store, WorkerProfile};

async fn test_store() -> Option<Store> {
    let url = orbit_store::test_database_url()?;
    let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let cipher = Arc::new(SecretCipher::from_base64_key(&key).unwrap());
    let store = Store::connect(&url, 5)
        .await
        .expect("connect")
        .with_cipher(cipher);
    store.migrate().await.expect("migrate");
    Some(store)
}

async fn seed_org(store: &Store) -> (uuid::Uuid, uuid::Uuid) {
    let slug = format!("test-{}", uuid::Uuid::now_v7());
    let org = store
        .create_organization(&slug, "Test Org", orbit_domain::OrganizationMode::Personal)
        .await
        .expect("org");
    let user = store
        .ensure_user(org.id, "owner@test.local", "Test Owner", UserRole::Owner)
        .await
        .expect("user");
    (org.id, user.id)
}

/// An agent that may have several runs with a worker at a time.
fn busy_definition(name: &str) -> AgentDefinition {
    let mut definition = definition(name);
    definition.spec.resources.max_concurrent_executions = 5;
    definition
}

fn definition(name: &str) -> AgentDefinition {
    AgentDefinition {
        api_version: orbit_domain::AGENT_API_VERSION.into(),
        kind: orbit_domain::AGENT_KIND.into(),
        metadata: AgentMetadata {
            name: name.into(),
            description: "integration test agent".into(),
            labels: Default::default(),
        },
        spec: AgentSpec {
            harness: Some(HarnessSpec {
                kind: HarnessKind::Mock,
                execution_mode: ExecutionMode::OnDemand,
                placement: orbit_domain::PlacementTarget::Auto,
                config: serde_json::json!({}),
            }),
            harness_config: Default::default(),
            model: ModelSpec::default(),
            instructions: Instructions {
                system: "You are a test agent.".into(),
                constraints: vec![],
            },
            connectors: vec![],
            skills: vec![],
            required_tools: vec![],
            triggers: vec![TriggerSpec::Schedule {
                cron: "*/15 * * * *".into(),
                timezone: None,
                task: None,
            }],
            autonomy: AutonomySpec {
                level: 2,
                approval_mode: Default::default(),
                max_executions_per_hour: Some(10),
            },
            resources: ResourceLimits::default(),
            memory: MemorySpec::default(),
            run_defaults: Default::default(),
        },
    }
}

#[tokio::test]
async fn agent_lifecycle_and_versions() {
    let Some(store) = test_store().await else {
        eprintln!("skipping: ORBIT_TEST_DATABASE_URL not set");
        return;
    };
    let (org, user) = seed_org(&store).await;

    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Lifecycle Agent"))
        .await
        .expect("create agent");
    assert_eq!(version.version, 1);
    assert_eq!(agent.current_version, 1);
    assert_eq!(agent.status, "draft");
    assert_eq!(agent.slug, "lifecycle-agent");

    // Schedule trigger was materialized from the spec.
    let triggers = store
        .list_triggers(org, Some(agent.id), None, None)
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].kind, "schedule");
    assert!(triggers[0].next_run_at.is_some());

    // Duplicate version is rejected.
    let err = store
        .add_agent_version(org, agent.id, Some(user), &definition("Lifecycle Agent"))
        .await
        .expect_err("duplicate spec must conflict");
    assert!(matches!(err, orbit_store::StoreError::Conflict(_)));

    // A changed spec creates version 2 and updates metadata.
    let mut changed = definition("Lifecycle Agent v2");
    changed.spec.autonomy.level = 3;
    let (agent, v2) = store
        .add_agent_version(org, agent.id, Some(user), &changed)
        .await
        .expect("new version");
    assert_eq!(v2.version, 2);
    assert_eq!(agent.current_version, 2);
    assert_eq!(agent.name, "Lifecycle Agent v2");

    let (rows, _, total) = store
        .list_agents(
            org,
            10,
            None,
            &orbit_store::AgentListFilter {
                query: Some("Lifecycle"),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].spec.is_some());

    // Lifecycle transitions
    let active = store
        .set_agent_status(org, agent.id, AgentStatus::Active)
        .await
        .unwrap();
    assert_eq!(active.status, "active");
    let paused = store
        .set_agent_status(org, agent.id, AgentStatus::Paused)
        .await
        .unwrap();
    assert_eq!(paused.status, "paused");
    assert!(store
        .set_agent_status(org, agent.id, AgentStatus::Paused)
        .await
        .is_err());
    assert_eq!(
        store
            .list_agent_versions(org, agent.id)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn execution_lifecycle_and_events() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Execution Agent"))
        .await
        .unwrap();

    let input = serde_json::json!({
        "task": "hello",
        "payload": {},
        "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() }
    });
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: input.clone(),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("idem-1"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    assert_eq!(execution.status, "queued");

    // Idempotent replay returns the same row.
    let replay = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input,
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("idem-1"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    assert_eq!(replay.id, execution.id);

    // Competing claims: only one worker wins.
    let first = store
        .claim_execution(execution.id, "worker-a")
        .await
        .unwrap();
    let second = store
        .claim_execution(execution.id, "worker-b")
        .await
        .unwrap();
    let claimed = first.unwrap();
    assert!(second.is_none());
    let mut snapshot = orbit_contracts::manifest::DispatchManifest {
        agent_version_id: version.id,
        subagents: vec![],
        model: None,
        skills: vec![],
        policy_ids: vec![],
        policy_sha256: "original".into(),
        autonomy_level: 2,
        approval_mode: orbit_domain::ApprovalMode::Auto,
        worker_profile_id: None,
        worker_version: None,
        harness: "mock".into(),
        harness_version: None,
        image_digest: None,
        direct_github_cli: false,
        direct_gitlab_cli: false,
    };
    store.record_dispatch(&claimed, &snapshot).await.unwrap();
    snapshot.policy_sha256 = "changed".into();
    store.record_dispatch(&claimed, &snapshot).await.unwrap();
    let history = store.dispatches(org, execution.id).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].manifest.policy_sha256, "original");
    assert!(store
        .dispatches(uuid::Uuid::now_v7(), execution.id)
        .await
        .unwrap()
        .is_empty());
    assert!(
        sqlx::query("UPDATE dispatch_manifests SET manifest='{}' WHERE execution_id=$1")
            .bind(execution.id)
            .execute(store.pool())
            .await
            .is_err()
    );

    store
        .mark_execution_running(execution.id, Some("session-1"))
        .await
        .unwrap();
    let event = store
        .append_execution_event(
            org,
            execution.id,
            "log",
            orbit_domain::LogLevel::Info,
            "working",
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    assert_eq!(event.seq, 1);
    let second_event = store
        .append_execution_event(
            org,
            execution.id,
            "output",
            orbit_domain::LogLevel::Info,
            "done",
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    assert_eq!(second_event.seq, 2);

    let finished = store
        .finish_execution(
            execution.id,
            ExecutionStatus::Succeeded,
            Some(&serde_json::json!({ "ok": true })),
            None,
            Some(&serde_json::json!({ "outputTokens": 3 })),
            Some("session-1"),
        )
        .await
        .unwrap()
        .expect("finished");
    assert_eq!(finished.status, "succeeded");
    assert!(finished.finished_at.is_some());

    // Terminal executions cannot be re-finished or cancelled.
    assert!(store
        .finish_execution(
            execution.id,
            ExecutionStatus::Failed,
            None,
            None,
            None,
            None
        )
        .await
        .unwrap()
        .is_none());
    assert!(store
        .request_execution_cancel(org, execution.id)
        .await
        .is_err());

    let events = store
        .list_execution_events(org, execution.id, 0, 100)
        .await
        .unwrap();
    assert_eq!(events.len(), 2);

    let summary = store.dashboard_summary(org, None).await.unwrap();
    assert_eq!(summary.total_agents, 1);
    assert!(summary.executions_24h >= 1);
}

/// The dashboard counts an enabled trigger only for a caller who can see what it runs,
/// as the trigger list shows it: a spec-managed or API-created trigger keeps the
/// organization's visibility after its agent or team goes private.
#[tokio::test]
async fn dashboard_counts_only_triggers_of_agents_and_teams_the_caller_sees() {
    use orbit_store::access::ResourceAccess;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, owner) = seed_org(&store).await;
    let other = store
        .ensure_user(
            org,
            "dashboard-other@test.local",
            "Other",
            UserRole::Operator,
        )
        .await
        .unwrap()
        .id;
    let (agent, _) = store
        .create_agent(org, Some(owner), &definition("Counted"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(org, "Counted team", "", &serde_json::json!({}), Some(owner))
        .await
        .unwrap();
    store
        .create_team_trigger(
            org,
            None,
            team.id,
            "schedule",
            serde_json::json!({ "cron": "0 * * * *", "task": "t" }),
            true,
        )
        .await
        .unwrap();
    let count = |user| {
        let store = &store;
        async move {
            store
                .dashboard_summary(org, Some(&ResourceAccess::new(user, false, vec![])))
                .await
                .unwrap()
                .enabled_triggers
        }
    };
    assert_eq!((count(owner).await, count(other).await), (2, 2));
    for table in ["agents", "agent_teams"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {table} SET visibility = 'private', owner_user_id = $2 WHERE id = $1"
        )))
        .bind(if table == "agents" { agent.id } else { team.id })
        .bind(owner)
        .execute(store.pool())
        .await
        .unwrap();
    }
    assert_eq!((count(owner).await, count(other).await), (2, 0));
}

/// Every API request authenticates its token, so its use is written at most once a
/// minute, as a worker token's is (#447).
#[tokio::test]
async fn api_token_use_is_written_at_most_once_a_minute() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let issued = orbit_security::issue_api_token();
    let token = store
        .create_api_token(org, user, "cli", &issued.prefix, &issued.hash, &[], None)
        .await
        .unwrap();
    let last_used = || async {
        sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
            "SELECT last_used_at FROM api_tokens WHERE id = $1",
        )
        .bind(token.id)
        .fetch_one(store.pool())
        .await
        .unwrap()
    };
    assert!(store.touch_api_token(token.id).await.unwrap());
    let first = last_used().await;
    assert!(first.is_some());
    for _ in 0..5 {
        assert!(!store.touch_api_token(token.id).await.unwrap());
    }
    assert_eq!(
        last_used().await,
        first,
        "a use within a minute was written"
    );
    // A minute later the next use is written again.
    sqlx::query("UPDATE api_tokens SET last_used_at = now() - interval '61 seconds' WHERE id = $1")
        .bind(token.id)
        .execute(store.pool())
        .await
        .unwrap();
    assert!(store.touch_api_token(token.id).await.unwrap());
    assert!(last_used().await > first);
}

#[tokio::test]
async fn worker_tokens_are_hashed_scoped_and_revocable() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _user) = seed_org(&store).await;
    let issued = orbit_security::issue_worker_token();
    assert!(issued.token.starts_with("orbit_wk_"));
    let record = store
        .create_worker_token(
            org,
            None,
            "test worker",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    assert_eq!(record.harnesses, vec!["mock".to_string()]);
    let found = store
        .find_worker_token_by_hash(&issued.hash)
        .await
        .unwrap()
        .expect("token should resolve by hash");
    assert_eq!(found.id, record.id);
    // #447: the first use is recorded; repeated uses within a minute do not write again.
    assert!(store.touch_worker_token(record.id).await.unwrap());
    for _ in 0..5 {
        assert!(!store.touch_worker_token(record.id).await.unwrap());
    }
    // Found by id in its own organization only.
    assert_eq!(
        store.get_worker_token(org, record.id).await.unwrap().id,
        record.id
    );
    let (other, _) = seed_org(&store).await;
    assert!(matches!(
        store.get_worker_token(other, record.id).await,
        Err(orbit_store::StoreError::NotFound(_))
    ));
    store.revoke_worker_token(org, record.id).await.unwrap();
    assert!(store
        .get_worker_token(org, record.id)
        .await
        .unwrap()
        .revoked_at
        .is_some());
    assert!(store
        .find_worker_token_by_hash(&issued.hash)
        .await
        .unwrap()
        .is_none());
}

/// #447: the team loops run every 2 seconds on every replica. With a long history they
/// must visit only the few `running` rows, using the partial indexes from migration 0065.
#[tokio::test]
async fn team_loop_queries_use_partial_indexes() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "Index Test", "", &serde_json::json!({}), Some(user))
        .await
        .unwrap();

    // Terminal history that the loops must not scan through. Each finished queue item
    // stays linked to its run, as in production: with unlinked history the unique
    // (team_run_id) index holds as few rows as the running-only one, the two cost the
    // same, and the planner's choice between them changes from run to run.
    sqlx::query(
        r#"
        WITH history AS (
            INSERT INTO team_runs (id, org_id, team_id, status)
            SELECT gen_random_uuid(), $1, $2, 'succeeded' FROM generate_series(1, 2000)
            RETURNING id
        )
        INSERT INTO team_queue_items (id, org_id, team_id, external_key, status, team_run_id)
        SELECT gen_random_uuid(), $1, $2, 'history-' || id, 'succeeded', id FROM history
        "#,
    )
    .bind(org)
    .bind(team.id)
    .execute(store.pool())
    .await
    .unwrap();

    // One live run with a claimed queue item, and one running claim that never got a run.
    let running_run = orbit_domain::new_id();
    sqlx::query(
        "INSERT INTO team_runs (id, org_id, team_id, status) VALUES ($1, $2, $3, 'running')",
    )
    .bind(running_run)
    .bind(org)
    .bind(team.id)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO team_queue_items (id, org_id, team_id, external_key, status, team_run_id)
        VALUES ($1, $2, $3, 'live', 'running', $4)
        "#,
    )
    .bind(orbit_domain::new_id())
    .bind(org)
    .bind(team.id)
    .bind(running_run)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO team_queue_items (id, org_id, team_id, external_key, status, updated_at)
        VALUES ($1, $2, $3, 'stale', 'running', now() - interval '1 hour')
        "#,
    )
    .bind(orbit_domain::new_id())
    .bind(org)
    .bind(team.id)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query("ANALYZE team_runs")
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query("ANALYZE team_queue_items")
        .execute(store.pool())
        .await
        .unwrap();

    // The plans below can settle on either running-only index, so pin all three
    // definitions from migration 0065: dropping or widening one must still fail here.
    for (table, name, expected) in [
        (
            "team_runs",
            "team_runs_running_idx",
            "(id) WHERE (status = 'running'::text)",
        ),
        (
            "team_queue_items",
            "team_queue_items_running_run_idx",
            "(team_run_id) WHERE (status = 'running'::text)",
        ),
        (
            "team_queue_items",
            "team_queue_items_running_unlinked_idx",
            "(updated_at) WHERE ((status = 'running'::text) AND (team_run_id IS NULL))",
        ),
    ] {
        let indexdef: Option<String> = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = current_schema() \
             AND tablename = $1 AND indexname = $2",
        )
        .bind(table)
        .bind(name)
        .fetch_optional(store.pool())
        .await
        .unwrap();
        let indexdef = indexdef.unwrap_or_else(|| panic!("migration 0065 must create {name}"));
        assert!(
            indexdef.ends_with(expected),
            "{name} must be {expected}, got: {indexdef}"
        );
    }

    async fn explain(store: &Store, sql: &'static str) -> String {
        sqlx::query_scalar::<_, String>(sql)
            .fetch_all(store.pool())
            .await
            .unwrap()
            .join("\n")
    }

    // Both running-only indexes on team_queue_items hold the same handful of rows here,
    // so they cost the same and the planner picks either one for either query. What must
    // hold is that one of them is read, and never an index that also covers history.
    fn reads_only_running_items(plan: &str) -> bool {
        plan.contains("team_queue_items_running_run_idx")
            || plan.contains("team_queue_items_running_unlinked_idx")
    }

    // list_running_team_runs (keyset page by id).
    let plan = explain(
        &store,
        "EXPLAIN SELECT * FROM team_runs WHERE status = 'running' \
         AND (NULL::uuid IS NULL OR id > NULL::uuid) ORDER BY id ASC LIMIT 50",
    )
    .await;
    assert!(plan.contains("team_runs_running_idx"), "{plan}");

    // The lists of one team's runs and of decided approvals, and an A2A context.
    for (query, index) in [
        (
            "EXPLAIN SELECT * FROM team_runs WHERE team_id = '01a2b448-c6e6-74a7-8782-b80cfae40c80' \
             ORDER BY created_at DESC, id DESC LIMIT 50",
            "team_runs_team_idx",
        ),
        (
            "EXPLAIN SELECT * FROM approvals WHERE org_id = '01a2b448-c6e6-74a7-8782-b80cfae40c80' \
             AND status <> 'pending' \
             ORDER BY decided_at DESC NULLS LAST, created_at DESC, id DESC LIMIT 30",
            "approvals_decided_idx",
        ),
        (
            "EXPLAIN SELECT session_ref FROM executions WHERE agent_id = '01a2b448-c6e6-74a7-8782-b80cfae40c80' \
             AND md5(input->'payload'->'a2a'->>'contextId') = md5('c') \
             AND input->'payload'->'a2a'->>'contextId' = 'c' AND session_ref IS NOT NULL \
             ORDER BY created_at DESC LIMIT 1",
            "executions_a2a_context_idx",
        ),
    ] {
        let plan = explain(&store, query).await;
        assert!(plan.contains(index), "{plan}");
    }

    // list_team_runs_pending_outcome (running queue items joined to terminal runs).
    let plan = explain(
        &store,
        "EXPLAIN SELECT r.* FROM team_runs r \
         JOIN team_queue_items q ON q.team_run_id = r.id \
         WHERE q.status = 'running' \
           AND r.status IN ('succeeded', 'failed', 'cancelled') \
           AND (r.outcome_due_at IS NULL OR r.outcome_due_at <= now()) \
           AND (NULL::uuid IS NULL OR r.org_id = NULL::uuid) \
         ORDER BY COALESCE(r.outcome_due_at, r.updated_at) ASC LIMIT 50",
    )
    .await;
    assert!(reads_only_running_items(&plan), "{plan}");

    // release_stale_team_queue_claims (unlinked running items by age).
    let plan = explain(
        &store,
        "EXPLAIN UPDATE team_queue_items SET status = 'pending', updated_at = now() \
         WHERE status = 'running' AND team_run_id IS NULL \
           AND updated_at < now() - interval '600 seconds' \
           AND (NULL::uuid IS NULL OR org_id = NULL::uuid)",
    )
    .await;
    assert!(reads_only_running_items(&plan), "{plan}");
}

/// The outcome pass can be run for one organization (#665): it then sees that
/// organization's runs and items only, and without one it sees every organization's.
#[tokio::test]
async fn the_outcome_pass_can_be_scoped_to_one_organization() {
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let pool = store.pool().clone();
    let mut seeded = Vec::new();
    for _ in 0..2 {
        let (org, user) = seed_org(&store).await;
        let team = store
            .create_agent_team(org, "scoped", "", &json!({}), Some(user))
            .await
            .unwrap();
        // A finished run whose item is still running: its outcome is pending.
        let run = store
            .create_team_run(org, team.id, &json!({}), Some(user))
            .await
            .unwrap();
        let item = store
            .try_enqueue_team_item(org, team.id, "acme/app#1", Some("acme/app"), &json!({}), 3)
            .await
            .unwrap()
            .unwrap();
        sqlx::query("UPDATE team_queue_items SET status='running', team_run_id=$2 WHERE id=$1")
            .bind(item.id)
            .bind(run.id)
            .execute(&pool)
            .await
            .unwrap();
        // A finished run without an open item, whose delivery result is pending.
        let direct = store
            .create_team_run(org, team.id, &json!({}), Some(user))
            .await
            .unwrap();
        sqlx::query(
            "UPDATE team_runs SET status='succeeded', \
             delivery=CASE WHEN id=$2 THEN '{\"result\":\"pending\"}'::jsonb ELSE delivery END \
             WHERE id IN ($1,$2)",
        )
        .bind(run.id)
        .bind(direct.id)
        .execute(&pool)
        .await
        .unwrap();
        // An item claimed long ago that never got a run.
        let stale = store
            .try_enqueue_team_item(org, team.id, "acme/app#2", Some("acme/app"), &json!({}), 3)
            .await
            .unwrap()
            .unwrap();
        sqlx::query(
            "UPDATE team_queue_items SET status='running', updated_at=now() - interval '1 hour' \
             WHERE id=$1",
        )
        .bind(stale.id)
        .execute(&pool)
        .await
        .unwrap();
        seeded.push((org, run.id, direct.id, stale.id));
    }
    let (mine, my_run, my_direct, my_stale) = seeded[0];
    let (theirs, their_run, their_direct, their_stale) = seeded[1];
    let ids =
        |runs: Vec<orbit_store::TeamRun>| runs.into_iter().map(|run| run.id).collect::<Vec<_>>();

    let outcome = ids(store
        .list_team_runs_pending_outcome(500, Some(mine))
        .await
        .unwrap());
    assert_eq!(outcome, vec![my_run]);
    let delivery = ids(store
        .list_team_runs_pending_delivery(500, Some(mine))
        .await
        .unwrap());
    assert_eq!(delivery, vec![my_direct]);
    assert_eq!(
        store
            .release_stale_team_queue_claims(600, Some(mine))
            .await
            .unwrap(),
        1
    );
    let status = |org, item| {
        let store = &store;
        async move { store.get_team_queue_item(org, item).await.unwrap().status }
    };
    assert_eq!(status(mine, my_stale).await, "pending");
    assert_eq!(
        status(theirs, their_stale).await,
        "running",
        "another organization's claim is not released by a scoped pass"
    );

    // Without an organization, as the service runs it, both are seen.
    let outcome = ids(store
        .list_team_runs_pending_outcome(500, None)
        .await
        .unwrap());
    assert!(outcome.contains(&my_run) && outcome.contains(&their_run));
    let delivery = ids(store
        .list_team_runs_pending_delivery(500, None)
        .await
        .unwrap());
    assert!(delivery.contains(&my_direct) && delivery.contains(&their_direct));
}

#[tokio::test]
async fn secrets_are_encrypted_and_org_scoped_entities_work() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;

    let reference = "provider/test-secret";
    store
        .put_secret(
            Some(org),
            reference,
            &SecretValue::new("sk-super-secret"),
            "test",
        )
        .await
        .unwrap();
    let value = store.get_secret_value(reference).await.unwrap().unwrap();
    assert_eq!(value.expose(), "sk-super-secret");

    // Raw ciphertext must not contain the plaintext.
    let ciphertext: String =
        sqlx::query_scalar("SELECT ciphertext FROM secrets WHERE reference = $1")
            .bind(reference)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(!ciphertext.contains("sk-super-secret"));
    assert!(ciphertext.starts_with("v1:"));

    let provider = store
        .create_provider(
            org,
            None,
            "Gateway",
            "openai_compatible",
            &serde_json::json!({ "baseUrl": "http://localhost:8000/v1", "model": "qwen" }),
            Some(reference),
            true,
        )
        .await
        .unwrap();
    assert_eq!(provider.name, "Gateway");
    store
        .update_provider(org, provider.id, Some("Gateway 2"), None, None, Some(false))
        .await
        .unwrap();
    let providers = store.list_providers(org, None).await.unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].name, "Gateway 2");
    assert!(!providers[0].enabled);

    let harness_provider = store
        .create_provider(
            org,
            None,
            "Opencode Go",
            "harness_managed",
            &serde_json::json!({
                "harness": "opencode",
                "provider": "opencode-go",
                "model": "deepseek-v4-pro"
            }),
            None,
            true,
        )
        .await
        .unwrap();
    assert_eq!(harness_provider.kind, "harness_managed");

    // Connections
    let manifest = orbit_contracts::ConnectorManifest {
        slug: format!("test-connector-{}", uuid::Uuid::now_v7()),
        name: "Test".into(),
        version: "0.1.0".into(),
        description: String::new(),
        auth: vec![],
        webhooks: false,
        capabilities: vec![],
        config_schema: serde_json::json!({}),
        docs_url: None,
        builtin: false,
    };
    let connector = store.upsert_connector_manifest(&manifest).await.unwrap();
    let connection = store
        .create_connection(
            org,
            connector.id,
            "Primary",
            &serde_json::json!({}),
            &["notes.list".to_string()],
            Some(reference),
            Some(user),
        )
        .await
        .unwrap();
    // Written with the row: a connection without an owner is out of its maker's hands.
    assert_eq!(connection.owner_user_id, Some(user));
    let rows = store.list_connections(org, None).await.unwrap();
    assert!(rows
        .iter()
        .any(|row| row.connection.id == connection.id && row.connector_slug == manifest.slug));
    assert!(store
        .delete_connection(uuid::Uuid::now_v7(), connection.id)
        .await
        .is_err());
    store.delete_connection(org, connection.id).await.unwrap();
    // The provider above still owns the same reference.
    assert!(store
        .get_secret_value_for_org(org, reference)
        .await
        .unwrap()
        .is_some());
    assert!(store.list_connections(org, None).await.unwrap().is_empty());
}

#[tokio::test]
async fn org_scoping_is_enforced() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org_a, user_a) = seed_org(&store).await;
    let (org_b, _) = seed_org(&store).await;
    let (agent, _) = store
        .create_agent(org_a, Some(user_a), &definition("Scoped Agent"))
        .await
        .unwrap();

    assert!(store.get_agent(org_a, agent.id).await.is_ok());
    assert!(matches!(
        store.get_agent(org_b, agent.id).await,
        Err(orbit_store::StoreError::NotFound(_))
    ));
    assert!(!store
        .list_triggers(org_b, Some(agent.id), None, None)
        .await
        .unwrap()
        .iter()
        .any(|t| t.agent_id == Some(agent.id)));
}

#[tokio::test]
async fn harness_catalog_upsert_is_idempotent() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let descriptor = orbit_harness::HarnessRegistry::builtin()
        .descriptors()
        .into_iter()
        .find(|d| d.kind == HarnessKind::Mock)
        .unwrap();
    store.upsert_harness_descriptor(&descriptor).await.unwrap();
    store.upsert_harness_descriptor(&descriptor).await.unwrap();
    let harnesses = store.list_harnesses(org).await.unwrap();
    assert_eq!(
        harnesses.iter().filter(|r| r.kind == "mock").count(),
        1,
        "upsert must not duplicate built-in harnesses"
    );
}

#[tokio::test]
async fn orphaned_executions_are_failed_and_approvals_expired() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Reaper Agent"))
        .await
        .unwrap();

    let make_execution = |key: &'static str| {
        let store = &store;
        let agent = &agent;
        let version = &version;
        async move {
            store
                .create_execution(NewExecution {
                    org_id: org,
                    agent_id: agent.id,
                    agent_version_id: version.id,
                    agent_name: &agent.name,
                    harness_kind: HarnessKind::Mock,
                    trigger_source: TriggerSource::Manual,
                    placement: "auto",
                    trigger_id: None,
                    input: serde_json::json!({ "task": "x", "payload": {}, "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() } }),
                    session_ref: None,
                    skills: &[],
                    timeout_seconds: 30,
                    requested_by: Some(user),
                    idempotency_key: Some(key),
                    team_run_id: None,
                    team_step_index: None,
                })
                .await
                .unwrap()
        }
    };

    let orphan = make_execution("orphan-1").await;
    store
        .claim_execution(orphan.id, "worker-gone")
        .await
        .unwrap();
    store
        .mark_execution_running(orphan.id, Some("s1"))
        .await
        .unwrap();
    let approval = store
        .create_approval(
            org,
            orphan.id,
            serde_json::json!({ "capability": "issues.comment" }),
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE executions SET created_at = now() - interval '1 hour', started_at = now() - interval '1 hour' WHERE id = $1")
        .bind(orphan.id)
        .execute(store.pool())
        .await
        .unwrap();

    // A live worker's execution must not be reaped.
    let healthy = make_execution("healthy-1").await;
    store
        .claim_execution(healthy.id, "worker-alive")
        .await
        .unwrap();
    store
        .mark_execution_running(healthy.id, Some("s2"))
        .await
        .unwrap();
    store
        .upsert_worker_heartbeat(
            org,
            uuid::Uuid::now_v7(),
            "worker-alive",
            &["mock".into()],
            "local",
            Some("test"),
        )
        .await
        .unwrap();

    let reaped = store
        .reap_orphaned_executions_for_org(org, 60)
        .await
        .unwrap();
    assert_eq!(reaped.len(), 1, "only the orphan should be reaped");
    assert_eq!(reaped[0].id, orphan.id);
    assert_eq!(reaped[0].status, "failed");
    assert_eq!(
        reaped[0].error,
        Some(orbit_store::workers::worker_lost_error())
    );

    assert_eq!(
        store.get_execution(org, healthy.id).await.unwrap().status,
        "running",
        "live worker execution must survive"
    );
    assert_eq!(
        store.get_approval(org, approval.id).await.unwrap().status,
        "expired"
    );
}

/// #298: a launch claims its execution for the new worker id before the container or Job
/// exists. Until that worker writes its first heartbeat the run is starting, not lost.
#[tokio::test]
async fn launch_claimed_executions_are_not_reaped_before_the_first_heartbeat() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &busy_definition("Launch Reaper Agent"))
        .await
        .unwrap();
    let make_execution = || {
        let store = &store;
        let agent = &agent;
        let version = &version;
        async move {
            store
                .create_execution(NewExecution {
                    org_id: org,
                    agent_id: agent.id,
                    agent_version_id: version.id,
                    agent_name: &agent.name,
                    harness_kind: HarnessKind::Mock,
                    trigger_source: TriggerSource::Manual,
                    placement: "auto",
                    trigger_id: None,
                    input: serde_json::json!({ "task": "x", "payload": {}, "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() } }),
                    session_ref: None,
                    skills: &[],
                    timeout_seconds: 3600,
                    requested_by: Some(user),
                    idempotency_key: None,
                    team_run_id: None,
                    team_step_index: None,
                })
                .await
                .unwrap()
        }
    };
    let backdate = |id: uuid::Uuid, seconds: i32| {
        let store = &store;
        async move {
            sqlx::query("UPDATE executions SET started_at = now() - make_interval(secs => $2) WHERE id = $1")
                .bind(id)
                .bind(seconds as f64)
                .execute(store.pool())
                .await
                .unwrap();
        }
    };
    let issued = orbit_security::issue_worker_token();
    let token = store
        .create_worker_token(org, None, "launch", &issued.prefix, &issued.hash, &[])
        .await
        .unwrap();

    // Claimed for a launch whose pod is still pulling its image: no heartbeat row yet.
    let starting = make_execution().await;
    let starting_worker = format!("worker-{}", uuid::Uuid::now_v7());
    store
        .claim_execution_for_launch(starting.id, &starting_worker, token.id)
        .await
        .unwrap()
        .expect("claimed");
    backdate(starting.id, 120).await;

    // Same, but the worker reported once and then went silent: it is gone.
    let silent = make_execution().await;
    let silent_worker = format!("worker-{}", uuid::Uuid::now_v7());
    store
        .claim_execution_for_launch(silent.id, &silent_worker, token.id)
        .await
        .unwrap()
        .expect("claimed");
    store
        .upsert_worker_heartbeat(
            org,
            token.id,
            &silent_worker,
            &["mock".into()],
            "docker",
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE worker_heartbeats SET last_heartbeat_at = now() - interval '5 minutes' WHERE worker_id = $1")
        .bind(&silent_worker)
        .execute(store.pool())
        .await
        .unwrap();
    backdate(silent.id, 300).await;

    let reaped = store
        .reap_orphaned_executions_for_org(org, 90)
        .await
        .unwrap();
    let ids: Vec<_> = reaped.iter().map(|row| row.id).collect();
    assert_eq!(ids, vec![silent.id], "only the silent worker's run is lost");
    assert_eq!(
        store.get_execution(org, starting.id).await.unwrap().status,
        "dispatched",
        "a run whose worker is still starting must survive"
    );

    // A worker that never appears is ended by the unstarted rule instead.
    sqlx::query("UPDATE executions SET created_at = now() - interval '700 seconds', started_at = now() - interval '700 seconds', updated_at = now() - interval '700 seconds' WHERE id = $1")
        .bind(starting.id)
        .execute(store.pool())
        .await
        .unwrap();
    let unstarted = store
        .reap_unstarted_executions(Some(org), 600, 60)
        .await
        .unwrap();
    assert_eq!(unstarted.len(), 1);
    assert_eq!(unstarted[0].id, starting.id);
    assert_eq!(
        unstarted[0].error.as_ref().unwrap()["code"],
        "worker_did_not_start"
    );
}

#[tokio::test]
async fn unstarted_executions_on_a_live_worker_are_ended() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Unstarted Reaper Agent"))
        .await
        .unwrap();
    store
        .upsert_worker_heartbeat(
            org,
            uuid::Uuid::now_v7(),
            "worker-skewed",
            &["mock".into()],
            "local",
            Some("test"),
        )
        .await
        .unwrap();

    let claimed = |key: &'static str| {
        let store = &store;
        let agent = &agent;
        let version = &version;
        async move {
            let execution = store
                .create_execution(NewExecution {
                    org_id: org,
                    agent_id: agent.id,
                    agent_version_id: version.id,
                    agent_name: &agent.name,
                    harness_kind: HarnessKind::Mock,
                    trigger_source: TriggerSource::Manual,
                    placement: "auto",
                    trigger_id: None,
                    input: serde_json::json!({ "task": "x", "payload": {}, "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() } }),
                    session_ref: None,
                    skills: &[],
                    timeout_seconds: 30,
                    requested_by: Some(user),
                    idempotency_key: Some(key),
                    team_run_id: None,
                    team_step_index: None,
                })
                .await
                .unwrap();
            store
                .claim_execution(execution.id, "worker-skewed")
                .await
                .unwrap();
            execution
        }
    };
    let age = |id: uuid::Uuid, interval: &'static str| {
        let store = &store;
        async move {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE executions SET created_at = now() - interval '{interval}', \
                 started_at = now() - interval '{interval}', updated_at = now() - interval '{interval}' \
                 WHERE id = $1"
            )))
            .bind(id)
            .execute(store.pool())
            .await
            .unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE execution_events SET created_at = now() - interval '{interval}' WHERE execution_id = $1"
            )))
            .bind(id)
            .execute(store.pool())
            .await
            .unwrap();
        }
    };

    // Claimed an hour ago, nothing since: the worker never got it.
    let silent = claimed("unstarted-silent").await;
    age(silent.id, "1 hour").await;

    // Claimed an hour ago but still reporting (a long checkout, say): leave it alone.
    let busy = claimed("unstarted-busy").await;
    age(busy.id, "1 hour").await;
    store
        .append_execution_event(
            org,
            busy.id,
            "status",
            LogLevel::Info,
            "checking out repository",
            &serde_json::json!({}),
        )
        .await
        .unwrap();

    // Cancel requested two minutes ago and ignored: end it as cancelled.
    let cancelled = claimed("unstarted-cancelled").await;
    store
        .request_execution_cancel(org, cancelled.id)
        .await
        .unwrap();
    age(cancelled.id, "2 minutes").await;

    // Started runs belong to the heartbeat reaper, not this one.
    let running = claimed("unstarted-running").await;
    store
        .mark_execution_running(running.id, Some("s"))
        .await
        .unwrap();
    age(running.id, "1 hour").await;

    let reaped = store
        .reap_unstarted_executions(Some(org), 600, 60)
        .await
        .unwrap();
    let mut ids: Vec<uuid::Uuid> = reaped.iter().map(|row| row.id).collect();
    ids.sort();
    let mut expected = vec![silent.id, cancelled.id];
    expected.sort();
    assert_eq!(ids, expected, "only the silent and the cancelled run end");

    let silent_now = store.get_execution(org, silent.id).await.unwrap();
    assert_eq!(silent_now.status, "failed");
    assert_eq!(silent_now.error.unwrap()["code"], "worker_did_not_start");
    assert_eq!(
        store.get_execution(org, cancelled.id).await.unwrap().status,
        "cancelled"
    );
    assert_eq!(
        store.get_execution(org, busy.id).await.unwrap().status,
        "dispatched"
    );
    assert_eq!(
        store.get_execution(org, running.id).await.unwrap().status,
        "running"
    );

    // A worker that finally reports in cannot revive an ended run.
    assert!(store
        .mark_execution_running(silent.id, Some("late"))
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn running_executions_past_timeout_and_grace_are_ended_on_a_live_worker() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Timeout Reaper Agent"))
        .await
        .unwrap();
    store
        .upsert_worker_heartbeat(
            org,
            uuid::Uuid::now_v7(),
            "worker-timeout",
            &["mock".into()],
            "local",
            Some("test"),
        )
        .await
        .unwrap();

    let started = |key: &'static str| {
        let store = &store;
        let agent = &agent;
        async move {
            let execution = store
                .create_execution(NewExecution {
                    org_id: org,
                    agent_id: agent.id,
                    agent_version_id: version.id,
                    agent_name: &agent.name,
                    harness_kind: HarnessKind::Mock,
                    trigger_source: TriggerSource::Manual,
                    placement: "auto",
                    trigger_id: None,
                    input: serde_json::json!({ "task": "x", "payload": {}, "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() } }),
                    session_ref: None,
                    skills: &[],
                    timeout_seconds: 30,
                    requested_by: Some(user),
                    idempotency_key: Some(key),
                    team_run_id: None,
                    team_step_index: None,
                })
                .await
                .unwrap();
            store
                .claim_execution(execution.id, "worker-timeout")
                .await
                .unwrap();
            store
                .mark_execution_running(execution.id, Some("s"))
                .await
                .unwrap();
            execution
        }
    };
    let age = |id: uuid::Uuid, interval: &'static str| {
        let store = &store;
        async move {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE executions \
                 SET started_at = now() - interval '{interval}', \
                     running_started_at = now() - interval '{interval}' \
                 WHERE id = $1"
            )))
            .bind(id)
            .execute(store.pool())
            .await
            .unwrap();
        }
    };

    // timeout 30s + grace 300s = 330s. Ten minutes old: stuck.
    let stuck = started("timeout-stuck").await;
    age(stuck.id, "10 minutes").await;
    // Past its timeout but still inside the grace window: left alone.
    let in_grace = started("timeout-grace").await;
    age(in_grace.id, "2 minutes").await;
    // Fresh.
    let fresh = started("timeout-fresh").await;

    let reaped = store
        .reap_timed_out_executions(Some(org), 300)
        .await
        .unwrap();
    assert_eq!(reaped.len(), 1, "only the stuck run is ended");
    assert_eq!(reaped[0].id, stuck.id);
    assert_eq!(reaped[0].status, "timed_out");
    assert_eq!(
        reaped[0].error.as_ref().unwrap()["code"],
        "execution_timeout"
    );
    for (id, name) in [(in_grace.id, "grace"), (fresh.id, "fresh")] {
        assert_eq!(
            store.get_execution(org, id).await.unwrap().status,
            "running",
            "{name} run must survive"
        );
    }

    // A second sweep (another replica) finds nothing, and a late worker report cannot
    // overwrite the terminal state.
    assert!(store
        .reap_timed_out_executions(Some(org), 300)
        .await
        .unwrap()
        .is_empty());
    let late = store
        .finish_execution(stuck.id, ExecutionStatus::Succeeded, None, None, None, None)
        .await
        .unwrap();
    assert!(late.is_none());
}

#[tokio::test]
async fn timeout_reaper_counts_from_running_not_dispatch() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Timeout From Running Agent"))
        .await
        .unwrap();

    let dispatch_old_just_started = {
        let execution = queued_execution(&store, org, user, &agent, &version).await;
        store
            .claim_execution(execution.id, "worker-dispatch-old")
            .await
            .unwrap();
        store
            .mark_execution_running(execution.id, Some("s"))
            .await
            .unwrap();
        // Simulate a long checkout: dispatched/started long ago, but only just entered running.
        sqlx::query(
            "UPDATE executions \
             SET started_at = now() - interval '15 minutes', \
                 running_started_at = now() \
             WHERE id = $1",
        )
        .bind(execution.id)
        .execute(store.pool())
        .await
        .unwrap();
        execution
    };

    let running_past_deadline = {
        let execution = queued_execution(&store, org, user, &agent, &version).await;
        store
            .claim_execution(execution.id, "worker-running-old")
            .await
            .unwrap();
        store
            .mark_execution_running(execution.id, Some("s"))
            .await
            .unwrap();
        sqlx::query(
            "UPDATE executions \
             SET started_at = now() - interval '20 minutes', \
                 running_started_at = now() - interval '10 minutes' \
             WHERE id = $1",
        )
        .bind(execution.id)
        .execute(store.pool())
        .await
        .unwrap();
        execution
    };

    let reaped = store
        .reap_timed_out_executions(Some(org), 300)
        .await
        .unwrap();
    assert_eq!(reaped.len(), 1);
    assert_eq!(reaped[0].id, running_past_deadline.id);
    assert_eq!(
        store
            .get_execution(org, dispatch_old_just_started.id)
            .await
            .unwrap()
            .status,
        "running",
        "a run that only just started running must not be timed out for old dispatch time"
    );
}

#[tokio::test]
async fn skills_profiles_and_agent_scoped_claims() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;

    let skill = store
        .create_skill(
            org,
            "issue-triage",
            "Issue triage",
            "Use when triaging issues",
            "---\nname: issue-triage\ndescription: triage\n---\n# Triage",
            &serde_json::json!({ "references/guide.md": "guide" }),
        )
        .await
        .unwrap();
    assert_eq!(skill.version, 1);
    let updated = store
        .update_skill(org, skill.id, Some("Triage v2"), None, None, None)
        .await
        .unwrap();
    assert_eq!(updated.version, 2);
    assert_eq!(
        store
            .skills_by_slugs(org, &["issue-triage".into()])
            .await
            .unwrap()
            .len(),
        1
    );

    let (agent_a, version_a) = store
        .create_agent(org, Some(user), &definition("Scoped Agent A"))
        .await
        .unwrap();
    let (agent_b, version_b) = store
        .create_agent(org, Some(user), &definition("Scoped Agent B"))
        .await
        .unwrap();

    let input = serde_json::json!({
        "task": "x", "payload": {},
        "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() }
    });
    let exec_a = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent_a.id,
            agent_version_id: version_a.id,
            agent_name: &agent_a.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: input.clone(),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("scoped-a"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    let _exec_b = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent_b.id,
            agent_version_id: version_b.id,
            agent_name: &agent_b.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input,
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("scoped-b"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();

    let claimed = store
        .claim_next_queued(
            org,
            "scoped-worker",
            &["mock".into()],
            "local",
            &[agent_a.id],
            None,
            None,
        )
        .await
        .unwrap()
        .expect("agent A execution should be claimable");
    assert_eq!(claimed.id, exec_a.id);

    let profile = store
        .create_worker_profile(
            org,
            None,
            "Scoped Pi",
            "pi",
            "docker",
            "process",
            "orbit-worker-pi",
            "0.3.0",
            "selected",
            &[agent_a.id],
            Some("orbit-pi-auth"),
            &serde_json::json!({}),
            &serde_json::json!([]),
            &serde_json::json!({}),
            false,
            false,
            false,
            false,
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    assert_eq!(profile.agent_ids, vec![agent_a.id]);
    assert_eq!(profile.agent_scope, "selected");
    assert!(
        !store
            .set_worker_profile_enabled(org, profile.id, false)
            .await
            .unwrap()
            .enabled
    );
    store.delete_worker_profile(org, profile.id).await.unwrap();
}

#[tokio::test]
async fn tool_policies_are_scoped_and_ordered() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _user) = seed_org(&store).await;
    let (agent, _version) = store
        .create_agent(org, None, &definition("Tool policy target"))
        .await
        .expect("agent");

    let matcher = serde_json::json!({ "tool": "Bash", "commandRegex": "^rm " });
    let org_rule = store
        .create_tool_policy(
            org,
            None,
            None,
            "deny destructive shell",
            10,
            true,
            "deny",
            &matcher,
            Some("destructive command"),
            Some("deletes files"),
        )
        .await
        .expect("org rule");
    let agent_rule = store
        .create_tool_policy(
            org,
            None,
            Some(agent.id),
            "ask for writes",
            20,
            true,
            "require_approval",
            &serde_json::json!({ "effect": "write" }),
            None,
            None,
        )
        .await
        .expect("agent rule");

    // Org-level listing does not include agent rules.
    let org_rules = store.list_tool_policies(org, None, None).await.unwrap();
    assert_eq!(org_rules.len(), 1);
    assert_eq!(org_rules[0].id, org_rule.id);

    // Effective rules for the agent are ordered by priority.
    let rules = store
        .effective_tool_policy_rules(org, agent.id)
        .await
        .unwrap();
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].name, "deny destructive shell");
    assert_eq!(rules[1].id, agent_rule.id);

    // A rule for a different agent is not visible.
    let (other, _) = store
        .create_agent(org, None, &definition("Other agent"))
        .await
        .expect("other agent");
    assert_eq!(
        store
            .effective_tool_policy_rules(org, other.id)
            .await
            .unwrap()
            .len(),
        1
    );

    store.delete_tool_policy(org, org_rule.id).await.unwrap();
    store.delete_tool_policy(org, agent_rule.id).await.unwrap();
    assert!(store
        .effective_tool_policy_rules(org, agent.id)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn custom_roles_round_trip() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _owner) = seed_org(&store).await;
    // The seeded owner is the only active owner and keeps the role.
    let user = store
        .ensure_user(
            org,
            "release-manager@test.local",
            "Release Manager",
            UserRole::Operator,
        )
        .await
        .unwrap()
        .id;
    let role = store
        .create_custom_role(
            org,
            "Release manager",
            &["agents:read".to_string(), "executions:create".to_string()],
        )
        .await
        .expect("role");
    assert_eq!(
        store
            .custom_role_permissions(org, "Release manager")
            .await
            .unwrap(),
        Some(vec![
            "agents:read".to_string(),
            "executions:create".to_string()
        ])
    );
    assert!(store
        .custom_role_permissions(org, "missing")
        .await
        .unwrap()
        .is_none());

    // Users can be assigned the custom role by name.
    let updated = store
        .set_user_role_name(org, user, "Release manager")
        .await
        .unwrap();
    assert_eq!(updated.role, "Release manager");

    let updated = store
        .update_custom_role(
            org,
            role.id,
            "Release manager",
            &["agents:read".to_string(), "audit:read".to_string()],
        )
        .await
        .unwrap();
    assert_eq!(updated.permissions.len(), 2);

    // A rename carries the people who hold the role along with it.
    store
        .update_custom_role(org, role.id, "Release lead", &["agents:read".to_string()])
        .await
        .unwrap();
    assert_eq!(
        store.get_user(org, user).await.unwrap().role,
        "Release lead"
    );
    let other = store
        .create_custom_role(org, "Auditor", &["audit:read".to_string()])
        .await
        .unwrap();
    assert!(matches!(
        store
            .update_custom_role(org, other.id, "Release lead", &["audit:read".to_string()])
            .await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
    store.delete_custom_role(org, other.id).await.unwrap();

    store.delete_custom_role(org, role.id).await.unwrap();
    assert!(store.list_custom_roles(org).await.unwrap().is_empty());
}

#[tokio::test]
async fn team_output_enqueue_uses_the_partial_unique_index() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(
            org,
            &format!("Team {}", uuid::Uuid::now_v7()),
            "team output",
            &serde_json::json!({ "steps": [] }),
            Some(user),
        )
        .await
        .unwrap();
    let output = store
        .create_output(
            org,
            &format!("team-output-{}", uuid::Uuid::now_v7()),
            "webhook",
            &[],
            Some(team.id),
            &["succeeded".to_string()],
            "secret://output/team",
            None,
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    let run = store
        .create_team_run(
            org,
            team.id,
            &serde_json::json!({ "task": "t" }),
            Some(user),
        )
        .await
        .unwrap();
    store
        .finish_team_run(
            run.id,
            "succeeded",
            Some(&serde_json::json!({ "ok": true })),
            None,
        )
        .await
        .unwrap();
    // Enqueueing is installation-wide, and a pass of another test that shares the
    // database may take this run first: count this output's rows, not the pass.
    let deliveries = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM output_deliveries WHERE org_id = $1 AND output_id = $2",
        )
        .bind(org)
        .bind(output.id)
        .fetch_one(store.pool())
        .await
        .unwrap()
    };
    store.enqueue_team_output_deliveries().await.unwrap();
    assert_eq!(deliveries().await, 1);
    // The second pass overlaps the cursor but must dedupe via the partial unique index.
    store.enqueue_team_output_deliveries().await.unwrap();
    assert_eq!(deliveries().await, 1);
}

/// Archiving a finished run touches its `updated_at`. Once its delivery has been pruned,
/// that must not put the run back in front of its outputs: it was delivered already.
#[tokio::test]
async fn archiving_a_delivered_run_does_not_deliver_it_again() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Archived Delivery Agent"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(
            org,
            &format!("Team {}", uuid::Uuid::now_v7()),
            "archived delivery",
            &serde_json::json!({ "steps": [] }),
            Some(user),
        )
        .await
        .unwrap();
    let output = |name: &'static str, agent: Option<uuid::Uuid>, team: Option<uuid::Uuid>| {
        let store = &store;
        async move {
            store
                .create_output(
                    org,
                    &format!("{name}-{}", uuid::Uuid::now_v7()),
                    "webhook",
                    agent.as_slice(),
                    team,
                    &["succeeded".to_string()],
                    "secret://output/archived",
                    None,
                    None,
                    None,
                    true,
                    &serde_json::json!({}),
                )
                .await
                .unwrap()
        }
    };
    let agent_output = output("agent", Some(agent.id), None).await;
    let team_output = output("team", None, Some(team.id)).await;

    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "archived" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 300,
            requested_by: Some(user),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    store
        .claim_execution(execution.id, "worker-archived")
        .await
        .unwrap();
    store
        .mark_execution_running(execution.id, None)
        .await
        .unwrap();
    store
        .finish_execution(
            execution.id,
            ExecutionStatus::Succeeded,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let run = store
        .create_team_run(
            org,
            team.id,
            &serde_json::json!({ "task": "t" }),
            Some(user),
        )
        .await
        .unwrap();
    store
        .finish_team_run(run.id, "succeeded", None, None)
        .await
        .unwrap();

    // Enqueueing is global: count only this test's outputs.
    let count = |output: uuid::Uuid| {
        let store = &store;
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM output_deliveries WHERE output_id = $1",
            )
            .bind(output)
            .fetch_one(store.pool())
            .await
            .unwrap()
        }
    };
    store.enqueue_output_deliveries().await.unwrap();
    store.enqueue_team_output_deliveries().await.unwrap();
    assert_eq!(count(agent_output.id).await, 1);
    assert_eq!(count(team_output.id).await, 1);

    // Both were delivered, and the retention pass has pruned the records since.
    sqlx::query("DELETE FROM output_deliveries WHERE output_id = ANY($1)")
        .bind(vec![agent_output.id, team_output.id])
        .execute(store.pool())
        .await
        .unwrap();
    // Archive these two runs only, with the statements the retention pass runs: the
    // archive is installation-wide and would reach other tests' runs.
    let archived = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{} AND id = $2",
        orbit_store::executions::ARCHIVE_EXECUTIONS_SQL
    )))
    .bind(chrono::Utc::now() + chrono::Duration::seconds(5))
    .bind(execution.id)
    .execute(store.pool())
    .await
    .unwrap();
    assert_eq!(archived.rows_affected(), 1);
    sqlx::query(
        "UPDATE team_runs SET archived_at = now(), updated_at = now() \
         WHERE id = $1 AND archived_at IS NULL",
    )
    .bind(run.id)
    .execute(store.pool())
    .await
    .unwrap();

    store.enqueue_output_deliveries().await.unwrap();
    store.enqueue_team_output_deliveries().await.unwrap();
    assert_eq!(
        count(agent_output.id).await,
        0,
        "an archived execution was queued for delivery again"
    );
    assert_eq!(
        count(team_output.id).await,
        0,
        "an archived team run was queued for delivery again"
    );
}

#[tokio::test]
async fn output_delivery_history_lists_newest_first_with_the_run_task() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(
            org,
            &format!("Team {}", uuid::Uuid::now_v7()),
            "history",
            &serde_json::json!({ "steps": [] }),
            Some(user),
        )
        .await
        .unwrap();
    let output = store
        .create_output(
            org,
            &format!("history-{}", uuid::Uuid::now_v7()),
            "webhook",
            &[],
            Some(team.id),
            &["succeeded".to_string()],
            "secret://output/history",
            None,
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    let quiet = store
        .create_output(
            org,
            &format!("quiet-{}", uuid::Uuid::now_v7()),
            "slack",
            &[],
            Some(team.id),
            &["failed".to_string()],
            "secret://output/quiet",
            None,
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    for task in ["first", "second"] {
        let run = store
            .create_team_run(
                org,
                team.id,
                &serde_json::json!({ "task": task }),
                Some(user),
            )
            .await
            .unwrap();
        store
            .finish_team_run(
                run.id,
                "succeeded",
                Some(&serde_json::json!({ "ok": true })),
                None,
            )
            .await
            .unwrap();
        store.enqueue_team_output_deliveries().await.unwrap();
        let deliveries: i64 =
            sqlx::query_scalar("SELECT count(*) FROM output_deliveries WHERE output_id = $1")
                .bind(output.id)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(deliveries, if task == "first" { 1 } else { 2 });
    }
    // Make the order unambiguous and record a failure on the newest delivery, the way
    // `finish_output_delivery` would.
    sqlx::query(
        "UPDATE output_deliveries d SET created_at = now() - interval '1 minute' \
         FROM team_runs t WHERE t.id = d.team_run_id AND d.output_id = $1 AND t.input->>'task' = 'first'",
    )
    .bind(output.id)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE output_deliveries d SET status = 'failed', attempts = 1, response_status = 404, \
         last_error = 'webhook returned HTTP 404' \
         FROM team_runs t WHERE t.id = d.team_run_id AND d.output_id = $1 AND t.input->>'task' = 'second'",
    )
    .bind(output.id)
    .execute(store.pool())
    .await
    .unwrap();

    let history = store
        .list_output_deliveries(org, output.id, 20, None)
        .await
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].task.as_deref(), Some("second"));
    assert_eq!(history[0].status, "failed");
    assert_eq!(history[0].response_status, Some(404));
    assert_eq!(
        history[0].last_error.as_deref(),
        Some("webhook returned HTTP 404")
    );
    assert!(history[0].team_run_id.is_some() && history[0].execution_id.is_none());
    assert_eq!(history[1].task.as_deref(), Some("first"));
    assert_eq!(
        store
            .list_output_deliveries(org, output.id, 1, None)
            .await
            .unwrap()
            .len(),
        1
    );

    // Another organisation sees nothing.
    let (other_org, _) = seed_org(&store).await;
    assert!(store
        .list_output_deliveries(other_org, output.id, 20, None)
        .await
        .unwrap()
        .is_empty());

    let latest = store.latest_output_deliveries(org).await.unwrap();
    assert_eq!(
        latest.len(),
        1,
        "an output without deliveries has no latest one"
    );
    assert_eq!(latest[0].output_id, output.id);
    assert_eq!(latest[0].status, "failed");
    assert!(latest.iter().all(|delivery| delivery.output_id != quiet.id));
}

#[tokio::test]
async fn delivery_parts_resume_and_pruning_keep_live_rows() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Delivery Reliability Agent"))
        .await
        .unwrap();
    let output = store
        .create_output(
            org,
            "parts-resume",
            "telegram",
            &[agent.id],
            None,
            &["succeeded".into()],
            "secret://output/parts-resume",
            None,
            Some("-1001234567890"),
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "parts", "payload": {}, "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() } }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 300,
            requested_by: Some(user),
            idempotency_key: Some("delivery-parts-1"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    store
        .claim_execution(execution.id, "worker-parts")
        .await
        .unwrap();
    store
        .mark_execution_running(execution.id, None)
        .await
        .unwrap();
    store
        .finish_execution(
            execution.id,
            ExecutionStatus::Succeeded,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    // Enqueueing is global: on a shared or reused test database it also queues rows for
    // other tests' outputs, so count only this output's rows.
    assert!(store.enqueue_output_deliveries().await.unwrap() >= 1);
    store.enqueue_output_deliveries().await.unwrap();
    let queued: Vec<(uuid::Uuid, Option<uuid::Uuid>)> =
        sqlx::query_as("SELECT id, execution_id FROM output_deliveries WHERE output_id = $1")
            .bind(output.id)
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert_eq!(
        queued.len(),
        1,
        "one delivery for the one finished execution, also after a second enqueue"
    );
    assert_eq!(queued[0].1, Some(execution.id));

    // Claim only this output's row. The shared test database contains deliveries from
    // parallel tests, so the global claim queue cannot identify this job reliably.
    let delivery_id = queued[0].0;
    let claim_token = uuid::Uuid::now_v7();
    sqlx::query(
        "UPDATE output_deliveries SET status = 'sending', attempts = 1, claim_token = $2,          lease_until = now() + interval '120 seconds' WHERE id = $1",
    )
    .bind(delivery_id)
    .bind(claim_token)
    .execute(store.pool())
    .await
    .unwrap();
    let job = orbit_store::OutputDeliveryJob {
        id: delivery_id,
        org_id: org,
        output_id: output.id,
        execution_id: Some(execution.id),
        team_run_id: None,
        approval_id: None,
        attempts: 1,
        claim_token,
        parts_sent: 0,
    };
    assert_eq!(job.parts_sent, 0);
    assert!(store
        .record_output_delivery_part(job.id, job.claim_token)
        .await
        .unwrap());
    assert!(!store
        .record_output_delivery_part(job.id, uuid::Uuid::now_v7())
        .await
        .unwrap());
    assert!(store
        .finish_output_delivery(
            job.id,
            job.claim_token,
            orbit_store::outputs::DeliveryOutcome::Retry,
            None,
            Some("later part failed"),
            job.attempts,
        )
        .await
        .unwrap());

    // The retry reads the counter back from the row.
    let parts_sent: i32 =
        sqlx::query_scalar("SELECT parts_sent FROM output_deliveries WHERE id = $1")
            .bind(job.id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(parts_sent, 1);
    let resumed_token = uuid::Uuid::now_v7();
    sqlx::query(
        "UPDATE output_deliveries SET status = 'sending', attempts = 2, claim_token = $2,          lease_until = now() + interval '120 seconds' WHERE id = $1",
    )
    .bind(job.id)
    .bind(resumed_token)
    .execute(store.pool())
    .await
    .unwrap();
    let resumed = orbit_store::OutputDeliveryJob {
        id: job.id,
        org_id: job.org_id,
        output_id: job.output_id,
        execution_id: job.execution_id,
        team_run_id: job.team_run_id,
        approval_id: None,
        attempts: 2,
        claim_token: resumed_token,
        parts_sent,
    };

    // A pending row and a terminal one of the right age: only the latter is pruned.
    // Pruning is installation-wide, so this row is made old and the cutoff lies before
    // the rows of every other test that shares the database.
    sqlx::query("UPDATE output_deliveries SET created_at = '2000-01-01T00:00:00Z' WHERE id = $1")
        .bind(job.id)
        .execute(store.pool())
        .await
        .unwrap();
    let cutoff: chrono::DateTime<chrono::Utc> = "2000-01-02T00:00:00Z".parse().unwrap();
    store
        .prune_output_deliveries_before(cutoff, 10)
        .await
        .unwrap();
    let claimed_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM output_deliveries WHERE id = $1)")
            .bind(job.id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(claimed_exists, "a claimed sending row is never pruned");
    assert!(store
        .finish_output_delivery(
            resumed.id,
            resumed.claim_token,
            orbit_store::outputs::DeliveryOutcome::Succeeded,
            None,
            None,
            resumed.attempts,
        )
        .await
        .unwrap());
    let pruned = store
        .prune_output_deliveries_before(cutoff, 100_000)
        .await
        .unwrap();
    assert!(pruned >= 1, "our terminal delivery must be pruned");
    let pruned_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM output_deliveries WHERE id = $1)")
            .bind(resumed.id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(!pruned_exists, "a terminal delivery is pruned");
}

#[tokio::test]
async fn env_mappings_and_outputs_round_trip() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _user) = seed_org(&store).await;

    let mapping = store
        .create_env_mapping(
            org,
            None,
            "Shared tokens",
            "reusable",
            &serde_json::json!([
                { "envVar": "EXAMPLE_TOKEN", "connectionId": null, "secretKey": "example" }
            ]),
        )
        .await
        .expect("env mapping");
    assert_eq!(store.list_env_mappings(org, None).await.unwrap().len(), 1);
    assert_eq!(mapping.name, "Shared tokens");
    store.delete_env_mapping(org, mapping.id).await.unwrap();

    let output = store
        .create_output(
            org,
            "Slack release",
            "slack",
            &[],
            None,
            &["succeeded".to_string(), "failed".to_string()],
            "secret://output/test",
            Some("release finished"),
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .expect("output");
    assert_eq!(store.list_outputs(org).await.unwrap().len(), 1);
    assert_eq!(
        store.get_output(org, output.id).await.unwrap().kind,
        "slack"
    );
    store.delete_output(org, output.id).await.unwrap();
}

#[tokio::test]
async fn access_teams_and_ownership_defaults() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;

    let teams = store.list_access_teams(org).await.unwrap();
    assert_eq!(teams.len(), 1);
    assert_eq!(teams[0].slug, "default");

    let team = store
        .create_access_team(org, "Payments", "payments", Some(user))
        .await
        .expect("team");
    let member = store
        .upsert_team_member(team.id, user, "lead")
        .await
        .expect("member");
    assert_eq!(member.role, "lead");
    assert_eq!(store.list_team_members(team.id).await.unwrap().len(), 1);

    let updated = store
        .update_access_team(org, team.id, "Payments team", "payments-team")
        .await
        .expect("update");
    assert_eq!(updated.slug, "payments-team");

    let agent = store
        .create_agent(org, Some(user), &definition("Owned agent"))
        .await
        .expect("agent")
        .0;
    let loaded = store.get_agent(org, agent.id).await.unwrap();
    assert_eq!(loaded.visibility, "org");
    assert!(loaded.owner_team_id.is_some());

    store.remove_team_member(team.id, user).await.unwrap();
    store.delete_access_team(org, team.id).await.unwrap();
}

/// A person gets their role and teams together with the account, or there is no account: a
/// half made one would refuse the next attempt.
#[tokio::test]
async fn a_person_is_created_with_their_teams_or_not_at_all() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, owner) = seed_org(&store).await;
    let team = store
        .create_access_team(org, "Ops", "ops", Some(owner))
        .await
        .unwrap();
    let create = |teams: Vec<(uuid::Uuid, &'static str)>| {
        let store = store.clone();
        async move {
            store
                .create_user_in_teams(org, "new@test.local", "New", "release-manager", &teams)
                .await
        }
    };
    let missing = uuid::Uuid::now_v7();
    assert!(create(vec![(team.id, "lead"), (missing, "member")])
        .await
        .is_err());
    let found = store.get_user_by_email(org, "new@test.local").await;
    assert!(found.unwrap().is_none());

    let user = create(vec![(team.id, "lead")]).await.unwrap();
    assert_eq!(user.role, "release-manager");
    let roles = store.list_user_team_roles(org, user.id).await.unwrap();
    assert!(roles.contains(&(team.id, "lead".to_string())), "{roles:?}");
}

#[tokio::test]
async fn lists_honour_strict_team_isolation() {
    use orbit_store::access::ResourceAccess;

    let Some(store) = test_store().await else {
        return;
    };
    let (org, owner) = seed_org(&store).await;
    let viewer = store
        .create_user(org, "operator@test.local", "Operator", UserRole::Operator)
        .await
        .expect("user");
    let ours = store
        .create_access_team(org, "Ours", "ours", Some(owner))
        .await
        .expect("team");
    let theirs = store
        .create_access_team(org, "Theirs", "theirs", Some(owner))
        .await
        .expect("team");
    store
        .upsert_team_member(ours.id, viewer.id, "member")
        .await
        .unwrap();

    let agent = |name: &'static str, visibility: &'static str, team: Option<uuid::Uuid>| {
        let store = &store;
        async move {
            let created = store
                .create_agent(org, Some(owner), &definition(name))
                .await
                .expect("agent")
                .0;
            store
                .set_resource_visibility(org, "agents", created.id, visibility, team)
                .await
                .expect("visibility");
        }
    };
    agent("Org, other team", "org", Some(theirs.id)).await;
    agent("Org, our team", "org", Some(ours.id)).await;
    agent("Org, no team", "org", None).await;
    agent("Private, other team", "private", Some(theirs.id)).await;

    let names = |access: ResourceAccess| {
        let store = &store;
        async move {
            let (agents, _, total) = store
                .list_agents(org, 50, None, &Default::default(), Some(&access))
                .await
                .expect("list");
            let mut names: Vec<String> = agents.into_iter().map(|agent| agent.agent.name).collect();
            names.sort();
            assert_eq!(total as usize, names.len(), "count matches the page");
            names
        }
    };
    let member = ResourceAccess::new(viewer.id, false, vec![ours.id]);

    assert_eq!(
        names(member.clone()).await,
        ["Org, no team", "Org, other team", "Org, our team"],
        "without isolation, organization visibility is enough"
    );
    assert_eq!(
        names(member.with_team_isolation(true)).await,
        ["Org, no team", "Org, our team"],
        "with isolation, another team's resources stay hidden"
    );
    assert_eq!(
        names(ResourceAccess::new(owner, true, vec![]).with_team_isolation(true))
            .await
            .len(),
        4,
        "admins see everything"
    );
}

#[tokio::test]
async fn team_worker_cannot_claim_another_teams_execution() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team_a = store
        .create_access_team(org, "Team A", "team-a", Some(user))
        .await
        .unwrap();
    let team_b = store
        .create_access_team(org, "Team B", "team-b", Some(user))
        .await
        .unwrap();
    let (agent_a, version_a) = store
        .create_agent(org, Some(user), &definition("Team A Agent"))
        .await
        .unwrap();
    let (agent_b, version_b) = store
        .create_agent(org, Some(user), &definition("Team B Agent"))
        .await
        .unwrap();
    store
        .set_resource_visibility(org, "agents", agent_a.id, "team", Some(team_a.id))
        .await
        .unwrap();
    store
        .set_resource_visibility(org, "agents", agent_b.id, "team", Some(team_b.id))
        .await
        .unwrap();

    let stored_a = store.get_agent(org, agent_a.id).await.unwrap();
    let stored_b = store.get_agent(org, agent_b.id).await.unwrap();
    assert_eq!(stored_a.visibility, "team");
    assert_eq!(stored_a.owner_team_id, Some(team_a.id));
    assert_eq!(stored_b.visibility, "team");
    assert_eq!(stored_b.owner_team_id, Some(team_b.id));
    assert_ne!(team_a.id, team_b.id);

    let input = serde_json::json!({
        "task": "x", "payload": {},
        "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() }
    });
    let exec_b = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent_b.id,
            agent_version_id: version_b.id,
            agent_name: &agent_b.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: input.clone(),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("team-b-claim"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    let exec_a = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent_a.id,
            agent_version_id: version_a.id,
            agent_name: &agent_a.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input,
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("team-a-claim"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();

    assert_eq!(exec_a.agent_id, agent_a.id);
    assert_eq!(exec_b.agent_id, agent_b.id);
    let after_a = store.get_agent(org, agent_a.id).await.unwrap();
    let after_b = store.get_agent(org, agent_b.id).await.unwrap();
    assert_eq!(after_a.visibility, "team");
    assert_eq!(after_b.visibility, "team");

    // A random team must not claim anything.
    let none = store
        .claim_next_queued(
            org,
            "random-worker",
            &["mock".into()],
            "local",
            &[],
            Some(uuid::Uuid::now_v7()),
            None,
        )
        .await
        .unwrap();
    assert!(none.is_none(), "claim ignored the team predicate");

    // B was queued first but is invisible to Team A.
    let claimed = store
        .claim_next_queued(
            org,
            "team-a-worker",
            &["mock".into()],
            "local",
            &[],
            Some(team_a.id),
            None,
        )
        .await
        .unwrap()
        .expect("Team A execution should be claimable");
    assert_eq!(claimed.id, exec_a.id);

    let next = store
        .claim_next_queued(
            org,
            "team-a-worker",
            &["mock".into()],
            "local",
            &[],
            Some(team_a.id),
            None,
        )
        .await
        .unwrap();
    assert!(next.is_none(), "Team A worker claimed Team B execution");

    // The Team B execution is still queued.
    let still_queued = store.get_execution(org, exec_b.id).await.unwrap();
    assert_eq!(still_queued.status, "queued");
}

#[tokio::test]
async fn agent_spec_triggers_are_reconciled() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let mut first = definition("Trigger Reconciler");
    first.spec.triggers = vec![TriggerSpec::Schedule {
        cron: "*/15 * * * *".into(),
        timezone: None,
        task: Some("first task".into()),
    }];
    let (agent, _) = store.create_agent(org, Some(user), &first).await.unwrap();
    let triggers = store
        .list_triggers(org, Some(agent.id), None, None)
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].config["cron"], "*/15 * * * *");

    let mut second = definition("Trigger Reconciler");
    second.spec.triggers = vec![TriggerSpec::Schedule {
        cron: "*/5 * * * *".into(),
        timezone: None,
        task: Some("five minute task".into()),
    }];
    store
        .add_agent_version(org, agent.id, Some(user), &second)
        .await
        .unwrap();
    let triggers = store
        .list_triggers(org, Some(agent.id), None, None)
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].config["cron"], "*/5 * * * *");
    assert_eq!(triggers[0].config["task"], "five minute task");

    let mut third = definition("Trigger Reconciler");
    third.spec.triggers = vec![];
    store
        .add_agent_version(org, agent.id, Some(user), &third)
        .await
        .unwrap();
    assert!(store
        .list_triggers(org, Some(agent.id), None, None)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_event_appends_get_dense_unique_seq() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Concurrent Events Agent"))
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "concurrent" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();

    const N: i64 = 50;
    let mut tasks = Vec::new();
    for i in 0..N {
        let store = store.clone();
        let execution_id = execution.id;
        tasks.push(tokio::spawn(async move {
            store
                .append_execution_event(
                    org,
                    execution_id,
                    "log",
                    LogLevel::Info,
                    &format!("event {i}"),
                    &serde_json::json!({ "i": i }),
                )
                .await
        }));
    }
    let mut returned = Vec::new();
    for task in tasks {
        let event = task
            .await
            .unwrap()
            .expect("concurrent append must not fail");
        returned.push(event.seq);
    }
    returned.sort_unstable();
    assert_eq!(returned, (1..=N).collect::<Vec<_>>());

    let stored = store
        .list_execution_events(org, execution.id, 0, 1000)
        .await
        .unwrap();
    let seqs: Vec<i64> = stored.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, (1..=N).collect::<Vec<_>>());
}

/// #433: a worker retries an event post whose response was lost. A repeat with the same
/// key returns the stored row; a new key or no key appends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replayed_event_keys_do_not_add_rows() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Replayed Events Agent"))
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "replay" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    let key = uuid::Uuid::now_v7();
    let append = |key: Option<uuid::Uuid>, message: &'static str| {
        let store = store.clone();
        let execution_id = execution.id;
        async move {
            store
                .append_execution_event_once(
                    org,
                    execution_id,
                    key,
                    "log",
                    LogLevel::Info,
                    message,
                    &serde_json::json!({}),
                )
                .await
                .unwrap()
        }
    };

    let (first, inserted) = append(Some(key), "tool call").await;
    assert!(inserted);
    let (again, inserted) = append(Some(key), "tool call").await;
    assert!(!inserted, "a repeat with the same key is not stored again");
    assert_eq!(again.id, first.id);
    assert_eq!(again.seq, first.seq);

    // Parallel repeats of one key still store one row.
    let other = uuid::Uuid::now_v7();
    let tasks: Vec<_> = (0..10)
        .map(|_| tokio::spawn(append(Some(other), "parallel")))
        .collect();
    let mut repeats = Vec::new();
    for task in tasks {
        repeats.push(task.await.unwrap());
    }
    assert_eq!(repeats.iter().filter(|(_, inserted)| *inserted).count(), 1);
    assert!(repeats.iter().all(|(event, _)| event.id == repeats[0].0.id));

    // No key (older workers, platform events) always appends.
    append(None, "keyless").await;
    append(None, "keyless").await;

    let stored = store
        .list_execution_events(org, execution.id, 0, 100)
        .await
        .unwrap();
    let messages: Vec<&str> = stored.iter().map(|event| event.message.as_str()).collect();
    assert_eq!(messages, ["tool call", "parallel", "keyless", "keyless"]);
    let seqs: Vec<i64> = stored.iter().map(|event| event.seq).collect();
    assert_eq!(seqs, [1, 2, 3, 4]);
}

#[tokio::test]
async fn single_execution_launch_tokens_are_revoked_when_execution_is_terminal() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Launch Token Agent"))
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "t", "payload": {} }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    let profile = store
        .create_worker_profile(
            org,
            None,
            "Launch Token Profile",
            "mock",
            "docker",
            "process",
            "orbit-worker",
            "0.1.0",
            "all",
            &[],
            None,
            &serde_json::json!({}),
            &serde_json::json!([]),
            &serde_json::json!({}),
            false,
            false,
            false,
            false,
            &serde_json::json!({}),
        )
        .await
        .unwrap();

    let single = orbit_security::issue_worker_token();
    let single_record = store
        .create_worker_token(org, None, "single", &single.prefix, &single.hash, &[])
        .await
        .unwrap();
    let persistent = orbit_security::issue_worker_token();
    let persistent_record = store
        .create_worker_token(
            org,
            None,
            "persistent",
            &persistent.prefix,
            &persistent.hash,
            &[],
        )
        .await
        .unwrap();
    let single_launch = store
        .create_worker_launch(
            org,
            profile.id,
            "single",
            "docker",
            "img:1",
            Some(single_record.id),
            Some(user),
            true,
        )
        .await
        .unwrap();
    store
        .create_worker_launch(
            org,
            profile.id,
            "persistent",
            "docker",
            "img:1",
            Some(persistent_record.id),
            Some(user),
            false,
        )
        .await
        .unwrap();
    store
        .set_worker_launch_single_execution(single_launch.id, execution.id)
        .await
        .unwrap();

    // Execution still queued: neither token is revoked. (The revoke helper is global, so
    // old terminal launches from earlier test runs may also be returned.)
    assert!(!store
        .revoke_finished_single_execution_tokens()
        .await
        .unwrap()
        .contains(&single_record.id));
    assert!(store
        .find_worker_token_by_hash(&single.hash)
        .await
        .unwrap()
        .is_some());

    store
        .claim_execution(execution.id, "single-worker")
        .await
        .unwrap()
        .expect("execution is queued");
    store
        .mark_execution_running(execution.id, None)
        .await
        .unwrap();
    store
        .finish_execution(
            execution.id,
            ExecutionStatus::Succeeded,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    // The worker may still repeat a report whose answer it did not get.
    assert!(!store
        .revoke_finished_single_execution_tokens()
        .await
        .unwrap()
        .contains(&single_record.id));
    sqlx::query("UPDATE executions SET finished_at = now() - interval '4 minutes' WHERE id = $1")
        .bind(execution.id)
        .execute(store.pool())
        .await
        .unwrap();
    let revoked = store
        .revoke_finished_single_execution_tokens()
        .await
        .unwrap();
    assert!(revoked.contains(&single_record.id));
    assert!(!revoked.contains(&persistent_record.id));
    assert!(store
        .find_worker_token_by_hash(&single.hash)
        .await
        .unwrap()
        .is_none());
    assert!(store
        .find_worker_token_by_hash(&persistent.hash)
        .await
        .unwrap()
        .is_some());
}

async fn launch_profile_fixture(store: &Store, org: uuid::Uuid, name: &str) -> WorkerProfile {
    store
        .create_worker_profile(
            org,
            None,
            name,
            "pi",
            "docker",
            "process",
            "orbit-worker-pi",
            "0.3.0",
            "all",
            &[],
            None,
            &serde_json::json!({}),
            &serde_json::json!([]),
            &serde_json::json!({}),
            false,
            false,
            false,
            false,
            &serde_json::json!({}),
        )
        .await
        .unwrap()
}

async fn new_launch(
    store: &Store,
    org: uuid::Uuid,
    profile: &WorkerProfile,
    single: bool,
) -> orbit_store::WorkerLaunch {
    store
        .create_worker_launch(
            org,
            profile.id,
            &profile.name,
            "docker",
            "img:1",
            None,
            None,
            single,
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn live_launch_lookup_is_exact_beyond_the_newest_hundred() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let target = launch_profile_fixture(&store, org, "Target").await;
    let other = launch_profile_fixture(&store, org, "Other").await;
    let live = new_launch(&store, org, &target, false).await;
    // 150 newer launches of another profile (single-execution, so they may coexist).
    for _ in 0..150 {
        new_launch(&store, org, &other, true).await;
    }
    let found = store
        .find_live_launch_for_profile(org, target.id)
        .await
        .unwrap()
        .expect("live launch found");
    assert_eq!(found.id, live.id);
    // Live launches of both profiles are listed, however many there are.
    let (_, live) = store
        .list_visible_worker_launches(org, None, false, 10, 0)
        .await
        .unwrap();
    assert_eq!(live, 151);
}

#[tokio::test]
async fn unique_index_blocks_second_live_long_lived_launch() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let profile = launch_profile_fixture(&store, org, "Unique").await;
    let first = new_launch(&store, org, &profile, false).await;
    let dup = store
        .create_worker_launch(
            org, profile.id, "Unique", "docker", "img:1", None, None, false,
        )
        .await
        .expect_err("second live long-lived launch must be rejected");
    assert!(dup.is_unique_violation());
    // Single-execution launches may coexist with it.
    new_launch(&store, org, &profile, true).await;
    new_launch(&store, org, &profile, true).await;
    // Once the first is stopped a new long-lived launch is allowed again.
    store
        .update_worker_launch(org, first.id, "stopped", None, None, None, false, true)
        .await
        .unwrap();
    new_launch(&store, org, &profile, false).await;
}

#[tokio::test]
async fn aborted_unclaimed_launch_is_not_live_and_token_is_revoked() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let profile = launch_profile_fixture(&store, org, "Abort").await;
    let token_hash = format!("hash-abort-{}", uuid::Uuid::now_v7());
    let token = store
        .create_worker_token(
            org,
            Some(profile.id),
            "t",
            "pfx",
            &token_hash,
            &["pi".into()],
        )
        .await
        .unwrap();
    let launch = store
        .create_worker_launch(
            org,
            profile.id,
            "Abort",
            "docker",
            "img:1",
            Some(token.id),
            None,
            true,
        )
        .await
        .unwrap();
    // Same sequence the handler runs when claim_execution returns None.
    store.revoke_worker_token(org, token.id).await.unwrap();
    let failed = store
        .update_worker_launch(
            org,
            launch.id,
            "failed",
            None,
            None,
            Some("not queued"),
            false,
            true,
        )
        .await
        .unwrap();
    assert_eq!(failed.status, "failed");
    assert!(failed.stopped_at.is_some());
    let (_, live) = store
        .list_visible_worker_launches(org, None, false, 10, 0)
        .await
        .unwrap();
    assert_eq!(live, 0);
    // Revoking again reports NotFound: the token is already revoked.
    assert!(store.revoke_worker_token(org, token.id).await.is_err());
}

/// Replicas of two releases run side by side during a rollout. Only one updates workers:
/// the one that started last, or another once that one has gone quiet.
#[tokio::test]
async fn one_replica_at_a_time_updates_workers() {
    let Some(store) = test_store().await else {
        return;
    };
    let (old, new) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    assert!(store.lead_worker_updates(old, true).await.unwrap());
    assert!(store.lead_worker_updates(old, false).await.unwrap());
    assert!(store.lead_worker_updates(new, true).await.unwrap());
    assert!(!store.lead_worker_updates(old, false).await.unwrap());
    assert!(store.lead_worker_updates(new, false).await.unwrap());
    sqlx::query(
        "UPDATE platform_settings SET updated_at = now() - interval '6 minutes' \
         WHERE key = 'worker_updates_holder'",
    )
    .execute(store.pool())
    .await
    .unwrap();
    assert!(store.lead_worker_updates(old, false).await.unwrap());
}

#[tokio::test]
async fn the_token_list_leaves_out_revoked_tokens_unless_asked() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let kept = worker_token(&store, org, "kept").await;
    let revoked = worker_token(&store, org, "revoked").await;
    store.revoke_worker_token(org, revoked.id).await.unwrap();
    let ids = |include_revoked| {
        let store = &store;
        async move {
            let tokens = store
                .list_worker_tokens(org, include_revoked)
                .await
                .unwrap();
            tokens.iter().map(|token| token.id).collect::<Vec<_>>()
        }
    };
    assert_eq!(ids(false).await, [kept.id]);
    assert_eq!(ids(true).await, [revoked.id, kept.id]);
}

/// A drain that nobody renews ends by itself, so a rollback leaves no idle worker.
#[tokio::test]
async fn a_drain_ends_when_it_is_not_renewed() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let token = worker_token(&store, org, "drain").await;
    assert!(!token.is_draining());
    assert!(!store.drain_worker_token(token.id).await.unwrap());
    assert!(store.drain_worker_token(token.id).await.unwrap());
    let read = || async { store.get_worker_token(org, token.id).await.unwrap() };
    assert!(read().await.is_draining());
    sqlx::query(
        "UPDATE worker_tokens SET draining_at = now() - interval '6 minutes' WHERE id = $1",
    )
    .bind(token.id)
    .execute(store.pool())
    .await
    .unwrap();
    assert!(!read().await.is_draining());
    assert!(!store.drain_worker_token(token.id).await.unwrap());
}

#[tokio::test]
async fn terminal_launch_cannot_regress_and_error_is_kept() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let profile = launch_profile_fixture(&store, org, "Guard").await;
    let launch = new_launch(&store, org, &profile, false).await;
    store
        .update_worker_launch(
            org,
            launch.id,
            "starting",
            None,
            None,
            Some("warn"),
            false,
            false,
        )
        .await
        .unwrap();
    // The next check cannot tell yet: the error stays.
    let starting = store
        .update_worker_launch(org, launch.id, "starting", None, None, None, false, false)
        .await
        .unwrap();
    assert_eq!(starting.error.as_deref(), Some("warn"));
    // A check that finds the worker running, with nothing to say, ends the error.
    let running = store
        .update_worker_launch(
            org,
            launch.id,
            "running",
            Some("rt"),
            None,
            None,
            true,
            false,
        )
        .await
        .unwrap();
    assert_eq!(running.status, "running");
    assert_eq!(running.error, None);
    // What a check says while it runs is shown until a check no longer says it.
    let hinted = store
        .update_worker_launch(
            org,
            launch.id,
            "running",
            None,
            None,
            Some("restarted earlier"),
            true,
            false,
        )
        .await
        .unwrap();
    assert_eq!(hinted.error.as_deref(), Some("restarted earlier"));
    // Every status check reports running again; the worker started only once.
    let checked = store
        .update_worker_launch(org, launch.id, "running", None, None, None, true, false)
        .await
        .unwrap();
    assert_eq!(checked.error, None);
    assert!(running.started_at.is_some());
    assert_eq!(checked.started_at, running.started_at);
    let stopped = store
        .update_worker_launch(org, launch.id, "stopped", None, None, None, false, true)
        .await
        .unwrap();
    assert_eq!(stopped.status, "stopped");
    // A racing poll refresh reporting running must not revive it.
    let after = store
        .update_worker_launch(org, launch.id, "running", None, None, None, true, false)
        .await
        .unwrap();
    assert_eq!(after.status, "stopped");
    assert_eq!(after.stopped_at, stopped.stopped_at);
    // Idempotent terminal re-write is allowed and keeps the first stop time.
    let again = store
        .update_worker_launch(org, launch.id, "stopped", None, None, None, false, true)
        .await
        .unwrap();
    assert_eq!(again.stopped_at, stopped.stopped_at);
    // Missing launches are still NotFound.
    assert!(store
        .update_worker_launch(
            org,
            uuid::Uuid::now_v7(),
            "running",
            None,
            None,
            None,
            false,
            false
        )
        .await
        .is_err());
}

#[tokio::test]
async fn git_approval_never_survives_rejection_expiry_or_cancellation() {
    use orbit_contracts::proposal::GitProposal;
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("review"))
        .await
        .unwrap();
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(org, None, "review", &issued.prefix, &issued.hash, &[])
        .await
        .unwrap();
    store.claim_execution(execution.id, "review").await.unwrap();
    store
        .bind_execution_worker_token(execution.id, worker.id)
        .await
        .unwrap();
    let running = store
        .mark_execution_running(execution.id, None)
        .await
        .unwrap()
        .unwrap();
    let args = json!({"branch":"orbit/12"});
    let proposal = GitProposal {
        version: 1,
        operation: "repo.push".into(),
        connection_id: uuid::Uuid::now_v7(),
        repository: "acme/app".into(),
        base: "main".into(),
        branch: "orbit/12".into(),
        head: "a".repeat(40),
        tree: "b".repeat(40),
        base_sha: "c".repeat(40),
        paths: vec![],
        dispatched_at: running.started_at.unwrap(),
        arguments_hash: orbit_domain::canonical_checksum(&args),
        policy_hash: "d".repeat(64),
    };
    let action = json!({"capability":"repo.push","connector":"github","connectionId":proposal.connection_id,
        "arguments":args,"argumentsTruncated":false,"proposal":proposal,"proposalDigest":proposal.digest()});
    let legacy = store
        .create_approval(
            org,
            execution.id,
            json!({"capability":"repo.push","connector":"github"}),
            None,
        )
        .await
        .unwrap();
    assert!(store
        .decide_approval(org, legacy.id, "approved", user, None)
        .await
        .is_err());
    store
        .decide_approval(org, legacy.id, "rejected", user, None)
        .await
        .unwrap();
    for reason in ["rejected", "expired", "cancelled"] {
        let pending = store
            .create_approval(
                org,
                execution.id,
                action.clone(),
                Some(chrono::Utc::now() + chrono::Duration::minutes(1)),
            )
            .await
            .unwrap();
        let reconnect = test_store().await.unwrap();
        let resumed = reconnect
            .create_approval(
                org,
                execution.id,
                action.clone(),
                Some(chrono::Utc::now() + chrono::Duration::minutes(2)),
            )
            .await
            .unwrap();
        assert_eq!(resumed.id, pending.id);
        let decision = if reason == "rejected" {
            "rejected"
        } else {
            "approved"
        };
        let decided = store
            .decide_approval(
                org,
                pending.id,
                decision,
                user,
                Some(&proposal.review_comment()),
            )
            .await
            .unwrap();
        if reason == "expired" {
            sqlx::query("UPDATE approvals SET expires_at=now()-interval '1 second' WHERE id=$1")
                .bind(pending.id)
                .execute(store.pool())
                .await
                .unwrap();
        }
        if reason == "cancelled" {
            store
                .request_execution_cancel(org, execution.id)
                .await
                .unwrap();
        }
        assert!(
            store
                .consume_git_approval(&decided, worker.id, &proposal.digest())
                .await
                .is_err(),
            "{reason}"
        );
    }
}

#[tokio::test]
async fn expired_approvals_cannot_be_decided() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Expiry Agent"))
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "x", "payload": {}, "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() } }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("expiry-1"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();

    let expired = store
        .create_approval(
            org,
            execution.id,
            serde_json::json!({ "action": "x" }),
            Some(chrono::Utc::now() - chrono::Duration::seconds(5)),
        )
        .await
        .unwrap();
    let error = store
        .decide_approval(org, expired.id, "approved", user, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("approval expired"), "{error}");
    let stored = store.get_approval(org, expired.id).await.unwrap();
    assert_eq!(stored.status, "expired");
    assert!(stored.decided_by.is_none());

    // A persisted deadline wins over a fresh, longer worker wait after reconnect.
    let overdue = store
        .create_approval(
            org,
            execution.id,
            serde_json::json!({}),
            Some(chrono::Utc::now()),
        )
        .await
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        store.await_approval(org, overdue.id, std::time::Duration::from_secs(60)),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.status, "expired");

    // One read that ends before the deadline leaves the request open: a request may stay
    // open longer than a worker's single read waits (#966).
    let patient = store
        .create_approval(
            org,
            execution.id,
            serde_json::json!({}),
            Some(chrono::Utc::now() + chrono::Duration::seconds(300)),
        )
        .await
        .unwrap();
    let result = store
        .await_approval(org, patient.id, std::time::Duration::from_millis(50))
        .await
        .unwrap();
    assert_eq!(result.status, "pending");
    store
        .decide_approval(org, patient.id, "rejected", user, None)
        .await
        .unwrap();

    // A live approval is still decidable, and pending ones are counted.
    let live = store
        .create_approval(
            org,
            execution.id,
            serde_json::json!({ "action": "y" }),
            Some(chrono::Utc::now() + chrono::Duration::seconds(300)),
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .count_pending_approvals(org, execution.id)
            .await
            .unwrap(),
        1
    );
    let decided = store
        .decide_approval(org, live.id, "approved", user, None)
        .await
        .unwrap();
    assert_eq!(decided.status, "approved");
}

#[tokio::test]
async fn terminal_executions_expire_their_pending_approvals() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Approval Reliability Agent"))
        .await
        .unwrap();
    let input = serde_json::json!({
        "task": "gated",
        "payload": {},
        "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() }
    });
    let make_execution = |key: &'static str| NewExecution {
        org_id: org,
        agent_id: agent.id,
        agent_version_id: version.id,
        agent_name: &agent.name,
        harness_kind: HarnessKind::Mock,
        trigger_source: TriggerSource::Manual,
        placement: "auto",
        trigger_id: None,
        input: input.clone(),
        session_ref: None,
        skills: &[],
        timeout_seconds: 300,
        requested_by: Some(user),
        idempotency_key: Some(key),
        team_run_id: None,
        team_step_index: None,
    };

    // finish_execution expires approvals in the same transaction as the terminal state.
    let running = store
        .create_execution(make_execution("approvals-finished"))
        .await
        .unwrap();
    store
        .claim_execution(running.id, "worker-approvals")
        .await
        .unwrap();
    store
        .mark_execution_running(running.id, None)
        .await
        .unwrap();
    let approval = store
        .create_approval(
            org,
            running.id,
            serde_json::json!({ "action": "x" }),
            Some(chrono::Utc::now() + chrono::Duration::seconds(300)),
        )
        .await
        .unwrap();
    assert!(store
        .finish_execution(
            running.id,
            ExecutionStatus::Succeeded,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        store.get_approval(org, approval.id).await.unwrap().status,
        "expired"
    );
    let error = store
        .decide_approval(org, approval.id, "approved", user, None)
        .await
        .unwrap_err();
    assert!(
        matches!(error, orbit_store::StoreError::Conflict(_)),
        "{error}"
    );
    assert!(store
        .get_approval(org, approval.id)
        .await
        .unwrap()
        .decided_by
        .is_none());

    // A denied call can fail the harness before its next cancellation poll.
    let late = store
        .create_execution(make_execution("late-report"))
        .await
        .unwrap();
    store.claim_execution(late.id, "late-worker").await.unwrap();
    store.mark_execution_running(late.id, None).await.unwrap();
    store.request_execution_cancel(org, late.id).await.unwrap();
    let ended = store
        .finish_execution(late.id, ExecutionStatus::Failed, None, None, None, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ended.status, "cancelled");

    // The user cancel path expires approvals too, even before the worker reports back.
    let queued = store
        .create_execution(make_execution("approvals-cancelled"))
        .await
        .unwrap();
    let approval = store
        .create_approval(
            org,
            queued.id,
            serde_json::json!({ "action": "y" }),
            Some(chrono::Utc::now() + chrono::Duration::seconds(300)),
        )
        .await
        .unwrap();
    let cancelled = store
        .request_execution_cancel(org, queued.id)
        .await
        .unwrap();
    assert_eq!(cancelled.status, "cancelled");
    assert_eq!(
        store.get_approval(org, approval.id).await.unwrap().status,
        "expired"
    );
    assert!(matches!(
        store
            .decide_approval(org, approval.id, "rejected", user, None)
            .await
            .unwrap_err(),
        orbit_store::StoreError::Conflict(_)
    ));
}

/// Pruning takes a database-wide advisory lock and gives up when another caller holds
/// it (that is how replicas avoid working on the same rows). Tests that prune must
/// therefore not overlap, or one of them deletes nothing. Pruning also has no
/// organization, so a test that reads back-dated audit entries of its own holds this
/// lock too while it writes and reads them.
static AUDIT_PRUNE_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn prune_audit_logs_removes_only_rows_older_than_cutoff() {
    let Some(store) = test_store().await else {
        return;
    };
    let _serial = AUDIT_PRUNE_TESTS.lock().await;
    let (org, _) = seed_org(&store).await;
    let append = |action: &'static str| {
        store.append_audit_log(
            org,
            "system",
            None,
            None,
            action,
            None,
            None,
            serde_json::json!({}),
            None,
            None,
        )
    };
    append("test.old").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let cutoff = chrono::Utc::now();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    append("test.recent").await.unwrap();

    // A cutoff in the past (retention window not yet elapsed) removes nothing of ours.
    store
        .prune_audit_logs(chrono::Utc::now() - chrono::Duration::days(365))
        .await
        .unwrap();
    let (rows, _) = store.list_audit_logs(org, 10, None, None).await.unwrap();
    assert_eq!(rows.len(), 2);

    let removed = store.prune_audit_logs(cutoff).await.unwrap();
    assert!(removed >= 1);
    let (rows, _) = store.list_audit_logs(org, 10, None, None).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].action, "test.recent");
}

fn schedule_config(cron: &str, timezone: Option<&str>) -> serde_json::Value {
    serde_json::json!({ "cron": cron, "timezone": timezone })
}

async fn backdate_next_run(store: &Store, trigger_id: uuid::Uuid) {
    sqlx::query("UPDATE triggers SET next_run_at = now() - interval '1 minute' WHERE id = $1")
        .bind(trigger_id)
        .execute(store.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn claimed_schedule_trigger_always_has_next_run() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, _) = store
        .create_agent(org, Some(user), &definition("Claim Atomic"))
        .await
        .unwrap();
    let trigger = store
        .create_trigger(
            org,
            None,
            agent.id,
            "schedule",
            None,
            schedule_config("*/5 * * * *", None),
            true,
        )
        .await
        .unwrap();
    backdate_next_run(&store, trigger.id).await;

    // Simulate a crash: claim, then never fire or reschedule. The claim is global and
    // skips rows another transaction has locked, so a parallel test may be the one that
    // claims this row, and its commit may land a moment later: wait for either outcome.
    let mut after = store.get_trigger(org, trigger.id).await.unwrap();
    for _ in 0..40 {
        let _ = store.claim_due_triggers(1000).await.unwrap();
        after = store.get_trigger(org, trigger.id).await.unwrap();
        if after.last_fired_at.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let pending = store.next_pending_fire(Some(org)).await.unwrap().unwrap();
    assert_eq!(pending.trigger_id, trigger.id);
    assert_eq!(Some(pending.scheduled_at), after.last_fired_at);
    assert!(store.next_pending_fire(Some(org)).await.unwrap().is_none());
    // Dropping the transaction simulates a process crash without committing a result.
    // The rollback is only queued by the drop, and a claim skips the row until it is done.
    drop(pending);
    let mut recovered = None;
    for _ in 0..500 {
        recovered = store.next_pending_fire(Some(org)).await.unwrap();
        if recovered.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let recovered = recovered.expect("the fire waits again after the crash");
    assert_eq!(recovered.agent_id, Some(agent.id));
    store
        .finish_fire(org, trigger.id, Some(recovered), None)
        .await
        .unwrap();
    assert!(store.next_pending_fire(Some(org)).await.unwrap().is_none());
    assert!(after.enabled);
    assert!(after.last_fired_at.is_some(), "trigger was not claimed");
    let next = after.next_run_at.expect("next_run_at must never be NULL");
    assert!(next > chrono::Utc::now());
}

#[tokio::test]
async fn stuck_schedule_triggers_are_repaired() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, _) = store
        .create_agent(org, Some(user), &definition("Stuck Repair"))
        .await
        .unwrap();
    let trigger = store
        .create_trigger(
            org,
            None,
            agent.id,
            "schedule",
            None,
            schedule_config("0 9 * * *", Some("Europe/Amsterdam")),
            true,
        )
        .await
        .unwrap();
    // The pre-fix crash state.
    sqlx::query("UPDATE triggers SET next_run_at = NULL WHERE id = $1")
        .bind(trigger.id)
        .execute(store.pool())
        .await
        .unwrap();

    store.repair_stuck_schedule_triggers().await.unwrap();

    let after = store.get_trigger(org, trigger.id).await.unwrap();
    assert!(after.next_run_at.unwrap() > chrono::Utc::now());
}

#[tokio::test]
async fn enabling_a_schedule_trigger_recomputes_next_run() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, _) = store
        .create_agent(org, Some(user), &definition("Enable Recompute"))
        .await
        .unwrap();
    let trigger = store
        .create_trigger(
            org,
            None,
            agent.id,
            "schedule",
            None,
            schedule_config("0 * * * *", None),
            true,
        )
        .await
        .unwrap();
    store
        .set_trigger_enabled(org, trigger.id, false)
        .await
        .unwrap();
    // Stale (past) value, as left by long disablement.
    backdate_next_run(&store, trigger.id).await;
    let enabled = store
        .set_trigger_enabled(org, trigger.id, true)
        .await
        .unwrap();
    assert!(enabled.next_run_at.unwrap() > chrono::Utc::now());

    // Stuck (NULL) value, as left by the old crash.
    store
        .set_trigger_enabled(org, trigger.id, false)
        .await
        .unwrap();
    sqlx::query("UPDATE triggers SET next_run_at = NULL WHERE id = $1")
        .bind(trigger.id)
        .execute(store.pool())
        .await
        .unwrap();
    let enabled = store
        .set_trigger_enabled(org, trigger.id, true)
        .await
        .unwrap();
    assert!(enabled.next_run_at.unwrap() > chrono::Utc::now());
}

#[tokio::test]
async fn timezone_is_applied_when_scheduling() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, _) = store
        .create_agent(org, Some(user), &definition("Timezone"))
        .await
        .unwrap();
    let utc = store
        .create_trigger(
            org,
            None,
            agent.id,
            "schedule",
            None,
            schedule_config("0 9 * * *", None),
            true,
        )
        .await
        .unwrap();
    let ams = store
        .create_trigger(
            org,
            None,
            agent.id,
            "schedule",
            None,
            schedule_config("0 9 * * *", Some("Europe/Amsterdam")),
            true,
        )
        .await
        .unwrap();
    use chrono::Timelike;
    assert_eq!(utc.next_run_at.unwrap().hour(), 9);
    let ams_hour = ams.next_run_at.unwrap().hour();
    assert!(ams_hour == 8 || ams_hour == 7, "got {ams_hour}");
}

#[tokio::test]
async fn agent_version_sync_keeps_api_triggers_and_stable_ids() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let spec_trigger = |cron: &str| TriggerSpec::Schedule {
        cron: cron.into(),
        timezone: None,
        task: Some("spec task".into()),
    };
    let mut first = definition("Managed Sync");
    first.spec.triggers = vec![spec_trigger("0 * * * *"), spec_trigger("30 * * * *")];
    let (agent, _) = store.create_agent(org, Some(user), &first).await.unwrap();

    let api_trigger = store
        .create_trigger(
            org,
            None,
            agent.id,
            "webhook",
            None,
            serde_json::json!({ "name": "operator" }),
            true,
        )
        .await
        .unwrap();
    let before = store
        .list_triggers(org, Some(agent.id), None, None)
        .await
        .unwrap();
    let unchanged_id = before
        .iter()
        .find(|t| t.config["cron"] == "0 * * * *")
        .unwrap()
        .id;

    // New version: first spec trigger unchanged, second changed.
    let mut second = definition("Managed Sync");
    second.spec.triggers = vec![spec_trigger("0 * * * *"), spec_trigger("45 * * * *")];
    store
        .add_agent_version(org, agent.id, Some(user), &second)
        .await
        .unwrap();

    let after = store
        .list_triggers(org, Some(agent.id), None, None)
        .await
        .unwrap();
    assert_eq!(after.len(), 3);
    assert!(
        after.iter().any(|t| t.id == api_trigger.id),
        "API-created trigger was deleted by sync"
    );
    assert!(
        after.iter().any(|t| t.id == unchanged_id),
        "unchanged spec trigger got a new id"
    );
    assert!(after.iter().any(|t| t.config["cron"] == "45 * * * *"));
    assert!(!after.iter().any(|t| t.config["cron"] == "30 * * * *"));

    // Removing all spec triggers removes only the managed rows.
    let mut third = definition("Managed Sync");
    third.spec.triggers = vec![];
    store
        .add_agent_version(org, agent.id, Some(user), &third)
        .await
        .unwrap();
    let after = store
        .list_triggers(org, Some(agent.id), None, None)
        .await
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, api_trigger.id);
}

// ---------------------------------------------------------------------------
// #144: org-scoped secret resolution (restored, #191)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn secret_resolution_is_org_scoped() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org_a, _) = seed_org(&store).await;
    let (org_b, _) = seed_org(&store).await;
    let reference = format!("connection/{}", uuid::Uuid::now_v7());
    store
        .put_secret(Some(org_a), &reference, &SecretValue::new("a-secret"), "t")
        .await
        .unwrap();
    let own = store
        .get_secret_value_for_org(org_a, &reference)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(own.expose(), "a-secret");
    assert!(store
        .get_secret_value_for_org(org_b, &reference)
        .await
        .unwrap()
        .is_none());
    assert!(store
        .secret_owner(org_b, &reference)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn stale_worker_heartbeats_are_pruned_after_retention() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let worker_id = format!("stale-retention-{}", uuid::Uuid::now_v7());
    store
        .upsert_worker_heartbeat(
            org,
            uuid::Uuid::now_v7(),
            &worker_id,
            &["mock".into()],
            "local",
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE worker_heartbeats SET last_heartbeat_at = now() - interval '25 hours' WHERE worker_id = $1",
    )
    .bind(&worker_id)
    .execute(store.pool())
    .await
    .unwrap();

    assert!(store.delete_stale_worker_heartbeats(24).await.unwrap() >= 1);
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM worker_heartbeats WHERE worker_id = $1")
            .bind(&worker_id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn agent_can_return_to_an_earlier_configuration() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let original = definition("Revert Agent");
    let (agent, v1) = store
        .create_agent(org, Some(user), &original)
        .await
        .expect("create agent");
    assert_eq!(v1.version, 1);

    let mut changed = original.clone();
    changed.spec.autonomy.level = 3;
    let (_, v2) = store
        .add_agent_version(org, agent.id, Some(user), &changed)
        .await
        .expect("version 2");
    assert_eq!(v2.version, 2);

    // Going back to version 1's configuration appends version 3 with the same spec.
    let (agent, v3) = store
        .add_agent_version(org, agent.id, Some(user), &original)
        .await
        .expect("returning to an earlier configuration is a new version");
    assert_eq!(v3.version, 3);
    assert_eq!(agent.current_version, 3);
    assert_eq!(v3.checksum, v1.checksum);
    assert_eq!(v3.spec, v1.spec);

    // Saving what is already current is still refused.
    let err = store
        .add_agent_version(org, agent.id, Some(user), &original)
        .await
        .expect_err("unchanged spec must conflict");
    assert!(matches!(err, orbit_store::StoreError::Conflict(_)));

    // History keeps every version, in order.
    let versions = store.list_agent_versions(org, agent.id).await.unwrap();
    let numbers: Vec<i32> = versions.iter().map(|version| version.version).collect();
    assert_eq!(numbers.len(), 3);
    assert!(numbers.contains(&1) && numbers.contains(&2) && numbers.contains(&3));
}

#[tokio::test]
async fn execution_event_filters_apply_before_limit() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Event Filter Agent"))
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "filters" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();

    for (kind, message, data) in [
        (
            "tool_call",
            "github.issues_list executed",
            serde_json::json!({ "tool": "github_issues_list", "connector": "github", "effect": "read" }),
        ),
        ("output", "final answer", serde_json::json!({})),
        (
            "error",
            "issues.comment failed",
            serde_json::json!({ "capability": "issues.comment", "effect": "write" }),
        ),
        ("log", "routine", serde_json::json!({})),
    ] {
        store
            .append_execution_event(org, execution.id, kind, LogLevel::Info, message, &data)
            .await
            .unwrap();
    }

    let all = store
        .list_execution_events(org, execution.id, 0, 100)
        .await
        .unwrap();
    assert_eq!(all.len(), 4);

    // A limit of one still finds the matching row instead of the first row.
    let tool = store
        .list_execution_events_filtered(
            org,
            execution.id,
            0,
            1,
            &EventFilter {
                kinds: vec!["tool_call".into()],
                tool: Some("GITHUB".into()),
                q: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(tool.len(), 1);
    assert_eq!(tool[0].seq, all[0].seq);

    let query = store
        .list_execution_events_filtered(
            org,
            execution.id,
            0,
            100,
            &EventFilter {
                kinds: Vec::new(),
                tool: None,
                q: Some("FINAL".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(query.len(), 1);
    assert_eq!(query[0].seq, all[1].seq);

    let capability = store
        .list_execution_events_filtered(
            org,
            execution.id,
            0,
            100,
            &EventFilter {
                kinds: vec!["error".into()],
                tool: Some("issues.comment".into()),
                q: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(capability.len(), 1);
    assert_eq!(capability[0].seq, all[2].seq);

    // Literal `%` is not a wildcard in the text match.
    let wildcard = store
        .list_execution_events_filtered(
            org,
            execution.id,
            0,
            100,
            &EventFilter {
                kinds: Vec::new(),
                tool: None,
                q: Some("%".into()),
            },
        )
        .await
        .unwrap();
    assert!(wildcard.is_empty());
}

// ---------------------------------------------------------------------------
// State-transition guards and resource lifecycle (#215, #216, #218.5)
// ---------------------------------------------------------------------------

async fn queued_execution(
    store: &Store,
    org: uuid::Uuid,
    user: uuid::Uuid,
    agent: &orbit_store::Agent,
    version: &orbit_store::AgentVersion,
) -> orbit_store::ExecutionRecord {
    store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({
                "task": "x", "payload": {},
                "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() }
            }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap()
}

/// Two racing status changes must behave as if they ran one after the other: a
/// transition validated against a stale read never lands on top of the other one.
#[tokio::test]
async fn concurrent_agent_status_changes_are_serialized() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    for round in 0..15 {
        let (agent, _) = store
            .create_agent(org, Some(user), &definition(&format!("Race Agent {round}")))
            .await
            .unwrap();
        store
            .set_agent_status(org, agent.id, AgentStatus::Active)
            .await
            .unwrap();
        // From `active`, pause and archive are both legal, and pausing an archived
        // agent is not: so if only one of them wins, it decides the final status.
        let (archive, pause) = tokio::join!(
            store.set_agent_status(org, agent.id, AgentStatus::Archived),
            store.set_agent_status(org, agent.id, AgentStatus::Paused),
        );
        let final_status = store.get_agent(org, agent.id).await.unwrap().status;
        for error in [&archive, &pause]
            .into_iter()
            .filter_map(|r| r.as_ref().err())
        {
            assert!(
                matches!(
                    error,
                    orbit_store::StoreError::Conflict(_) | orbit_store::StoreError::Invalid(_)
                ),
                "round {round}: {error:?}"
            );
        }
        match (archive.is_ok(), pause.is_ok()) {
            // Paused first, then archived: the only serial order in which both succeed.
            (true, true) => assert_eq!(final_status, "archived", "round {round}"),
            (true, false) => assert_eq!(final_status, "archived", "round {round}"),
            (false, true) => assert_eq!(final_status, "paused", "round {round}"),
            (false, false) => panic!("round {round}: both transitions were refused"),
        }
    }
}

/// ADR 0013: archiving is reversible. Activating an archived agent restores it.
#[tokio::test]
async fn archived_agent_can_be_restored() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, _) = store
        .create_agent(org, Some(user), &definition("Restore Agent"))
        .await
        .unwrap();
    let archived = store
        .set_agent_status(org, agent.id, AgentStatus::Archived)
        .await
        .unwrap();
    assert_eq!(archived.status, "archived");
    assert!(archived.archived_at.is_some());

    let restored = store
        .set_agent_status(org, agent.id, AgentStatus::Active)
        .await
        .unwrap();
    assert_eq!(restored.status, "active");
    assert!(restored.archived_at.is_none(), "restore clears archived_at");

    // Pausing is still only possible from active.
    store
        .set_agent_status(org, agent.id, AgentStatus::Archived)
        .await
        .unwrap();
    assert!(matches!(
        store
            .set_agent_status(org, agent.id, AgentStatus::Paused)
            .await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
}

/// The two halves of a team step start: insert the execution, then the step row.
async fn insert_step(
    store: &Store,
    org: uuid::Uuid,
    user: uuid::Uuid,
    agent: &orbit_store::Agent,
    version_id: uuid::Uuid,
    run_id: uuid::Uuid,
    key: &str,
) -> (orbit_store::TeamStep, orbit_store::ExecutionRecord) {
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version_id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "t" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some(key),
            team_run_id: Some(run_id),
            team_step_index: Some(1),
        })
        .await
        .unwrap();
    let step = store
        .create_team_step(
            run_id,
            org,
            1,
            "step",
            agent.id,
            version_id,
            &[],
            &serde_json::json!({}),
            Some(execution.id),
        )
        .await
        .unwrap();
    (step, execution)
}

/// #610: a parked step is decided once, only on a live run, and fails by itself when
/// nobody decides. Migration 0109 lets a step say that a person chose its outcome.
#[tokio::test]
async fn a_parked_step_is_decided_once_and_expires_only_after_its_wait() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Parked Step Agent"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(
            org,
            "Parked Step Team",
            "",
            &serde_json::json!({}),
            Some(user),
        )
        .await
        .unwrap();
    let parked = |key: &'static str| {
        let (store, agent) = (store.clone(), agent.clone());
        async move {
            let run = store
                .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
                .await
                .unwrap();
            let (step, _) = insert_step(&store, org, user, &agent, version.id, run.id, key).await;
            let step = store
                .finish_team_step_with_outcome(
                    step.id,
                    "needs_attention",
                    None,
                    Some("no outcome"),
                    None,
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(step.status, "needs_attention");
            assert_eq!(step.error.as_deref(), Some("no outcome"));
            assert!(step.finished_at.is_some());
            (run.id, step)
        }
    };

    // Chosen: succeeded with the label, said to be a person's, the reason cleared.
    let (run, step) = parked("parked-1").await;
    let other_org = seed_org(&store).await.0;
    assert!(store
        .decide_parked_team_step(other_org, run, step.id, Some("pass"))
        .await
        .unwrap()
        .is_none());
    let (other_run, _) = parked("parked-1b").await;
    assert!(store
        .decide_parked_team_step(org, other_run, step.id, Some("pass"))
        .await
        .unwrap()
        .is_none());
    let chosen = store
        .decide_parked_team_step(org, run, step.id, Some("pass"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(chosen.status, "succeeded");
    assert_eq!(chosen.outcome.as_deref(), Some("pass"));
    assert_eq!(chosen.reported_via.as_deref(), Some("operator"));
    assert_eq!(chosen.error, None);
    // Decided once: neither decision lands again.
    for again in [Some("fail"), None] {
        assert!(store
            .decide_parked_team_step(org, run, step.id, again)
            .await
            .unwrap()
            .is_none());
    }

    // Run again: the parked step is replaced and keeps why it was parked.
    let (run, step) = parked("parked-2").await;
    let retried = store
        .decide_parked_team_step(org, run, step.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retried.status, "retried");
    assert_eq!(retried.outcome, None);
    assert_eq!(retried.reported_via, None);

    // The wait: nothing expires before it is over, and then only the parked step.
    let (run, step) = parked("parked-3").await;
    assert_eq!(store.expire_parked_team_steps(run, 24).await.unwrap(), 0);
    sqlx::query("UPDATE team_steps SET finished_at = now() - interval '25 hours' WHERE id = $1")
        .bind(step.id)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(
        store.expire_parked_team_steps(other_run, 24).await.unwrap(),
        0
    );
    assert_eq!(store.expire_parked_team_steps(run, 24).await.unwrap(), 1);
    assert_eq!(store.expire_parked_team_steps(run, 24).await.unwrap(), 0);
    let expired = store.list_team_steps(run).await.unwrap().remove(0);
    assert_eq!(expired.status, "failed");
    assert!(expired
        .error
        .as_deref()
        .unwrap()
        .starts_with("no outcome (nobody decided"));
    assert!(store
        .decide_parked_team_step(org, run, step.id, Some("pass"))
        .await
        .unwrap()
        .is_none());

    // A run that ended takes no decision, and its parked step keeps its reason.
    let (run, step) = parked("parked-4").await;
    sqlx::query("UPDATE team_runs SET status = 'cancelled', finished_at = now() WHERE id = $1")
        .bind(run)
        .execute(store.pool())
        .await
        .unwrap();
    assert!(store
        .decide_parked_team_step(org, run, step.id, Some("pass"))
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        store
            .close_running_team_steps(run, "cancelled", Some("cancelled by operator"))
            .await
            .unwrap(),
        1
    );
    let closed = store.list_team_steps(run).await.unwrap().remove(0);
    assert_eq!(closed.status, "cancelled");
    assert_eq!(closed.error.as_deref(), Some("no outcome"));
}

/// #610: the object a step hands on is stored with its label by the same statement, a
/// repeated call must repeat it, and the store keeps only a small object beside a
/// report.
#[tokio::test]
async fn the_data_of_a_step_report_is_stored_with_its_label_or_not_at_all() {
    use orbit_store::agent_teams::StepReportWrite;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Step Data Agent"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(
            org,
            "Step Data Team",
            "",
            &serde_json::json!({}),
            Some(user),
        )
        .await
        .unwrap();
    let run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    let running = |run: uuid::Uuid, key: &'static str| {
        let (store, agent) = (store.clone(), agent.clone());
        async move {
            let (step, execution) =
                insert_step(&store, org, user, &agent, version.id, run, key).await;
            store
                .claim_execution(execution.id, "worker-a")
                .await
                .unwrap()
                .unwrap();
            store
                .mark_execution_running(execution.id, None)
                .await
                .unwrap()
                .unwrap();
            (step, execution)
        }
    };
    let data = serde_json::json!({ "issue": 7, "files": ["a.rs"] });
    let other = serde_json::json!({ "issue": 8 });

    let (step, execution) = running(run.id, "data-1").await;
    assert_eq!(
        store
            .report_team_step_outcome(execution.id, "pass", "c1", Some(&data))
            .await
            .unwrap(),
        StepReportWrite::Recorded
    );
    // The same call again, whole: recognised. The same call id with other data, or
    // without it, is not the same call: the first report stands.
    assert_eq!(
        store
            .report_team_step_outcome(execution.id, "pass", "c1", Some(&data))
            .await
            .unwrap(),
        StepReportWrite::Repeated
    );
    for changed in [Some(&other), None] {
        assert_eq!(
            store
                .report_team_step_outcome(execution.id, "pass", "c1", changed)
                .await
                .unwrap(),
            StepReportWrite::Already("pass".into())
        );
    }
    let kept = store
        .team_step_by_execution(execution.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept.id, step.id);
    assert_eq!(kept.reported_data, Some(data.clone()));
    // Settling keeps it.
    let settled = store
        .finish_team_step_with_outcome(step.id, "succeeded", None, None, Some("pass"), Some("tool"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settled.reported_data, Some(data.clone()));

    // A report that is not stored stores no data either.
    let stopped = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    let (step, execution) = running(stopped.id, "data-2").await;
    sqlx::query("UPDATE executions SET cancel_requested = true WHERE id = $1")
        .bind(execution.id)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(
        store
            .report_team_step_outcome(execution.id, "pass", "c1", Some(&data))
            .await
            .unwrap(),
        StepReportWrite::NotRunning
    );
    let kept = store
        .team_step_by_execution(execution.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((kept.reported_outcome, kept.reported_data), (None, None));

    // The store's own backstop: data only beside a report, only an object, only small.
    for (label, value) in [
        (None, serde_json::json!({ "issue": 7 })),
        (Some("pass"), serde_json::json!(["a"])),
        (
            Some("pass"),
            serde_json::json!({ "notes": "n".repeat(20_000) }),
        ),
    ] {
        let refused = sqlx::query(
            "UPDATE team_steps SET reported_outcome = $2, reported_call_id = $2, reported_at = CASE WHEN $2::text IS NULL THEN NULL ELSE now() END, reported_data = $3 WHERE id = $1",
        )
        .bind(step.id)
        .bind(label)
        .bind(&value)
        .execute(store.pool())
        .await
        .unwrap_err();
        assert!(
            refused.to_string().contains("team_steps_reported_data"),
            "{label:?}: {refused}"
        );
    }
}

/// #610: the outcome a running step reports is stored once, by one statement, and only
/// while the step and its execution are running and nobody asked for a stop.
#[tokio::test]
async fn a_step_outcome_report_is_stored_once_and_only_while_running() {
    use orbit_store::agent_teams::StepReportWrite;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Outcome Report Agent"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(
            org,
            "Outcome Report Team",
            "",
            &serde_json::json!({}),
            Some(user),
        )
        .await
        .unwrap();
    let run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    let report = |execution: uuid::Uuid, outcome: &'static str, call: &'static str| {
        let store = store.clone();
        async move {
            store
                .report_team_step_outcome(execution, outcome, call, None)
                .await
                .unwrap()
        }
    };
    let stored = |step: uuid::Uuid| {
        let store = store.clone();
        async move {
            sqlx::query_as::<_, (Option<String>, Option<String>, bool)>(
                "SELECT reported_outcome, reported_call_id, reported_at IS NOT NULL FROM team_steps WHERE id = $1",
            )
            .bind(step)
            .fetch_one(store.pool())
            .await
            .unwrap()
        }
    };

    // No step belongs to this execution.
    assert_eq!(
        report(uuid::Uuid::now_v7(), "pass", "c1").await,
        StepReportWrite::NotAStep
    );

    // Queued and dispatched are not running: nothing is stored.
    let (step, execution) =
        insert_step(&store, org, user, &agent, version.id, run.id, "report-1").await;
    assert_eq!(
        report(execution.id, "pass", "c1").await,
        StepReportWrite::NotRunning
    );
    store
        .claim_execution(execution.id, "worker-a")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        report(execution.id, "pass", "c1").await,
        StepReportWrite::NotRunning
    );
    assert_eq!(stored(step.id).await, (None, None, false));

    // Running: the first call is stored, the same call repeats, any other is told
    // what stands.
    store
        .mark_execution_running(execution.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        report(execution.id, "pass", "c1").await,
        StepReportWrite::Recorded
    );
    assert_eq!(
        report(execution.id, "pass", "c1").await,
        StepReportWrite::Repeated
    );
    for (outcome, call) in [("fail", "c2"), ("fail", "c1"), ("pass", "c2")] {
        assert_eq!(
            report(execution.id, outcome, call).await,
            StepReportWrite::Already("pass".into())
        );
    }
    assert_eq!(
        stored(step.id).await,
        (Some("pass".into()), Some("c1".into()), true)
    );
    // Settling records how the outcome was obtained and keeps the report.
    let settled = store
        .finish_team_step_with_outcome(step.id, "succeeded", None, None, Some("pass"), Some("tool"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settled.outcome.as_deref(), Some("pass"));
    assert_eq!(settled.reported_via.as_deref(), Some("tool"));
    assert_eq!(settled.reported_outcome.as_deref(), Some("pass"));
    // The step is over: the same call is still recognised, a new one stores nothing.
    assert_eq!(
        report(execution.id, "pass", "c1").await,
        StepReportWrite::Repeated
    );
    assert_eq!(
        report(execution.id, "fail", "c9").await,
        StepReportWrite::Already("pass".into())
    );

    // Asked to stop while running: nothing is stored.
    let cancelled_run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    let (step, execution) = insert_step(
        &store,
        org,
        user,
        &agent,
        version.id,
        cancelled_run.id,
        "report-2",
    )
    .await;
    store
        .claim_execution(execution.id, "worker-a")
        .await
        .unwrap()
        .unwrap();
    store
        .mark_execution_running(execution.id, None)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE executions SET cancel_requested = true WHERE id = $1")
        .bind(execution.id)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(
        report(execution.id, "pass", "c1").await,
        StepReportWrite::NotRunning
    );
    assert_eq!(stored(step.id).await, (None, None, false));

    // The execution ended before the step was settled: nothing is stored.
    let ended_run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    let (step, execution) = insert_step(
        &store,
        org,
        user,
        &agent,
        version.id,
        ended_run.id,
        "report-3",
    )
    .await;
    store
        .claim_execution(execution.id, "worker-a")
        .await
        .unwrap()
        .unwrap();
    store
        .mark_execution_running(execution.id, None)
        .await
        .unwrap()
        .unwrap();
    store
        .finish_execution(
            execution.id,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&serde_json::json!({ "text": "done" })),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        report(execution.id, "pass", "c1").await,
        StepReportWrite::NotRunning
    );
    assert_eq!(stored(step.id).await, (None, None, false));

    // The constraints: a report is whole or absent, and `reported_via` is one of the
    // three known ways (`operator` since migration 0109, see the parked-step test).
    for statement in [
        "UPDATE team_steps SET reported_outcome = 'pass' WHERE id = $1",
        "UPDATE team_steps SET reported_call_id = 'c1', reported_at = now() WHERE id = $1",
        "UPDATE team_steps SET reported_via = 'guess' WHERE id = $1",
    ] {
        let refused = sqlx::query(statement)
            .bind(step.id)
            .execute(store.pool())
            .await;
        assert!(refused.is_err(), "{statement}");
    }
}

/// #393: a cancel and a step start can interleave either way. The step start checks its
/// run after creating its execution, and the cancel sweeps again after marking the run, so
/// no execution of a cancelled run is left live whichever side moves first.
#[tokio::test]
async fn a_step_started_during_a_cancel_never_keeps_running() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Cancel Race Agent"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(
            org,
            "Cancel Race Team",
            "",
            &serde_json::json!({}),
            Some(user),
        )
        .await
        .unwrap();
    // 1. The cancel marks the run before the step start checks it. The cancel's first
    //    sweep ran before the insert and the second sweep is left out here: the step
    //    start's own check must stop the execution. A claimed one is asked to stop.
    let run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    assert!(store
        .request_team_run_cancel(org, run.id)
        .await
        .unwrap()
        .is_empty());
    let (step, execution) =
        insert_step(&store, org, user, &agent, version.id, run.id, "race-1").await;
    store
        .finish_team_run(run.id, "cancelled", None, Some("cancelled by operator"))
        .await
        .unwrap()
        .unwrap();
    store
        .claim_execution(execution.id, "worker-a")
        .await
        .unwrap()
        .unwrap();
    let settled = store
        .settle_step_of_ended_run(org, run.id, step.id, execution.id)
        .await
        .unwrap()
        .expect("the run ended, so the step is settled");
    assert_eq!(settled.step.unwrap().status, "cancelled");
    let flagged = settled.execution.expect("claimed execution asked to stop");
    assert_eq!(flagged.status, "dispatched");
    assert!(store.is_cancel_requested(execution.id).await.unwrap());
    // Settling again changes nothing more.
    assert!(store
        .settle_step_of_ended_run(org, run.id, step.id, execution.id)
        .await
        .unwrap()
        .unwrap()
        .execution
        .is_none());

    // 2. The step start checks while the run is still running (after the cancel's first
    //    sweep missed it); the cancel then marks the run, and its second sweep stops it.
    let run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    assert!(store
        .request_team_run_cancel(org, run.id)
        .await
        .unwrap()
        .is_empty());
    let (step, execution) =
        insert_step(&store, org, user, &agent, version.id, run.id, "race-2").await;
    assert!(store
        .settle_step_of_ended_run(org, run.id, step.id, execution.id)
        .await
        .unwrap()
        .is_none());
    store
        .finish_team_run(run.id, "cancelled", None, Some("cancelled by operator"))
        .await
        .unwrap()
        .unwrap();
    assert!(
        store.team_run_has_live_executions(run.id).await.unwrap(),
        "without the second sweep the execution would keep running"
    );
    let late = store.request_team_run_cancel(org, run.id).await.unwrap();
    assert_eq!(
        late.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![execution.id]
    );
    assert!(!store.team_run_has_live_executions(run.id).await.unwrap());
    assert_eq!(
        store.get_execution(org, execution.id).await.unwrap().status,
        "cancelled"
    );

    // 3. Deleting the team marks its running runs first; a step start that races it sees
    //    the run ended and stops its own (queued) execution.
    let run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    let (step, execution) =
        insert_step(&store, org, user, &agent, version.id, run.id, "race-3").await;
    assert_eq!(
        store
            .cancel_running_team_runs(org, team.id, "team deleted")
            .await
            .unwrap(),
        1
    );
    let settled = store
        .settle_step_of_ended_run(org, run.id, step.id, execution.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settled.execution.unwrap().status, "cancelled");
    assert_eq!(
        store.get_team_run(org, run.id).await.unwrap().status,
        "cancelled"
    );
}

#[tokio::test]
async fn terminal_team_run_cannot_be_overwritten_and_lease_release_needs_the_token() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "Guard Team", "", &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    let run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();

    // Lease: a stale holder cannot clear the lease a newer holder took over.
    let (_, first) = store
        .claim_team_run_advance(run.id, 60)
        .await
        .unwrap()
        .expect("first claim");
    assert!(store
        .claim_team_run_advance(run.id, 60)
        .await
        .unwrap()
        .is_none());
    sqlx::query(
        "UPDATE team_runs SET advance_claimed_at = now() - interval '10 minutes' WHERE id = $1",
    )
    .bind(run.id)
    .execute(store.pool())
    .await
    .unwrap();
    let (_, second) = store
        .claim_team_run_advance(run.id, 60)
        .await
        .unwrap()
        .expect("expired lease can be taken over");
    assert!(!store.release_team_run_advance(run.id, first).await.unwrap());
    assert!(
        store
            .claim_team_run_advance(run.id, 60)
            .await
            .unwrap()
            .is_none(),
        "the new holder's lease must survive the stale release"
    );
    assert!(store
        .release_team_run_advance(run.id, second)
        .await
        .unwrap());

    // A run that ends closes its running steps (#431).
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Guard Step Agent"))
        .await
        .unwrap();
    store
        .create_team_step(
            run.id,
            org,
            0,
            "first",
            agent.id,
            version.id,
            &[],
            &serde_json::json!({}),
            None,
        )
        .await
        .unwrap();

    // Terminal runs are never overwritten.
    store
        .finish_team_run(run.id, "failed", None, Some("boom"))
        .await
        .unwrap();
    let steps = store.list_team_steps(run.id).await.unwrap();
    assert_eq!(steps[0].status, "cancelled");
    assert_eq!(
        steps[0].error.as_deref(),
        Some("stopped because the run ended")
    );
    assert!(steps[0].finished_at.is_some());
    let again = store
        .finish_team_run(run.id, "succeeded", None, None)
        .await
        .unwrap();
    assert!(again.is_none(), "an ended run keeps its outcome");
    let stored = store.get_team_run(org, run.id).await.unwrap();
    assert_eq!(stored.status, "failed");
    assert_eq!(stored.error.as_deref(), Some("boom"));
}

#[tokio::test]
async fn live_worker_launch_cannot_be_archived() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let profile = launch_profile_fixture(&store, org, "Archive Guard").await;
    let launch = new_launch(&store, org, &profile, false).await;
    let err = store
        .archive_worker_launch(org, launch.id)
        .await
        .expect_err("live launch must not be archived");
    assert!(matches!(err, orbit_store::StoreError::Conflict(_)));
    assert!(store
        .find_live_launch_for_profile(org, profile.id)
        .await
        .unwrap()
        .is_some());
    let err = store
        .archive_worker_launch(org, uuid::Uuid::now_v7())
        .await
        .expect_err("unknown launch");
    assert!(matches!(err, orbit_store::StoreError::NotFound(_)));

    store
        .update_worker_launch(org, launch.id, "stopped", None, None, None, false, true)
        .await
        .unwrap();
    let archived = store.archive_worker_launch(org, launch.id).await.unwrap();
    assert!(archived.archived_at.is_some());

    // Restoring puts it back in the history without reading as a new state change.
    let restored = store.unarchive_worker_launch(org, launch.id).await.unwrap();
    assert!(restored.archived_at.is_none());
    assert_eq!(restored.status, "stopped");
    assert_eq!(restored.updated_at, archived.updated_at);
    let err = store
        .unarchive_worker_launch(org, uuid::Uuid::now_v7())
        .await
        .expect_err("unknown launch");
    assert!(matches!(err, orbit_store::StoreError::NotFound(_)));

    // Retention archives an old launch, but not one that a person took back out.
    let old = new_launch(&store, org, &profile, false).await;
    store
        .update_worker_launch(org, old.id, "stopped", None, None, None, false, true)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE worker_launches SET stopped_at = now() - interval '900 days' WHERE org_id = $1",
    )
    .bind(org)
    .execute(store.pool())
    .await
    .unwrap();
    store
        .archive_worker_launches_before(chrono::Utc::now() - chrono::Duration::days(800))
        .await
        .unwrap();
    for (id, archived) in [(launch.id, false), (old.id, true)] {
        let launch = store.get_worker_launch(org, id).await.unwrap();
        assert_eq!(launch.archived_at.is_some(), archived);
    }
}

#[tokio::test]
async fn launch_claim_binds_the_worker_token_atomically() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Bind Agent"))
        .await
        .unwrap();
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    let profile = launch_profile_fixture(&store, org, "Bind").await;
    let token = store
        .create_worker_token(
            org,
            Some(profile.id),
            "t",
            "pfx",
            &format!("hash-bind-{}", uuid::Uuid::now_v7()),
            &["mock".into()],
        )
        .await
        .unwrap();
    let claimed = store
        .claim_execution_for_launch(execution.id, "worker-x", token.id)
        .await
        .unwrap()
        .expect("queued execution is claimable");
    assert_eq!(claimed.status, "dispatched");
    assert_eq!(
        store
            .get_execution_with_worker_token(execution.id)
            .await
            .unwrap()
            .1,
        Some(token.id)
    );
    assert!(store
        .claim_execution_for_launch(execution.id, "worker-y", token.id)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn worker_cancel_poll_reads_only_the_bound_token_row() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (other_org, _) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Cancel Poll Agent"))
        .await
        .unwrap();
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    let profile = launch_profile_fixture(&store, org, "CancelPoll").await;
    let mut tokens = Vec::new();
    for name in ["a", "b"] {
        tokens.push(
            store
                .create_worker_token(
                    org,
                    Some(profile.id),
                    name,
                    "pfx",
                    &format!("hash-cancel-{name}-{}", uuid::Uuid::now_v7()),
                    &["mock".into()],
                )
                .await
                .unwrap(),
        );
    }
    let (bound, other) = (&tokens[0], &tokens[1]);
    // Unclaimed: no token is bound yet, so the fast path finds nothing.
    assert_eq!(
        store
            .cancel_requested_for_worker_token(org, execution.id, bound.id)
            .await
            .unwrap(),
        None
    );
    store
        .claim_execution_for_launch(execution.id, "worker-x", bound.id)
        .await
        .unwrap()
        .expect("claimable");
    assert_eq!(
        store
            .cancel_requested_for_worker_token(org, execution.id, bound.id)
            .await
            .unwrap(),
        Some(false)
    );
    store
        .request_execution_cancel(org, execution.id)
        .await
        .unwrap();
    assert_eq!(
        store
            .cancel_requested_for_worker_token(org, execution.id, bound.id)
            .await
            .unwrap(),
        Some(true)
    );
    // Another token or another org never reads the row.
    assert_eq!(
        store
            .cancel_requested_for_worker_token(org, execution.id, other.id)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .cancel_requested_for_worker_token(other_org, execution.id, bound.id)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn deleting_an_access_team_is_blocked_while_it_owns_resources() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_access_team(org, "Doomed", "doomed", Some(user))
        .await
        .unwrap();
    let (agent, _) = store
        .create_agent(org, Some(user), &definition("Team Owned Agent"))
        .await
        .unwrap();
    // Whatever the visibility: the owning team also decides who sees a private resource
    // (its lead) and, with team isolation, one that the organization may see.
    for visibility in ["team", "private", "org"] {
        store
            .set_resource_visibility(org, "agents", agent.id, visibility, Some(team.id))
            .await
            .unwrap();
        match store.delete_access_team(org, team.id).await {
            Err(orbit_store::StoreError::Conflict(message)) => {
                assert!(message.contains("1 agents"), "{visibility}: {message}")
            }
            other => panic!("{visibility}: expected conflict, got {other:?}"),
        }
        assert!(store.get_access_team(org, team.id).await.is_ok());
    }

    // Once the resource has another owner the team can go.
    store
        .set_resource_visibility(org, "agents", agent.id, "org", None)
        .await
        .unwrap();
    store.delete_access_team(org, team.id).await.unwrap();
    assert!(store.get_access_team(org, team.id).await.is_err());
}

#[tokio::test]
async fn hard_deleting_an_agent_removes_its_history_but_not_team_run_history() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;

    // Agent with executions (+ output webhook secret): hard delete works as documented.
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Hard Delete Agent"))
        .await
        .unwrap();
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    // A queued execution is still active: the delete waits until it settles.
    assert!(matches!(
        store.check_delete_agent(org, agent.id).await,
        Err(orbit_store::StoreError::InUse { .. })
    ));
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(execution.id)
        .execute(store.pool())
        .await
        .unwrap();
    let secret_ref = format!("output/{}", uuid::Uuid::now_v7());
    store
        .put_secret(
            Some(org),
            &secret_ref,
            &SecretValue::new("https://hook.example/x"),
            "t",
        )
        .await
        .unwrap();
    store
        .create_output(
            org,
            &format!("agent-output-{}", uuid::Uuid::now_v7()),
            "webhook",
            &[agent.id],
            None,
            &["succeeded".to_string()],
            &secret_ref,
            None,
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    // An organization-wide output has no targets either, and is not this agent's.
    let wide_ref = format!("output/{}", uuid::Uuid::now_v7());
    store
        .put_secret(
            Some(org),
            &wide_ref,
            &SecretValue::new("https://hook.example/all"),
            "t",
        )
        .await
        .unwrap();
    let wide = store
        .create_output(
            org,
            &format!("org-output-{}", uuid::Uuid::now_v7()),
            "webhook",
            &[],
            None,
            &["succeeded".to_string()],
            &wide_ref,
            None,
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    store.check_delete_agent(org, agent.id).await.unwrap();
    store.delete_agent(org, agent.id).await.unwrap();
    assert!(store.get_agent(org, agent.id).await.is_err());
    assert!(store.get_execution(org, execution.id).await.is_err());
    assert!(store.get_secret_value(&secret_ref).await.unwrap().is_none());
    assert!(store.get_output(org, wide.id).await.is_ok());
    assert!(store.get_secret_value(&wide_ref).await.unwrap().is_some());

    // Agent referenced by a team run step: refused with a clear conflict, nothing deleted.
    let (blocked, blocked_version) = store
        .create_agent(org, Some(user), &definition("Team Step Agent"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(org, "Step Team", "", &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    let run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    store
        .create_team_step(
            run.id,
            org,
            0,
            "s",
            blocked.id,
            blocked_version.id,
            &[],
            &serde_json::json!({}),
            None,
        )
        .await
        .unwrap();
    let err = store
        .delete_agent(org, blocked.id)
        .await
        .expect_err("team step history blocks the delete");
    match err {
        orbit_store::StoreError::Conflict(message) => {
            assert!(message.contains("team runs"), "{message}")
        }
        other => panic!("expected conflict, got {other:?}"),
    }
    assert!(store.get_agent(org, blocked.id).await.is_ok());
}

#[tokio::test]
async fn output_webhook_secret_is_removed_with_its_output_and_on_replacement() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let first = format!("output/{}", uuid::Uuid::now_v7());
    let second = format!("output/{}", uuid::Uuid::now_v7());
    for reference in [&first, &second] {
        store
            .put_secret(
                Some(org),
                reference,
                &SecretValue::new("https://hook.example/y"),
                "t",
            )
            .await
            .unwrap();
    }
    let output = store
        .create_output(
            org,
            &format!("secret-output-{}", uuid::Uuid::now_v7()),
            "webhook",
            &[],
            None,
            &["succeeded".to_string()],
            &first,
            None,
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    store
        .update_output(
            org,
            output.id,
            &output.name,
            "webhook",
            &[],
            None,
            &["succeeded".to_string()],
            Some(&second),
            None,
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    assert!(store.get_secret_value(&first).await.unwrap().is_none());
    assert!(store.get_secret_value(&second).await.unwrap().is_some());
    store.delete_output(org, output.id).await.unwrap();
    assert!(store.get_secret_value(&second).await.unwrap().is_none());
}

#[tokio::test]
async fn org_level_worker_profile_does_not_claim_team_private_executions() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_access_team(org, "Claim Team", "claim-team", Some(user))
        .await
        .unwrap();
    let (private_agent, private_version) = store
        .create_agent(org, Some(user), &definition("Claim Private Agent"))
        .await
        .unwrap();
    store
        .set_resource_visibility(org, "agents", private_agent.id, "team", Some(team.id))
        .await
        .unwrap();
    let private_exec = queued_execution(&store, org, user, &private_agent, &private_version).await;

    let none = store
        .claim_next_queued_for_profile(
            org,
            "org-profile-worker",
            &["mock".into()],
            "local",
            &[],
            None,
            None,
        )
        .await
        .unwrap();
    assert!(
        none.is_none(),
        "org-level profile claimed a team-private run"
    );
    assert_eq!(
        store
            .get_execution(org, private_exec.id)
            .await
            .unwrap()
            .status,
        "queued"
    );

    // An org-visible agent is claimable by the org-level profile.
    let (open_agent, open_version) = store
        .create_agent(org, Some(user), &definition("Claim Open Agent"))
        .await
        .unwrap();
    store
        .set_resource_visibility(org, "agents", open_agent.id, "org", None)
        .await
        .unwrap();
    let open_exec = queued_execution(&store, org, user, &open_agent, &open_version).await;
    let claimed = store
        .claim_next_queued_for_profile(
            org,
            "org-profile-worker",
            &["mock".into()],
            "local",
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .expect("org-visible execution is claimable");
    assert_eq!(claimed.id, open_exec.id);

    // The owning team's profile still claims the team-private one.
    let claimed = store
        .claim_next_queued_for_profile(
            org,
            "team-profile-worker",
            &["mock".into()],
            "local",
            &[],
            Some(team.id),
            None,
        )
        .await
        .unwrap()
        .expect("team profile claims its own team's execution");
    assert_eq!(claimed.id, private_exec.id);
}

#[tokio::test]
async fn team_members_must_belong_to_the_teams_org() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (other_org, other_user) = seed_org(&store).await;
    let team = store
        .create_access_team(org, "Members", "members", Some(user))
        .await
        .unwrap();
    store
        .upsert_team_member(team.id, user, "lead")
        .await
        .unwrap();
    let err = store
        .upsert_team_member(team.id, other_user, "member")
        .await
        .expect_err("cross-org user must be refused");
    assert!(matches!(err, orbit_store::StoreError::NotFound(_)));
    let err = store
        .upsert_team_member(team.id, uuid::Uuid::now_v7(), "member")
        .await
        .expect_err("unknown user looks identical");
    assert!(matches!(err, orbit_store::StoreError::NotFound(_)));
    assert_ne!(org, other_org);
    assert_eq!(store.list_team_members(team.id).await.unwrap().len(), 1);
}

#[tokio::test]
async fn timeout_counts_from_running_not_from_dispatch() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Timeout From Running Agent"))
        .await
        .unwrap();
    let make = |key: &'static str| {
        let store = &store;
        let agent = &agent;
        async move {
            let execution = store
                .create_execution(NewExecution {
                    org_id: org,
                    agent_id: agent.id,
                    agent_version_id: version.id,
                    agent_name: &agent.name,
                    harness_kind: HarnessKind::Mock,
                    trigger_source: TriggerSource::Manual,
                    placement: "auto",
                    trigger_id: None,
                    input: serde_json::json!({ "task": "x", "payload": {}, "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() } }),
                    session_ref: None,
                    skills: &[],
                    timeout_seconds: 300,
                    requested_by: Some(user),
                    idempotency_key: Some(key),
                    team_run_id: None,
                    team_step_index: None,
                })
                .await
                .unwrap();
            store
                .claim_execution(execution.id, "worker-slow-checkout")
                .await
                .unwrap();
            execution
        }
    };
    let set = |id: uuid::Uuid, column: &'static str, interval: &'static str| {
        let store = &store;
        async move {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE executions SET {column} = now() - interval '{interval}' WHERE id = $1"
            )))
            .bind(id)
            .execute(store.pool())
            .await
            .unwrap();
        }
    };

    // Dispatched 15 minutes ago (slow checkout), only now reports running.
    let slow = make("slow-checkout").await;
    set(slow.id, "started_at", "15 minutes").await;
    store
        .mark_execution_running(slow.id, Some("s"))
        .await
        .unwrap();
    // Running for longer than timeout (300s) + grace (300s).
    let stuck = make("stuck-running").await;
    set(stuck.id, "started_at", "15 minutes").await;
    store
        .mark_execution_running(stuck.id, Some("s"))
        .await
        .unwrap();
    set(stuck.id, "running_started_at", "11 minutes").await;

    let reaped = store
        .reap_timed_out_executions(Some(org), 300)
        .await
        .unwrap();
    assert_eq!(reaped.len(), 1, "{reaped:?}");
    assert_eq!(reaped[0].id, stuck.id);
    assert_eq!(
        store.get_execution(org, slow.id).await.unwrap().status,
        "running"
    );
    // The dispatch time is untouched, so durations shown to users keep their meaning.
    let slow_after = store.get_execution(org, slow.id).await.unwrap();
    assert!(slow_after.started_at.unwrap() < chrono::Utc::now() - chrono::Duration::minutes(14));
}

#[tokio::test]
async fn running_team_runs_are_all_visited_by_keyset_paging() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(
            org,
            &format!("Team {}", uuid::Uuid::now_v7()),
            "paging",
            &serde_json::json!({ "steps": [] }),
            Some(user),
        )
        .await
        .unwrap();
    let mut expected = std::collections::HashSet::new();
    for _ in 0..60 {
        let run = store
            .create_team_run(
                org,
                team.id,
                &serde_json::json!({ "task": "t" }),
                Some(user),
            )
            .await
            .unwrap();
        expected.insert(run.id);
    }
    let mut seen = std::collections::HashSet::new();
    let mut after = None;
    loop {
        let page = store.list_running_team_runs(after, 50).await.unwrap();
        let Some(last) = page.last() else { break };
        after = Some(last.id);
        seen.extend(page.into_iter().map(|run| run.id));
    }
    assert!(expected.is_subset(&seen), "every running run is visited");
}

#[tokio::test]
async fn prune_audit_logs_deletes_in_batches() {
    let Some(store) = test_store().await else {
        return;
    };
    let _serial = AUDIT_PRUNE_TESTS.lock().await;
    let (org, _) = seed_org(&store).await;
    // More than one batch (5000) of old rows plus one recent row.
    sqlx::query(
        "INSERT INTO audit_logs (org_id, action, created_at)
         SELECT $1, 'test.bulk', now() - interval '400 days' + (g * interval '1 second')
         FROM generate_series(1, 5100) g",
    )
    .bind(org)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query("INSERT INTO audit_logs (org_id, action) VALUES ($1, 'test.keep')")
        .bind(org)
        .execute(store.pool())
        .await
        .unwrap();
    let removed = store
        .prune_audit_logs(chrono::Utc::now() - chrono::Duration::days(365))
        .await
        .unwrap();
    assert!(removed >= 5100, "removed {removed}");
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE org_id = $1")
        .bind(org)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(remaining, 1);
}

#[tokio::test]
async fn unparseable_tool_policies_are_enforced_as_deny() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _user) = seed_org(&store).await;
    let (agent, _version) = store
        .create_agent(org, None, &definition("Corrupt policy target"))
        .await
        .expect("agent");

    // A matcher that no longer deserializes (drifted shape). Unknown actions cannot be
    // stored (CHECK constraint); the parse fallback for them is the same code path.
    let bad_matcher = store
        .create_tool_policy(
            org,
            None,
            None,
            "bad-matcher",
            0,
            true,
            "allow",
            &serde_json::json!({ "tool": 5 }),
            None,
            None,
        )
        .await
        .unwrap();
    let rules = store
        .effective_tool_policy_rules(org, agent.id)
        .await
        .unwrap();
    assert_eq!(rules.len(), 1, "unparseable rules must not be dropped");
    for rule in &rules {
        assert_eq!(rule.action, orbit_domain::ToolPolicyAction::Deny);
        assert!(rule.reason.is_some());
    }
    let matcher_rule = rules.iter().find(|r| r.id == bad_matcher.id).unwrap();
    assert!(
        matcher_rule.matcher.is_empty(),
        "unreadable scope covers every call"
    );
}

/// Records what the store reports, keyed by execution id.
#[derive(Default)]
struct RecordingObserver {
    seen: std::sync::Mutex<Vec<(uuid::Uuid, String)>>,
}

impl RecordingObserver {
    fn for_execution(&self, id: uuid::Uuid) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(seen, _)| *seen == id)
            .map(|(_, what)| what.clone())
            .collect()
    }
}

impl orbit_store::observe::ExecutionObserver for RecordingObserver {
    fn created(&self, execution: &orbit_store::ExecutionRecord) {
        self.seen
            .lock()
            .unwrap()
            .push((execution.id, "created".into()));
    }

    fn started(&self, execution: &orbit_store::ExecutionRecord) {
        self.seen
            .lock()
            .unwrap()
            .push((execution.id, "started".into()));
    }

    fn finished(
        &self,
        execution: &orbit_store::ExecutionRecord,
        cause: orbit_store::observe::FinishCause,
    ) {
        self.seen.lock().unwrap().push((
            execution.id,
            format!("finished:{}:{cause:?}", execution.status),
        ));
    }
}

/// #997: a cancelled team run leaves no open approval behind, and what it cancels while
/// queued is reported like a single run's cancel.
#[tokio::test]
async fn cancelling_a_team_run_closes_its_approvals_and_reports_its_queued_steps() {
    let Some(store) = test_store().await else {
        return;
    };
    let observer = Arc::new(RecordingObserver::default());
    let store = store.with_execution_observer(observer.clone());
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Cancelled Team Agent"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(org, "Cancelled", "", &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    // `ended`: the run ended before its step was settled, the path of a late start.
    for ended in [false, true] {
        let step_of = |key: String| {
            let (store, agent) = (&store, &agent);
            async move {
                let run = store
                    .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
                    .await
                    .unwrap();
                let (step, execution) =
                    insert_step(store, org, user, agent, version.id, run.id, &key).await;
                (run.id, step.id, execution.id)
            }
        };
        let waiting = step_of(format!("waiting-{ended}")).await;
        let queued = step_of(format!("queued-{ended}")).await;
        store.mark_execution_running(waiting.2, None).await.unwrap();
        let approval = store
            .create_approval(org, waiting.2, serde_json::json!({}), None)
            .await
            .unwrap();
        for (run, step, execution) in [waiting, queued] {
            if ended {
                store
                    .finish_team_run(run, "cancelled", None, None)
                    .await
                    .unwrap();
                store
                    .settle_step_of_ended_run(org, run, step, execution)
                    .await
                    .unwrap()
                    .expect("the run had ended");
            } else {
                store.request_team_run_cancel(org, run).await.unwrap();
            }
        }
        let after = store.get_approval(org, approval.id).await.unwrap();
        assert_eq!(after.status, "expired", "ended: {ended}");
        assert_eq!(
            observer.for_execution(queued.2),
            ["created", "finished:cancelled:CancelledWhileQueued"],
            "ended: {ended}"
        );
        // A request that slips in between the cancel and the end of the run.
        sqlx::query("UPDATE approvals SET status = 'pending' WHERE id = $1")
            .bind(approval.id)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(matches!(
            store
                .decide_approval(org, approval.id, "approved", user, None)
                .await,
            Err(orbit_store::StoreError::Conflict(_))
        ));
    }
}

#[tokio::test]
async fn execution_transitions_are_reported_once_including_reaped_runs() {
    let Some(store) = test_store().await else {
        return;
    };
    let observer = Arc::new(RecordingObserver::default());
    let store = store.with_execution_observer(observer.clone());
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Observed Agent"))
        .await
        .unwrap();
    let make_execution = |key: &'static str| {
        let store = &store;
        let agent = &agent;
        let version = &version;
        async move {
            store
                .create_execution(NewExecution {
                    org_id: org,
                    agent_id: agent.id,
                    agent_version_id: version.id,
                    agent_name: &agent.name,
                    harness_kind: HarnessKind::Mock,
                    trigger_source: TriggerSource::Manual,
                    placement: "auto",
                    trigger_id: None,
                    input: serde_json::json!({ "task": "x" }),
                    session_ref: None,
                    skills: &[],
                    timeout_seconds: 30,
                    requested_by: Some(user),
                    idempotency_key: Some(key),
                    team_run_id: None,
                    team_step_index: None,
                })
                .await
                .unwrap()
        }
    };

    // Reported by its worker; a resume after an approval is not a second start.
    let reported = make_execution("observed-reported").await;
    assert_eq!(make_execution("observed-reported").await.id, reported.id);
    store.claim_execution(reported.id, "w1").await.unwrap();
    store
        .mark_execution_running(reported.id, None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE executions SET status = 'awaiting_approval', \
         running_started_at = now() - interval '5 seconds' WHERE id = $1",
    )
    .bind(reported.id)
    .execute(store.pool())
    .await
    .unwrap();
    assert!(store
        .mark_execution_running(reported.id, None)
        .await
        .unwrap()
        .is_some());
    store
        .finish_execution(
            reported.id,
            ExecutionStatus::Succeeded,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .expect("finished");
    assert_eq!(
        observer.for_execution(reported.id),
        ["created", "started", "finished:succeeded:Reported"]
    );

    // Cancelled while queued; cancelling again reports nothing new.
    let cancelled = make_execution("observed-cancelled").await;
    store
        .request_execution_cancel(org, cancelled.id)
        .await
        .unwrap();
    store
        .request_execution_cancel(org, cancelled.id)
        .await
        .unwrap();
    assert_eq!(
        observer.for_execution(cancelled.id),
        ["created", "finished:cancelled:CancelledWhileQueued"]
    );

    // Lost with its worker.
    let lost = make_execution("observed-lost").await;
    store
        .claim_execution(lost.id, "worker-vanished")
        .await
        .unwrap();
    store.mark_execution_running(lost.id, None).await.unwrap();
    sqlx::query("UPDATE executions SET created_at = now() - interval '1 hour', started_at = now() - interval '1 hour' WHERE id = $1")
        .bind(lost.id)
        .execute(store.pool())
        .await
        .unwrap();
    // Taken by a live worker that never started it. The id is unique because a worker
    // row belongs to the token that first reported it, and the database is reused.
    let silent_worker = format!("worker-silent-{}", uuid::Uuid::now_v7());
    let unstarted = make_execution("observed-unstarted").await;
    store
        .claim_execution(unstarted.id, &silent_worker)
        .await
        .unwrap();
    store
        .upsert_worker_heartbeat(
            org,
            uuid::Uuid::now_v7(),
            &silent_worker,
            &["mock".into()],
            "local",
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE executions SET updated_at = now() - interval '1 hour', started_at = now() - interval '1 hour', created_at = now() - interval '1 hour' WHERE id = $1")
        .bind(unstarted.id)
        .execute(store.pool())
        .await
        .unwrap();

    // While both are still open, the snapshot counts them (the database is shared with
    // other tests, so these are lower bounds).
    let snapshot = store.metrics_snapshot(90).await.unwrap();
    let in_flight = |status: &str| {
        snapshot
            .executions_in_flight
            .iter()
            .find(|(name, _)| name == status)
            .map(|(_, count)| *count)
            .unwrap()
    };
    assert_eq!(snapshot.executions_in_flight.len(), 4);
    assert!(in_flight("running") >= 1);
    assert!(in_flight("dispatched") >= 1);
    assert!(snapshot.workers_online >= 1);
    assert_eq!(snapshot.worker_launches.len(), 3);
    let usage: Vec<&str> = snapshot
        .license_usage
        .iter()
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(usage, ["seats", "agents", "workers", "executions_per_day"]);
    assert!(snapshot.license_usage[1].1 >= 1);
    assert!(snapshot.license_usage[3].1 >= 4);

    let reaped = store
        .reap_orphaned_executions_for_org(org, 60)
        .await
        .unwrap();
    assert_eq!(reaped.len(), 1);
    let ended = store
        .reap_unstarted_executions(Some(org), 600, 60)
        .await
        .unwrap();
    assert_eq!(ended.len(), 1);
    assert_eq!(
        observer.for_execution(lost.id),
        ["created", "started", "finished:failed:WorkerLost"]
    );
    assert_eq!(
        observer.for_execution(unstarted.id),
        ["created", "finished:failed:NeverStarted"]
    );
}

#[tokio::test]
async fn installation_wide_execution_count_uses_created_at_index() {
    let Some(store) = test_store().await else {
        eprintln!("skipping: ORBIT_TEST_DATABASE_URL not set");
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("License Count Agent"))
        .await
        .unwrap();

    // Other tests share the database and delete executions, so a before/after count of
    // the whole installation can stay flat while this test inserts one. Count only from
    // just before the insert instead: whatever else happens, this execution is in it.
    let since = chrono::Utc::now() - chrono::Duration::seconds(5);
    store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "license count" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    let counted = store
        .count_all_executions_since_installation(since)
        .await
        .unwrap();
    assert!(
        counted >= 1,
        "the installation-wide count must include the new execution: {counted}"
    );

    let pool = store.pool();
    let index: Option<String> = sqlx::query_scalar(
        "SELECT indexname FROM pg_indexes WHERE schemaname = current_schema() \
         AND tablename = 'executions' AND indexname = 'executions_created_at_idx'",
    )
    .fetch_optional(pool)
    .await
    .unwrap();
    assert!(
        index.is_some(),
        "migrations must create the executions(created_at) index"
    );

    // A tiny or shared test database may still favour a sequential scan. Disable it for
    // this plan only to prove the index is usable by the exact license-count predicate.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let lines: Vec<String> = sqlx::query_scalar(
        "EXPLAIN SELECT COUNT(*) FROM executions WHERE created_at >= now() - interval '24 hours'",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    let plan = lines.join("\n");
    assert!(
        plan.contains("executions_created_at_idx"),
        "expected an index plan, got: {plan}"
    );
    assert!(
        !plan.contains("Seq Scan"),
        "unexpected sequential scan: {plan}"
    );
    tx.rollback().await.unwrap();
}

/// `/metrics` counts in-flight executions through the partial index of migration 0066,
/// so the cost does not grow with finished executions (#398). On a small, shared test
/// table several indexes cost the same and the planner's choice changes from run to run
/// (it picked `executions_placement_idx` in CI, even after an ANALYZE, #447), so this
/// test pins what makes the plan possible instead of the plan: the index definition and
/// the query predicate the planner must match.
#[tokio::test]
async fn in_flight_index_matches_the_metrics_count_query() {
    let Some(store) = test_store().await else {
        eprintln!("skipping: ORBIT_TEST_DATABASE_URL not set");
        return;
    };
    let indexdef: Option<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = current_schema() \
         AND tablename = 'executions' AND indexname = 'executions_in_flight_status_idx'",
    )
    .fetch_optional(store.pool())
    .await
    .unwrap();
    let indexdef = indexdef.expect("migration 0066 must create executions_in_flight_status_idx");
    // PostgreSQL stores `status IN (...)` as `status = ANY (ARRAY[...])`.
    let stored = orbit_store::metrics::IN_FLIGHT_STATUSES
        .iter()
        .map(|status| format!("'{status}'::text"))
        .collect::<Vec<_>>()
        .join(", ");
    let expected = format!("(status) WHERE (status = ANY (ARRAY[{stored}]))");
    assert!(
        indexdef.ends_with(&expected),
        "executions_in_flight_status_idx must be {expected}, got: {indexdef}"
    );

    // The query must name the same statuses as literals: a bound array cannot be proven
    // against the index predicate, and the count would fall back to a full index.
    let listed = orbit_store::metrics::IN_FLIGHT_STATUSES
        .iter()
        .map(|status| format!("'{status}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let predicate = format!("WHERE status IN ({listed})");
    assert!(
        orbit_store::metrics::IN_FLIGHT_COUNT_SQL.contains(&predicate),
        "the in-flight count must keep `{predicate}` to match the partial index"
    );
}

/// The default list total and the retention job's archive step read only unarchived rows
/// through the partial indexes of migration 0067, so their cost follows the retention
/// window instead of all history (#209). On a small, shared test table several indexes
/// cost the same and the planner's choice changes from run to run, so the plans are shown
/// by the seeded EXPLAIN in `scripts/perf/` instead. This test pins what makes those plans
/// possible: the index definitions and query predicates the planner must match.
#[tokio::test]
async fn unarchived_indexes_match_the_list_total_and_archive_queries() {
    let Some(store) = test_store().await else {
        eprintln!("skipping: ORBIT_TEST_DATABASE_URL not set");
        return;
    };
    let pool = store.pool();
    for (name, expected) in [
        (
            "executions_unarchived_idx",
            "(org_id, created_at DESC, id DESC) INCLUDE (agent_id, status) WHERE (archived_at IS NULL)",
        ),
        (
            "executions_archive_due_idx",
            "(finished_at) WHERE ((archived_at IS NULL) AND (finished_at IS NOT NULL))",
        ),
    ] {
        let indexdef: Option<String> = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = current_schema() \
             AND tablename = 'executions' AND indexname = $1",
        )
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap();
        let indexdef = indexdef.unwrap_or_else(|| panic!("migration 0067 must create {name}"));
        assert!(
            indexdef.ends_with(expected),
            "{name} must be {expected}, got: {indexdef}"
        );
    }
    // The list total's default filter must reduce to the index predicate.
    assert!(
        orbit_store::executions::list_executions_total_sql()
            .contains("($4 = FALSE AND e.archived_at IS NULL)"),
        "the default list filter must stay provable against WHERE archived_at IS NULL"
    );

    for predicate in [
        "archived_at IS NULL",
        "finished_at IS NOT NULL",
        "finished_at < $1",
    ] {
        assert!(
            orbit_store::executions::ARCHIVE_EXECUTIONS_SQL.contains(predicate),
            "the archive step must keep `{predicate}` to match executions_archive_due_idx"
        );
    }
}

// ---------------------------------------------------------------------------
// Per-execution liveness and worker boot identity (#342)
// ---------------------------------------------------------------------------

async fn worker_token(
    store: &Store,
    org: uuid::Uuid,
    name: &str,
) -> orbit_store::WorkerTokenRecord {
    let issued = orbit_security::issue_worker_token();
    store
        .create_worker_token(org, None, name, &issued.prefix, &issued.hash, &[])
        .await
        .unwrap()
}

#[tokio::test]
async fn worker_boot_change_fails_executions_from_the_previous_boot() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Boot Change Agent"))
        .await
        .unwrap();
    let token = worker_token(&store, org, "boot-change").await;
    let worker_id = format!("worker-boot-{}", uuid::Uuid::now_v7());
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    store
        .claim_execution_for_launch(execution.id, &worker_id, token.id)
        .await
        .unwrap()
        .unwrap();

    let old_boot = uuid::Uuid::now_v7();
    let new_boot = uuid::Uuid::now_v7();
    let old_started_at = chrono::Utc::now() - chrono::Duration::seconds(10);
    let touched = store
        .touch_execution_leases(
            org,
            token.id,
            &worker_id,
            Some(old_boot),
            Some(old_started_at),
            &[execution.id],
            60,
        )
        .await
        .unwrap();
    assert_eq!(touched, vec![execution.id]);

    let approval = store
        .create_approval(
            org,
            execution.id,
            serde_json::json!({ "capability": "issues.comment" }),
            None,
        )
        .await
        .unwrap();

    let first = store
        .upsert_worker_heartbeat_with_boot(
            org,
            token.id,
            &worker_id,
            &["mock".into()],
            "local",
            Some("host"),
            Some(old_boot),
            Some(old_started_at),
        )
        .await
        .unwrap();
    assert!(first.accepted);
    assert!(!first.boot_changed);
    assert!(first.failed_executions.is_empty());

    let second = store
        .upsert_worker_heartbeat_with_boot(
            org,
            token.id,
            &worker_id,
            &["mock".into()],
            "local",
            Some("host"),
            Some(new_boot),
            Some(chrono::Utc::now()),
        )
        .await
        .unwrap();
    assert!(second.accepted);
    assert!(second.boot_changed);
    assert_eq!(second.failed_executions.len(), 1);
    let failed = &second.failed_executions[0];
    assert_eq!(failed.id, execution.id);
    let error = failed.error.as_ref().unwrap();
    assert_eq!(error["code"], "worker_lost");
    assert_eq!(
        error["message"],
        "worker restarted; execution outcome is unknown"
    );
    assert_eq!(error["retryable"].as_bool(), Some(true));
    assert!(failed.execution_lease_until.is_none());

    let stored = store.get_execution(org, execution.id).await.unwrap();
    assert_eq!(stored.status, "failed");
    assert!(stored.execution_lease_until.is_none());
    assert_eq!(
        store.get_approval(org, approval.id).await.unwrap().status,
        "expired"
    );
}

/// Whichever way the platform ends a run that was asked to cancel, it was cancelled: a
/// failure would start assigned work again.
#[tokio::test]
async fn a_run_asked_to_cancel_ends_cancelled_however_its_worker_is_lost() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Cancelled Lost Agent"))
        .await
        .unwrap();
    let token = worker_token(&store, org, "cancelled-lost").await;
    let boot = uuid::Uuid::now_v7();
    let beat = |worker: String, boot: uuid::Uuid| {
        let store = &store;
        async move {
            store
                .upsert_worker_heartbeat_with_boot(
                    org,
                    token.id,
                    &worker,
                    &["mock".into()],
                    "local",
                    None,
                    Some(boot),
                    None,
                )
                .await
                .unwrap()
        }
    };
    let running = |name: &'static str| {
        let (store, agent, version) = (&store, &agent, &version);
        async move {
            let worker = format!("{name}-{}", uuid::Uuid::now_v7());
            let run = queued_execution(store, org, user, agent, version).await;
            store
                .claim_execution_for_launch(run.id, &worker, token.id)
                .await
                .unwrap()
                .unwrap();
            store.mark_execution_running(run.id, None).await.unwrap();
            store.request_execution_cancel(org, run.id).await.unwrap();
            (run.id, worker)
        }
    };
    let age = |id: uuid::Uuid| {
        let store = &store;
        async move {
            sqlx::query(
                "UPDATE executions SET started_at = now() - interval '2 days', \
                 running_started_at = now() - interval '2 days' WHERE id = $1",
            )
            .bind(id)
            .execute(store.pool())
            .await
            .unwrap();
        }
    };

    let (lost, _) = running("lost").await;
    age(lost).await;
    store
        .reap_orphaned_executions_for_org(org, 60)
        .await
        .unwrap();

    let (late, _) = running("late").await;
    age(late).await;
    store
        .reap_timed_out_executions(Some(org), 300)
        .await
        .unwrap();

    let (unreported, worker) = running("unreported").await;
    store
        .touch_execution_leases(org, token.id, &worker, None, None, &[unreported], -60)
        .await
        .unwrap();
    beat(worker, boot).await;
    store.reap_expired_execution_leases(60).await.unwrap();

    let (restarted, worker) = running("restarted").await;
    store
        .touch_execution_leases(org, token.id, &worker, Some(boot), None, &[restarted], 60)
        .await
        .unwrap();
    beat(worker.clone(), boot).await;
    let restart = beat(worker, uuid::Uuid::now_v7()).await;
    assert_eq!(restart.failed_executions.len(), 1);

    for (id, ending) in [
        (lost, "worker lost"),
        (late, "timed out"),
        (unreported, "lease expired"),
        (restarted, "worker restarted"),
    ] {
        let run = store.get_execution(org, id).await.unwrap();
        assert_eq!(run.status, "cancelled", "{ending}");
        assert_eq!(run.error, None, "{ending}");
        assert!(run.finished_at.is_some(), "{ending}");
    }
}

/// #395: during a rolling update the terminating pod keeps heartbeating under the same
/// worker id. Its older boot must not fail the executions of the newer boot.
#[tokio::test]
async fn a_late_heartbeat_from_an_older_boot_keeps_the_newer_boots_executions() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Rolling Boot Agent"))
        .await
        .unwrap();
    let token = worker_token(&store, org, "rolling-boot").await;
    let worker_id = format!("worker-rolling-{}", uuid::Uuid::now_v7());
    let boot_a = uuid::Uuid::now_v7();
    let started_a = chrono::Utc::now() - chrono::Duration::seconds(120);
    let beat = |boot: uuid::Uuid, started: chrono::DateTime<chrono::Utc>| {
        let store = &store;
        let worker_id = &worker_id;
        async move {
            store
                .upsert_worker_heartbeat_with_boot(
                    org,
                    token.id,
                    worker_id,
                    &["mock".into()],
                    "local",
                    Some("host"),
                    Some(boot),
                    Some(started),
                )
                .await
                .unwrap()
        }
    };

    assert!(!beat(boot_a, started_a).await.boot_changed);

    // Boot B takes over and claims a run.
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let boot_b = uuid::Uuid::now_v7();
    let started_b = chrono::Utc::now();
    assert!(beat(boot_b, started_b).await.boot_changed);
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    store
        .claim_execution_for_launch(execution.id, &worker_id, token.id)
        .await
        .unwrap()
        .unwrap();
    store
        .touch_execution_leases(
            org,
            token.id,
            &worker_id,
            Some(boot_b),
            Some(started_b),
            &[execution.id],
            60,
        )
        .await
        .unwrap();

    // The old pod's last beats arrive late: no boot change, nothing failed.
    for _ in 0..2 {
        let late = beat(boot_a, started_a).await;
        assert!(late.accepted);
        assert!(!late.boot_changed);
        assert!(late.failed_executions.is_empty());
    }
    let stored = store.get_execution(org, execution.id).await.unwrap();
    assert_eq!(stored.status, "dispatched");
    assert_eq!(stored.worker_boot_id, Some(boot_b));
    let recorded: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT boot_id FROM worker_heartbeats WHERE worker_id = $1")
            .bind(&worker_id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(recorded, Some(boot_b), "the older boot is not remembered");

    // B keeps beating without a change, and a genuinely newer boot still fails B's run.
    assert!(!beat(boot_b, started_b).await.boot_changed);
    let boot_c = uuid::Uuid::now_v7();
    let restarted = beat(boot_c, chrono::Utc::now()).await;
    assert!(restarted.boot_changed);
    assert_eq!(restarted.failed_executions.len(), 1);
    assert_eq!(restarted.failed_executions[0].id, execution.id);
}

/// #395: renewing the lease of a run the worker keeps listing is not activity, so a run
/// that never starts is still ended, and an ignored cancel is still forced.
#[tokio::test]
async fn lease_renewal_does_not_hide_a_run_that_never_starts() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &busy_definition("Hung Start Agent"))
        .await
        .unwrap();
    let token = worker_token(&store, org, "hung-start").await;
    let worker_id = format!("worker-hung-{}", uuid::Uuid::now_v7());
    let boot = uuid::Uuid::now_v7();
    let started_at = chrono::Utc::now();
    store
        .upsert_worker_heartbeat_with_boot(
            org,
            token.id,
            &worker_id,
            &["mock".into()],
            "local",
            Some("host"),
            Some(boot),
            Some(started_at),
        )
        .await
        .unwrap();

    let hung = queued_execution(&store, org, user, &agent, &version).await;
    let cancelled = queued_execution(&store, org, user, &agent, &version).await;
    for id in [hung.id, cancelled.id] {
        store
            .claim_execution_for_launch(id, &worker_id, token.id)
            .await
            .unwrap()
            .unwrap();
    }
    store
        .request_execution_cancel(org, cancelled.id)
        .await
        .unwrap();
    for (id, interval) in [(hung.id, "1 hour"), (cancelled.id, "2 minutes")] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE executions SET created_at = now() - interval '{interval}', \
             started_at = now() - interval '{interval}', updated_at = now() - interval '{interval}' \
             WHERE id = $1"
        )))
        .bind(id)
        .execute(store.pool())
        .await
        .unwrap();
    }

    // The worker still lists both runs on every heartbeat.
    let touched = store
        .touch_execution_leases(
            org,
            token.id,
            &worker_id,
            Some(boot),
            Some(started_at),
            &[hung.id, cancelled.id],
            60,
        )
        .await
        .unwrap();
    assert_eq!(touched.len(), 2);

    let reaped = store
        .reap_unstarted_executions(Some(org), 600, 60)
        .await
        .unwrap();
    let mut ids: Vec<uuid::Uuid> = reaped.iter().map(|row| row.id).collect();
    ids.sort();
    let mut expected = vec![hung.id, cancelled.id];
    expected.sort();
    assert_eq!(ids, expected);
    let hung_now = store.get_execution(org, hung.id).await.unwrap();
    assert_eq!(hung_now.status, "failed");
    assert_eq!(hung_now.error.unwrap()["code"], "worker_did_not_start");
    assert_eq!(
        store.get_execution(org, cancelled.id).await.unwrap().status,
        "cancelled"
    );
}

/// #343: a worker killed by the runtime cannot report its own failure, so every in-flight
/// execution on it must be findable — not only the ones already `running`.
#[tokio::test]
async fn active_executions_for_worker_covers_every_in_flight_state() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &busy_definition("Terminated Agent"))
        .await
        .unwrap();
    let token = worker_token(&store, org, "terminated").await;
    let worker_id = format!("worker-term-{}", uuid::Uuid::now_v7());
    let other_worker = format!("worker-other-{}", uuid::Uuid::now_v7());

    let mut ids = Vec::new();
    for _ in 0..4 {
        let execution = queued_execution(&store, org, user, &agent, &version).await;
        store
            .claim_execution_for_launch(execution.id, &worker_id, token.id)
            .await
            .unwrap()
            .unwrap();
        ids.push(execution.id);
    }
    // ids[0] stays `dispatched` (a single-execution launch claims before the pod starts).
    store.mark_execution_running(ids[1], None).await.unwrap();
    sqlx::query("UPDATE executions SET status = 'awaiting_approval' WHERE id = $1")
        .bind(ids[2])
        .execute(store.pool())
        .await
        .unwrap();
    store
        .finish_execution(ids[3], ExecutionStatus::Failed, None, None, None, None)
        .await
        .unwrap();

    // Still queued, or claimed by a different worker: not this worker's in-flight work.
    let queued = queued_execution(&store, org, user, &agent, &version).await;
    let elsewhere = queued_execution(&store, org, user, &agent, &version).await;
    store
        .claim_execution_for_launch(elsewhere.id, &other_worker, token.id)
        .await
        .unwrap()
        .unwrap();

    let active = store
        .active_executions_for_worker(org, &worker_id)
        .await
        .unwrap();
    let mut found: Vec<uuid::Uuid> = active.iter().map(|execution| execution.id).collect();
    found.sort();
    let mut expected = vec![ids[0], ids[1], ids[2]];
    expected.sort();
    assert_eq!(found, expected);
    assert!(!found.contains(&queued.id));
    assert!(!found.contains(&elsewhere.id));
    assert!(!found.contains(&ids[3]));
    assert!(store
        .active_executions_for_worker(uuid::Uuid::now_v7(), &worker_id)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn execution_leases_only_touch_listed_active_executions() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &busy_definition("Lease Touch Agent"))
        .await
        .unwrap();
    let token = worker_token(&store, org, "lease-touch").await;
    let worker_id = format!("worker-lease-{}", uuid::Uuid::now_v7());

    let active = queued_execution(&store, org, user, &agent, &version).await;
    let ignored = queued_execution(&store, org, user, &agent, &version).await;
    let terminal = queued_execution(&store, org, user, &agent, &version).await;
    for execution in [&active, &ignored, &terminal] {
        store
            .claim_execution_for_launch(execution.id, &worker_id, token.id)
            .await
            .unwrap()
            .unwrap();
    }
    // A terminal execution is never renewed, even when explicitly listed.
    store
        .mark_execution_running(terminal.id, None)
        .await
        .unwrap();
    store
        .finish_execution(
            terminal.id,
            ExecutionStatus::Succeeded,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();

    let boot = uuid::Uuid::now_v7();
    let started_at = chrono::Utc::now();
    let touched = store
        .touch_execution_leases(
            org,
            token.id,
            &worker_id,
            Some(boot),
            Some(started_at),
            &[active.id, terminal.id],
            60,
        )
        .await
        .unwrap();
    assert_eq!(touched, vec![active.id]);

    let renewed = store.get_execution(org, active.id).await.unwrap();
    assert!(renewed.last_execution_heartbeat_at.is_some());
    assert!(renewed.execution_lease_until.is_some());
    assert_eq!(renewed.worker_boot_id, Some(boot));
    assert!(renewed.worker_boot_started_at.is_some());

    for untouched in [&ignored, &terminal] {
        let row = store.get_execution(org, untouched.id).await.unwrap();
        assert!(row.last_execution_heartbeat_at.is_none());
        assert!(row.execution_lease_until.is_none());
        assert!(row.worker_boot_id.is_none());
        assert!(row.worker_boot_started_at.is_none());
    }
}

#[tokio::test]
async fn expired_execution_leases_are_reaped_only_when_the_worker_is_alive() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &busy_definition("Lease Reaper Agent"))
        .await
        .unwrap();
    let live_token = worker_token(&store, org, "lease-live").await;
    let quiet_token = worker_token(&store, org, "lease-quiet").await;
    let live_worker = format!("worker-live-{}", uuid::Uuid::now_v7());
    let quiet_worker = format!("worker-quiet-{}", uuid::Uuid::now_v7());

    let live = queued_execution(&store, org, user, &agent, &version).await;
    let quiet = queued_execution(&store, org, user, &agent, &version).await;
    store
        .claim_execution_for_launch(live.id, &live_worker, live_token.id)
        .await
        .unwrap()
        .unwrap();
    store
        .claim_execution_for_launch(quiet.id, &quiet_worker, quiet_token.id)
        .await
        .unwrap()
        .unwrap();

    let approval = store
        .create_approval(
            org,
            live.id,
            serde_json::json!({ "capability": "issues.comment" }),
            None,
        )
        .await
        .unwrap();

    // A negative lease puts both runs in the past; only the live worker's run is reaped.
    store
        .touch_execution_leases(
            org,
            live_token.id,
            &live_worker,
            None,
            None,
            &[live.id],
            -60,
        )
        .await
        .unwrap();
    store
        .touch_execution_leases(
            org,
            quiet_token.id,
            &quiet_worker,
            None,
            None,
            &[quiet.id],
            -60,
        )
        .await
        .unwrap();
    store
        .upsert_worker_heartbeat(
            org,
            live_token.id,
            &live_worker,
            &["mock".into()],
            "local",
            Some("host"),
        )
        .await
        .unwrap();

    let reaped = store.reap_expired_execution_leases(60).await.unwrap();
    let reaped_ids: Vec<uuid::Uuid> = reaped.iter().map(|row| row.id).collect();
    assert!(reaped_ids.contains(&live.id));
    assert!(!reaped_ids.contains(&quiet.id));
    let failed = reaped.iter().find(|row| row.id == live.id).unwrap();
    let error = failed.error.as_ref().unwrap();
    assert_eq!(error["code"], "harness_unresponsive");
    assert_eq!(
        error["message"],
        "worker stopped reporting this execution; outcome is unknown"
    );
    assert_eq!(error["retryable"].as_bool(), Some(true));
    assert!(failed.execution_lease_until.is_none());

    assert_eq!(
        store.get_execution(org, quiet.id).await.unwrap().status,
        "dispatched",
        "a worker that went quiet must be reported as worker_lost instead"
    );
    assert_eq!(
        store.get_approval(org, approval.id).await.unwrap().status,
        "expired"
    );
}

#[tokio::test]
async fn foreign_worker_token_cannot_renew_an_execution_lease() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Lease Ownership Agent"))
        .await
        .unwrap();
    let owner = worker_token(&store, org, "lease-owner").await;
    let foreign = worker_token(&store, org, "lease-foreign").await;
    let worker_id = format!("worker-owned-{}", uuid::Uuid::now_v7());
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    store
        .claim_execution_for_launch(execution.id, &worker_id, owner.id)
        .await
        .unwrap()
        .unwrap();

    let boot = uuid::Uuid::now_v7();
    let started_at = chrono::Utc::now();
    let refused = store
        .touch_execution_leases(
            org,
            foreign.id,
            &worker_id,
            Some(boot),
            Some(started_at),
            &[execution.id],
            60,
        )
        .await
        .unwrap();
    assert!(refused.is_empty());

    let untouched = store.get_execution(org, execution.id).await.unwrap();
    assert!(untouched.last_execution_heartbeat_at.is_none());
    assert!(untouched.execution_lease_until.is_none());
    assert!(untouched.worker_boot_id.is_none());
    assert!(untouched.worker_boot_started_at.is_none());

    let renewed = store
        .touch_execution_leases(
            org,
            owner.id,
            &worker_id,
            Some(boot),
            Some(started_at),
            &[execution.id],
            60,
        )
        .await
        .unwrap();
    assert_eq!(renewed, vec![execution.id]);
}

#[tokio::test]
async fn a_released_claim_is_queued_and_claimable_again() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Released Claim Agent"))
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({
                "task": "x", "payload": {},
                "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() }
            }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("release-claim"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    let claim = |worker: &'static str| {
        let store = store.clone();
        async move {
            store
                .claim_next_queued(
                    org,
                    worker,
                    &["mock".into()],
                    "local",
                    &[agent.id],
                    None,
                    None,
                )
                .await
                .unwrap()
        }
    };
    let claimed = claim("worker-a").await.expect("claimable");
    assert_eq!(claimed.id, execution.id);
    assert_eq!(claimed.status, "dispatched");

    // Only the claiming worker's dispatched row is released.
    assert!(!store
        .release_claimed_execution(execution.id, "worker-b")
        .await
        .unwrap());
    assert!(store
        .release_claimed_execution(execution.id, "worker-a")
        .await
        .unwrap());
    let released = store.get_execution_by_id(execution.id).await.unwrap();
    assert_eq!(released.status, "queued");
    assert!(released.worker_id.is_none());
    assert!(released.started_at.is_none());
    // A second release is a no-op, and the next claim picks the execution up again.
    assert!(!store
        .release_claimed_execution(execution.id, "worker-a")
        .await
        .unwrap());
    let again = claim("worker-b").await.expect("claimable again");
    assert_eq!(again.id, execution.id);
    assert_eq!(again.worker_id.as_deref(), Some("worker-b"));
}

#[tokio::test]
async fn provider_rename_updates_current_agent_and_team_references() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let provider = store
        .create_provider(
            org,
            None,
            r#"Rename "EU" \ Gateway"#,
            "openai_compatible",
            &serde_json::json!({ "baseUrl": "http://localhost:8000/v1", "model": "qwen" }),
            None,
            true,
        )
        .await
        .unwrap();
    let mut def = definition("Provider references");
    def.spec.model.management = orbit_domain::ModelManagement::Platform;
    def.spec.model.provider = Some(provider.name.clone());
    let (agent, _) = store.create_agent(org, Some(user), &def).await.unwrap();
    let team = store
        .create_agent_team(
            org,
            "Provider team",
            "",
            &serde_json::json!({
                "mode": "pipeline",
                "model": { "provider": provider.name },
                "steps": [{ "agentId": agent.id, "model": { "provider": provider.name } }]
            }),
            Some(user),
        )
        .await
        .unwrap();
    let workflow = store
        .create_agent_team(
            org,
            "Provider workflow",
            "",
            &serde_json::json!({
                "mode": "workflow",
                "workflow": {
                    "nodes": [
                        { "id": "first", "agentId": agent.id, "model": { "provider": provider.name } },
                        { "id": "second", "agentId": agent.id, "model": { "provider": "Other" } }
                    ],
                    "edges": []
                }
            }),
            Some(user),
        )
        .await
        .unwrap();

    store
        .update_provider(org, provider.id, Some("Renamed Gateway"), None, None, None)
        .await
        .unwrap();

    let version = store.get_current_version(org, &agent).await.unwrap();
    assert_eq!(version.spec["model"]["provider"], "Renamed Gateway");
    assert!(version
        .definition_yaml
        .contains("provider: Renamed Gateway"));
    assert!(!version.definition_yaml.contains("provider: Rename Gateway"));

    let stored_team = store.get_agent_team(org, team.id).await.unwrap();
    assert_eq!(
        stored_team.definition["model"]["provider"],
        "Renamed Gateway"
    );
    assert_eq!(
        stored_team.definition["steps"][0]["model"]["provider"],
        "Renamed Gateway"
    );
    // A workflow node names its provider too, and in-use checks count it.
    let nodes = store
        .get_agent_team(org, workflow.id)
        .await
        .unwrap()
        .definition["workflow"]["nodes"]
        .clone();
    assert_eq!(nodes[0]["model"]["provider"], "Renamed Gateway");
    assert_eq!(nodes[1]["model"]["provider"], "Other");
}

/// An archived agent cannot run, so it does not hold back the delete of its provider. As
/// for connections.
#[tokio::test]
async fn an_archived_agent_does_not_keep_its_provider() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let config = serde_json::json!({ "baseUrl": "http://localhost:8000/v1", "model": "qwen" });
    let provider = store
        .create_provider(
            org,
            None,
            "Old Gateway",
            "openai_compatible",
            &config,
            None,
            true,
        )
        .await
        .unwrap();
    let mut def = definition("Uses it");
    def.spec.model.management = orbit_domain::ModelManagement::Platform;
    def.spec.model.provider = Some(provider.name.clone());
    let (agent, _) = store.create_agent(org, Some(user), &def).await.unwrap();
    let used = store.provider_used_by(org, provider.id).await.unwrap();
    assert_eq!(used, ["agent Uses it"]);
    assert!(store.delete_provider(org, provider.id).await.is_err());
    store
        .set_agent_status(org, agent.id, orbit_domain::AgentStatus::Archived)
        .await
        .unwrap();
    store.delete_provider(org, provider.id).await.unwrap();
}

/// A worker setup with a worker that runs, or one whose removal is still to do, stays: the
/// launch goes with it, and nothing else knows the workload.
#[tokio::test]
async fn a_worker_setup_with_a_live_launch_is_not_deleted() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let profile = launch_profile_fixture(&store, org, "Delete Guard").await;
    let launch = new_launch(&store, org, &profile, false).await;
    let refused = store.delete_worker_profile(org, profile.id).await;
    assert!(matches!(refused, Err(orbit_store::StoreError::Conflict(_))));
    store
        .update_worker_launch(org, launch.id, "failed", None, None, None, false, true)
        .await
        .unwrap();
    store
        .record_worker_launch_removal(launch.id, false)
        .await
        .unwrap();
    let refused = store.delete_worker_profile(org, profile.id).await;
    assert!(matches!(refused, Err(orbit_store::StoreError::Conflict(_))));
    store
        .record_worker_launch_removal(launch.id, true)
        .await
        .unwrap();
    store.delete_worker_profile(org, profile.id).await.unwrap();
}

/// Two agents of one name, created at the same time, get a slug each.
#[tokio::test]
async fn agents_created_at_the_same_time_get_their_own_slug() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let created = futures::future::join_all((0..8).map(|_| {
        let store = store.clone();
        async move {
            store
                .create_agent(org, Some(user), &definition("Same Name"))
                .await
        }
    }))
    .await;
    let slugs: std::collections::BTreeSet<String> = created
        .into_iter()
        .map(|agent| agent.unwrap().0.slug)
        .collect();
    assert_eq!(slugs.len(), 8, "{slugs:?}");
}

/// Labels that change together with the configuration are stored with it.
#[tokio::test]
async fn a_new_agent_version_stores_the_labels_too() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let mut def = definition("Labelled");
    let (agent, _) = store.create_agent(org, Some(user), &def).await.unwrap();
    def.metadata.labels = [("tier".to_string(), "gold".to_string())].into();
    def.spec.resources.timeout_seconds += 1;
    let (agent, version) = store
        .add_agent_version(org, agent.id, Some(user), &def)
        .await
        .unwrap();
    assert_eq!(version.version, 2);
    assert_eq!(agent.labels, serde_json::json!({ "tier": "gold" }));
}

/// An environment mapping, or a worker profile's own env mappings, can name a provider's
/// stored credential directly; deleting the provider deletes that credential.
#[tokio::test]
async fn provider_delete_refuses_while_env_mappings_alias_its_credential() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _user) = seed_org(&store).await;
    let reference = format!("secret://provider/{}", uuid::Uuid::now_v7());
    let provider = store
        .create_provider(
            org,
            None,
            "Aliased Gateway",
            "openai_compatible",
            &serde_json::json!({ "baseUrl": "http://localhost:8000/v1", "model": "qwen" }),
            Some(&reference),
            true,
        )
        .await
        .unwrap();
    let mapping = store
        .create_env_mapping(
            org,
            None,
            "Gateway key",
            "",
            &serde_json::json!([{ "envVar": "GATEWAY_KEY", "secretRef": reference }]),
        )
        .await
        .unwrap();
    let profile = store
        .create_worker_profile(
            org,
            None,
            "Gateway worker",
            "mock",
            "local",
            "process",
            "orbit-worker",
            "test",
            "all",
            &[],
            None,
            &serde_json::json!({}),
            &serde_json::json!([{ "envVar": "GATEWAY_KEY", "secretKey": reference }]),
            &serde_json::json!({}),
            false,
            false,
            false,
            false,
            &serde_json::json!({}),
        )
        .await
        .unwrap();

    // Disabling the provider leaves the credential, so its usage (shown when it is
    // disabled) does not name them; the delete, which removes it, refuses.
    assert!(store
        .provider_used_by(org, provider.id)
        .await
        .unwrap()
        .is_empty());
    let refused = store.delete_provider(org, provider.id).await.unwrap_err();
    let orbit_store::StoreError::InUse { used_by, .. } = refused else {
        panic!("expected in use, got {refused:?}");
    };
    assert_eq!(
        used_by,
        [
            "environment mapping Gateway key",
            "worker setup Gateway worker"
        ]
    );

    store.delete_env_mapping(org, mapping.id).await.unwrap();
    store.delete_worker_profile(org, profile.id).await.unwrap();
    store.delete_provider(org, provider.id).await.unwrap();
}

/// A permanent delete cascades to the agent's executions, so it waits until none of
/// them is still queued, running or waiting for a decision.
#[tokio::test]
async fn agent_delete_refuses_while_an_execution_is_active() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Busy agent"))
        .await
        .unwrap();
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    for status in ["queued", "dispatched", "running", "awaiting_approval"] {
        sqlx::query("UPDATE executions SET status = $2 WHERE id = $1")
            .bind(execution.id)
            .bind(status)
            .execute(store.pool())
            .await
            .unwrap();
        let refused = store.delete_agent(org, agent.id).await.unwrap_err();
        let orbit_store::StoreError::InUse { used_by, .. } = refused else {
            panic!("{status}: expected in use, got {refused:?}");
        };
        assert_eq!(
            used_by,
            ["active execution (finish or cancel it first)"],
            "{status}"
        );
        assert_eq!(
            store
                .agent_delete_impact(org, agent.id)
                .await
                .unwrap()
                .used_by,
            used_by
        );
    }
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(execution.id)
        .execute(store.pool())
        .await
        .unwrap();
    // What ORBIT proposed for the agent goes with it.
    sqlx::query(
        "INSERT INTO self_learning_proposals (id, org_id, source_execution_id, resource_type, resource_id, base_version) \
         VALUES (gen_random_uuid(), $1, $2, 'agent', $3, 1)",
    )
    .bind(org)
    .bind(execution.id)
    .bind(agent.id)
    .execute(store.pool())
    .await
    .unwrap();
    store.delete_agent(org, agent.id).await.unwrap();
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM self_learning_proposals WHERE resource_id = $1")
            .bind(agent.id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(left, 0);
}

/// An organization keeps an active owner: the last one can be neither demoted nor
/// deactivated, and two owners removing each other at once leave one of them.
#[tokio::test]
async fn the_last_active_owner_is_kept() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, owner) = seed_org(&store).await;
    let last = |result: Result<orbit_store::User, orbit_store::StoreError>| match result {
        Err(orbit_store::StoreError::Conflict(message)) => message,
        other => panic!("expected a conflict, got {other:?}"),
    };
    assert_eq!(
        last(store.set_user_role_name(org, owner, "admin").await),
        "the organization needs at least one active owner"
    );
    assert_eq!(
        last(store.set_user_status(org, owner, "disabled").await),
        "the organization needs at least one active owner"
    );
    // The built-in role setter (OIDC role sync) is guarded the same way.
    assert_eq!(
        last(store.set_user_role(org, owner, UserRole::Viewer).await),
        "the organization needs at least one active owner"
    );
    let kept = store.get_user(org, owner).await.unwrap();
    assert_eq!(
        (kept.role.as_str(), kept.status.as_str()),
        ("owner", "active")
    );
    // Staying an owner, or becoming active, is never refused.
    store.set_user_role_name(org, owner, "owner").await.unwrap();
    store.set_user_status(org, owner, "active").await.unwrap();

    // With a second owner, one may go; a disabled owner does not count.
    let second = store
        .ensure_user(org, "second-owner@test.local", "Second", UserRole::Owner)
        .await
        .unwrap()
        .id;
    store
        .set_user_status(org, second, "disabled")
        .await
        .unwrap();
    last(store.set_user_role_name(org, owner, "operator").await);
    store
        .set_user_role_name(org, second, "viewer")
        .await
        .unwrap();
    store
        .set_user_role_name(org, second, "owner")
        .await
        .unwrap();
    store.set_user_status(org, second, "active").await.unwrap();
    store.set_user_role_name(org, owner, "admin").await.unwrap();
    store.set_user_role_name(org, owner, "owner").await.unwrap();

    // Each removes the other at the same moment: one change wins.
    for _ in 0..10 {
        let (a, b) = tokio::join!(
            store.set_user_status(org, owner, "disabled"),
            store.set_user_status(org, second, "disabled")
        );
        assert!(a.is_ok() != b.is_ok(), "{a:?} {b:?}");
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM users WHERE org_id = $1 AND role = 'owner' AND status = 'active'",
        )
        .bind(org)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(active, 1);
        store.set_user_status(org, owner, "active").await.unwrap();
        store.set_user_status(org, second, "active").await.unwrap();
        let (a, b) = tokio::join!(
            store.set_user_role_name(org, owner, "admin"),
            store.set_user_role_name(org, second, "admin")
        );
        assert!(a.is_ok() != b.is_ok(), "{a:?} {b:?}");
        store.set_user_role_name(org, owner, "owner").await.unwrap();
        store
            .set_user_role_name(org, second, "owner")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn claims_require_the_workers_advertised_connectors() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let mut definition = definition("Exchange Agent");
    definition.spec.connectors = vec![ConnectorBinding {
        connector: "exchange".into(),
        connection_id: Some(uuid::Uuid::now_v7()),
        alias: None,
        capabilities: vec!["mail.search".into()],
    }];
    definition.spec.triggers.clear();
    let (agent, version) = store
        .create_agent(org, Some(user), &definition)
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({
                "task": "x", "payload": {},
                "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() }
            }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("exchange-claim"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();

    let legacy = ["github".to_string(), "kubernetes".to_string()];
    assert!(
        store
            .claim_next_queued_with_capabilities(
                org,
                "legacy-worker",
                &["mock".into()],
                "local",
                &[],
                None,
                None,
                &legacy,
                Some("0.30.2"),
                &[],
            )
            .await
            .unwrap()
            .is_none(),
        "a worker without exchange tools must not claim the run"
    );

    let capable = ["exchange".to_string()];
    let claimed = store
        .claim_next_queued_with_capabilities(
            org,
            "current-worker",
            &["mock".into()],
            "local",
            &[],
            None,
            None,
            &capable,
            Some("0.34.0"),
            &[],
        )
        .await
        .unwrap()
        .expect("exchange-capable worker should claim");
    assert_eq!(claimed.id, execution.id);
    assert_eq!(claimed.worker_version.as_deref(), Some("0.34.0"));
}

#[tokio::test]
async fn claims_require_every_tool_the_execution_needs() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let mut definition = definition("Cluster Agent");
    definition.spec.required_tools = vec!["kubectl".into(), "helm".into()];
    definition.spec.triggers.clear();
    let (agent, version) = store
        .create_agent(org, Some(user), &definition)
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({
                "task": "x", "payload": {},
                "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() }
            }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("tools-claim"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    assert_eq!(execution.required_tools, vec!["helm", "kubectl"]);

    let connectors: Vec<String> = orbit_contracts::BROKER_CONNECTORS
        .iter()
        .map(|connector| (*connector).to_string())
        .collect();
    for (worker, tools) in [
        ("no-tools", vec![]),
        (
            "kubectl-only",
            vec!["kubectl".to_string(), "jq".to_string()],
        ),
    ] {
        assert!(
            store
                .claim_next_queued_with_capabilities(
                    org,
                    worker,
                    &["mock".into()],
                    "local",
                    &[],
                    None,
                    None,
                    &connectors,
                    Some("0.38.0"),
                    &tools,
                )
                .await
                .unwrap()
                .is_none(),
            "{worker} must not claim a run that needs helm and kubectl"
        );
    }
    // The legacy claim (no capability report) never takes a run that needs tools.
    assert!(store
        .claim_next_queued(org, "legacy", &["mock".into()], "local", &[], None, None)
        .await
        .unwrap()
        .is_none());

    let claimed = store
        .claim_next_queued_with_capabilities(
            org,
            "cluster-worker",
            &["mock".into()],
            "local",
            &[],
            None,
            None,
            &connectors,
            Some("0.38.0"),
            &["helm".into(), "kubectl".into(), "yq".into()],
        )
        .await
        .unwrap()
        .expect("a worker with both tools should claim");
    assert_eq!(claimed.id, execution.id);
    assert_eq!(claimed.required_tools, vec!["helm", "kubectl"]);
}

#[tokio::test]
async fn executions_snapshot_the_tools_their_skills_require() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let suffix = &uuid::Uuid::now_v7().simple().to_string()[20..];
    let agent_skill = format!("deploy-{suffix}");
    let run_skill = format!("plan-{suffix}");
    store
        .create_skill_by(
            org,
            Some(user),
            &agent_skill,
            "Deploy",
            "",
            "x\n",
            &serde_json::json!({}),
            &["helm".into(), "kubectl".into()],
        )
        .await
        .unwrap();
    let plan = store
        .create_skill_by(
            org,
            Some(user),
            &run_skill,
            "Plan",
            "",
            "x\n",
            &serde_json::json!({}),
            &[],
        )
        .await
        .unwrap();
    // A requirement change is a new version with its own checksum.
    let (plan, changed) = store
        .update_skill_versioned(
            org,
            plan.id,
            Some(user),
            &orbit_store::SkillChange {
                required_tools: Some(&["tofu".to_string()]),
                ..Default::default()
            },
            Some(1),
        )
        .await
        .unwrap();
    assert!(changed);
    assert_eq!(plan.version, 2);
    let v1 = store.get_skill_version(org, plan.id, 1).await.unwrap();
    let v2 = store.get_skill_version(org, plan.id, 2).await.unwrap();
    assert!(v1.required_tools.is_empty());
    assert_eq!(v2.required_tools, vec!["tofu"]);
    assert_ne!(v1.checksum, v2.checksum);

    let mut definition = definition("Skilled Agent");
    definition.spec.skills = vec![agent_skill.clone()];
    definition.spec.required_tools = vec!["kubectl".into(), "jq".into()];
    definition.spec.triggers.clear();
    let (agent, version) = store
        .create_agent(org, Some(user), &definition)
        .await
        .unwrap();
    let run_skills = [run_skill.clone()];
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({
                "task": "x", "payload": {},
                "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() }
            }),
            session_ref: None,
            skills: &run_skills,
            timeout_seconds: 30,
            requested_by: Some(user),
            idempotency_key: Some("skill-tools"),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    assert_eq!(
        execution.required_tools,
        vec!["helm", "jq", "kubectl", "tofu"]
    );
}

#[tokio::test]
async fn worker_heartbeats_keep_version_and_connector_capabilities() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let issued = orbit_security::issue_worker_token();
    let token = store
        .create_worker_token(org, None, "capabilities", &issued.prefix, &issued.hash, &[])
        .await
        .unwrap();
    let worker_id = format!("worker-caps-{}", uuid::Uuid::now_v7());
    store
        .upsert_worker_heartbeat_with_metadata(
            org,
            token.id,
            &worker_id,
            &["opencode".into()],
            "kubernetes",
            Some("worker-caps-pod"),
            Some("0.34.0"),
            &["github".into(), "exchange".into()],
            &[orbit_contracts::WorkerToolReport {
                slug: "kubectl".into(),
                version: Some("1.31.0".into()),
            }],
            None,
            None,
        )
        .await
        .unwrap();

    let workers = store.list_worker_heartbeats(org).await.unwrap();
    let worker = workers
        .iter()
        .find(|worker| worker.worker_id == worker_id)
        .expect("heartbeat");
    assert_eq!(worker.version.as_deref(), Some("0.34.0"));
    assert_eq!(worker.connectors, ["github", "exchange"]);
    assert_eq!(worker.tools.0.len(), 1);
    assert_eq!(worker.tools.0[0].slug, "kubectl");
    assert_eq!(worker.tools.0[0].version.as_deref(), Some("1.31.0"));
    assert_eq!(worker.token_id, Some(token.id));
    assert_eq!(worker.token_name.as_deref(), Some("capabilities"));
    let _ = user;
}

#[tokio::test]
async fn worker_tokens_can_expire() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _user) = seed_org(&store).await;
    let issued = orbit_security::issue_worker_token();
    let token = store
        .create_worker_token_with_expiry(
            org,
            None,
            "expiring",
            &issued.prefix,
            &issued.hash,
            &[],
            Some(chrono::Utc::now() - chrono::Duration::seconds(1)),
        )
        .await
        .unwrap();
    assert!(token.expires_at.is_some());
    assert!(store
        .find_worker_token_by_hash(&issued.hash)
        .await
        .unwrap()
        .is_none());
}

/// #425: a team-run idempotency key is unique per organization, can be looked up, and a
/// run without a key never collides.
#[tokio::test]
async fn team_run_idempotency_keys_are_unique_per_org() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (other_org, other_user) = seed_org(&store).await;
    let team = store
        .create_agent_team(
            org,
            "Idempotent Team",
            "",
            &serde_json::json!({}),
            Some(user),
        )
        .await
        .unwrap();
    let other_team = store
        .create_agent_team(
            other_org,
            "Idempotent Team",
            "",
            &serde_json::json!({}),
            Some(other_user),
        )
        .await
        .unwrap();

    let first = store
        .create_team_run_with_key(
            org,
            team.id,
            &serde_json::json!({}),
            Some(user),
            Some("k-1"),
        )
        .await
        .unwrap();
    assert_eq!(first.idempotency_key.as_deref(), Some("k-1"));
    let duplicate = store
        .create_team_run_with_key(
            org,
            team.id,
            &serde_json::json!({}),
            Some(user),
            Some("k-1"),
        )
        .await
        .unwrap_err();
    assert!(duplicate.is_unique_violation(), "{duplicate}");

    let found = store
        .get_team_run_by_idempotency_key(org, "k-1")
        .await
        .unwrap()
        .expect("run by key");
    assert_eq!(found.id, first.id);
    assert!(store
        .get_team_run_by_idempotency_key(other_org, "k-1")
        .await
        .unwrap()
        .is_none());

    // The same key in another organization is a different run.
    store
        .create_team_run_with_key(
            other_org,
            other_team.id,
            &serde_json::json!({}),
            Some(other_user),
            Some("k-1"),
        )
        .await
        .unwrap();
    // Runs without a key never collide.
    for _ in 0..2 {
        let run = store
            .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
            .await
            .unwrap();
        assert!(run.idempotency_key.is_none());
    }

    // #695: the caller may choose the id, so the input can name its own run. The id
    // is stored as given, the key rules are the same, and an id is used once.
    let chosen = uuid::Uuid::now_v7();
    let input = serde_json::json!({"deliveryBinding": {"attempt": chosen}});
    let named = store
        .create_team_run_as(org, team.id, chosen, &input, Some(user), Some("k-2"))
        .await
        .unwrap();
    assert_eq!(
        (named.id, &named.input, named.status.as_str()),
        (chosen, &input, "running")
    );
    assert_eq!(store.get_team_run(org, chosen).await.unwrap().input, input);
    let same_key = store
        .create_team_run_as(
            org,
            team.id,
            uuid::Uuid::now_v7(),
            &input,
            Some(user),
            Some("k-2"),
        )
        .await
        .unwrap_err();
    assert!(same_key.is_unique_violation(), "{same_key}");
    let same_id = store
        .create_team_run_as(org, team.id, chosen, &input, Some(user), None)
        .await
        .unwrap_err();
    assert!(same_id.is_unique_violation(), "{same_id}");
}

#[tokio::test]
async fn team_schedule_triggers_are_synced_with_the_team() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(
            org,
            "Scheduled team",
            "",
            &serde_json::json!({}),
            Some(user),
        )
        .await
        .unwrap();
    store
        .sync_team_triggers(
            org,
            team.id,
            &[TriggerSpec::Schedule {
                cron: "0 9 * * 1-5".into(),
                timezone: Some("Europe/Amsterdam".into()),
                task: Some("Daily review".into()),
            }],
            Some(user),
            None,
            "private",
        )
        .await
        .unwrap();

    let triggers = store
        .list_triggers(org, None, Some(team.id), None)
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].agent_id, None);
    assert_eq!(triggers[0].agent_team_id, Some(team.id));
    assert_eq!(triggers[0].config["task"], "Daily review");
    assert!(triggers[0].next_run_at.is_some());

    // Saving the team without triggers removes the managed schedule.
    store
        .sync_team_triggers(org, team.id, &[], Some(user), None, "private")
        .await
        .unwrap();
    assert!(store
        .list_triggers(org, None, Some(team.id), None)
        .await
        .unwrap()
        .is_empty());
}

/// The stored test result describes one endpoint and one credential: it survives edits
/// that leave both alone and is forgotten when either changes.
#[tokio::test]
async fn provider_test_result_is_kept_until_the_tested_target_changes() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _user) = seed_org(&store).await;
    let config = serde_json::json!({ "baseUrl": "http://gateway.test/v1", "model": "m1" });
    let provider = store
        .create_provider(
            org,
            None,
            "Tested Gateway",
            "openai_compatible",
            &config,
            None,
            true,
        )
        .await
        .unwrap();
    assert!(provider.last_test_at.is_none());

    // Recording does not count as an edit of the provider.
    store
        .record_provider_test(&provider, true, 12, 3, None)
        .await
        .unwrap();
    let tested = store.get_provider(org, provider.id).await.unwrap();
    assert_eq!(tested.last_test_ok, Some(true));
    assert_eq!(tested.last_test_latency_ms, Some(12));
    assert_eq!(tested.last_test_model_count, Some(3));
    assert_eq!(tested.updated_at, provider.updated_at);

    // A rename, a disable and a config edit that keeps the base URL all keep the result.
    let same_target = serde_json::json!({ "baseUrl": "http://gateway.test/v1/", "model": "m2" });
    let kept = store
        .update_provider(
            org,
            provider.id,
            Some("Tested Gateway 2"),
            Some(&same_target),
            None,
            Some(false),
        )
        .await
        .unwrap();
    assert_eq!(kept.last_test_ok, Some(true));

    // A new credential forgets it.
    let reference = format!("provider/{}", uuid::Uuid::now_v7());
    store
        .put_secret(Some(org), &reference, &SecretValue::new("sk-new"), "test")
        .await
        .unwrap();
    let rekeyed = store
        .update_provider(org, provider.id, None, None, Some(&reference), None)
        .await
        .unwrap();
    assert!(rekeyed.last_test_at.is_none());
    assert!(rekeyed.last_test_ok.is_none());

    // A test of the old credential that ends now says nothing about the new one.
    store
        .record_provider_test(&provider, true, 12, 3, None)
        .await
        .unwrap();
    let rekeyed = store.get_provider(org, provider.id).await.unwrap();
    assert!(rekeyed.last_test_at.is_none());

    // A long failure is stored bounded, and a new base URL forgets it.
    store
        .record_provider_test(&rekeyed, false, 0, 0, Some(&"x".repeat(1000)))
        .await
        .unwrap();
    let failed = store.get_provider(org, provider.id).await.unwrap();
    assert_eq!(failed.last_test_ok, Some(false));
    assert_eq!(failed.last_test_error.as_deref().map(str::len), Some(300));
    let moved = serde_json::json!({ "baseUrl": "http://other.test/v1", "model": "m2" });
    let cleared = store
        .update_provider(org, provider.id, None, Some(&moved), None, None)
        .await
        .unwrap();
    assert!(cleared.last_test_at.is_none());
    assert!(cleared.last_test_error.is_none());
}

/// #88: one worker at a time holds a running runtime's instance, and only the current
/// grant (worker, token, fence) can renew or release it.
#[tokio::test]
async fn runtime_instance_lease_is_exclusive_and_fenced() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, _) = store
        .create_agent(org, Some(user), &definition("Leased runtime"))
        .await
        .unwrap();
    let runtime = store
        .create_agent_runtime(org, agent.id, "watch", "mock", 60, Some(user))
        .await
        .unwrap();
    assert_eq!(runtime.instance_fence, 0);
    assert!(runtime.current_instance(chrono::Utc::now()).is_none());
    let (token_a, token_b) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());

    let first = store
        .acquire_runtime_instance(org, runtime.id, token_a, "worker-a", 90)
        .await
        .unwrap()
        .expect("free lease is granted");
    assert_eq!(first.instance_fence, 1);
    let shown = first.current_instance(chrono::Utc::now()).unwrap();
    assert_eq!(shown.worker_id, "worker-a");
    assert_eq!(shown.state, "starting");

    // Another worker, and the same worker id under another token, are refused.
    for (token, worker) in [(token_b, "worker-b"), (token_b, "worker-a")] {
        assert!(store
            .acquire_runtime_instance(org, runtime.id, token, worker, 90)
            .await
            .unwrap()
            .is_none());
    }
    // Another organization cannot touch it.
    let (other_org, _) = seed_org(&store).await;
    assert!(store
        .acquire_runtime_instance(other_org, runtime.id, token_a, "worker-a", 90)
        .await
        .unwrap()
        .is_none());
    assert!(!store
        .renew_runtime_instance(other_org, runtime.id, token_a, "worker-a", 1, "idle", 90)
        .await
        .unwrap());

    // Only the holder with the current fence renews.
    assert!(store
        .renew_runtime_instance(org, runtime.id, token_a, "worker-a", 1, "idle", 90)
        .await
        .unwrap());
    for (token, worker, fence) in [
        (token_b, "worker-a", 1),
        (token_a, "worker-b", 1),
        (token_a, "worker-a", 0),
        (token_a, "worker-a", 2),
    ] {
        assert!(
            !store
                .renew_runtime_instance(org, runtime.id, token, worker, fence, "busy", 90)
                .await
                .unwrap(),
            "{worker} fence {fence}"
        );
    }
    let row = store
        .get_agent_runtime_by_id(org, runtime.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.instance_state.as_deref(), Some("idle"));
    // Lease bookkeeping never moves the runtime's own clock or status.
    assert_eq!(row.updated_at, runtime.updated_at);
    assert_eq!(row.next_run_at, runtime.next_run_at);
    assert_eq!(row.status, "running");

    // The same worker asking again (it restarted) gets a new fence; the old one is dead.
    let again = store
        .acquire_runtime_instance(org, runtime.id, token_a, "worker-a", 90)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.instance_fence, 2);
    assert!(!store
        .renew_runtime_instance(org, runtime.id, token_a, "worker-a", 1, "idle", 90)
        .await
        .unwrap());
    assert!(
        !store
            .release_runtime_instance(org, runtime.id, token_a, "worker-a", 1)
            .await
            .unwrap(),
        "a stale fence releases nothing"
    );

    // A lapsed lease can be taken over, and the previous holder is fenced off.
    sqlx::query(
        "UPDATE agent_runtimes SET instance_lease_until = now() - interval '1 second' WHERE id = $1",
    )
    .bind(runtime.id)
    .execute(store.pool())
    .await
    .unwrap();
    let lapsed = store
        .get_agent_runtime_by_id(org, runtime.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        lapsed.current_instance(chrono::Utc::now()).is_none(),
        "a lapsed lease is not shown"
    );
    let taken = store
        .acquire_runtime_instance(org, runtime.id, token_b, "worker-b", 90)
        .await
        .unwrap()
        .expect("lapsed lease is taken over");
    assert_eq!(taken.instance_fence, 3);
    assert!(!store
        .renew_runtime_instance(org, runtime.id, token_a, "worker-a", 2, "idle", 90)
        .await
        .unwrap());

    // Release frees it and keeps the fence, so fences never repeat.
    assert!(store
        .release_runtime_instance(org, runtime.id, token_b, "worker-b", 3)
        .await
        .unwrap());
    let freed = store
        .acquire_runtime_instance(org, runtime.id, token_a, "worker-a", 90)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(freed.instance_fence, 4);

    // A runtime that is no longer running grants and renews nothing.
    store
        .request_agent_runtime_stop(runtime.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!store
        .renew_runtime_instance(org, runtime.id, token_a, "worker-a", 4, "idle", 90)
        .await
        .unwrap());
    assert!(store
        .acquire_runtime_instance(org, runtime.id, token_a, "worker-a", 90)
        .await
        .unwrap()
        .is_none());
    let stopping = store
        .get_agent_runtime_by_id(org, runtime.id)
        .await
        .unwrap()
        .unwrap();
    assert!(stopping.current_instance(chrono::Utc::now()).is_none());
    // The holder can still give it back.
    assert!(store
        .release_runtime_instance(org, runtime.id, token_a, "worker-a", 4)
        .await
        .unwrap());
}

/// Two workers asking at the same moment: exactly one is granted.
#[tokio::test]
async fn concurrent_instance_lease_requests_grant_one() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, _) = store
        .create_agent(org, Some(user), &definition("Contended runtime"))
        .await
        .unwrap();
    let runtime = store
        .create_agent_runtime(org, agent.id, "watch", "mock", 60, Some(user))
        .await
        .unwrap();
    let attempts = (0..8).map(|index| {
        let store = store.clone();
        tokio::spawn(async move {
            store
                .acquire_runtime_instance(
                    org,
                    runtime.id,
                    uuid::Uuid::now_v7(),
                    &format!("worker-{index}"),
                    90,
                )
                .await
                .unwrap()
                .is_some()
        })
    });
    let mut granted = 0;
    for attempt in attempts {
        if attempt.await.unwrap() {
            granted += 1;
        }
    }
    assert_eq!(granted, 1);
}

/// #997: a replica that looked at an earlier run may not claim the tick that belongs to a
/// run started since: it would start a second one next to it.
#[tokio::test]
async fn a_runtime_tick_is_claimed_only_for_the_run_that_was_checked() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Ticking runtime"))
        .await
        .unwrap();
    let runtime = store
        .create_agent_runtime(org, agent.id, "watch", "mock", 60, Some(user))
        .await
        .unwrap();
    let started = queued_execution(&store, org, user, &agent, &version)
        .await
        .id;
    store
        .record_agent_runtime_launch(runtime.id, started, true, chrono::Utc::now())
        .await
        .unwrap();
    let lease = chrono::Utc::now() + chrono::Duration::seconds(5);
    // Read before that run was started.
    assert!(store
        .claim_agent_runtime_tick(runtime.id, None, lease)
        .await
        .unwrap()
        .is_none());
    assert!(store
        .claim_agent_runtime_tick(runtime.id, Some(started), lease)
        .await
        .unwrap()
        .is_some());
}

/// #88: a restart keeps a running runtime, takes the instance lease from its holder
/// without resetting the fence, and never revives a runtime that is stopping or stopped.
#[tokio::test]
async fn restarting_a_runtime_is_in_place_and_only_for_a_running_one() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, _) = store
        .create_agent(org, Some(user), &definition("Restarted runtime"))
        .await
        .unwrap();
    let runtime = store
        .create_agent_runtime(org, agent.id, "watch", "mock", 60, Some(user))
        .await
        .unwrap();
    let now = chrono::Utc::now;
    assert_eq!(
        runtime.condition(now(), None).phase,
        orbit_domain::RuntimePhase::Starting
    );
    assert!(runtime.restarted_at.is_none());

    let token = uuid::Uuid::now_v7();
    store
        .acquire_runtime_instance(org, runtime.id, token, "worker-a", 90)
        .await
        .unwrap()
        .expect("lease");
    store
        .advance_agent_runtime(
            runtime.id,
            Some("boom"),
            now() + chrono::Duration::minutes(10),
        )
        .await
        .unwrap();

    let restarted = store
        .restart_agent_runtime(runtime.id)
        .await
        .unwrap()
        .expect("a running runtime restarts");
    assert_eq!(restarted.id, runtime.id);
    assert_eq!(restarted.status, "running");
    assert!(restarted.restarted_at.is_some());
    assert!(restarted.last_error.is_none());
    assert!(restarted.next_run_at <= now());
    assert!(restarted.current_instance(now()).is_none());
    assert_eq!(restarted.instance_fence, 1, "the fence is kept");
    let shown = restarted.clone().presented(now(), None);
    assert_eq!(shown.phase, Some(orbit_domain::RuntimePhase::Starting));
    assert!(shown.phase_reason.unwrap().contains("restarted"));

    // The previous holder can neither renew nor release; a new grant gets a new fence.
    assert!(!store
        .renew_runtime_instance(org, runtime.id, token, "worker-a", 1, "idle", 90)
        .await
        .unwrap());
    assert!(!store
        .release_runtime_instance(org, runtime.id, token, "worker-a", 1)
        .await
        .unwrap());
    let again = store
        .acquire_runtime_instance(org, runtime.id, uuid::Uuid::now_v7(), "worker-b", 90)
        .await
        .unwrap()
        .expect("the lease is free after a restart");
    assert_eq!(again.instance_fence, 2);

    // Stopping and stopped runtimes stay as they are.
    store.request_agent_runtime_stop(runtime.id).await.unwrap();
    assert!(store
        .restart_agent_runtime(runtime.id)
        .await
        .unwrap()
        .is_none());
    store.finish_agent_runtime_stop(runtime.id).await.unwrap();
    assert!(store
        .restart_agent_runtime(runtime.id)
        .await
        .unwrap()
        .is_none());
    let stopped = store
        .get_agent_runtime_by_id(org, runtime.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.status, "stopped");
    assert_eq!(
        stopped.condition(now(), None).phase,
        orbit_domain::RuntimePhase::Stopped
    );
}

#[tokio::test]
async fn github_write_requires_a_matching_receipt_before_another_start() {
    use orbit_contracts::{GITHUB_WRITE_OK, GITHUB_WRITE_START};
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Guard"))
        .await
        .unwrap();
    let run = queued_execution(&store, org, user, &agent, &version).await;
    store.claim_execution(run.id, "guard").await.unwrap();
    store.mark_execution_running(run.id, None).await.unwrap();
    let first = serde_json::json!({"writeId":"first"});
    let second = serde_json::json!({"writeId":"second"});
    let start = || {
        store.append_execution_event(
            org,
            run.id,
            "tool_call",
            LogLevel::Info,
            GITHUB_WRITE_START,
            &first,
        )
    };
    let (a, b) = tokio::join!(start(), start());
    assert_ne!(a.is_ok(), b.is_ok());
    store
        .append_execution_event(
            org,
            run.id,
            "tool_call",
            LogLevel::Info,
            GITHUB_WRITE_OK,
            &second,
        )
        .await
        .unwrap();
    assert!(matches!(
        start().await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
    store
        .append_execution_event(
            org,
            run.id,
            "tool_call",
            LogLevel::Info,
            GITHUB_WRITE_OK,
            &first,
        )
        .await
        .unwrap();
    assert_eq!(
        store.github_write_uncertain(run.id).await.unwrap(),
        Some(false)
    );
    start().await.unwrap();
    assert_eq!(
        store.github_write_uncertain(run.id).await.unwrap(),
        Some(true)
    );
}

/// #657: receipts are bound to the claiming worker and its dispatch, a
/// confirmation answers one intent, and unreadable verifications stop retrying.
#[tokio::test]
async fn github_write_receipts_and_delivery_verifications_are_durable_and_bounded() {
    use orbit_contracts::delivery::{
        DeliveryVerification, GithubWriteConfirmation, GithubWriteIntent, GithubWriteReceipt,
    };
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("delivery"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(org, "delivery", "", &json!({}), Some(user))
        .await
        .unwrap();
    let run = store
        .create_team_run(org, team.id, &json!({}), Some(user))
        .await
        .unwrap();
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    sqlx::query("UPDATE executions SET team_run_id=$2 WHERE id=$1")
        .bind(execution.id)
        .bind(run.id)
        .execute(store.pool())
        .await
        .unwrap();
    let token = |name: &'static str| {
        let store = &store;
        async move {
            let issued = orbit_security::issue_worker_token();
            store
                .create_worker_token(org, None, name, &issued.prefix, &issued.hash, &[])
                .await
                .unwrap()
                .id
        }
    };
    let (worker, other) = (token("delivery").await, token("delivery-other").await);
    store
        .claim_execution(execution.id, "delivery")
        .await
        .unwrap();
    store
        .bind_execution_worker_token(execution.id, worker)
        .await
        .unwrap();
    let running = store
        .mark_execution_running(execution.id, None)
        .await
        .unwrap()
        .unwrap();
    let sha = "a".repeat(40);
    let push = GithubWriteIntent {
        version: 1,
        write_id: uuid::Uuid::now_v7(),
        capability: "repo.push".into(),
        dispatched_at: running.started_at.unwrap(),
        connection_id: uuid::Uuid::now_v7(),
        repository: "acme/app".into(),
        branch: "orbit/12".into(),
        base: None,
        sha: Some(sha.clone()),
        approval_id: None,
        proposal_digest: None,
    };
    let pushed = GithubWriteConfirmation {
        write_id: push.write_id,
        capability: "repo.push".into(),
        repository: "acme/app".into(),
        branch: "orbit/12".into(),
        sha: sha.clone(),
        pull: None,
    };
    let record = |token: uuid::Uuid, receipt: GithubWriteReceipt| {
        let (store, running) = (&store, &running);
        async move { store.record_github_write(running, token, &receipt).await }
    };
    let intent = GithubWriteReceipt::Intent;
    let confirmation = GithubWriteReceipt::Confirmation;

    // Not this worker, not this dispatch, not a valid identity, no intent yet.
    assert!(record(other, intent(push.clone())).await.is_err());
    let mut stale = push.clone();
    stale.dispatched_at -= chrono::Duration::seconds(1);
    assert!(record(worker, intent(stale)).await.is_err());
    let mut text = push.clone();
    text.repository = "https://github.com/acme/app".into();
    assert!(record(worker, intent(text)).await.is_err());
    assert!(record(worker, confirmation(pushed.clone())).await.is_err());
    // An approval that was never consumed for this proposal covers nothing.
    let mut claimed = push.clone();
    claimed.approval_id = Some(uuid::Uuid::now_v7());
    claimed.proposal_digest = Some("d".repeat(64));
    assert!(record(worker, intent(claimed)).await.is_err());
    assert!(store
        .github_write_receipts(run.id)
        .await
        .unwrap()
        .is_empty());

    // Replays are no-ops. A different intent or confirmation for the same write is refused.
    for _ in 0..2 {
        record(worker, intent(push.clone())).await.unwrap();
    }
    let mut changed = push.clone();
    changed.sha = Some("b".repeat(40));
    assert!(record(worker, intent(changed)).await.is_err());
    // While the first write is on its way another one is refused, and leaves no receipt.
    let mut beside = push.clone();
    beside.write_id = uuid::Uuid::now_v7();
    let marker = |message: &'static str| {
        let (store, running) = (&store, &running);
        async move {
            let data = serde_json::json!({ "writeId": push.write_id });
            store
                .append_execution_event(
                    org,
                    running.id,
                    "tool_call",
                    LogLevel::Info,
                    message,
                    &data,
                )
                .await
                .unwrap()
        }
    };
    marker(orbit_contracts::GITHUB_WRITE_START).await;
    assert!(matches!(
        record(worker, intent(beside)).await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
    marker(orbit_contracts::GITHUB_WRITE_OK).await;
    assert_eq!(store.github_write_receipts(run.id).await.unwrap().len(), 1);
    assert!(record(other, confirmation(pushed.clone())).await.is_err());
    let mut moved = pushed.clone();
    moved.sha = "b".repeat(40);
    assert!(record(worker, confirmation(moved.clone())).await.is_err());
    for _ in 0..2 {
        record(worker, confirmation(pushed.clone())).await.unwrap();
    }
    // Once confirmed, the intent cannot be replayed into an unconfirmed state.
    assert!(record(worker, intent(push.clone())).await.is_err());

    // #672: the approval of a combined delivery covers its push and its pull request,
    // each once, for the commit it names.
    let args = json!({"message": "Fix", "branch": "orbit/13", "base": "main", "title": "Fix"});
    let delivery = orbit_contracts::proposal::GitProposal {
        version: 1,
        operation: orbit_contracts::proposal::DELIVER.into(),
        connection_id: push.connection_id,
        repository: "acme/app".into(),
        base: "main".into(),
        branch: "orbit/13".into(),
        head: "c".repeat(40),
        tree: "d".repeat(40),
        base_sha: "e".repeat(40),
        paths: vec!["a.txt".into()],
        dispatched_at: running.started_at.unwrap(),
        arguments_hash: orbit_domain::canonical_checksum(&args),
        policy_hash: "f".repeat(64),
    };
    let approval = store
        .create_approval(
            org,
            execution.id,
            json!({"capability": delivery.operation, "connector": "github",
                "connectionId": delivery.connection_id, "arguments": args,
                "argumentsTruncated": false, "proposal": delivery,
                "proposalDigest": delivery.digest()}),
            Some(chrono::Utc::now() + chrono::Duration::minutes(5)),
        )
        .await
        .unwrap();
    let decided = store
        .decide_approval(
            org,
            approval.id,
            "approved",
            user,
            Some(&delivery.review_comment()),
        )
        .await
        .unwrap();
    store
        .consume_git_approval(&decided, worker, &delivery.digest())
        .await
        .unwrap();
    for capability in ["repo.push", "pulls.create"] {
        let pull = capability == "pulls.create";
        let step = GithubWriteIntent {
            write_id: uuid::Uuid::now_v7(),
            capability: capability.into(),
            branch: "orbit/13".into(),
            base: pull.then(|| "main".into()),
            sha: Some(delivery.head.clone()),
            approval_id: Some(approval.id),
            proposal_digest: Some(delivery.digest()),
            ..push.clone()
        };
        // Another commit than the reviewed one is not covered.
        let mut moved = step.clone();
        moved.sha = Some("9".repeat(40));
        assert!(record(worker, intent(moved)).await.is_err());
        record(worker, intent(step.clone())).await.unwrap();
        record(
            worker,
            confirmation(GithubWriteConfirmation {
                write_id: step.write_id,
                capability: capability.into(),
                repository: "acme/app".into(),
                branch: "orbit/13".into(),
                sha: delivery.head.clone(),
                pull: pull.then(|| orbit_contracts::delivery::PullIdentity {
                    number: 7,
                    id: 9007,
                    base: "main".into(),
                    base_sha: delivery.base_sha.clone(),
                }),
            }),
        )
        .await
        .unwrap();
        // The same step again is another write, which the approval does not cover.
        let again = GithubWriteIntent {
            write_id: uuid::Uuid::now_v7(),
            ..step
        };
        assert!(record(worker, intent(again)).await.is_err(), "{capability}");
    }
    // A rejected combined request is a refused write of the task. The run is read
    // through its queue item.
    let queued = store
        .try_enqueue_team_item(org, team.id, "acme/app#1", Some("acme/app"), &json!({}), 3)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE team_queue_items SET team_run_id=$2 WHERE id=$1")
        .bind(queued.id)
        .bind(run.id)
        .execute(store.pool())
        .await
        .unwrap();
    assert!(store
        .github_queue_evidence(run.id)
        .await
        .unwrap()
        .rejected
        .is_none());
    let refused = store
        .create_approval(
            org,
            execution.id,
            json!({"capability": "repo.deliver", "connector": "github"}),
            None,
        )
        .await
        .unwrap();
    store
        .decide_approval(org, refused.id, "rejected", user, None)
        .await
        .unwrap();
    assert_eq!(
        store
            .github_queue_evidence(run.id)
            .await
            .unwrap()
            .rejected
            .as_deref(),
        Some("repo.deliver")
    );

    // A cancelled execution reserves no new write but may still confirm a finished one.
    let late = GithubWriteIntent {
        write_id: uuid::Uuid::now_v7(),
        ..push.clone()
    };
    record(worker, intent(late.clone())).await.unwrap();
    store
        .request_execution_cancel(org, execution.id)
        .await
        .unwrap();
    let after_cancel = GithubWriteIntent {
        write_id: uuid::Uuid::now_v7(),
        ..push.clone()
    };
    assert!(record(worker, intent(after_cancel)).await.is_err());
    record(
        worker,
        confirmation(GithubWriteConfirmation {
            write_id: late.write_id,
            ..pushed.clone()
        }),
    )
    .await
    .unwrap();
    let rows = store.github_write_receipts(run.id).await.unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].intent.0, push);
    assert_eq!(rows[0].confirmation.as_ref().unwrap().0, pushed);
    assert!(rows.iter().all(|row| row.confirmed_at.is_some()));

    // Unreadable results schedule four more reads, then wait for an operator.
    use DeliveryVerification::*;
    let save = |status| {
        let store = &store;
        async move {
            store
                .save_delivery_verification(org, run.id, status, "reason", &json!({"pull": 7}))
                .await
                .unwrap()
        }
    };
    assert!(store
        .save_delivery_verification(uuid::Uuid::now_v7(), run.id, Verified, "x", &json!({}))
        .await
        .is_err());
    let backoff = orbit_store::github_delivery::UNREADABLE_BACKOFF_MINUTES;
    for attempt in 1..=backoff.len() + 1 {
        let saved = save(Unreadable).await;
        assert_eq!(saved.unreadable_attempts as usize, attempt);
        match backoff.get(attempt - 1) {
            Some(minutes) => {
                let wait = saved.next_check_at.unwrap() - saved.checked_at;
                // The two timestamps are taken a moment apart.
                assert_eq!(
                    (wait.num_seconds() + 30) / 60,
                    *minutes,
                    "attempt {attempt}"
                );
            }
            None => assert!(saved.next_check_at.is_none(), "retries must run out"),
        }
    }
    // The claim is narrowed to this test's organization, so no other test's row is
    // taken and none of theirs fills the limit (#665).
    let claimed = store
        .claim_due_delivery_verifications(1000, Some(org))
        .await
        .unwrap();
    assert!(!claimed.contains(&(org, run.id)), "{claimed:?}");
    // A readable result is final and resets the count. A later outage starts over.
    let verified = save(Verified).await;
    assert_eq!(
        (
            verified.status.as_str(),
            verified.unreadable_attempts,
            verified.next_check_at
        ),
        ("verified", 0, None)
    );
    assert_eq!(verified.observed, json!({"pull": 7}));
    let again = save(Unreadable).await;
    assert_eq!(again.unreadable_attempts, 1);
    // Only a due row is claimed, and a claim hides it from a second replica.
    let claimed = store
        .claim_due_delivery_verifications(1000, Some(org))
        .await
        .unwrap();
    assert!(!claimed.contains(&(org, run.id)), "{claimed:?}");
    sqlx::query(
        "UPDATE github_delivery_verifications SET next_check_at=now() WHERE team_run_id=$1",
    )
    .bind(run.id)
    .execute(store.pool())
    .await
    .unwrap();
    let due = store
        .claim_due_delivery_verifications(1000, Some(org))
        .await
        .unwrap();
    assert!(due.contains(&(org, run.id)), "{due:?}");
    let second = store
        .claim_due_delivery_verifications(1000, Some(org))
        .await
        .unwrap();
    assert!(!second.contains(&(org, run.id)));
    assert_eq!(
        store
            .get_delivery_verification(org, run.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "unreadable"
    );
    assert!(store
        .get_delivery_verification(uuid::Uuid::now_v7(), run.id)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn check_history_survives_reconnect_and_separates_dispatches() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Receipts"))
        .await
        .unwrap();
    let execution = queued_execution(&store, org, user, &agent, &version).await;
    assert!(store.check_plan(&execution).await.unwrap().is_none());
    for day in [1, 2] {
        let at = chrono::DateTime::from_timestamp(day * 86400, 0).unwrap();
        let data = serde_json::json!({"check":"node-test-v1","phase":"final","dispatchedAt":at,
            "startedAt":at,"finishedAt":at,"result":"cancelled"});
        sqlx::query("INSERT INTO execution_checks (execution_id,dispatched_at,repository,report) VALUES ($1,$2,'acme/app',$3)")
            .bind(execution.id).bind(at).bind(data).execute(store.pool()).await.unwrap();
    }
    drop(store);
    let reopened = test_store().await.unwrap();
    let rows = reopened.execution_checks(org, execution.id).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].1.dispatched_at < rows[1].1.dispatched_at);
    assert_eq!(
        rows[1].1.result,
        orbit_contracts::checks::ResultKind::Cancelled
    );
}

/// #696: a version 2 check receipt is stored for the attempt the run's own binding
/// gives, with the project by its id on its instance; it is written once per
/// dispatch, check and phase; a run without a binding takes none; and rows written
/// before the migration keep their NULL binding and still read as version 1.
#[tokio::test]
async fn bound_check_receipts_are_stored_for_the_runs_own_attempt() {
    use orbit_contracts::binding::DeliveryBinding;
    use orbit_contracts::checks::{BoundCheckReport, CheckReport, Phase, ResultKind};
    use orbit_domain::work::{CodeHost, CodeHostKind, RepositoryRef};
    use orbit_store::StoreError;
    use uuid::Uuid;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Bound receipts"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(
            org,
            "Bound receipts",
            "",
            &serde_json::json!({}),
            Some(user),
        )
        .await
        .unwrap();
    let host =
        CodeHost::from_api_base(CodeHostKind::Gitlab, "https://gitlab.example.com/api/v4").unwrap();
    let connection = Uuid::now_v7();
    let policy = serde_json::json!({"version":"v1","goal":{"kind":"tested_pull_request",
        "baseBranch":"main","headPrefix":"orbit/","requiredChecks":["node-test-v1"]}});
    let binding = |attempt: Uuid, project: u64| {
        DeliveryBinding::freeze(
            org,
            RepositoryRef::new(host.clone(), Some(project), "acme/platform/api").unwrap(),
            "acme/platform/api#7",
            None,
            None,
            &serde_json::from_value(policy.clone()).unwrap(),
            attempt,
            connection,
        )
        .unwrap()
    };
    let token = store
        .create_worker_token(
            org,
            None,
            "bound-checks",
            "pre",
            &format!("hash-{}", Uuid::now_v7()),
            &[],
        )
        .await
        .unwrap();
    // A run with a binding (or without one), and its dispatched execution.
    let dispatched = |input: serde_json::Value, id: Uuid| {
        let (store, agent, version) = (&store, &agent, &version);
        async move {
            let run = store
                .create_team_run_as(org, team.id, id, &input, Some(user), None)
                .await
                .unwrap();
            let execution = store
                .create_execution(NewExecution {
                    org_id: org,
                    agent_id: agent.id,
                    agent_version_id: version.id,
                    agent_name: &agent.name,
                    harness_kind: HarnessKind::Mock,
                    trigger_source: TriggerSource::Manual,
                    placement: "auto",
                    trigger_id: None,
                    input: serde_json::json!({"task": "x", "payload": {},
                        "provenance": {"source": "test", "trusted": true, "receivedAt": chrono::Utc::now()}}),
                    session_ref: None,
                    skills: &[],
                    timeout_seconds: 30,
                    requested_by: Some(user),
                    idempotency_key: None,
                    team_run_id: Some(run.id),
                    team_step_index: Some(0),
                })
                .await
                .unwrap();
            store
                .claim_execution(execution.id, "bound-checks")
                .await
                .unwrap();
            store
                .bind_execution_worker_token(execution.id, token.id)
                .await
                .unwrap();
            store
                .mark_execution_running(execution.id, None)
                .await
                .unwrap();
            store.get_execution(org, execution.id).await.unwrap()
        }
    };
    let input = |binding: &DeliveryBinding| {
        serde_json::json!({"deliveryBinding": binding, "externalKey": "acme/platform/api#7",
            "definition": {"workSource": {"checkBaseline": true, "completionPolicy": policy}}})
    };
    let (first_id, second_id) = (Uuid::now_v7(), Uuid::now_v7());
    let (first_binding, second_binding) = (binding(first_id, 4711), binding(second_id, 4712));
    let first = dispatched(input(&first_binding), first_id).await;
    let second = dispatched(input(&second_binding), second_id).await;
    let legacy = dispatched(serde_json::json!({}), Uuid::now_v7()).await;

    let plan = store.bound_check_plan(&first).await.unwrap().unwrap();
    assert_eq!(
        (
            plan.attempt_digest.as_str(),
            plan.repository_id,
            plan.baseline
        ),
        (first_binding.attempt_digest().as_str(), 4711, true)
    );
    assert!(store.check_plan(&first).await.unwrap().is_none());
    assert!(store.bound_check_plan(&legacy).await.unwrap().is_none());
    // A binding that names another run is an error, not "no plan".
    let stray = dispatched(input(&first_binding), Uuid::now_v7()).await;
    assert!(matches!(
        store.bound_check_plan(&stray).await,
        Err(StoreError::Invalid(_))
    ));

    let report = |execution: &orbit_store::ExecutionRecord, phase, result, exit| CheckReport {
        dispatched_at: execution.started_at.unwrap(),
        check: "node-test-v1".into(),
        phase,
        started_at: chrono::Utc::now(),
        finished_at: chrono::Utc::now(),
        commit: Some("c".repeat(40)),
        tree: Some("d".repeat(40)),
        exit_code: exit,
        result,
    };
    let passed = BoundCheckReport::new(
        &plan,
        report(&first, Phase::Final, ResultKind::Passed, Some(0)),
    );
    // Another worker, another dispatch, another run's digest, a run without a binding.
    assert!(matches!(
        store
            .record_bound_check(&first, Uuid::now_v7(), &passed)
            .await,
        Err(StoreError::Conflict(_))
    ));
    let mut earlier = passed.clone();
    earlier.report.dispatched_at -= chrono::Duration::seconds(5);
    assert!(matches!(
        store.record_bound_check(&first, token.id, &earlier).await,
        Err(StoreError::Conflict(_))
    ));
    let mut foreign = passed.clone();
    foreign.report.dispatched_at = second.started_at.unwrap();
    for (execution, receipt) in [(&second, &foreign), (&legacy, &passed), (&stray, &passed)] {
        assert!(matches!(
            store.record_bound_check(execution, token.id, receipt).await,
            Err(StoreError::Invalid(_))
        ));
    }
    // And the version 1 call does not take a bound run's report.
    assert!(matches!(
        store.record_check(&first, token.id, &passed.report).await,
        Err(StoreError::Invalid(_))
    ));
    // Written once; the same receipt again is accepted; another result is a conflict.
    for _ in 0..2 {
        store
            .record_bound_check(&first, token.id, &passed)
            .await
            .unwrap();
    }
    let mut changed = passed.clone();
    changed.report.result = ResultKind::Failed;
    changed.report.exit_code = Some(1);
    assert!(matches!(
        store.record_bound_check(&first, token.id, &changed).await,
        Err(StoreError::Conflict(_))
    ));
    let other_plan = store.bound_check_plan(&second).await.unwrap().unwrap();
    let other = BoundCheckReport::new(
        &other_plan,
        report(&second, Phase::Final, ResultKind::Passed, Some(0)),
    );
    store
        .record_bound_check(&second, token.id, &other)
        .await
        .unwrap();

    // Read back per run, with the digest each was stored under.
    assert_eq!(
        store.team_run_bound_checks(first_id).await.unwrap(),
        std::slice::from_ref(&passed)
    );
    assert_eq!(
        store.team_run_bound_checks(second_id).await.unwrap(),
        [other]
    );
    let stored: (String, i64, String, String) = sqlx::query_as(
        "SELECT attempt_digest, repository_id, instance, repository FROM execution_checks WHERE execution_id=$1",
    )
    .bind(first.id)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(
        stored,
        (
            first_binding.attempt_digest(),
            4711,
            "https://gitlab.example.com".to_string(),
            "acme/platform/api".to_string()
        )
    );
    // The report column keeps the version 1 shape: the reader used by approval
    // review, and by an API replica from before the migration, still decodes it.
    let rows = store.execution_checks(org, first.id).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1 .0, passed.report);

    // A version 1 row has no binding and is not a version 2 receipt. A row may not
    // carry half a binding.
    let at = legacy.started_at.unwrap();
    let data = serde_json::json!({"check":"node-test-v1","phase":"final","dispatchedAt":at,
        "startedAt":at,"finishedAt":at,"result":"cancelled"});
    sqlx::query("INSERT INTO execution_checks (execution_id,dispatched_at,repository,report) VALUES ($1,$2,'acme/app',$3)")
        .bind(legacy.id).bind(at).bind(&data).execute(store.pool()).await.unwrap();
    assert!(store
        .team_run_bound_checks(legacy.team_run_id.unwrap())
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store.execution_checks(org, legacy.id).await.unwrap().len(),
        1
    );
    let half = sqlx::query("UPDATE execution_checks SET attempt_digest=$2 WHERE execution_id=$1")
        .bind(legacy.id)
        .bind("e".repeat(64))
        .execute(store.pool())
        .await;
    assert!(half.is_err(), "a digest without a project was stored");
}

/// #659: review evidence is written once, by the worker holding the dispatch, for the
/// proposal it describes, and read only inside its organisation.
#[tokio::test]
async fn review_evidence_is_bound_to_the_dispatch_and_written_once() {
    use orbit_contracts::proposal::GitProposal;
    use orbit_contracts::review::{ReviewEvidence, ReviewUpload};
    use uuid::Uuid;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Evidence"))
        .await
        .unwrap();
    let run = queued_execution(&store, org, user, &agent, &version).await;
    let token = store
        // The hash is unique in the table, so a fixed one fails on a reused database.
        .create_worker_token(
            org,
            None,
            "evidence",
            "pre",
            &format!("hash-evidence-{}", Uuid::now_v7()),
            &[],
        )
        .await
        .unwrap();
    store.claim_execution(run.id, "evidence").await.unwrap();
    store
        .bind_execution_worker_token(run.id, token.id)
        .await
        .unwrap();
    store.mark_execution_running(run.id, None).await.unwrap();
    let execution = store.get_execution(org, run.id).await.unwrap();
    let proposal = GitProposal {
        version: 1,
        operation: "repo.push".into(),
        connection_id: Uuid::now_v7(),
        repository: "acme/app".into(),
        base: "main".into(),
        base_sha: "1".repeat(40),
        branch: "orbit/1".into(),
        head: "2".repeat(40),
        tree: "3".repeat(40),
        paths: vec!["a.txt".into()],
        arguments_hash: "a".repeat(64),
        policy_hash: "b".repeat(64),
        dispatched_at: execution.started_at.unwrap(),
    };
    let evidence = |patch: &str| -> ReviewEvidence {
        serde_json::from_value(serde_json::json!({"version":1,"digest":proposal.digest(),
            "base":proposal.base_sha,"target":proposal.head,"filesOmitted":0,"files":[
            {"path":"a.txt","change":"added","kind":"text","oldMode":null,"newMode":"100644","oldId":null,
             "newId":"4".repeat(40),"oldBytes":null,"newBytes":2,"additions":1,"deletions":0,
             "sameContentAs":null,"patch":patch,"withheld":null,"redacted":false}]}))
        .unwrap()
    };
    let upload = |patch: &str| ReviewUpload {
        proposal: proposal.clone(),
        evidence: evidence(patch),
    };
    let first = upload("@@ -0,0 +1 @@\n+a\n");
    // Another worker's token and another dispatch are refused.
    assert!(matches!(
        store
            .record_review_evidence(&execution, Uuid::now_v7(), &first)
            .await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
    let mut earlier = first.clone();
    earlier.proposal.dispatched_at -= chrono::Duration::seconds(5);
    earlier.evidence.digest = earlier.proposal.digest();
    assert!(matches!(
        store
            .record_review_evidence(&execution, token.id, &earlier)
            .await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
    // Evidence that does not describe its proposal never reaches the table.
    let mut wrong = first.clone();
    wrong.evidence.files.clear();
    assert!(matches!(
        store
            .record_review_evidence(&execution, token.id, &wrong)
            .await,
        Err(orbit_store::StoreError::Invalid(_))
    ));
    for _ in 0..2 {
        store
            .record_review_evidence(&execution, token.id, &first)
            .await
            .unwrap();
    }
    assert!(matches!(
        store
            .record_review_evidence(&execution, token.id, &upload("@@ -0,0 +1 @@\n+b\n"))
            .await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
    let digest = proposal.digest();
    let saved = store
        .review_evidence(org, run.id, &digest)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved, first.evidence);
    assert!(saved.valid_for(&proposal));
    assert!(store
        .review_evidence(Uuid::now_v7(), run.id, &digest)
        .await
        .unwrap()
        .is_none());
    assert!(store
        .review_evidence(org, run.id, &"0".repeat(64))
        .await
        .unwrap()
        .is_none());

    // A reviewer's note is kept with the decision, beside the comment.
    let approval = store
        .create_approval(org, run.id, serde_json::json!({"capability":"bash"}), None)
        .await
        .unwrap();
    let decided = store
        .decide_approval_noted(org, approval.id, "rejected", user, None, Some("not today"))
        .await
        .unwrap();
    assert_eq!(
        (decided.comment.as_deref(), decided.review_note.as_deref()),
        (None, Some("not today"))
    );
    assert_eq!(
        store
            .get_approval(org, approval.id)
            .await
            .unwrap()
            .review_note
            .as_deref(),
        Some("not today")
    );
    assert!(store
        .approval_superseded_by(&decided)
        .await
        .unwrap()
        .is_none());
}
/// #660: the scan cursor is stored with the poll status and never drops below page 1.
#[tokio::test]
async fn team_scan_progress_keeps_the_next_page_with_the_poll_status() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "scan", "", &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    assert_eq!((team.work_source_page, team.last_poll_at), (1, None));
    let saved = store
        .set_team_scan_progress(
            org,
            team.id,
            Some("page 6 next"),
            6,
            Some(chrono::Utc::now()),
        )
        .await
        .unwrap();
    assert_eq!(saved.work_source_page, 6);
    assert_eq!(saved.last_poll_error.as_deref(), Some("page 6 next"));
    assert!(saved.last_poll_at.is_some());
    // The plain poll status keeps the cursor.
    let status = store
        .set_team_poll_status(org, team.id, None)
        .await
        .unwrap();
    assert_eq!((status.work_source_page, status.last_poll_error), (6, None));
    assert!(status.work_source_not_before.is_some());
    let reset = store
        .set_team_scan_progress(org, team.id, None, 0, None)
        .await
        .unwrap();
    assert_eq!(
        (reset.work_source_page, reset.work_source_not_before),
        (1, None)
    );
    assert_eq!(
        store
            .get_agent_team(org, team.id)
            .await
            .unwrap()
            .work_source_page,
        1
    );
    assert!(store
        .set_team_scan_progress(uuid::Uuid::now_v7(), team.id, None, 2, None)
        .await
        .is_err());
}
/// #997: a poll of the work source is not an edit, so a person who opened the team before
/// it can still save.
#[tokio::test]
async fn a_poll_does_not_make_an_open_team_form_stale() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let opened = store
        .create_agent_team(org, "polled", "", &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    store
        .set_team_poll_status(org, opened.id, Some("nothing to do"))
        .await
        .unwrap();
    store
        .set_team_scan_progress(org, opened.id, None, 2, None)
        .await
        .unwrap();
    let saved = store
        .update_agent_team(
            org,
            opened.id,
            "renamed",
            "",
            &serde_json::json!({}),
            Some(opened.updated_at),
            None,
        )
        .await
        .expect("the poll is not an edit");
    assert_eq!(
        (saved.name.as_str(), saved.work_source_page),
        ("renamed", 2)
    );
    // A real edit still makes the older form stale.
    assert!(store
        .update_agent_team(
            org,
            opened.id,
            "again",
            "",
            &serde_json::json!({}),
            Some(opened.updated_at),
            None,
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("changed after you loaded it"));
}
/// #700: a cancelled item keeps its issue while its last attempt's write to the code
/// host is not resolved. A closure does not end that; a verified absence and a
/// reconciled delivery do.
#[tokio::test]
async fn a_cancelled_item_keeps_its_issue_until_its_attempt_is_resolved() {
    use orbit_store::recovery::{NewResolution, CLAIM_KEPT_WHILE_HELD};
    use orbit_store::team_queue::SourceEnqueue;
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let mut teams = Vec::new();
    for name in ["owner", "rival"] {
        let team = store
            .create_agent_team(org, name, "", &json!({}), Some(user))
            .await
            .unwrap();
        teams.push(team.id);
    }
    let (owner, rival) = (teams[0], teams[1]);
    let key = |issue: u32| format!("{org}:gitlab:https://gitlab.test:42#{issue}");
    let offer = |team, issue: u32| {
        let store = store.clone();
        let owner_key = key(issue);
        async move {
            store
                .enqueue_source_item(
                    org,
                    team,
                    uuid::Uuid::now_v7(),
                    &format!("group/app#{issue}"),
                    &owner_key,
                    None,
                    &json!({}),
                    3,
                )
                .await
                .unwrap()
        }
    };
    // An item of the first team that was claimed and whose run started.
    let started = |issue: u32| {
        let store = store.clone();
        let offered = offer(owner, issue);
        async move {
            let SourceEnqueue::Stored(item) = offered.await else {
                panic!("stored");
            };
            assert!(store.confirm_source_claim(item.id).await.unwrap());
            let run = store
                .create_team_run(org, owner, &json!({}), Some(user))
                .await
                .unwrap();
            sqlx::query("UPDATE team_queue_items SET status='running', attempts=1 WHERE id=$1")
                .bind(item.id)
                .execute(store.pool())
                .await
                .unwrap();
            assert!(store
                .attach_team_run_to_queue_item(org, item.id, run.id)
                .await
                .unwrap());
            (item.id, run.id)
        }
    };
    let resolve = |item, run, kind: &'static str| {
        let store = store.clone();
        async move {
            store
                .resolve_team_run(&NewResolution {
                    org_id: org,
                    team_id: owner,
                    team_run_id: run,
                    queue_item_id: Some(item),
                    kind,
                    actor_user_id: user,
                    reason: "looked at the project",
                    verification: &json!({"status":"unreadable"}),
                    outcome: &json!({}),
                })
                .await
        }
    };
    let release = |item| {
        let store = store.clone();
        async move {
            let row = store.get_team_queue_item(org, item).await.unwrap();
            (row.status, row.release_state, row.release_error)
        }
    };
    let kept = (
        "cancelled".to_string(),
        Some("kept".to_string()),
        Some(CLAIM_KEPT_WHILE_HELD.to_string()),
    );
    let taken = |issue: u32| {
        let offered = offer(rival, issue);
        async move { matches!(offered.await, SourceEnqueue::Stored(_)) }
    };

    // 1. Held, then cancelled: the claim stays with its reason and nothing is due.
    let (item, run) = started(1).await;
    assert!(store
        .hold_team_queue_item(run, "write_attempted")
        .await
        .unwrap());
    store
        .cancel_team_queue_item(org, item, Some("The run was cancelled."))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(release(item).await, kept);
    assert!(store
        .due_claim_releases(owner, 10)
        .await
        .unwrap()
        .is_empty());
    assert!(store.source_work_is_held(&key(1)).await.unwrap());
    assert!(
        !taken(1).await,
        "another team took an issue with an unresolved write"
    );
    // A closure verifies nothing about the code host: the issue stays.
    resolve(item, run, "closed").await.unwrap();
    assert_eq!(release(item).await, kept);
    assert!(store.source_work_is_held(&key(1)).await.unwrap());
    assert!(!taken(1).await, "a closure gave the issue away");
    // The code host shows that nothing is there: the issue is free again.
    resolve(item, run, "absence").await.unwrap();
    assert_eq!(release(item).await, ("cancelled".to_string(), None, None));
    assert!(!store.source_work_is_held(&key(1)).await.unwrap());
    assert!(taken(1).await);

    // 2. Cancelled first, held afterwards, as when the outcome arrives late.
    let (item, run) = started(2).await;
    store
        .cancel_team_queue_item(org, item, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(release(item).await, ("cancelled".to_string(), None, None));
    assert!(store
        .hold_team_queue_item(run, "write_unconfirmed")
        .await
        .unwrap());
    assert_eq!(release(item).await, kept);
    assert!(!taken(2).await);
    // Reconciled: the delivery counts, the item is finished, the issue is free.
    resolve(item, run, "reconciled").await.unwrap();
    assert_eq!(release(item).await, ("succeeded".to_string(), None, None));
    assert!(!store.source_work_is_held(&key(2)).await.unwrap());

    // 3. A run that completes lifts its own hold, and the reason goes with it.
    let (item, run) = started(3).await;
    store.hold_team_queue_item_for_write(run).await.unwrap();
    sqlx::query("UPDATE team_runs SET input = '{\"deliveryBinding\":{}}' WHERE id=$1")
        .bind(run)
        .execute(store.pool())
        .await
        .unwrap();
    store.hold_team_queue_item_for_write(run).await.unwrap();
    store
        .cancel_team_queue_item(org, item, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(release(item).await, kept);
    store.release_team_queue_hold(run).await.unwrap();
    assert_eq!(release(item).await, ("cancelled".to_string(), None, None));
    assert!(taken(3).await);

    // 4. The case #700 names: pending again after an attempt, then cancelled. An
    // item cannot be retried while it is held, so its earlier attempt was resolved
    // first, here by a verified absence. Nothing of it is uncertain any more, so the
    // cancelled item gives the issue up. Its labels were the run's since the run
    // started, so no release of a claim label is scheduled.
    let (item, run) = started(5).await;
    assert!(store
        .hold_team_queue_item(run, "write_unconfirmed")
        .await
        .unwrap());
    sqlx::query("UPDATE team_queue_items SET status='failed' WHERE id=$1")
        .bind(item)
        .execute(store.pool())
        .await
        .unwrap();
    assert!(
        store
            .retry_team_queue_item(org, item, None)
            .await
            .unwrap()
            .is_none(),
        "a held item was made pending again"
    );
    resolve(item, run, "absence").await.unwrap();
    let pending = store
        .retry_team_queue_item(org, item, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.status, "pending");
    assert!(!taken(5).await, "a pending item lost its issue");
    store
        .cancel_team_queue_item(org, item, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(release(item).await, ("cancelled".to_string(), None, None));
    assert!(store
        .due_claim_releases(owner, 10)
        .await
        .unwrap()
        .is_empty());
    assert!(taken(5).await);

    // 5. Cancelled after a run that wrote nothing ORBIT recorded: nothing is held,
    // and the issue is free, as before.
    let (item, _) = started(4).await;
    store
        .cancel_team_queue_item(org, item, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(release(item).await, ("cancelled".to_string(), None, None));
    assert!(!store.source_work_is_held(&key(4)).await.unwrap());
    assert!(taken(4).await);
}

/// #700: one unfinished source item per owner key, whatever connection stored it, and
/// the release of a cancelled item's claim is recorded and bounded.
#[tokio::test]
async fn work_has_one_owner_across_connections_and_releases_are_recorded() {
    use orbit_store::team_queue::{SourceEnqueue, RELEASE_BACKOFF_MINUTES};
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let mut teams = Vec::new();
    for name in ["a", "b"] {
        let team = store
            .create_agent_team(org, name, "", &serde_json::json!({}), Some(user))
            .await
            .unwrap();
        teams.push(team.id);
    }
    let (first, second) = (teams[0], teams[1]);
    let payload = serde_json::json!({});
    // The same issue, reached through two connections and under two paths.
    let owner = format!("{org}:gitlab:https://gitlab.test:42#7");
    let enqueue = |team, key: &'static str, owner: String| {
        let (store, payload) = (store.clone(), payload.clone());
        async move {
            store
                .enqueue_source_item(
                    org,
                    team,
                    uuid::Uuid::now_v7(),
                    key,
                    &owner,
                    None,
                    &payload,
                    3,
                )
                .await
                .unwrap()
        }
    };
    let SourceEnqueue::Stored(item) = enqueue(first, "old/path#7", owner.clone()).await else {
        panic!("stored");
    };
    assert!(matches!(
        enqueue(second, "new/path#7", owner.clone()).await,
        SourceEnqueue::OwnedElsewhere
    ));
    assert!(store.source_work_is_held(&owner).await.unwrap());
    // Another organization's key is another key, even for the same repository id.
    assert!(!store
        .source_work_is_held(&format!(
            "{}:gitlab:https://gitlab.test:42#7",
            uuid::Uuid::now_v7()
        ))
        .await
        .unwrap());

    // Cancelled while its claim is confirmed: the release is due at once.
    assert!(store.confirm_source_claim(item.id).await.unwrap());
    let cancelled = store
        .cancel_team_queue_item(org, item.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.release_state.as_deref(), Some("pending"));
    assert_eq!(store.due_claim_releases(first, 10).await.unwrap().len(), 1);
    assert!(!store.source_work_is_held(&owner).await.unwrap());
    // Each failed attempt waits longer. After the last wait the label is kept.
    for (attempt, minutes) in RELEASE_BACKOFF_MINUTES.iter().enumerate() {
        assert!(store
            .defer_claim_release(item.id, "unreachable")
            .await
            .unwrap());
        let (state, attempts, wait): (String, i32, Option<f64>) = sqlx::query_as(
            "SELECT release_state, release_attempts,
                    extract(epoch FROM release_next_at - now())::float8
             FROM team_queue_items WHERE id = $1",
        )
        .bind(item.id)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!((state.as_str(), attempts), ("pending", attempt as i32 + 1));
        let expected = f64::from(*minutes) * 60.0;
        assert!((wait.unwrap() - expected).abs() <= 5.0, "{wait:?}");
        assert!(store
            .due_claim_releases(first, 10)
            .await
            .unwrap()
            .is_empty());
    }
    assert!(store
        .defer_claim_release(item.id, "still unreachable")
        .await
        .unwrap());
    let kept = store.get_team_queue_item(org, item.id).await.unwrap();
    assert_eq!(
        (kept.release_state.as_deref(), kept.release_error.as_deref()),
        (Some("kept"), Some("still unreachable"))
    );
    // A decided release does not change again.
    assert!(!store.defer_claim_release(item.id, "x").await.unwrap());
    assert!(!store
        .finish_claim_release(item.id, true, None)
        .await
        .unwrap());

    // The other team takes the issue. The former owner's label is then the new
    // owner's, and its item cannot come back.
    let SourceEnqueue::Stored(taken) = enqueue(second, "new/path#7", owner.clone()).await else {
        panic!("the issue is free once its owner is cancelled");
    };
    assert!(store.source_work_passed_on(item.id).await.unwrap());
    assert!(!store.source_work_passed_on(taken.id).await.unwrap());
    assert!(store
        .requeue_team_queue_item(org, item.id)
        .await
        .unwrap_err()
        .is_unique_violation());

    // Requeueing forgets the release. A manual item never has one.
    store
        .cancel_team_queue_item(org, taken.id, None)
        .await
        .unwrap()
        .unwrap();
    assert!(store
        .finish_claim_release(taken.id, true, None)
        .await
        .unwrap());
    let again = store
        .requeue_team_queue_item(org, item.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (again.status.as_str(), again.release_state),
        ("pending", None)
    );
    let manual = store
        .try_enqueue_team_item(org, first, "manual", None, &payload, 3)
        .await
        .unwrap()
        .unwrap();
    let manual = store
        .cancel_team_queue_item(org, manual.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(manual.release_state, None);
    // The requeued item still holds its label (the release above ended `kept`), so a
    // second cancellation tries again. Once a release took the label off, the label
    // is no longer the item's: a third cancellation has nothing to give up.
    let cancelled = store
        .cancel_team_queue_item(org, item.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.release_state.as_deref(), Some("pending"));
    assert!(store
        .finish_claim_release(item.id, true, None)
        .await
        .unwrap());
    store
        .requeue_team_queue_item(org, item.id)
        .await
        .unwrap()
        .unwrap();
    let cancelled = store
        .cancel_team_queue_item(org, item.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (cancelled.claim_state.as_deref(), cancelled.release_state),
        (Some("claimed"), None)
    );
    // A run takes the labels over: after it, a retried item has nothing to give up.
    let SourceEnqueue::Stored(ran) = enqueue(
        first,
        "old/path#9",
        format!("{org}:gitlab:https://gitlab.test:42#9"),
    )
    .await
    else {
        panic!("stored");
    };
    assert!(store.confirm_source_claim(ran.id).await.unwrap());
    store
        .claim_team_queue_item(org, ran.id)
        .await
        .unwrap()
        .unwrap();
    let run = store
        .create_team_run(org, first, &payload, Some(user))
        .await
        .unwrap();
    assert!(store
        .attach_team_run_to_queue_item(org, ran.id, run.id)
        .await
        .unwrap());
    store
        .close_team_queue_item_by_run(run.id, "failed", Some("step failed"))
        .await
        .unwrap();
    let retried = store
        .retry_team_queue_item(org, ran.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (retried.status.as_str(), retried.claim_state.as_deref()),
        ("pending", Some("claimed"))
    );
    let cancelled = store
        .cancel_team_queue_item(org, ran.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.release_state, None);
    // An operator's confirmation counts like the dispatcher's.
    let SourceEnqueue::Stored(vouched) = enqueue(
        first,
        "old/path#10",
        format!("{org}:gitlab:https://gitlab.test:42#10"),
    )
    .await
    else {
        panic!("stored");
    };
    store
        .resolve_source_claim(org, vouched.id, true)
        .await
        .unwrap()
        .unwrap();
    let cancelled = store
        .cancel_team_queue_item(org, vouched.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.release_state.as_deref(), Some("pending"));
    assert!(cancelled.claim_held);
    assert!(store
        .finish_claim_release(vouched.id, true, None)
        .await
        .unwrap());

    // A claim that lands after the cancellation is given up at the next poll.
    let SourceEnqueue::Stored(late) = enqueue(
        second,
        "new/path#8",
        format!("{org}:gitlab:https://gitlab.test:42#8"),
    )
    .await
    else {
        panic!("stored");
    };
    store
        .cancel_team_queue_item(org, late.id, None)
        .await
        .unwrap()
        .unwrap();
    assert!(store
        .finish_claim_release(late.id, true, None)
        .await
        .unwrap());
    assert!(store
        .due_claim_releases(second, 10)
        .await
        .unwrap()
        .is_empty());
    assert!(store.confirm_source_claim(late.id).await.unwrap());
    let due = store.due_claim_releases(second, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, late.id);
}

/// #661: source claims gate the start, belong to one team, and back off in bounds.
#[tokio::test]
async fn source_claims_gate_starts_and_have_one_owner() {
    use orbit_store::team_queue::SourceEnqueue;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let mut teams = Vec::new();
    for name in ["a", "b", "c"] {
        let team = store
            .create_agent_team(org, name, "", &serde_json::json!({}), Some(user))
            .await
            .unwrap();
        teams.push(team.id);
    }
    let (first, second) = (teams[0], teams[1]);
    let connection = uuid::Uuid::now_v7();
    let payload = serde_json::json!({});
    let enqueue = |team, connection, key: &'static str| {
        let (store, payload) = (store.clone(), payload.clone());
        async move {
            store
                .enqueue_source_item(
                    org,
                    team,
                    connection,
                    key,
                    // The key the dispatcher would derive: here one per connection, so
                    // the rule of #661 is what this part of the test exercises.
                    &format!("{org}:{connection}:{key}"),
                    None,
                    &payload,
                    3,
                )
                .await
                .unwrap()
        }
    };
    let SourceEnqueue::Stored(item) = enqueue(first, connection, "r#1").await else {
        panic!("stored");
    };
    assert_eq!(item.claim_state.as_deref(), Some("claiming"));
    assert!(matches!(
        enqueue(first, connection, "r#1").await,
        SourceEnqueue::AlreadyQueued
    ));
    assert!(matches!(
        enqueue(second, connection, "r#1").await,
        SourceEnqueue::OwnedElsewhere
    ));
    // Another connection is another source; a manual item with the same key is separate.
    assert!(matches!(
        enqueue(teams[2], uuid::Uuid::now_v7(), "r#1").await,
        SourceEnqueue::Stored(_)
    ));
    let manual = store
        .try_enqueue_team_item(org, first, "manual", None, &payload, 3)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(manual.claim_state, None);

    // Not startable and not offered to auto-run until confirmed.
    assert!(store
        .claim_team_queue_item(org, item.id)
        .await
        .unwrap()
        .is_none());
    let pending = store.list_pending_team_queue(org, first, 10).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, manual.id);
    assert_eq!(store.due_source_claims(first, 10).await.unwrap().len(), 1);

    // Four waits, then the operator.
    for (attempt, minutes) in orbit_store::team_queue::CLAIM_BACKOFF_MINUTES
        .iter()
        .enumerate()
    {
        let deferred = store
            .defer_source_claim(item.id, "unreachable")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(deferred.claim_attempts, attempt as i32 + 1);
        assert_eq!(deferred.claim_state.as_deref(), Some("claiming"));
        let wait = (deferred.claim_next_at.unwrap() - chrono::Utc::now()).num_seconds();
        assert!((wait - i64::from(*minutes) * 60).abs() <= 5, "{wait}");
        assert!(store.due_source_claims(first, 10).await.unwrap().is_empty());
    }
    let last = store
        .defer_source_claim(item.id, "unreachable")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (last.claim_state.as_deref(), last.claim_next_at),
        (Some("ambiguous"), None)
    );
    assert_eq!(store.count_ambiguous_source_claims(first).await.unwrap(), 1);
    assert!(store
        .defer_source_claim(item.id, "x")
        .await
        .unwrap()
        .is_none());
    assert!(!store.confirm_source_claim(item.id).await.unwrap());

    // Recheck starts over; confirm makes it startable. Another organization cannot decide.
    assert!(store
        .resolve_source_claim(uuid::Uuid::now_v7(), item.id, true)
        .await
        .unwrap()
        .is_none());
    let rechecked = store
        .resolve_source_claim(org, item.id, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rechecked.claim_state.as_deref(), rechecked.claim_attempts),
        (Some("claiming"), 0)
    );
    assert!(store
        .mark_source_claim_ambiguous(item.id, "closed")
        .await
        .unwrap());
    let confirmed = store
        .resolve_source_claim(org, item.id, true)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (confirmed.claim_state.as_deref(), confirmed.claim_error),
        (Some("claimed"), None)
    );
    assert!(store
        .resolve_source_claim(org, item.id, true)
        .await
        .unwrap()
        .is_none());
    assert!(store
        .claim_team_queue_item(org, item.id)
        .await
        .unwrap()
        .is_some());

    // The owner keeps the issue while its item is unfinished, and frees it when done.
    assert!(matches!(
        enqueue(second, connection, "r#1").await,
        SourceEnqueue::OwnedElsewhere
    ));
    store
        .cancel_team_queue_item(org, item.id, None)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        enqueue(second, connection, "r#1").await,
        SourceEnqueue::Stored(_)
    ));
}

/// #658: a final delivery result is written once; only a pending one is replaced.
/// #695: a claimed item whose start could not be prepared goes back to the queue with
/// the reason and one attempt used, and is closed on its last attempt. An item with a
/// run, and an item that is not claimed, are left alone.
#[tokio::test]
async fn an_unstarted_claim_is_requeued_within_its_attempts() {
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "requeue", "", &json!({}), Some(user))
        .await
        .unwrap();
    let item = store
        .try_enqueue_team_item(org, team.id, "k#1", None, &json!({}), 2)
        .await
        .unwrap()
        .unwrap();
    // Not claimed: nothing to requeue.
    assert!(!store
        .requeue_unstarted_team_queue_item(org, item.id, "early")
        .await
        .unwrap());
    for (status, attempts) in [("pending", 1), ("failed", 2)] {
        assert!(store
            .claim_team_queue_item(org, item.id)
            .await
            .unwrap()
            .is_some());
        // Another organization cannot touch it.
        assert!(!store
            .requeue_unstarted_team_queue_item(uuid::Uuid::now_v7(), item.id, "no answer")
            .await
            .unwrap());
        assert!(store
            .requeue_unstarted_team_queue_item(org, item.id, "no answer")
            .await
            .unwrap());
        let stored = store.get_team_queue_item(org, item.id).await.unwrap();
        assert_eq!(
            (
                stored.status.as_str(),
                stored.attempts,
                stored.error.as_deref(),
                stored.team_run_id
            ),
            (status, attempts, Some("no answer"), None)
        );
    }
    // An item whose run exists is the run's to close.
    let started = store
        .try_enqueue_team_item(org, team.id, "k#2", None, &json!({}), 2)
        .await
        .unwrap()
        .unwrap();
    store
        .claim_team_queue_item(org, started.id)
        .await
        .unwrap()
        .unwrap();
    let run = store
        .create_team_run(org, team.id, &json!({}), Some(user))
        .await
        .unwrap();
    assert!(store
        .attach_team_run_to_queue_item(org, started.id, run.id)
        .await
        .unwrap());
    assert!(!store
        .requeue_unstarted_team_queue_item(org, started.id, "no answer")
        .await
        .unwrap());
    assert_eq!(
        store
            .get_team_queue_item(org, started.id)
            .await
            .unwrap()
            .status,
        "running"
    );
}

#[tokio::test]
async fn delivery_result_is_stored_once_and_mirrored_to_the_queue_item() {
    use orbit_contracts::delivery::DeliveryResult;
    use orbit_domain::completion::{Delivery, NextAction};
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "result", "", &json!({}), Some(user))
        .await
        .unwrap();
    let run = store
        .create_team_run(org, team.id, &json!({}), Some(user))
        .await
        .unwrap();
    assert!(run.delivery.is_none());
    let result = |result, reason: &str| DeliveryResult {
        version: DeliveryResult::VERSION,
        result,
        reason: reason.into(),
        next_action: NextAction::Wait,
        retry: false,
        execution_status: "succeeded".into(),
        requirements: vec![],
        evidence: json!({}),
        decided_at: chrono::Utc::now(),
    };
    let save = |value: DeliveryResult| {
        let store = &store;
        async move { store.save_team_run_delivery(run.id, &value).await.unwrap() }
    };
    assert_eq!(
        save(result(Delivery::Pending, "first")).await.reason,
        "first"
    );
    assert_eq!(
        save(result(Delivery::Pending, "second")).await.reason,
        "second"
    );
    assert_eq!(
        save(result(Delivery::Partial, "final")).await.result,
        Delivery::Partial
    );
    // Neither a better nor a pending result replaces a final one.
    for later in [Delivery::Completed, Delivery::Pending] {
        let kept = save(result(later, "later")).await;
        assert_eq!(
            (kept.result, kept.reason.as_str()),
            (Delivery::Partial, "final")
        );
    }
    let stored = store.get_team_run(org, run.id).await.unwrap();
    assert_eq!(stored.delivery.unwrap()["result"], "partial");
    assert!(store
        .save_team_run_delivery(uuid::Uuid::now_v7(), &result(Delivery::Pending, "x"))
        .await
        .is_err());

    let item = store
        .try_enqueue_team_item(org, team.id, "acme/app#1", Some("acme/app"), &json!({}), 3)
        .await
        .unwrap()
        .unwrap();
    assert!(item.delivery.is_none() && item.next_action.is_none());
    sqlx::query("UPDATE team_queue_items SET status='running', team_run_id=$2 WHERE id=$1")
        .bind(item.id)
        .bind(run.id)
        .execute(store.pool())
        .await
        .unwrap();
    store
        .set_team_queue_delivery(run.id, "partial", "inspect_remote")
        .await
        .unwrap();
    assert!(store
        .release_team_queue_item_for_retry(run.id, Some("again"))
        .await
        .unwrap());
    // The result of the last attempt stays on the item after it is released.
    let listed = store.list_team_queue(org, team.id, 10, None).await.unwrap();
    assert_eq!(listed[0].delivery.as_deref(), Some("partial"));
    assert_eq!(listed[0].next_action.as_deref(), Some("inspect_remote"));
    assert_eq!(store.team_run_decisions(run.id).await.unwrap().len(), 0);
    assert!(store.team_run_checks(run.id).await.unwrap().is_empty());
}

/// #662: issue synchronization is recorded per run and operation, claimed by one
/// caller at a time, retried on a bounded schedule and ends as `failed` or, when a
/// write may have landed, `needs_review`. The queue item mirrors the worst state.
/// The comment and the labels of one run can end in the same moment, each in its own
/// transaction. The state shown on the queue item must then be the one both rows have,
/// not what either transaction saw before the other committed.
#[tokio::test]
async fn issue_sync_operations_that_end_together_leave_the_item_synchronized() {
    use orbit_contracts::issue_sync::SyncOperation;
    use orbit_store::issue_sync::{NewIssueSync, SyncAttempt};
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "sync-together", "", &json!({}), Some(user))
        .await
        .unwrap();
    let pool = store.pool().clone();
    let labels = vec!["done".to_string()];
    for round in 0..40 {
        let run = store
            .create_team_run(org, team.id, &json!({}), Some(user))
            .await
            .unwrap();
        let item = store
            .try_enqueue_team_item(
                org,
                team.id,
                &format!("acme/app#{round}"),
                Some("acme/app"),
                &json!({}),
                3,
            )
            .await
            .unwrap()
            .unwrap();
        sqlx::query("UPDATE team_queue_items SET status='running', team_run_id=$2 WHERE id=$1")
            .bind(item.id)
            .bind(run.id)
            .execute(&pool)
            .await
            .unwrap();
        let marker = uuid::Uuid::new_v4();
        store
            .plan_issue_sync(
                &orbit_store::issue_sync::IssueSyncTarget {
                    org_id: org,
                    team_id: team.id,
                    team_run_id: run.id,
                    queue_item_id: item.id,
                    provider: "gitlab",
                    instance: Some("https://gitlab.example.test"),
                    repository_id: Some(4711),
                    repository: "acme/app",
                    issue: round,
                    replace: false,
                },
                &[
                    NewIssueSync {
                        operation: SyncOperation::Comment,
                        outcome: "done",
                        marker,
                        body: Some("done"),
                        add_labels: &[],
                        remove_labels: &[],
                    },
                    NewIssueSync {
                        operation: SyncOperation::Labels,
                        outcome: "done",
                        marker,
                        body: None,
                        add_labels: &labels,
                        remove_labels: &[],
                    },
                ],
            )
            .await
            .unwrap();
        let claim = |operation: &'static str| {
            let store = &store;
            async move {
                store
                    .claim_issue_sync(run.id, operation, true)
                    .await
                    .unwrap()
                    .unwrap()
            }
        };
        let (comment, labelled) = (claim("comment").await, claim("labels").await);
        let done = || SyncAttempt::Synchronized {
            remote_id: None,
            note: None,
        };
        let (first, second) = tokio::join!(
            store.finish_issue_sync(&comment, done()),
            store.finish_issue_sync(&labelled, done())
        );
        first.unwrap();
        second.unwrap();
        let shown: Option<String> =
            sqlx::query_scalar("SELECT sync_state FROM team_queue_items WHERE id = $1")
                .bind(item.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(shown.as_deref(), Some("synchronized"), "round {round}");
    }
}

#[tokio::test]
async fn issue_sync_is_claimed_once_bounded_and_mirrored() {
    use orbit_contracts::issue_sync::{SyncOperation, SyncState, SYNC_BACKOFF_MINUTES};
    use orbit_store::issue_sync::{NewIssueSync, SyncAttempt};
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "sync", "", &json!({}), Some(user))
        .await
        .unwrap();
    let run = store
        .create_team_run(org, team.id, &json!({}), Some(user))
        .await
        .unwrap();
    let item = store
        .try_enqueue_team_item(org, team.id, "acme/app#9", Some("acme/app"), &json!({}), 3)
        .await
        .unwrap()
        .unwrap();
    let pool = store.pool().clone();
    sqlx::query("UPDATE team_queue_items SET status='running', team_run_id=$2 WHERE id=$1")
        .bind(item.id)
        .bind(run.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        store.queue_item_current_run(item.id).await.unwrap(),
        Some(run.id)
    );
    let marker = uuid::Uuid::new_v4();
    let (add, remove) = (vec!["done".to_string()], vec!["claim".to_string()]);
    let plan = |body: &'static str| {
        let (store, add, remove) = (&store, &add, &remove);
        async move {
            store
                .plan_issue_sync(
                    &orbit_store::issue_sync::IssueSyncTarget {
                        org_id: org,
                        team_id: team.id,
                        team_run_id: run.id,
                        queue_item_id: item.id,
                        provider: "gitlab",
                        instance: Some("https://gitlab.example.test"),
                        repository_id: Some(4711),
                        repository: "acme/app",
                        issue: 9,
                        replace: false,
                    },
                    &[
                        NewIssueSync {
                            operation: SyncOperation::Comment,
                            outcome: "done",
                            marker,
                            body: Some(body),
                            add_labels: &[],
                            remove_labels: &[],
                        },
                        NewIssueSync {
                            operation: SyncOperation::Labels,
                            outcome: "done",
                            marker,
                            body: None,
                            add_labels: add,
                            remove_labels: remove,
                        },
                    ],
                )
                .await
                .unwrap()
        }
    };
    plan("first").await;
    // Planning again keeps the first plan: the marker and body never change.
    plan("second").await;
    let mirrored = || {
        let pool = &pool;
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT sync_state FROM team_queue_items WHERE id = $1",
            )
            .bind(item.id)
            .fetch_one(pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(mirrored().await.as_deref(), Some("pending"));
    // A new plan is the planner's to attempt first (#701): it is not due for a
    // scheduled pass for a minute, and the planner's own attempt ignores the schedule.
    let mine = |due: Vec<(uuid::Uuid, String)>| due.iter().filter(|(id, _)| *id == run.id).count();
    assert_eq!(mine(store.due_issue_sync(200, None).await.unwrap()), 0);
    assert!(store
        .claim_issue_sync(run.id, "comment", false)
        .await
        .unwrap()
        .is_none());
    let make_due = || {
        let pool = &pool;
        async move {
            sqlx::query("UPDATE team_issue_sync SET next_attempt_at = now() WHERE team_run_id = $1 AND state = 'pending'")
                .bind(run.id)
                .execute(pool)
                .await
                .unwrap();
        }
    };
    make_due().await;
    assert_eq!(mine(store.due_issue_sync(200, None).await.unwrap()), 2);
    // A pass for one organization sees only that organization's operations.
    assert_eq!(mine(store.due_issue_sync(200, Some(org)).await.unwrap()), 2);
    assert_eq!(
        mine(
            store
                .due_issue_sync(200, Some(uuid::Uuid::now_v7()))
                .await
                .unwrap()
        ),
        0
    );

    // One claim per operation; the second caller gets nothing and it is no longer due.
    let comment = store
        .claim_issue_sync(run.id, "comment", false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (comment.body.as_deref(), comment.attempts),
        (Some("first"), 1)
    );
    assert_eq!(comment.marker, marker);
    assert!(store
        .claim_issue_sync(run.id, "comment", true)
        .await
        .unwrap()
        .is_none());
    let due = store.due_issue_sync(200, None).await.unwrap();
    assert!(!due.contains(&(run.id, "comment".to_string())));
    // Planned for one code host and instance; no writer until a write is marked.
    assert_eq!(
        (comment.provider.as_str(), comment.instance.as_deref()),
        ("gitlab", Some("https://gitlab.example.test"))
    );
    assert_eq!(comment.repository_id, Some(4711));
    assert!(comment.writer_ids.is_empty() && !comment.writer_unknown);
    // The accounts the comment goes out as accumulate across attempts and
    // credentials, each once, and an unknown account is remembered.
    use orbit_store::issue_sync::SentAs;
    for sent_as in [
        SentAs::Account(41),
        SentAs::Account(41),
        SentAs::Unknown,
        SentAs::Account(42),
    ] {
        assert!(store
            .mark_issue_sync_write(&comment, sent_as, Some("https://other.example.test"))
            .await
            .unwrap());
    }
    let (writers, unknown, instance): (Vec<i64>, bool, Option<String>) = sqlx::query_as(
        "SELECT writer_ids, writer_unknown, instance FROM team_issue_sync
         WHERE team_run_id = $1 AND operation = 'comment'",
    )
    .bind(run.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((writers, unknown), (vec![41, 42], true));
    // The instance recorded with the plan is not replaced by a later write.
    assert_eq!(instance.as_deref(), Some("https://gitlab.example.test"));
    store
        .finish_issue_sync(
            &comment,
            SyncAttempt::Synchronized {
                remote_id: Some(77),
                note: None,
            },
        )
        .await
        .unwrap();
    // A second report under the same claim changes nothing.
    store
        .finish_issue_sync(&comment, SyncAttempt::Stop { reason: "late" })
        .await
        .unwrap();
    assert!(store
        .claim_issue_sync(run.id, "comment", true)
        .await
        .unwrap()
        .is_none());

    // Labels: a refused write is retried on the schedule and ends as failed.
    let view = || {
        let store = &store;
        async move {
            let all = store.issue_sync(org, run.id).await.unwrap();
            assert_eq!(all[0].operation, SyncOperation::Comment);
            assert_eq!(
                (all[0].state, all[0].remote_id),
                (SyncState::Synchronized, Some(77))
            );
            all[1].clone()
        }
    };
    for attempt in 1..=SYNC_BACKOFF_MINUTES.len() + 1 {
        // Not due before its time.
        if attempt > 1 {
            assert!(store
                .claim_issue_sync(run.id, "labels", false)
                .await
                .unwrap()
                .is_none());
        }
        let labels = store
            .claim_issue_sync(run.id, "labels", true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(labels.attempts as usize, attempt);
        assert_eq!((&labels.add_labels, &labels.remove_labels), (&add, &remove));
        store
            .finish_issue_sync(
                &labels,
                SyncAttempt::Retry {
                    reason: "GitHub answered 403 to the label update.",
                    nothing_written: true,
                },
            )
            .await
            .unwrap();
        let now = view().await;
        if attempt <= SYNC_BACKOFF_MINUTES.len() {
            assert_eq!(now.state, SyncState::Pending);
            let wait = now.next_attempt_at.unwrap() - chrono::Utc::now();
            let expected = SYNC_BACKOFF_MINUTES[attempt - 1];
            assert!(
                (expected - 1..=expected).contains(&wait.num_minutes()),
                "{wait}"
            );
        } else {
            assert_eq!(now.state, SyncState::Failed);
            assert!(now.next_attempt_at.is_none());
        }
    }
    assert_eq!(mirrored().await.as_deref(), Some("failed"));
    assert!(store
        .claim_issue_sync(run.id, "labels", true)
        .await
        .unwrap()
        .is_none());

    // An operator's retry reopens only what is outstanding, with a fresh budget.
    assert_eq!(
        store.retry_issue_sync(org, run.id).await.unwrap(),
        vec!["labels".to_string()]
    );
    assert_eq!(mirrored().await.as_deref(), Some("pending"));
    // Reopened for the operator's own attempt first, like a new plan.
    assert!(store
        .claim_issue_sync(run.id, "labels", false)
        .await
        .unwrap()
        .is_none());
    let labels = store
        .claim_issue_sync(run.id, "labels", true)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(labels.attempts, 1);
    // A write that was sent and has no definite answer ends as needs_review, and a
    // stale holder cannot mark a write.
    assert!(store
        .mark_issue_sync_write(&labels, SentAs::NoAuthor, None)
        .await
        .unwrap());
    assert!(!store
        .mark_issue_sync_write(&comment, SentAs::NoAuthor, None)
        .await
        .unwrap());
    let labels_row: (Vec<i64>, bool) = sqlx::query_as(
        "SELECT writer_ids, writer_unknown FROM team_issue_sync
         WHERE team_run_id = $1 AND operation = 'labels'",
    )
    .bind(run.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(labels_row, (vec![], false));
    store
        .finish_issue_sync(
            &labels,
            SyncAttempt::Stop {
                reason: "The work source connection was removed.",
            },
        )
        .await
        .unwrap();
    let now = view().await;
    assert_eq!(now.state, SyncState::NeedsReview);
    assert_eq!(
        now.reason.as_deref(),
        Some("The work source connection was removed.")
    );
    assert_eq!(mirrored().await.as_deref(), Some("needs_review"));
    // Another organization sees and retries nothing.
    let (other, _) = seed_org(&store).await;
    assert!(store.issue_sync(other, run.id).await.unwrap().is_empty());
    assert!(store
        .retry_issue_sync(other, run.id)
        .await
        .unwrap()
        .is_empty());
    // Held for a person, whether or not a write was sent: no schedule, and only an
    // operator's retry reopens it.
    store.retry_issue_sync(org, run.id).await.unwrap();
    let labels = store
        .claim_issue_sync(run.id, "labels", true)
        .await
        .unwrap()
        .unwrap();
    store
        .finish_issue_sync(
            &labels,
            SyncAttempt::Review {
                hold: orbit_contracts::issue_sync::MarkerHold::ForeignAuthor,
            },
        )
        .await
        .unwrap();
    let now = view().await;
    assert_eq!(
        (now.state, now.next_attempt_at, now.hold),
        (
            SyncState::NeedsReview,
            None,
            Some(orbit_contracts::issue_sync::MarkerHold::ForeignAuthor)
        )
    );
    assert_eq!(
        now.reason.as_deref(),
        Some(orbit_contracts::issue_sync::MarkerHold::ForeignAuthor.reason())
    );
    assert_eq!(mirrored().await.as_deref(), Some("needs_review"));
    // Synchronized after the operator's retry: the mark is cleared with it, and so
    // is the hold as soon as the operation is reopened.
    store.retry_issue_sync(org, run.id).await.unwrap();
    assert_eq!(view().await.hold, None);
    let labels = store
        .claim_issue_sync(run.id, "labels", true)
        .await
        .unwrap()
        .unwrap();
    assert!(labels.write_sent_at.is_some());
    store
        .finish_issue_sync(
            &labels,
            SyncAttempt::Synchronized {
                remote_id: None,
                note: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(view().await.state, SyncState::Synchronized);
    assert_eq!(mirrored().await.as_deref(), Some("synchronized"));
    assert!(store
        .retry_issue_sync(org, run.id)
        .await
        .unwrap()
        .is_empty());

    // Released for another attempt: the item no longer shows this run's state, and a
    // late change of this run's operations does not put it back.
    assert!(store
        .release_team_queue_item_for_retry(run.id, None)
        .await
        .unwrap());
    assert_eq!(mirrored().await, None);
    sqlx::query("UPDATE team_issue_sync SET state = 'failed' WHERE team_run_id = $1")
        .bind(run.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(store.retry_issue_sync(org, run.id).await.unwrap().len(), 2);
    assert_eq!(mirrored().await, None);
}

/// #663: a held item cannot be claimed, retried or requeued by any statement, the
/// hold lifts only through one recorded resolution, and concurrent resolutions
/// leave exactly one.
/// The outcome pass places a run's hold again each time it applies the result. When
/// an operator closes the attempt at the same moment, the closure stands: the hold is
/// `operator_closed`, never the earlier kind with the item's resolution cleared.
///
/// Before the item was locked first, the pass could decide inside one statement that no
/// resolution existed, wait for the closure's lock on the item, and then write over it.
/// The test makes that order certain: it holds the item's row, lets the closure and
/// then the hold queue up behind it, and lets go.
#[tokio::test]
async fn a_closure_is_not_overwritten_by_a_hold_placed_at_the_same_moment() {
    use orbit_store::recovery::NewResolution;
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "closure race", "", &json!({}), Some(user))
        .await
        .unwrap();
    let pause = || tokio::time::sleep(std::time::Duration::from_millis(200));
    for round in 0..3 {
        let run = store
            .create_team_run(org, team.id, &json!({}), Some(user))
            .await
            .unwrap();
        let key = format!("acme/app#{round}");
        let item = store
            .try_enqueue_team_item(org, team.id, &key, Some("acme/app"), &json!({}), 3)
            .await
            .unwrap()
            .unwrap();
        sqlx::query(
            "UPDATE team_queue_items SET status='failed', team_run_id=$2, attempts=1 WHERE id=$1",
        )
        .bind(item.id)
        .bind(run.id)
        .execute(store.pool())
        .await
        .unwrap();
        assert!(store
            .hold_team_queue_item(run.id, "write_unconfirmed")
            .await
            .unwrap());

        let mut gate = store.pool().begin().await.unwrap();
        sqlx::query("SELECT 1 FROM team_queue_items WHERE id = $1 FOR UPDATE")
            .bind(item.id)
            .execute(&mut *gate)
            .await
            .unwrap();
        let closing = {
            let store = store.clone();
            let (run, item, team) = (run.id, item.id, team.id);
            tokio::spawn(async move {
                store
                    .resolve_team_run(&NewResolution {
                        org_id: org,
                        team_id: team,
                        team_run_id: run,
                        queue_item_id: Some(item),
                        kind: "closed",
                        actor_user_id: user,
                        reason: "dealt with by hand",
                        verification: &json!({"status":"unreadable"}),
                        outcome: &json!({}),
                    })
                    .await
            })
        };
        pause().await;
        let holding = {
            let store = store.clone();
            let run = run.id;
            tokio::spawn(async move { store.hold_team_queue_item(run, "write_unconfirmed").await })
        };
        pause().await;
        gate.commit().await.unwrap();
        closing.await.unwrap().unwrap();
        holding.await.unwrap().unwrap();

        let kept = store.get_team_queue_item(org, item.id).await.unwrap();
        assert_eq!(
            (kept.recovery_hold.as_deref(), kept.resolution.as_deref()),
            (Some("operator_closed"), Some("closed")),
            "round {round}"
        );
    }
}

#[tokio::test]
async fn held_queue_items_start_nothing_until_resolved_once() {
    use orbit_store::recovery::NewResolution;
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "recovery", "", &json!({}), Some(user))
        .await
        .unwrap();
    let pool = store.pool().clone();
    let attempt = |key: &'static str, status: &'static str| {
        let (store, pool) = (&store, &pool);
        async move {
            let run = store
                .create_team_run(org, team.id, &json!({}), Some(user))
                .await
                .unwrap();
            let item = store
                .try_enqueue_team_item(org, team.id, key, Some("acme/app"), &json!({}), 3)
                .await
                .unwrap()
                .unwrap();
            sqlx::query(
                "UPDATE team_queue_items SET status=$3, team_run_id=$2, attempts=1 WHERE id=$1",
            )
            .bind(item.id)
            .bind(run.id)
            .bind(status)
            .execute(pool)
            .await
            .unwrap();
            (run.id, item.id)
        }
    };
    let resolution = |run: uuid::Uuid, item: uuid::Uuid, kind: &'static str| {
        let store = &store;
        async move {
            store
                .resolve_team_run(&NewResolution {
                    org_id: org,
                    team_id: team.id,
                    team_run_id: run,
                    queue_item_id: Some(item),
                    kind,
                    actor_user_id: user,
                    reason: "checked",
                    verification: &json!({"status":"missing"}),
                    outcome: &json!({}),
                })
                .await
        }
    };

    // A running item that already wrote is held too. An automatic retry leaves it
    // failed, with its attempts and its run, instead of queueing it again.
    let (run, item) = attempt("acme/app#9", "running").await;
    assert!(store
        .hold_team_queue_item(run, "write_unconfirmed")
        .await
        .unwrap());
    assert!(store
        .release_team_queue_item_for_retry(run, Some("retry"))
        .await
        .unwrap());
    let kept = store.get_team_queue_item(org, item).await.unwrap();
    assert_eq!(
        (kept.status.as_str(), kept.attempts, kept.team_run_id),
        ("failed", 1, Some(run))
    );
    assert!(store
        .claim_team_queue_item(org, item)
        .await
        .unwrap()
        .is_none());

    // A failed, a cancelled and a still-pending item are all held; a succeeded one is not.
    for (key, status) in [("acme/app#1", "failed"), ("acme/app#2", "cancelled")] {
        let (run, item) = attempt(key, status).await;
        assert!(store
            .hold_team_queue_item(run, "write_unconfirmed")
            .await
            .unwrap());
        let held = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!(held.recovery_hold.as_deref(), Some("write_unconfirmed"));
        assert_eq!(held.held_run_id, Some(run));
        assert!(store
            .claim_team_queue_item(org, item)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .retry_team_queue_item(org, item, None)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .requeue_team_queue_item(org, item)
            .await
            .unwrap()
            .is_none());
        let unchanged = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!((unchanged.status.as_str(), unchanged.attempts), (status, 1));
    }
    let (run, item) = attempt("acme/app#3", "succeeded").await;
    assert!(!store
        .hold_team_queue_item(run, "write_attempted")
        .await
        .unwrap());
    assert!(resolution(run, item, "absence").await.is_err());

    // Two operators resolve at once: one resolution, and the item changes once.
    let (run, item) = attempt("acme/app#4", "failed").await;
    store
        .hold_team_queue_item(run, "write_unconfirmed")
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        resolution(run, item, "reconciled"),
        resolution(run, item, "absence")
    );
    assert_eq!(a.is_ok() as u8 + b.is_ok() as u8, 1, "{a:?} {b:?}");
    let stored = store.team_run_resolution(org, run).await.unwrap().unwrap();
    let after = store.get_team_queue_item(org, item).await.unwrap();
    assert_eq!(after.recovery_hold, None);
    assert_eq!(after.resolution.as_deref(), Some(stored.kind.as_str()));
    assert_eq!(
        after.status,
        if stored.kind == "reconciled" {
            "succeeded"
        } else {
            "failed"
        }
    );
    assert_eq!(stored.actor_user_id, Some(user));
    // A resolved attempt is never held again, and its resolution is not replaced.
    assert!(!store
        .hold_team_queue_item(run, "write_unconfirmed")
        .await
        .unwrap());
    assert!(resolution(run, item, "absence").await.is_err());

    // Absence lifts the hold and allows the retry; the earlier run stays listed.
    let (run, item) = attempt("acme/app#5", "failed").await;
    store
        .hold_team_queue_item(run, "write_attempted")
        .await
        .unwrap();
    resolution(run, item, "absence").await.unwrap();
    store.retry_team_queue_item(org, item, None).await.unwrap();
    assert!(store
        .claim_team_queue_item(org, item)
        .await
        .unwrap()
        .is_some());
    // Outside the queue: one absence allows one start, and an unused one is restored.
    let run = store
        .create_team_run(org, team.id, &json!({}), Some(user))
        .await
        .unwrap()
        .id;
    assert!(!store.consume_absence_resolution(run).await.unwrap());
    store
        .resolve_team_run(&NewResolution {
            org_id: org,
            team_id: team.id,
            team_run_id: run,
            queue_item_id: None,
            kind: "absence",
            actor_user_id: user,
            reason: "checked",
            verification: &json!({}),
            outcome: &json!({}),
        })
        .await
        .unwrap();
    assert!(store.consume_absence_resolution(run).await.unwrap());
    assert!(!store.consume_absence_resolution(run).await.unwrap());
    store.restore_absence_resolution(run).await.unwrap();
    assert!(store.consume_absence_resolution(run).await.unwrap());
}

/// #702: a closure verifies nothing, so it keeps every start refused; only an absence
/// may follow it, and that keeps the closure on record. A run bound by version 2 is
/// held from its first write like a version 1 run, and the migration holds the bound
/// items that ended before it.
#[tokio::test]
async fn a_closure_keeps_the_hold_and_bound_runs_are_held() {
    use orbit_store::recovery::NewResolution;
    use orbit_store::StoreError;
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "closure", "", &json!({}), Some(user))
        .await
        .unwrap();
    let pool = store.pool().clone();
    let attempt = |key: &'static str, status: &'static str, input: serde_json::Value| {
        let (store, pool) = (&store, &pool);
        async move {
            let run = store
                .create_team_run(org, team.id, &input, Some(user))
                .await
                .unwrap();
            let item = store
                .try_enqueue_team_item(org, team.id, key, Some("acme/app"), &json!({}), 3)
                .await
                .unwrap()
                .unwrap();
            sqlx::query(
                "UPDATE team_queue_items SET status=$3, team_run_id=$2, attempts=1 WHERE id=$1",
            )
            .bind(item.id)
            .bind(run.id)
            .bind(status)
            .execute(pool)
            .await
            .unwrap();
            (run.id, item.id)
        }
    };
    let resolution =
        |run: uuid::Uuid, item: uuid::Uuid, kind: &'static str, reason: &'static str| {
            let store = &store;
            async move {
                store
                    .resolve_team_run(&NewResolution {
                        org_id: org,
                        team_id: team.id,
                        team_run_id: run,
                        queue_item_id: Some(item),
                        kind,
                        actor_user_id: user,
                        reason,
                        verification: &json!({"status": "unreadable"}),
                        outcome: &json!({"verifiedByOrbit": kind != "closed"}),
                    })
                    .await
            }
        };
    let starts = |item: uuid::Uuid| {
        let store = &store;
        async move {
            let claimed = store.claim_team_queue_item(org, item).await.unwrap();
            let retried = store.retry_team_queue_item(org, item, None).await.unwrap();
            let requeued = store.requeue_team_queue_item(org, item).await.unwrap();
            claimed.is_some() || retried.is_some() || requeued.is_some()
        }
    };

    for status in ["failed", "cancelled", "pending"] {
        let key: &'static str = Box::leak(format!("acme/app#closed-{status}").into_boxed_str());
        let (run, item) = attempt(key, status, json!({})).await;
        // Nothing to close without a hold.
        assert!(matches!(
            resolution(run, item, "closed", "looked").await,
            Err(orbit_store::StoreError::Conflict(_))
        ));
        sqlx::query("DELETE FROM team_run_resolutions WHERE team_run_id = $1")
            .bind(run)
            .execute(&pool)
            .await
            .unwrap();
        store
            .hold_team_queue_item(run, "write_attempted")
            .await
            .unwrap();
        // Two closures at once: one is recorded.
        let (first, second) = tokio::join!(
            resolution(run, item, "closed", "merged by hand"),
            resolution(run, item, "closed", "merged by hand")
        );
        assert_eq!(first.is_ok() as u8 + second.is_ok() as u8, 1);
        let closed = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!(
            (
                closed.status.as_str(),
                closed.recovery_hold.as_deref(),
                closed.resolution.as_deref(),
                closed.held_run_id
            ),
            (status, Some("operator_closed"), Some("closed"), Some(run))
        );
        // Every start stays refused, the run's later outcome neither lifts the
        // closure nor replaces it, and no other resolution is taken but an absence.
        assert!(!starts(item).await, "{status}");
        store.release_team_queue_hold(run).await.unwrap();
        assert!(!store
            .hold_team_queue_item(run, "write_unconfirmed")
            .await
            .unwrap());
        store.hold_team_queue_item_for_write(run).await.unwrap();
        for kind in ["closed", "reconciled"] {
            assert!(matches!(
                resolution(run, item, kind, "again").await,
                Err(StoreError::Conflict(_))
            ));
        }
        let still = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!(still.recovery_hold.as_deref(), Some("operator_closed"));
        assert!(!store.consume_absence_resolution(run).await.unwrap());
        // The absence replaces the closure, keeps it, and is the one start it allows.
        let absent = resolution(run, item, "absence", "branch deleted")
            .await
            .unwrap();
        assert_eq!(
            (
                absent.kind.as_str(),
                absent.reason.as_str(),
                &absent.outcome["closed"]["reason"],
                &absent.outcome["closed"]["outcome"]["verifiedByOrbit"],
                absent.consumed_at.is_some()
            ),
            (
                "absence",
                "branch deleted",
                &json!("merged by hand"),
                &json!(false),
                true
            )
        );
        let open = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!(
            (open.recovery_hold.as_deref(), open.resolution.as_deref()),
            (None, Some("absence"))
        );
        assert!(matches!(
            resolution(run, item, "absence", "twice").await,
            Err(orbit_store::StoreError::Conflict(_))
        ));
        assert!(starts(item).await, "{status}");
    }

    // A run under either kind of completion policy is held from its first write. A
    // run without one is not.
    for (key, input, held) in [
        ("acme/app#v1", json!({"completionSnapshot": {}}), true),
        ("acme/app#v2", json!({"deliveryBinding": {}}), true),
        ("acme/app#none", json!({}), false),
    ] {
        let (run, item) = attempt(key, "running", input).await;
        store.hold_team_queue_item_for_write(run).await.unwrap();
        let item = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!(
            item.recovery_hold.as_deref(),
            held.then_some("write_unconfirmed"),
            "{key}"
        );
    }

    // The migration's own statement, on items as they were before it: bound runs that
    // ended, wrote or were handed an approved write, and were neither completed nor
    // resolved.
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Closure"))
        .await
        .unwrap();
    let execution = |run: uuid::Uuid| {
        let (store, pool, agent, version) = (&store, &pool, &agent, &version);
        async move {
            let execution = store
                .create_execution(NewExecution {
                    org_id: org,
                    agent_id: agent.id,
                    agent_version_id: version.id,
                    agent_name: &agent.name,
                    harness_kind: HarnessKind::Mock,
                    trigger_source: TriggerSource::Manual,
                    placement: "auto",
                    trigger_id: None,
                    input: json!({ "task": "x", "payload": {}, "provenance": { "source": "test", "trusted": true, "receivedAt": chrono::Utc::now() } }),
                    session_ref: None,
                    skills: &[],
                    timeout_seconds: 30,
                    requested_by: Some(user),
                    idempotency_key: None,
                    team_run_id: Some(run),
                    team_step_index: Some(0),
                })
                .await
                .unwrap();
            sqlx::query("UPDATE team_runs SET status = 'succeeded' WHERE id = $1")
                .bind(run)
                .execute(pool)
                .await
                .unwrap();
            execution.id
        }
    };
    let receipt = |execution: uuid::Uuid, confirmed: bool| {
        let pool = &pool;
        async move {
            sqlx::query(
                "INSERT INTO bound_write_receipts
                     (execution_id, write_id, intent, confirmation, confirmed_at)
                 VALUES ($1, $2, '{}', CASE WHEN $3 THEN '{}'::jsonb END,
                         CASE WHEN $3 THEN now() END)",
            )
            .bind(execution)
            .bind(uuid::Uuid::now_v7())
            .bind(confirmed)
            .execute(pool)
            .await
            .unwrap();
        }
    };
    let bound = json!({"deliveryBinding": {}});
    let (confirmed_run, confirmed_item) = attempt("acme/app#b1", "failed", bound.clone()).await;
    receipt(execution(confirmed_run).await, true).await;
    let (lost_run, lost_item) = attempt("acme/app#b2", "cancelled", bound.clone()).await;
    let lost = execution(lost_run).await;
    receipt(lost, true).await;
    receipt(lost, false).await;
    let (old_run, old_item) = attempt("acme/app#b3", "failed", bound.clone()).await;
    let approval = store
        .create_approval(
            org,
            execution(old_run).await,
            json!({"connector": "gitlab", "capability": "repo.push"}),
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE approvals SET status='approved', decided_at=now() WHERE id=$1")
        .bind(approval.id)
        .execute(&pool)
        .await
        .unwrap();
    // Left alone: a run that wrote nothing, a completed one, a resolved one, a
    // succeeded item, a run still going, and a run without a binding.
    let (quiet_run, quiet_item) = attempt("acme/app#b4", "failed", bound.clone()).await;
    execution(quiet_run).await;
    let (done_run, done_item) = attempt("acme/app#b5", "failed", bound.clone()).await;
    receipt(execution(done_run).await, true).await;
    sqlx::query("UPDATE team_runs SET delivery = '{\"result\":\"completed\"}' WHERE id = $1")
        .bind(done_run)
        .execute(&pool)
        .await
        .unwrap();
    let (resolved_run, resolved_item) = attempt("acme/app#b6", "failed", bound.clone()).await;
    receipt(execution(resolved_run).await, true).await;
    store
        .hold_team_queue_item(resolved_run, "write_attempted")
        .await
        .unwrap();
    resolution(resolved_run, resolved_item, "absence", "gone")
        .await
        .unwrap();
    let (succeeded_run, succeeded_item) = attempt("acme/app#b7", "succeeded", bound.clone()).await;
    receipt(execution(succeeded_run).await, true).await;
    let (going_run, going_item) = attempt("acme/app#b8", "running", bound.clone()).await;
    receipt(execution(going_run).await, false).await;
    sqlx::query("UPDATE team_runs SET status = 'running' WHERE id = $1")
        .bind(going_run)
        .execute(&pool)
        .await
        .unwrap();
    let (plain_run, plain_item) = attempt("acme/app#b9", "failed", json!({})).await;
    execution(plain_run).await;

    let migration = include_str!("../migrations/0100_recovery_closure.sql");
    // The statement as the migration has it, narrowed to this test's organization:
    // tests share a database, and other tests' rows are not this one's to change.
    let backfill = migration[migration.find("UPDATE team_queue_items q").unwrap()..]
        .trim_end()
        .trim_end_matches(';')
        .to_owned()
        + " AND q.org_id = $1";
    for _ in 0..2 {
        // The migration's own text plus a fixed clause; nothing in it comes from input.
        sqlx::query(sqlx::AssertSqlSafe(backfill.clone()))
            .bind(org)
            .execute(&pool)
            .await
            .unwrap();
    }
    for (item, run, expected) in [
        (confirmed_item, confirmed_run, Some("write_attempted")),
        (lost_item, lost_run, Some("write_unconfirmed")),
        (old_item, old_run, Some("write_unrecorded")),
        (quiet_item, quiet_run, None),
        (done_item, done_run, None),
        (resolved_item, resolved_run, None),
        (succeeded_item, succeeded_run, None),
        (going_item, going_run, None),
        (plain_item, plain_run, None),
    ] {
        let item = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!(
            item.recovery_hold.as_deref(),
            expected,
            "{}",
            item.external_key
        );
        if expected.is_some() {
            assert_eq!(item.held_run_id, Some(run));
            assert!(store
                .claim_team_queue_item(org, item.id)
                .await
                .unwrap()
                .is_none());
        }
    }
}

/// #697: a GitLab proposal (version 2) and a GitHub proposal (version 1) on one
/// execution are separate requests. A changed commit withdraws only the request of
/// its own code host, evidence is stored for the digest that names the project, and
/// the approval is spent with that digest, once.
#[tokio::test]
async fn gitlab_and_github_proposals_are_superseded_and_spent_separately() {
    use orbit_contracts::proposal::{BoundProposal, GitProposal, Proposal};
    use orbit_contracts::review::ReviewEvidence;
    use orbit_domain::work::{CodeHost, CodeHostKind};
    use orbit_store::StoreError;
    use serde_json::json;
    use uuid::Uuid;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Two hosts"))
        .await
        .unwrap();
    let run = queued_execution(&store, org, user, &agent, &version).await;
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(org, None, "two-hosts", &issued.prefix, &issued.hash, &[])
        .await
        .unwrap();
    store.claim_execution(run.id, "two-hosts").await.unwrap();
    store
        .bind_execution_worker_token(run.id, worker.id)
        .await
        .unwrap();
    store.mark_execution_running(run.id, None).await.unwrap();
    let execution = store.get_execution(org, run.id).await.unwrap();
    // An execution outside a team run is held to no delivery binding.
    assert!(store.delivery_binding(&execution).await.unwrap().is_none());

    let args = json!({"branch": "orbit/12"});
    let connections = [Uuid::now_v7(), Uuid::now_v7()];
    let change = |version: u8, repository: &str, head: &str| GitProposal {
        version,
        operation: "repo.push".into(),
        connection_id: connections[usize::from(version) - 1],
        repository: repository.into(),
        base: "main".into(),
        branch: "orbit/12".into(),
        head: head.repeat(40),
        tree: "b".repeat(40),
        base_sha: "c".repeat(40),
        paths: vec!["a.txt".into()],
        dispatched_at: execution.started_at.unwrap(),
        arguments_hash: orbit_domain::canonical_checksum(&args),
        policy_hash: "d".repeat(64),
    };
    let action = |proposal: &Proposal| {
        json!({"capability": "repo.push", "connector": proposal.connector(),
            "connectionId": proposal.git().connection_id, "arguments": args,
            "argumentsTruncated": false, "proposal": proposal.to_value(),
            "proposalDigest": proposal.digest()})
    };
    let github = |head: &str| Proposal::V1(change(1, "acme/app", head));
    let gitlab = |head: &str| {
        Proposal::V2(BoundProposal {
            version: 2,
            instance: CodeHost::from_api_base(
                CodeHostKind::Gitlab,
                "https://gitlab.example.com/api/v4",
            )
            .unwrap(),
            repository_id: 4711,
            attempt_digest: None,
            change: change(2, "acme/platform/app", head),
        })
    };
    let ask = |proposal: Proposal| {
        let (store, action) = (store.clone(), action(&proposal));
        async move {
            let expires = chrono::Utc::now() + chrono::Duration::minutes(5);
            store
                .create_approval(org, run.id, action, Some(expires))
                .await
        }
    };
    let status = |id: Uuid| {
        let store = store.clone();
        async move { store.get_approval(org, id).await.unwrap().status }
    };

    let on_github = ask(github("1")).await.unwrap();
    let first = gitlab("2");
    let on_gitlab = ask(first.clone()).await.unwrap();
    assert_ne!(on_github.id, on_gitlab.id);
    assert_eq!(status(on_github.id).await, "pending");
    // The agent moves its GitLab branch: only the GitLab request is withdrawn.
    let second = gitlab("3");
    let next = ask(second.clone()).await.unwrap();
    assert_eq!(
        (
            status(on_github.id).await,
            status(on_gitlab.id).await,
            status(next.id).await
        ),
        ("pending".into(), "expired".into(), "pending".into())
    );
    // And the other way around.
    let moved = ask(github("4")).await.unwrap();
    assert_eq!(
        (
            status(on_github.id).await,
            status(next.id).await,
            status(moved.id).await
        ),
        ("expired".into(), "pending".into(), "pending".into())
    );
    let replaced = store.get_approval(org, on_github.id).await.unwrap();
    assert_eq!(
        store.approval_superseded_by(&replaced).await.unwrap(),
        Some(moved.id)
    );
    // A second repository on the same host and connection waits beside the first. A new
    // proposal for the first replaces the request for the first.
    let other = ask(Proposal::V1(change(1, "acme/docs", "5")))
        .await
        .unwrap();
    assert_eq!(status(moved.id).await, "pending");
    let third = ask(github("6")).await.unwrap();
    assert_eq!(
        (status(moved.id).await, status(other.id).await),
        ("expired".into(), "pending".into())
    );
    let replaced = store.get_approval(org, moved.id).await.unwrap();
    assert_eq!(
        store.approval_superseded_by(&replaced).await.unwrap(),
        Some(third.id)
    );

    // A GitLab request without a proposal is kept as a record that nobody can approve.
    let bare = json!({"capability": "repo.push", "connector": "gitlab", "arguments": args});
    let legacy = store
        .create_approval(org, run.id, bare, None)
        .await
        .unwrap();
    assert!(store
        .decide_approval(org, legacy.id, "approved", user, Some("yes"))
        .await
        .is_err());
    // A version 2 body under a version 1 name, or without its project, is no proposal.
    let Proposal::V2(bound) = &second else {
        unreachable!()
    };
    let mut unnamed = action(&second);
    unnamed["proposal"] = json!(bound.change);
    assert!(matches!(
        store.create_approval(org, run.id, unnamed, None).await,
        Err(StoreError::Invalid(_))
    ));

    // Evidence is stored for the digest that names the project, not for the change.
    let evidence = |digest: String| -> ReviewEvidence {
        serde_json::from_value(json!({"version":1,"digest":digest,
            "base":bound.change.base_sha,"target":bound.change.head,"filesOmitted":0,"files":[
            {"path":"a.txt","change":"added","kind":"text","oldMode":null,"newMode":"100644","oldId":null,
             "newId":"4".repeat(40),"oldBytes":null,"newBytes":2,"additions":1,"deletions":0,
             "sameContentAs":null,"patch":"@@ -0,0 +1 @@\n+a\n","withheld":null,"redacted":false}]}))
        .unwrap()
    };
    assert_ne!(bound.digest(), bound.change.digest());
    assert!(matches!(
        store
            .record_proposal_evidence(
                &execution,
                worker.id,
                &second,
                &evidence(bound.change.digest())
            )
            .await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store
            .record_proposal_evidence(
                &execution,
                Uuid::now_v7(),
                &second,
                &evidence(bound.digest())
            )
            .await,
        Err(StoreError::Conflict(_))
    ));
    store
        .record_proposal_evidence(&execution, worker.id, &second, &evidence(bound.digest()))
        .await
        .unwrap();
    assert!(store
        .review_evidence(org, run.id, &bound.digest())
        .await
        .unwrap()
        .is_some());
    assert!(store
        .review_evidence(org, run.id, &bound.change.digest())
        .await
        .unwrap()
        .is_none());

    // Confirmed with the commit, spent with the bound digest, once.
    assert!(store
        .decide_approval(org, next.id, "approved", user, Some("yes"))
        .await
        .is_err());
    let decided = store
        .decide_approval(
            org,
            next.id,
            "approved",
            user,
            Some(&second.review_comment()),
        )
        .await
        .unwrap();
    assert!(store
        .consume_git_approval(&decided, worker.id, &bound.change.digest())
        .await
        .is_err());
    assert!(store
        .consume_git_approval(&decided, Uuid::now_v7(), &bound.digest())
        .await
        .is_err());
    store
        .consume_git_approval(&decided, worker.id, &bound.digest())
        .await
        .unwrap();
    let spent = store.get_approval(org, next.id).await.unwrap();
    assert!(store
        .consume_git_approval(&spent, worker.id, &bound.digest())
        .await
        .is_err());
    // The GitHub request of the same execution is untouched by all of it.
    assert_eq!(status(third.id).await, "pending");
}

/// #698: a version 2 write receipt names the project by instance and id and the
/// attempt the run's own binding gives. It is accepted only from the worker of the
/// dispatch, before the write; a reviewed write needs the approval that was spent for
/// exactly that proposal; an unconfirmed write blocks the next one; a confirmation is
/// written once; and nothing here touches the version 1 tables.
#[tokio::test]
async fn bound_write_receipts_follow_the_binding_and_are_written_once() {
    use orbit_contracts::binding::DeliveryBinding;
    use orbit_contracts::delivery::{
        BoundWriteConfirmation, BoundWriteIntent, BoundWriteReceipt, ChangeRequestIdentity,
        DeliveryVerification,
    };
    use orbit_contracts::proposal::{BoundProposal, GitProposal, Proposal};
    use orbit_domain::work::{CodeHost, CodeHostKind, RepositoryRef};
    use orbit_store::StoreError;
    use serde_json::json;
    use uuid::Uuid;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Bound writes"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(org, "Bound writes", "", &json!({}), Some(user))
        .await
        .unwrap();
    let host =
        CodeHost::from_api_base(CodeHostKind::Gitlab, "https://gitlab.example.com/api/v4").unwrap();
    let elsewhere =
        CodeHost::from_api_base(CodeHostKind::Gitlab, "https://gitlab.other.example/api/v4")
            .unwrap();
    let connection = Uuid::now_v7();
    let policy = json!({"version":"v1","goal":{"kind":"tested_pull_request",
        "baseBranch":"main","headPrefix":"orbit/","requiredChecks":["node-test-v1"]}});
    let run_id = Uuid::now_v7();
    let binding = DeliveryBinding::freeze(
        org,
        RepositoryRef::new(host.clone(), Some(4711), "acme/platform/api").unwrap(),
        "acme/platform/api#7",
        None,
        None,
        &serde_json::from_value(policy.clone()).unwrap(),
        run_id,
        connection,
    )
    .unwrap();
    let digest = binding.attempt_digest();
    let token = |name: &'static str| {
        let store = &store;
        async move {
            let issued = orbit_security::issue_worker_token();
            store
                .create_worker_token(org, None, name, &issued.prefix, &issued.hash, &[])
                .await
                .unwrap()
                .id
        }
    };
    let (worker, other) = (
        token("bound-writes").await,
        token("bound-writes-other").await,
    );
    let dispatched = |input: serde_json::Value, id: Uuid| {
        let (store, agent, version) = (&store, &agent, &version);
        async move {
            let run = store
                .create_team_run_as(org, team.id, id, &input, Some(user), None)
                .await
                .unwrap();
            let execution = store
                .create_execution(NewExecution {
                    org_id: org,
                    agent_id: agent.id,
                    agent_version_id: version.id,
                    agent_name: &agent.name,
                    harness_kind: HarnessKind::Mock,
                    trigger_source: TriggerSource::Manual,
                    placement: "auto",
                    trigger_id: None,
                    input: json!({"task": "x", "payload": {},
                        "provenance": {"source": "test", "trusted": true, "receivedAt": chrono::Utc::now()}}),
                    session_ref: None,
                    skills: &[],
                    timeout_seconds: 30,
                    requested_by: Some(user),
                    idempotency_key: None,
                    team_run_id: Some(run.id),
                    team_step_index: Some(0),
                })
                .await
                .unwrap();
            store
                .claim_execution(execution.id, "bound-writes")
                .await
                .unwrap();
            store
                .bind_execution_worker_token(execution.id, worker)
                .await
                .unwrap();
            store
                .mark_execution_running(execution.id, None)
                .await
                .unwrap();
            store.get_execution(org, execution.id).await.unwrap()
        }
    };
    let bound = dispatched(
        json!({"deliveryBinding": binding, "externalKey": "acme/platform/api#7",
            "definition": {"workSource": {"completionPolicy": policy}}}),
        run_id,
    )
    .await;
    let free_run = Uuid::now_v7();
    let free = dispatched(json!({}), free_run).await;
    let (sha, base_sha) = ("a".repeat(40), "c".repeat(40));
    let push = BoundWriteIntent {
        version: 2,
        write_id: Uuid::now_v7(),
        capability: "repo.push".into(),
        dispatched_at: bound.started_at.unwrap(),
        connection_id: connection,
        instance: host.clone(),
        repository_id: 4711,
        repository: "acme/platform/api".into(),
        attempt_digest: Some(digest.clone()),
        branch: "orbit/12".into(),
        base: None,
        sha: sha.clone(),
        approval_id: None,
        proposal_digest: None,
    };
    let pushed = BoundWriteConfirmation {
        write_id: push.write_id,
        capability: "repo.push".into(),
        repository_id: 4711,
        branch: "orbit/12".into(),
        sha: sha.clone(),
        change_request: None,
    };
    let record =
        |execution: &orbit_store::ExecutionRecord, token: Uuid, receipt: BoundWriteReceipt| {
            let (store, execution) = (&store, execution.clone());
            async move { store.record_bound_write(&execution, token, &receipt).await }
        };
    let intent = BoundWriteReceipt::Intent;
    let confirmation = BoundWriteReceipt::Confirmation;
    let conflict = |result: Result<(), StoreError>, what: &str| {
        assert!(
            matches!(result, Err(StoreError::Conflict(_))),
            "{what}: {result:?}"
        );
    };

    // Not this worker, not this dispatch, and no confirmation without an intent.
    conflict(record(&bound, other, intent(push.clone())).await, "worker");
    let mut stale = push.clone();
    stale.dispatched_at -= chrono::Duration::seconds(1);
    conflict(record(&bound, worker, intent(stale)).await, "dispatch");
    conflict(
        record(&bound, worker, confirmation(pushed.clone())).await,
        "no intent",
    );
    // Not the project, instance, connection or attempt the run is bound to: the worker
    // never chooses them. The same path under another id is another project.
    let other_project = BoundWriteIntent {
        repository_id: 4712,
        ..push.clone()
    };
    let other_instance = BoundWriteIntent {
        instance: elsewhere,
        ..push.clone()
    };
    let other_connection = BoundWriteIntent {
        connection_id: Uuid::now_v7(),
        ..push.clone()
    };
    let other_attempt = BoundWriteIntent {
        attempt_digest: Some("e".repeat(64)),
        ..push.clone()
    };
    let no_attempt = BoundWriteIntent {
        attempt_digest: None,
        ..push.clone()
    };
    for (what, bad) in [
        ("project", other_project),
        ("instance", other_instance),
        ("connection", other_connection),
        ("attempt", other_attempt),
        ("no attempt", no_attempt.clone()),
    ] {
        conflict(record(&bound, worker, intent(bad)).await, what);
    }
    // A run without a binding has no attempt to name, and takes a write without one.
    let unbound = BoundWriteIntent {
        dispatched_at: free.started_at.unwrap(),
        ..push.clone()
    };
    conflict(
        record(&free, worker, intent(unbound.clone())).await,
        "claimed attempt",
    );
    record(
        &free,
        worker,
        intent(BoundWriteIntent {
            attempt_digest: None,
            ..unbound
        }),
    )
    .await
    .unwrap();
    // Text instead of identities.
    let short = BoundWriteIntent {
        sha: "abc".into(),
        ..push.clone()
    };
    let url = BoundWriteIntent {
        repository: "https://gitlab.example.com/acme/platform/api".into(),
        ..push.clone()
    };
    for bad in [short, url] {
        assert!(matches!(
            record(&bound, worker, intent(bad)).await,
            Err(StoreError::Invalid(_))
        ));
    }
    // An approval that was never spent for this proposal covers nothing.
    let claimed = BoundWriteIntent {
        approval_id: Some(Uuid::now_v7()),
        proposal_digest: Some("d".repeat(64)),
        ..push.clone()
    };
    conflict(record(&bound, worker, intent(claimed)).await, "approval");
    assert!(store.bound_write_receipts(run_id).await.unwrap().is_empty());

    // Replays are no-ops. While the result is unknown, no other write starts.
    for _ in 0..2 {
        record(&bound, worker, intent(push.clone())).await.unwrap();
    }
    let changed = BoundWriteIntent {
        sha: "b".repeat(40),
        ..push.clone()
    };
    conflict(record(&bound, worker, intent(changed)).await, "changed");
    let next = BoundWriteIntent {
        write_id: Uuid::now_v7(),
        branch: "orbit/13".into(),
        ..push.clone()
    };
    conflict(
        record(&bound, worker, intent(next)).await,
        "earlier write unconfirmed",
    );
    // A confirmation answers its own intent: the same project, branch and commit.
    conflict(
        record(&bound, other, confirmation(pushed.clone())).await,
        "worker",
    );
    for bad in [
        BoundWriteConfirmation {
            sha: "b".repeat(40),
            ..pushed.clone()
        },
        BoundWriteConfirmation {
            repository_id: 4712,
            ..pushed.clone()
        },
        BoundWriteConfirmation {
            branch: "main".into(),
            ..pushed.clone()
        },
    ] {
        assert!(matches!(
            record(&bound, worker, confirmation(bad)).await,
            Err(StoreError::Invalid(_))
        ));
    }
    for _ in 0..2 {
        record(&bound, worker, confirmation(pushed.clone()))
            .await
            .unwrap();
    }
    // Once confirmed, the intent cannot be replayed into an unconfirmed state.
    conflict(
        record(&bound, worker, intent(push.clone())).await,
        "confirmed",
    );

    // A merge request: both of its projects are the bound one, and the stored
    // confirmation is never replaced.
    let merge = BoundWriteIntent {
        write_id: Uuid::now_v7(),
        capability: "merge_requests.create".into(),
        base: Some("main".into()),
        ..push.clone()
    };
    record(&bound, worker, intent(merge.clone())).await.unwrap();
    let identity = ChangeRequestIdentity {
        number: 7,
        id: 9007,
        base: "main".into(),
        base_sha: base_sha.clone(),
        source_repository_id: 4711,
        target_repository_id: 4711,
    };
    let merged = BoundWriteConfirmation {
        write_id: merge.write_id,
        capability: merge.capability.clone(),
        repository_id: 4711,
        branch: "orbit/12".into(),
        sha: sha.clone(),
        change_request: Some(identity.clone()),
    };
    let with = |identity: ChangeRequestIdentity| BoundWriteConfirmation {
        change_request: Some(identity),
        ..merged.clone()
    };
    for bad in [
        with(ChangeRequestIdentity {
            source_repository_id: 9000,
            ..identity.clone()
        }),
        with(ChangeRequestIdentity {
            target_repository_id: 4712,
            ..identity.clone()
        }),
        with(ChangeRequestIdentity {
            base: "release".into(),
            ..identity.clone()
        }),
        BoundWriteConfirmation {
            change_request: None,
            ..merged.clone()
        },
    ] {
        assert!(matches!(
            record(&bound, worker, confirmation(bad)).await,
            Err(StoreError::Invalid(_))
        ));
    }
    record(&bound, worker, confirmation(merged.clone()))
        .await
        .unwrap();
    conflict(
        record(
            &bound,
            worker,
            confirmation(with(ChangeRequestIdentity {
                number: 8,
                id: 9008,
                ..identity.clone()
            })),
        )
        .await,
        "already confirmed",
    );

    // A reviewed write: only the approval spent for exactly this proposal covers it,
    // and it covers one write.
    let args = json!({"branch": "orbit/14"});
    let proposal = BoundProposal {
        version: 2,
        instance: host.clone(),
        repository_id: 4711,
        attempt_digest: Some(digest.clone()),
        change: GitProposal {
            version: 2,
            operation: "repo.push".into(),
            connection_id: connection,
            repository: "acme/platform/api".into(),
            base: "main".into(),
            branch: "orbit/14".into(),
            head: "f".repeat(40),
            tree: "b".repeat(40),
            base_sha: base_sha.clone(),
            paths: vec!["a.txt".into()],
            dispatched_at: bound.started_at.unwrap(),
            arguments_hash: orbit_domain::canonical_checksum(&args),
            policy_hash: "d".repeat(64),
        },
    };
    let wrapped = Proposal::V2(proposal.clone());
    let approval = store
        .create_approval(
            org,
            bound.id,
            json!({"capability": "repo.push", "connector": "gitlab",
                "connectionId": connection, "arguments": args, "argumentsTruncated": false,
                "proposal": wrapped.to_value(), "proposalDigest": wrapped.digest()}),
            Some(chrono::Utc::now() + chrono::Duration::minutes(5)),
        )
        .await
        .unwrap();
    let reviewed = BoundWriteIntent {
        write_id: Uuid::now_v7(),
        branch: "orbit/14".into(),
        sha: "f".repeat(40),
        approval_id: Some(approval.id),
        proposal_digest: Some(proposal.digest()),
        ..push.clone()
    };
    // Pending, then approved but not spent: neither covers a write.
    conflict(
        record(&bound, worker, intent(reviewed.clone())).await,
        "pending approval",
    );
    let comment = format!("reviewed {}", proposal.change.head);
    let decided = store
        .decide_approval(org, approval.id, "approved", user, Some(&comment))
        .await
        .unwrap();
    conflict(
        record(&bound, worker, intent(reviewed.clone())).await,
        "unspent approval",
    );
    store
        .consume_git_approval(&decided, worker, &proposal.digest())
        .await
        .unwrap();
    // Another commit or branch than the reviewed one is not covered.
    let moved = BoundWriteIntent {
        sha: "9".repeat(40),
        ..reviewed.clone()
    };
    let renamed = BoundWriteIntent {
        branch: "orbit/15".into(),
        ..reviewed.clone()
    };
    for bad in [moved, renamed] {
        conflict(
            record(&bound, worker, intent(bad)).await,
            "not the reviewed write",
        );
    }
    record(&bound, worker, intent(reviewed.clone()))
        .await
        .unwrap();
    let reviewed_done = BoundWriteConfirmation {
        write_id: reviewed.write_id,
        branch: "orbit/14".into(),
        sha: "f".repeat(40),
        ..pushed.clone()
    };
    record(&bound, worker, confirmation(reviewed_done.clone()))
        .await
        .unwrap();
    let again = BoundWriteIntent {
        write_id: Uuid::now_v7(),
        ..reviewed.clone()
    };
    conflict(
        record(&bound, worker, intent(again)).await,
        "approval used twice",
    );

    // #672: the approval of a combined delivery covers its push and its merge request,
    // each once, for the commit it names.
    let args = json!({"message": "Fix", "branch": "orbit/16", "base": "main", "title": "Fix"});
    let delivery = BoundProposal {
        change: GitProposal {
            operation: orbit_contracts::proposal::DELIVER.into(),
            branch: "orbit/16".into(),
            head: "e".repeat(40),
            arguments_hash: orbit_domain::canonical_checksum(&args),
            ..proposal.change.clone()
        },
        ..proposal.clone()
    };
    let wrapped = Proposal::V2(delivery.clone());
    let combined = store
        .create_approval(
            org,
            bound.id,
            json!({"capability": delivery.change.operation, "connector": "gitlab",
                "connectionId": connection, "arguments": args, "argumentsTruncated": false,
                "proposal": wrapped.to_value(), "proposalDigest": wrapped.digest()}),
            Some(chrono::Utc::now() + chrono::Duration::minutes(5)),
        )
        .await
        .unwrap();
    let decided = store
        .decide_approval(
            org,
            combined.id,
            "approved",
            user,
            Some(&wrapped.review_comment()),
        )
        .await
        .unwrap();
    let unrecorded = || {
        let store = &store;
        async move {
            store
                .unrecorded_bound_writes(run_id, "gitlab")
                .await
                .unwrap()
        }
    };
    let before = unrecorded().await;
    store
        .consume_git_approval(&decided, worker, &delivery.digest())
        .await
        .unwrap();
    // Spent and nothing recorded yet: a write may have been made without a record.
    assert_eq!(unrecorded().await, before + 1);
    for capability in ["repo.push", "merge_requests.create"] {
        let merge = capability == "merge_requests.create";
        let step = BoundWriteIntent {
            write_id: Uuid::now_v7(),
            capability: capability.into(),
            branch: "orbit/16".into(),
            base: merge.then(|| "main".into()),
            sha: delivery.change.head.clone(),
            approval_id: Some(combined.id),
            proposal_digest: Some(delivery.digest()),
            ..push.clone()
        };
        let moved = BoundWriteIntent {
            sha: "9".repeat(40),
            ..step.clone()
        };
        conflict(
            record(&bound, worker, intent(moved)).await,
            "not the reviewed commit",
        );
        record(&bound, worker, intent(step.clone())).await.unwrap();
        let done = BoundWriteConfirmation {
            write_id: step.write_id,
            capability: capability.into(),
            repository_id: 4711,
            branch: "orbit/16".into(),
            sha: delivery.change.head.clone(),
            change_request: merge.then(|| ChangeRequestIdentity {
                number: 9,
                id: 9009,
                ..identity.clone()
            }),
        };
        record(&bound, worker, confirmation(done)).await.unwrap();
        // The same step again is another write, which the approval does not cover.
        let again = BoundWriteIntent {
            write_id: Uuid::now_v7(),
            ..step
        };
        conflict(
            record(&bound, worker, intent(again)).await,
            "combined approval used twice for one step",
        );
        // From its first receipt on, the combined approval is accounted for.
        assert_eq!(unrecorded().await, before, "{capability}");
    }

    // A cancelled execution reserves no new write but may still confirm a finished one.
    let late = BoundWriteIntent {
        write_id: Uuid::now_v7(),
        ..push.clone()
    };
    record(&bound, worker, intent(late.clone())).await.unwrap();
    store.request_execution_cancel(org, bound.id).await.unwrap();
    let after_cancel = BoundWriteIntent {
        write_id: Uuid::now_v7(),
        ..push.clone()
    };
    conflict(
        record(&bound, worker, intent(after_cancel)).await,
        "cancelled",
    );
    record(
        &bound,
        worker,
        confirmation(BoundWriteConfirmation {
            write_id: late.write_id,
            ..pushed.clone()
        }),
    )
    .await
    .unwrap();
    let rows = store.bound_write_receipts(run_id).await.unwrap();
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0].intent.0, push);
    assert_eq!(rows[1].confirmation.as_ref().unwrap().0, merged);
    assert_eq!(rows[2].intent.0.approval_id, Some(approval.id));
    assert!(rows.iter().all(|row| row.confirmed_at.is_some()));
    // The other run's receipt is its own, and no version 1 row was written.
    let unbound_rows = store.bound_write_receipts(free_run).await.unwrap();
    assert_eq!(unbound_rows.len(), 1);
    assert!(unbound_rows[0].intent.0.attempt_digest.is_none());
    assert!(store
        .github_write_receipts(run_id)
        .await
        .unwrap()
        .is_empty());

    // The stored comparison: unreadable results schedule more reads and then wait for
    // an operator, as for version 1, in a table of their own.
    use DeliveryVerification::*;
    let save = |status| {
        let (store, digest) = (&store, digest.clone());
        async move {
            store
                .save_bound_delivery_verification(
                    org,
                    run_id,
                    &digest,
                    status,
                    "reason",
                    &json!({"pull": 7}),
                )
                .await
                .unwrap()
        }
    };
    assert!(store
        .save_bound_delivery_verification(
            Uuid::now_v7(),
            run_id,
            &digest,
            Verified,
            "x",
            &json!({})
        )
        .await
        .is_err());
    let backoff = orbit_store::github_delivery::UNREADABLE_BACKOFF_MINUTES;
    for attempt in 1..=backoff.len() + 1 {
        let saved = save(Unreadable).await;
        assert_eq!(saved.unreadable_attempts as usize, attempt);
        assert_eq!(saved.next_check_at.is_some(), attempt <= backoff.len());
    }
    // Out of reads, this run is not due. Other runs in a shared or reused database
    // may be: their next read came due while this test ran or since an earlier run.
    let claimed = store
        .claim_due_bound_delivery_verifications(1000, Some(org))
        .await
        .unwrap();
    assert!(!claimed.contains(&(org, run_id)), "{claimed:?}");
    let verified = save(Verified).await;
    assert_eq!(
        (
            verified.status.as_str(),
            verified.unreadable_attempts,
            verified.next_check_at
        ),
        ("verified", 0, None)
    );
    assert_eq!(verified.observed, json!({"pull": 7}));
    assert_eq!(save(Unreadable).await.unreadable_attempts, 1);
    sqlx::query("UPDATE bound_delivery_verifications SET next_check_at=now() WHERE team_run_id=$1")
        .bind(run_id)
        .execute(store.pool())
        .await
        .unwrap();
    let due = store
        .claim_due_bound_delivery_verifications(1000, Some(org))
        .await
        .unwrap();
    assert!(due.contains(&(org, run_id)), "{due:?}");
    let second = store
        .claim_due_bound_delivery_verifications(1000, Some(org))
        .await
        .unwrap();
    assert!(!second.contains(&(org, run_id)));
    let stored = store
        .get_bound_delivery_verification(org, run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.status, "unreadable");
    assert!(store
        .get_bound_delivery_verification(Uuid::now_v7(), run_id)
        .await
        .unwrap()
        .is_none());
    assert!(store
        .get_delivery_verification(org, run_id)
        .await
        .unwrap()
        .is_none());
}

/// #703: what a run asks of a worker is copied from the run to each of its
/// executions when they are created, and the claim hands an execution only to a
/// worker credited with all of it. What the worker was credited with is kept on the
/// execution, once.
#[tokio::test]
async fn an_execution_waits_for_a_worker_credited_with_what_its_run_requires() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Guarantee Agent"))
        .await
        .unwrap();
    let team = store
        .create_agent_team(
            org,
            "Guarantee Team",
            "",
            &serde_json::json!({}),
            Some(user),
        )
        .await
        .unwrap();
    let needed = ["github:write_receipts", "github:broker_only_writes"];
    let bound = store
        .create_team_run(
            org,
            team.id,
            &serde_json::json!({"task": "t", "workerRequirement": needed}),
            Some(user),
        )
        .await
        .unwrap();
    let (_, required) = insert_step(
        &store,
        org,
        user,
        &agent,
        version.id,
        bound.id,
        "guarantee-1",
    )
    .await;
    assert_eq!(required.required_guarantees, needed);
    assert_eq!(required.worker_guarantees, None);
    // A run without the key, and one whose key is not a list of text, ask nothing.
    for (key, input) in [
        ("guarantee-2", serde_json::json!({"task": "t"})),
        (
            "guarantee-3",
            serde_json::json!({"task": "t", "workerRequirement": {"a": 1}}),
        ),
    ] {
        let run = store
            .create_team_run(org, team.id, &input, Some(user))
            .await
            .unwrap();
        let (_, execution) = insert_step(&store, org, user, &agent, version.id, run.id, key).await;
        assert!(execution.required_guarantees.is_empty(), "{key}");
        sqlx::query("UPDATE executions SET status = 'cancelled' WHERE id = $1")
            .bind(execution.id)
            .execute(store.pool())
            .await
            .unwrap();
    }

    let harnesses = ["mock".to_string()];
    let agents = [agent.id];
    let claim =
        |worker: &'static str, guarantees: Vec<String>, declaration: Option<serde_json::Value>| {
            let store = store.clone();
            let harnesses = harnesses.clone();
            async move {
                store
                    .claim_next_queued_declared(orbit_store::executions::WorkerClaim {
                        org_id: org,
                        worker_id: worker,
                        harnesses: &harnesses,
                        target: "local",
                        agent_ids: &agents,
                        profile_scoped: false,
                        team_id: None,
                        token_id: None,
                        connectors: &[],
                        version: None,
                        tools: &[],
                        guarantees: &guarantees,
                        declaration: declaration.as_ref(),
                    })
                    .await
                    .unwrap()
            }
        };
    // Nothing declared, a part of it, and the same guarantee for another host.
    assert!(claim("none", vec![], None).await.is_none());
    assert!(claim("part", vec!["github:write_receipts".into()], None)
        .await
        .is_none());
    assert!(claim(
        "other-host",
        vec![
            "gitlab:write_receipts".into(),
            "gitlab:broker_only_writes".into()
        ],
        None
    )
    .await
    .is_none());
    // The older claim functions declare nothing either.
    assert!(store
        .claim_next_queued(org, "legacy", &harnesses, "local", &agents, None, None)
        .await
        .unwrap()
        .is_none());
    // More than asked covers it. The declaration is kept as given.
    let declaration = serde_json::json!({"version": 2, "codeHosts": {"github": [
        "check_receipts", "write_receipts", "broker_only_writes"]}});
    let taken = claim(
        "covers",
        vec![
            "github:check_receipts".into(),
            "github:write_receipts".into(),
            "github:broker_only_writes".into(),
        ],
        Some(declaration.clone()),
    )
    .await
    .expect("a worker that covers the requirement takes the execution");
    assert_eq!(taken.id, required.id);
    assert_eq!(taken.worker_guarantees, Some(declaration.clone()));
    // Recording again changes nothing: the first word stands.
    store
        .record_worker_guarantees(
            required.id,
            &serde_json::json!({"version": 2, "codeHosts": {}}),
        )
        .await
        .unwrap();
    assert_eq!(
        store.team_run_worker_guarantees(bound.id).await.unwrap(),
        vec![Some(declaration)]
    );
}

/// #670: the facts of a task follow the issue across teams and connections, show only
/// what the caller may see, keep the two GitLab instances apart, stop at the end of
/// the window and are the same when read again.
#[tokio::test]
async fn task_facts_follow_identity_visibility_and_the_window() {
    use chrono::{Duration, TimeZone, Utc};
    use orbit_domain::delivery::DeliveryVerification::Verified;
    use orbit_domain::measures::{
        aggregate, measure_task, CostBasis, Disposition, RemoteState, Verdict,
    };
    use orbit_store::access::ResourceAccess;
    use orbit_store::measures::NewModelPrice;
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let viewer = store
        .ensure_user(org, "viewer@test.local", "Viewer", UserRole::Operator)
        .await
        .unwrap()
        .id;
    let pool = store.pool().clone();
    // Ten days ago, to the second: every time below is minutes after it.
    let t0 = Utc
        .timestamp_opt(Utc::now().timestamp() - 10 * 86_400, 0)
        .unwrap();
    let at = |minutes: i64| t0 + Duration::minutes(minutes);

    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Measured"))
        .await
        .unwrap();
    sqlx::query("UPDATE agent_versions SET spec = jsonb_set(spec, '{model}', $2) WHERE id = $1")
        .bind(version.id)
        .bind(json!({"management": "platform", "provider": "anthropic", "model": "sonnet"}))
        .execute(&pool)
        .await
        .unwrap();
    let open = store
        .create_agent_team(org, "open", "", &json!({}), Some(user))
        .await
        .unwrap();
    let closed = store
        .create_agent_team(org, "closed", "", &json!({}), Some(user))
        .await
        .unwrap();
    sqlx::query("UPDATE agent_teams SET visibility = 'private' WHERE id = $1")
        .bind(closed.id)
        .execute(&pool)
        .await
        .unwrap();

    let item = |team: uuid::Uuid, key: &'static str, owner: Option<String>| {
        let (store, pool) = (&store, &pool);
        async move {
            let item = store
                .try_enqueue_team_item(org, team, key, Some("acme/app"), &json!({}), 3)
                .await
                .unwrap()
                .unwrap();
            sqlx::query("UPDATE team_queue_items SET owner_key = $2 WHERE id = $1")
                .bind(item.id)
                .bind(owner)
                .execute(pool)
                .await
                .unwrap();
            item.id
        }
    };
    // One attempt: a run from `start` to `end` with one execution and its tokens.
    let attempt = |team: uuid::Uuid,
                   item: uuid::Uuid,
                   start: i64,
                   end: i64,
                   result: &'static str,
                   started_by: &'static str,
                   tokens: Option<(i64, i64)>| {
        let (store, pool, agent, version) = (&store, &pool, &agent, &version);
        async move {
            let run = store
                .create_team_run(
                    org,
                    team,
                    &json!({"queueItemId": item, "startedBy": started_by}),
                    Some(user),
                )
                .await
                .unwrap();
            sqlx::query(
                "UPDATE team_runs SET created_at = $2, finished_at = $3, status = 'succeeded',
                        delivery = $4 WHERE id = $1",
            )
            .bind(run.id)
            .bind(at(start))
            .bind(at(end))
            .bind(json!({"result": result}))
            .execute(pool)
            .await
            .unwrap();
            let execution = queued_execution(store, org, user, agent, version).await;
            sqlx::query(
                "UPDATE executions SET team_run_id = $2, created_at = $3, status = 'succeeded',
                        usage = $4, finished_at = $5 WHERE id = $1",
            )
            .bind(execution.id)
            .bind(run.id)
            .bind(at(start))
            .bind(match tokens {
                Some((input, output)) => json!({"inputTokens": input, "outputTokens": output}),
                None => json!({}),
            })
            .bind(at(end))
            .execute(pool)
            .await
            .unwrap();
            (run.id, execution.id)
        }
    };
    let one = format!("{org}:gitlab:https://gitlab.one.example:7#12");
    let two = format!("{org}:gitlab:https://gitlab.two.example:7#12");

    // Issue 12 of project 7 on the first instance: one attempt in the open team that
    // delivers nothing, then the issue is reached through the closed team, which
    // delivers. One task, two queue items.
    let first = item(open.id, "acme/app#12", Some(one.clone())).await;
    let (_, rejected) = attempt(
        open.id,
        first,
        0,
        30,
        "rejected",
        "automatic",
        Some((100_000, 10_000)),
    )
    .await;
    let second = item(closed.id, "acme/renamed#12", Some(one.clone())).await;
    let (delivered, _) = attempt(
        closed.id,
        second,
        60,
        100,
        "completed",
        "person",
        Some((200_000, 20_000)),
    )
    .await;
    // The same project id and issue number on the second instance: another task.
    let far = item(open.id, "acme/app#12-two", Some(two.clone())).await;
    attempt(open.id, far, 10, 50, "unverified", "automatic", None).await;
    // An item without an ownership key is its own task.
    let loose = item(open.id, "by-hand", None).await;
    attempt(
        open.id,
        loose,
        20,
        40,
        "partial",
        "person",
        Some((1_000, 1_000)),
    )
    .await;

    // A decision that waited fifteen minutes and was rejected by a person.
    let approval = store
        .create_approval(org, rejected, json!({"capability": "repo.push"}), None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE approvals SET created_at = $2, decided_at = $3, decided_by = $4,
                status = 'rejected' WHERE id = $1",
    )
    .bind(approval.id)
    .bind(at(10))
    .bind(at(25))
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();

    // The code host is read three times: open, open again, merged. Two changes.
    let observed = |state: &str| {
        json!({"pull": 7, "remote": {"pulls": [
            {"id": 9001, "number": 7, "state": state},
            {"id": 9002, "number": 8, "state": "closed"}
        ]}})
    };
    for state in ["open", "open", "merged"] {
        store
            .save_delivery_verification(org, delivered, Verified, "ok", &observed(state))
            .await
            .unwrap();
    }
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM task_remote_states WHERE team_run_id = $1 ORDER BY id",
    )
    .bind(delivered)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(states, ["open", "merged"]);

    // A person retries the first item at minute 35; the platform's own entry and an
    // entry about another item are not interventions. The entries are ten days old,
    // and pruning has no organization: a prune test running now would delete them, so
    // they are written and read while none runs.
    let _unpruned = AUDIT_PRUNE_TESTS.lock().await;
    // The loose item was cancelled by a person before its attempt. It was queued
    // before that (the other items keep the time they were made).
    sqlx::query("UPDATE team_queue_items SET created_at = $2 WHERE id = $1")
        .bind(loose)
        .bind(at(10))
        .execute(&pool)
        .await
        .unwrap();
    for (actor, action, item_id, minute) in [
        ("user", "team_queue.retried", first, 35),
        ("system", "team_queue.retried", first, 36),
        ("user", "team_queue.retried", far, 37),
        ("user", "team_queue.cancelled", loose, 15),
    ] {
        sqlx::query(
            "INSERT INTO audit_logs (org_id, actor_type, action, target_type, target_id, metadata, created_at)
             VALUES ($1, $2, $6, 'agent_team', $3, $4, $5)",
        )
        .bind(org)
        .bind(actor)
        .bind(open.id)
        .bind(json!({"itemId": item_id}))
        .bind(at(minute))
        .bind(action)
        .execute(&pool)
        .await
        .unwrap();
    }

    // A reviewer accepts the task on the item they can see.
    store
        .record_task_verdict(org, first, Verdict::Accepted, Some(user))
        .await
        .unwrap();
    assert!(store
        .record_task_verdict(uuid::Uuid::now_v7(), first, Verdict::Accepted, None)
        .await
        .is_err());

    // 3.00 and 15.00 per million tokens. A stored line is never replaced.
    let line = || NewModelPrice {
        model: "anthropic/sonnet".into(),
        basis: CostBasis::Metered,
        input_micros_per_million: 3_000_000,
        output_micros_per_million: 15_000_000,
    };
    store
        .add_model_prices(org, Some(user), "2026-11", "EUR", at(-60), &[line()])
        .await
        .unwrap();
    assert!(store
        .add_model_prices(org, Some(user), "2026-11", "EUR", at(-60), &[line()])
        .await
        .is_err());
    let prices: Vec<_> = store
        .list_model_prices(org)
        .await
        .unwrap()
        .iter()
        .filter_map(|row| row.price())
        .collect();
    assert_eq!(prices.len(), 1);

    let until = Utc::now() + Duration::minutes(1);
    let measured = |access: Option<ResourceAccess>, from: i64, until, team| {
        let (store, prices) = (&store, &prices);
        async move {
            let facts = store
                .task_facts(org, access.as_ref(), at(from), until, team)
                .await
                .unwrap();
            facts
                .iter()
                .filter_map(|facts| measure_task(facts, prices, until))
                .collect::<Vec<_>>()
        }
    };

    // Everything, as an administrator sees it.
    let all = measured(None, -1, until, None).await;
    assert_eq!(all.len(), 3);
    let task = |key: &str| all.iter().find(|task| task.key == key).unwrap();
    let issue = task(&one);
    assert!(issue.stable_key && !issue.partial);
    assert_eq!(
        (issue.code_host.as_deref(), issue.instance.as_deref()),
        (Some("gitlab"), Some("https://gitlab.one.example"))
    );
    assert_eq!(
        issue.change.as_deref(),
        Some("gitlab:https://gitlab.one.example:9001")
    );
    assert_eq!((issue.attempts, issue.retries, issue.executions), (2, 1, 2));
    assert_eq!(issue.disposition, Disposition::AcceptedByHuman);
    assert!(issue.merged);
    assert_eq!(issue.first_result_seconds, Some(100 * 60));
    assert_eq!(issue.wait_seconds, 15 * 60);
    assert_eq!(
        (
            issue.decisions_requested,
            issue.decisions_made,
            issue.decisions_rejected
        ),
        (1, 1, 1)
    );
    // The second attempt was started by a person, after a rejection, and the first
    // item was retried by a person.
    assert_eq!((issue.interventions, issue.rework), (2, 1));
    assert_eq!(task(&two).interventions, 1);
    // 0.30 + 0.15 and 0.60 + 0.30.
    assert_eq!(issue.cost.by_currency["EUR"].metered_micros, 1_350_000);
    let twin = task(&two);
    assert_eq!(twin.instance.as_deref(), Some("https://gitlab.two.example"));
    assert_eq!((twin.attempts, twin.executions_with_usage), (1, 0));
    assert_eq!(twin.disposition, Disposition::Unresolved);
    assert_eq!(twin.cost.unknown_executions, 1);
    let by_hand = task(&format!("item:{loose}"));
    assert!(!by_hand.stable_key);
    assert_eq!(by_hand.code_host, None);
    assert_eq!(by_hand.disposition, Disposition::Unknown);
    let total = aggregate(&all);
    assert_eq!(
        (total.tasks, total.accepted_changes, total.merged_changes),
        (3, 1, 1)
    );
    assert_eq!(
        total.cost.by_currency["EUR"].metered_micros,
        1_350_000 + 18_000
    );
    assert_eq!(total.unstable_keys, 1);

    // Read again: the same.
    assert_eq!(measured(None, -1, until, None).await, all);

    // Someone who may not see the closed team gets the open team's attempt only, and
    // is told that the task has more.
    let limited = measured(
        Some(ResourceAccess::new(viewer, false, vec![])),
        -1,
        until,
        None,
    )
    .await;
    assert_eq!(limited.len(), 3);
    let issue = limited.iter().find(|task| task.key == one).unwrap();
    assert!(issue.partial);
    assert_eq!((issue.attempts, issue.executions), (1, 1));
    assert_eq!(issue.change, None);
    assert!(!issue.merged);
    assert_eq!(issue.cost.by_currency["EUR"].metered_micros, 450_000);
    assert_eq!(aggregate(&limited).partial_tasks, 1);
    // The same through a team filter.
    let filtered = measured(None, -1, until, Some(open.id)).await;
    assert!(
        filtered
            .iter()
            .find(|task| task.key == one)
            .unwrap()
            .partial
    );
    let only_closed = measured(None, -1, until, Some(closed.id)).await;
    assert_eq!(only_closed.len(), 1);

    // The window holds the tasks that started in it: from minute 5, the first
    // instance's issue (started at 0) is out, and from minute 20 only the loose item.
    let later = measured(None, 5, until, None).await;
    assert_eq!(later.len(), 2);
    assert!(later.iter().all(|task| task.key != one));
    assert_eq!(measured(None, 20, until, None).await.len(), 1);
    assert_eq!(measured(None, 21, until, None).await.len(), 0);
    // Only the tasks with an attempt in the window are read, and nothing about them
    // changes. From minute 18 the loose item's task still counts the cancel at 15,
    // before its attempt at 20. Through the closed team, the issue starts at minute
    // 60, and the open team's attempt at 0 still marks it partial.
    let from_18 = measured(None, 18, until, None).await;
    assert_eq!(from_18.len(), 1);
    assert_eq!(&from_18[0], by_hand);
    assert_eq!(by_hand.interventions, 1);
    let closed_from_50 = measured(None, 50, until, Some(closed.id)).await;
    assert_eq!(closed_from_50, only_closed);
    assert!(closed_from_50[0].partial);
    // A window that ends at minute 100 does not hold the end of the second attempt,
    // the reads of the code host or the verdict, which all came later.
    let early = measured(None, -1, at(100), None).await;
    let issue = early.iter().find(|task| task.key == one).unwrap();
    assert_eq!(issue.attempts, 2);
    assert_eq!(issue.disposition, Disposition::Unknown);
    assert_eq!(
        (issue.first_result_seconds, issue.change.clone()),
        (None, None)
    );
    // And one that ends at minute 60 does not hold the second attempt at all.
    let earlier = measured(None, -1, at(60), None).await;
    assert_eq!(
        earlier
            .iter()
            .find(|task| task.key == one)
            .unwrap()
            .attempts,
        1
    );

    // The facts name the states in order.
    let facts = store
        .task_facts(org, None, at(-1), until, None)
        .await
        .unwrap();
    let remote: Vec<RemoteState> = facts
        .iter()
        .find(|facts| facts.key == one)
        .unwrap()
        .remote
        .iter()
        .map(|(state, _)| *state)
        .collect();
    assert_eq!(remote, [RemoteState::Open, RemoteState::Merged]);
}

/// #700: one GitLab instance behind two addresses. Two owner keys, one declared key:
/// one unfinished or held item may have it, and items without one never meet.
#[tokio::test]
async fn one_declared_instance_has_one_owner_whatever_address_reached_it() {
    use orbit_store::team_queue::{SourceEnqueue, SourceHolder};
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let mut teams = Vec::new();
    for name in ["inside", "outside"] {
        let team = store
            .create_agent_team(org, name, "", &json!({}), Some(user))
            .await
            .unwrap();
        teams.push(team.id);
    }
    let (inside, outside) = (teams[0], teams[1]);
    let owner = |host: &str, issue: u32| format!("{org}:gitlab:https://{host}:42#{issue}");
    let declared = |issue: u32| format!("{org}:gitlab:declared:gitlab.example.com:42#{issue}");
    let offer = |team, host: &'static str, issue: u32, declared_key: Option<String>| {
        let store = store.clone();
        let owner_key = owner(host, issue);
        async move {
            store
                .enqueue_source_item_declared(
                    org,
                    team,
                    uuid::Uuid::now_v7(),
                    &format!("group/app#{issue}"),
                    &owner_key,
                    declared_key.as_deref(),
                    None,
                    &json!({}),
                    3,
                )
                .await
                .unwrap()
        }
    };
    let stored = |outcome: &SourceEnqueue| matches!(outcome, SourceEnqueue::Stored(_));

    // 1. The service name inside the cluster takes the issue; the public name is
    // refused, and told that the holder is at another address.
    let first = offer(inside, "gitlab.svc", 1, Some(declared(1))).await;
    let SourceEnqueue::Stored(item) = first else {
        panic!("stored");
    };
    assert!(matches!(
        offer(outside, "gitlab.example.com", 1, Some(declared(1))).await,
        SourceEnqueue::OwnedThroughAnotherAddress
    ));
    assert_eq!(
        store
            .source_work_holder(&owner("gitlab.example.com", 1), Some(&declared(1)))
            .await
            .unwrap(),
        Some(SourceHolder::OtherAddress)
    );
    assert_eq!(
        store
            .source_work_holder(&owner("gitlab.svc", 1), Some(&declared(1)))
            .await
            .unwrap(),
        Some(SourceHolder::SameAddress)
    );
    // Another team through the same address: the owner key refuses it, as before.
    assert!(matches!(
        offer(outside, "gitlab.svc", 1, Some(declared(1))).await,
        SourceEnqueue::OwnedElsewhere
    ));

    // 2. Both at once: one of the two addresses gets each issue.
    for issue in 10..20 {
        let (a, b) = tokio::join!(
            offer(inside, "gitlab.svc", issue, Some(declared(issue))),
            offer(outside, "gitlab.example.com", issue, Some(declared(issue)))
        );
        assert!(
            stored(&a) != stored(&b),
            "issue {issue}: {} {}",
            stored(&a),
            stored(&b)
        );
    }

    // 3. Cancelled while its attempt's write is not resolved: the item still holds
    // the issue through the declared key (#778 for the owner key).
    assert!(store.confirm_source_claim(item.id).await.unwrap());
    sqlx::query(
    "UPDATE team_queue_items SET status='cancelled', recovery_hold='write_unconfirmed' WHERE id=$1",
)
.bind(item.id)
.execute(store.pool())
.await
.unwrap();
    assert!(matches!(
        offer(outside, "gitlab.example.com", 1, Some(declared(1))).await,
        SourceEnqueue::OwnedThroughAnotherAddress
    ));
    // Resolved: the other address may take it.
    sqlx::query("UPDATE team_queue_items SET recovery_hold=NULL WHERE id=$1")
        .bind(item.id)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(
        store
            .source_work_holder(&owner("gitlab.example.com", 1), Some(&declared(1)))
            .await
            .unwrap(),
        None
    );
    assert!(stored(
        &offer(outside, "gitlab.example.com", 1, Some(declared(1))).await
    ));

    // 4. Items without a declared key (GitHub, and everything queued before the
    // migration) never meet each other through it.
    assert!(stored(&offer(inside, "one.test", 30, None).await));
    assert!(stored(&offer(outside, "two.test", 30, None).await));
    assert_eq!(
        store
            .source_work_holder(&owner("three.test", 30), None)
            .await
            .unwrap(),
        None
    );
    // 5. Another instance, which reports another address, is other work, under the
    // same project id and issue number.
    assert!(stored(
        &offer(inside, "gitlab.svc", 40, Some(declared(40))).await
    ));
    let twin = format!("{org}:gitlab:declared:gitlab-twin.example.com:42#40");
    assert!(stored(&offer(outside, "twin.svc", 40, Some(twin)).await));
}

/// #700, decided by the maintainer on 13 December 2026: a run without a completion
/// policy has no write receipts and no recovery path, so its cancelled item gives
/// the issue up as it always did. Keeping it would strand the issue: nothing could
/// resolve it. This path does not give the recovery guarantee of verified work.
#[tokio::test]
async fn a_run_without_a_policy_gives_its_issue_up_when_cancelled() {
    use orbit_store::team_queue::SourceEnqueue;
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let mut teams = Vec::new();
    for name in ["owner", "rival"] {
        let team = store
            .create_agent_team(org, name, "", &json!({}), Some(user))
            .await
            .unwrap();
        teams.push(team.id);
    }
    let (owner, rival) = (teams[0], teams[1]);
    let key = |issue: u32| format!("{org}:github:https://github.test:42#{issue}");
    let offer = |team, issue: u32| {
        let store = store.clone();
        let owner_key = key(issue);
        async move {
            store
                .enqueue_source_item(
                    org,
                    team,
                    uuid::Uuid::now_v7(),
                    &format!("acme/app#{issue}"),
                    &owner_key,
                    None,
                    &json!({}),
                    3,
                )
                .await
                .unwrap()
        }
    };
    // Claimed by the first team, with a run that has no policy: its input names
    // neither a completion snapshot nor a delivery binding.
    let started = |issue: u32| {
        let store = store.clone();
        let offered = offer(owner, issue);
        async move {
            let SourceEnqueue::Stored(item) = offered.await else {
                panic!("stored");
            };
            assert!(store.confirm_source_claim(item.id).await.unwrap());
            let run = store
                .create_team_run(org, owner, &json!({"task": "no policy"}), Some(user))
                .await
                .unwrap();
            sqlx::query("UPDATE team_queue_items SET status='running', attempts=1 WHERE id=$1")
                .bind(item.id)
                .execute(store.pool())
                .await
                .unwrap();
            assert!(store
                .attach_team_run_to_queue_item(org, item.id, run.id)
                .await
                .unwrap());
            (item.id, run.id)
        }
    };
    let state = |item| {
        let store = store.clone();
        async move {
            sqlx::query_as::<_, (String, Option<String>, Option<String>, Option<String>)>(
                "SELECT status, recovery_hold, release_state, release_error
                 FROM team_queue_items WHERE id = $1",
            )
            .bind(item)
            .fetch_one(store.pool())
            .await
            .unwrap()
        }
    };
    let unfinished = |issue: u32| {
        let store = store.clone();
        let owner_key = key(issue);
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM team_queue_items WHERE owner_key = $1
                 AND status IN ('pending', 'running', 'failed')",
            )
            .bind(owner_key)
            .fetch_one(store.pool())
            .await
            .unwrap()
        }
    };
    let free = ("cancelled".to_string(), None, None, None);

    // 1. While the run works, the issue is the first team's.
    let (item, run) = started(1).await;
    assert!(matches!(
        offer(rival, 1).await,
        SourceEnqueue::OwnedElsewhere
    ));
    // Cancelled: not held, nothing kept, no label release scheduled (after a run the
    // issue's labels are the run's), and the other team takes it.
    store
        .cancel_team_queue_item(org, item, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state(item).await, free);
    assert!(store
        .due_claim_releases(owner, 10)
        .await
        .unwrap()
        .is_empty());
    assert!(!store.source_work_is_held(&key(1)).await.unwrap());
    let SourceEnqueue::Stored(taken) = offer(rival, 1).await else {
        panic!("the issue was not given up");
    };

    // 2. A write of the cancelled run arrives late, after the other team took the
    // issue. ORBIT records writes only under a policy: the notice holds nothing,
    // the first team's item stays as it was and the other team's item is untouched.
    store.hold_team_queue_item_for_write(run).await.unwrap();
    assert_eq!(state(item).await, free);
    assert_eq!(state(taken.id).await.0, "pending");
    assert_eq!(state(taken.id).await.1, None);
    assert_eq!(unfinished(1).await, 1);
    // The same notice before anybody took the issue changes nothing either.
    let (item, run) = started(2).await;
    store
        .cancel_team_queue_item(org, item, None)
        .await
        .unwrap()
        .unwrap();
    store.hold_team_queue_item_for_write(run).await.unwrap();
    assert_eq!(state(item).await, free);
    assert!(matches!(offer(rival, 2).await, SourceEnqueue::Stored(_)));
    // And while the run still works: no hold, so a cancel afterwards frees the issue.
    let (item, run) = started(3).await;
    store.hold_team_queue_item_for_write(run).await.unwrap();
    assert_eq!(state(item).await.1, None);
    store
        .cancel_team_queue_item(org, item, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state(item).await, free);
    assert!(matches!(offer(rival, 3).await, SourceEnqueue::Stored(_)));

    // 3. The cancel and the other team's poll at the same moment, twenty times. The
    // poll either finds the issue still owned or stores its item after the cancel;
    // the issue never has two unfinished items, and it is never lost: a poll that
    // came too early gets it the next time.
    for issue in 100..120 {
        let (item, _) = started(issue).await;
        let (cancelled, polled) = tokio::join!(
            store.cancel_team_queue_item(org, item, None),
            offer(rival, issue)
        );
        cancelled.unwrap().unwrap();
        assert_eq!(state(item).await, free, "issue {issue}");
        match polled {
            SourceEnqueue::Stored(_) => {}
            SourceEnqueue::OwnedElsewhere => {
                assert_eq!(unfinished(issue).await, 0, "issue {issue}");
                assert!(
                    matches!(offer(rival, issue).await, SourceEnqueue::Stored(_)),
                    "issue {issue} was lost"
                );
            }
            other => panic!("issue {issue}: {other:?}"),
        }
        assert_eq!(unfinished(issue).await, 1, "issue {issue}");
    }

    // 4. The contrast, so the difference is on record: the same late write under a
    // policy holds the cancelled item and keeps the issue.
    let (item, run) = started(4).await;
    sqlx::query("UPDATE team_runs SET input = '{\"deliveryBinding\":{}}' WHERE id=$1")
        .bind(run)
        .execute(store.pool())
        .await
        .unwrap();
    store
        .cancel_team_queue_item(org, item, None)
        .await
        .unwrap()
        .unwrap();
    store.hold_team_queue_item_for_write(run).await.unwrap();
    let held = state(item).await;
    assert_eq!(
        (held.1.as_deref(), held.2.as_deref()),
        (Some("write_unconfirmed"), Some("kept"))
    );
    assert!(matches!(
        offer(rival, 4).await,
        SourceEnqueue::OwnedElsewhere
    ));
}

/// #739: the ledger keeps a record of each item a team's queue runs and follows the
/// queue to wherever it puts the item, by legal transitions only. The queue's own
/// rows are never written, the ledger's dispatcher never takes such a record, and
/// neither would the dispatcher of a release from before the mark.
#[tokio::test]
async fn the_ledger_follows_a_team_queue_without_writing_it() {
    use orbit_store::team_queue::NewQueueItem;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(
            org,
            "Queue Work Team",
            "",
            &serde_json::json!({}),
            Some(user),
        )
        .await
        .unwrap();
    // The API names the creator as the team's owner; the store's insert does not.
    sqlx::query("UPDATE agent_teams SET owner_user_id = $2 WHERE id = $1")
        .bind(team.id)
        .bind(user)
        .execute(store.pool())
        .await
        .unwrap();
    let payload = serde_json::json!({ "title": "Fix the login" });
    let enqueue = |key: &'static str, repository: &'static str| {
        let (store, payload) = (store.clone(), payload.clone());
        async move {
            let stored = store
                .enqueue_team_items(
                    org,
                    team.id,
                    &[NewQueueItem {
                        external_key: key,
                        repository: Some(repository),
                        payload: &payload,
                    }],
                )
                .await
                .unwrap();
            let id = stored[0].0.id;
            sqlx::query("UPDATE team_queue_items SET max_attempts = 5 WHERE id = $1")
                .bind(id)
                .execute(store.pool())
                .await
                .unwrap();
            id
        }
    };
    // Everything the queue keeps about the team, as the database has it.
    let queue = || {
        let store = store.clone();
        async move {
            let rows: serde_json::Value = sqlx::query_scalar(
                "SELECT jsonb_build_object( \
                   'items', (SELECT COALESCE(jsonb_agg(to_jsonb(q) ORDER BY q.id), '[]') \
                             FROM team_queue_items q WHERE q.team_id = $1), \
                   'runs', (SELECT COALESCE(jsonb_agg(to_jsonb(r) ORDER BY r.id), '[]') \
                            FROM team_runs r WHERE r.team_id = $1))",
            )
            .bind(team.id)
            .fetch_one(store.pool())
            .await
            .unwrap();
            rows
        }
    };
    // One pass, as the API's tick makes it. The queue is the same after it, and a
    // second pass finds nothing left to do for this team.
    let follow = || {
        let store = store.clone();
        async move {
            let before = queue().await;
            let ours: Vec<uuid::Uuid> = sqlx::query_scalar(
                "SELECT id FROM team_queue_items WHERE team_id = $1 \
                 UNION SELECT queue_item_id FROM work_items \
                 WHERE org_id = $2 AND queue_item_id IS NOT NULL",
            )
            .bind(team.id)
            .bind(org)
            .fetch_all(store.pool())
            .await
            .unwrap();
            let mut moved = 0;
            for item in store.queue_work_out_of_step(1000, true).await.unwrap() {
                if ours.contains(&item) {
                    let done = store.project_queue_work(item).await.unwrap();
                    assert!(!done.diverged);
                    moved += done.moves;
                }
            }
            let left: Vec<_> = store
                .queue_work_out_of_step(1000, true)
                .await
                .unwrap()
                .into_iter()
                .filter(|item| ours.contains(item))
                .collect();
            assert!(left.is_empty(), "still out of step: {left:?}");
            assert_eq!(queue().await, before, "the pass wrote the queue");
            moved
        }
    };
    // The record: state, outcome, and each attempt's run and result.
    type Attempts = Vec<(Option<uuid::Uuid>, Option<String>)>;
    let record = |item: uuid::Uuid| {
        let store = store.clone();
        async move {
            let work: Option<(uuid::Uuid, String, Option<String>)> = sqlx::query_as(
                "SELECT id, state, outcome FROM work_items WHERE queue_item_id = $1",
            )
            .bind(item)
            .fetch_optional(store.pool())
            .await
            .unwrap();
            let (id, state, outcome) = work?;
            let attempts: Attempts = sqlx::query_as(
                "SELECT team_run_id, result FROM work_attempts WHERE work_id = $1 ORDER BY seq",
            )
            .bind(id)
            .fetch_all(store.pool())
            .await
            .unwrap();
            Some((state, outcome, attempts))
        }
    };
    let stands = |item: uuid::Uuid, state: &'static str, outcome: Option<&'static str>| async move {
        let (now, ended, attempts) = record(item).await.expect("a record");
        assert_eq!(
            (now.as_str(), ended.as_deref()),
            (state, outcome),
            "{attempts:?}"
        );
        attempts
    };
    let started = |item: uuid::Uuid| {
        let store = store.clone();
        async move {
            store
                .claim_team_queue_item(org, item)
                .await
                .unwrap()
                .unwrap();
            let run = store
                .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
                .await
                .unwrap();
            assert!(store
                .attach_team_run_to_queue_item(org, item, run.id)
                .await
                .unwrap());
            run.id
        }
    };
    let some = |text: &str| Some(text.to_owned());

    // Admitted when first seen, and at rest where only the queue can start it.
    let github = enqueue("acme/app#1", "acme/app").await;
    let gitlab = enqueue("group/sub/app#2", "group/sub/app").await;
    assert!(follow().await > 0);
    for item in [github, gitlab] {
        assert!(stands(item, "blocked", None).await.is_empty());
    }
    assert_eq!(follow().await, 0);
    let work = store
        .list_work(
            org,
            Some(
                &orbit_store::access::ResourceAccess::new(user, false, vec![])
                    .with_team_isolation(true),
            ),
            None,
            None,
            10,
        )
        .await
        .unwrap();
    assert_eq!(work.len(), 2, "the team's owner answers for both");
    assert!(work.iter().all(|work| work.title == "Fix the login"
        && work.source.starts_with("queue:")
        && work.queue_item_id.is_some()));

    // Claimed, then a run: the record's attempt points at the run once there is one.
    store
        .claim_team_queue_item(org, github)
        .await
        .unwrap()
        .unwrap();
    follow().await;
    assert_eq!(stands(github, "active", None).await, vec![(None, None)]);
    let run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap()
        .id;
    assert!(store
        .attach_team_run_to_queue_item(org, github, run)
        .await
        .unwrap());
    follow().await;
    assert_eq!(
        stands(github, "active", None).await,
        vec![(Some(run), None)]
    );

    // The ledger's dispatcher takes none of it, and neither would the statements of
    // a release from before the mark: nothing rests queued, waiting or with a lease
    // that has run out.
    assert!(store
        .claim_work(Some(org), "ledger", 60)
        .await
        .unwrap()
        .is_none());
    assert_eq!(store.recover_work(Some(org)).await.unwrap(), (0, 0));
    assert!(store
        .list_attempted_work(500)
        .await
        .unwrap()
        .iter()
        .all(|a| a.item.org_id != org));
    for unmarked in [
        "SELECT count(*) FROM work_items WHERE org_id = $1 \
         AND state = 'queued' AND attempts < max_attempts AND NOT cancel_requested",
        "SELECT count(*) FROM work_items WHERE org_id = $1 \
         AND state = 'active' AND lease_until < now()",
        "SELECT count(*) FROM work_items WHERE org_id = $1 \
         AND state = 'waiting' AND next_at <= now()",
    ] {
        let found: i64 = sqlx::query_scalar(unmarked)
            .bind(org)
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(found, 0, "{unmarked}");
    }
    // A lease that came close is put far ahead again.
    sqlx::query(
        "UPDATE work_items SET lease_until = now() + interval '1 minute' WHERE queue_item_id = $1",
    )
    .bind(github)
    .execute(store.pool())
    .await
    .unwrap();
    assert!(store.renew_queue_work().await.unwrap() >= 1);
    let ahead: bool = sqlx::query_scalar(
        "SELECT lease_until > now() + interval '12 hours' FROM work_items WHERE queue_item_id = $1",
    )
    .bind(github)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert!(ahead);

    // Succeeded: completed, and final.
    assert!(store
        .close_team_queue_item_by_run(run, "succeeded", None)
        .await
        .unwrap());
    follow().await;
    assert_eq!(
        stands(github, "settled", Some("completed")).await,
        vec![(Some(run), some("succeeded"))]
    );

    // A failed run that the queue tries again, and a second run that started and
    // failed between two passes: both attempts are on the record.
    let first = started(gitlab).await;
    follow().await;
    assert!(store
        .release_team_queue_item_for_retry(first, Some("step failed"))
        .await
        .unwrap());
    follow().await;
    assert_eq!(
        stands(gitlab, "blocked", None).await,
        vec![(Some(first), some("failed"))]
    );
    let second = started(gitlab).await;
    assert!(store
        .close_team_queue_item_by_run(second, "failed", Some("step failed again"))
        .await
        .unwrap());
    follow().await;
    assert_eq!(
        stands(gitlab, "settled", Some("failed")).await,
        vec![
            (Some(first), some("failed")),
            (Some(second), some("failed"))
        ]
    );

    // An operator's retry, cancel and requeue.
    store
        .retry_team_queue_item(org, gitlab, None)
        .await
        .unwrap()
        .unwrap();
    follow().await;
    stands(gitlab, "blocked", None).await;
    store
        .cancel_team_queue_item(org, gitlab, Some("not now"))
        .await
        .unwrap()
        .unwrap();
    follow().await;
    stands(gitlab, "settled", Some("cancelled")).await;
    store
        .requeue_team_queue_item(org, gitlab)
        .await
        .unwrap()
        .unwrap();
    follow().await;
    stands(gitlab, "blocked", None).await;

    // A hold while the run is still going is not a held item. Once the run failed
    // it is: uncertain, until the queue lets go.
    let third = started(gitlab).await;
    follow().await;
    assert!(store
        .hold_team_queue_item(third, "write_attempted")
        .await
        .unwrap());
    follow().await;
    stands(gitlab, "active", None).await;
    assert!(store
        .close_team_queue_item_by_run(third, "failed", Some("push failed"))
        .await
        .unwrap());
    follow().await;
    let attempts = stands(gitlab, "uncertain", None).await;
    assert_eq!(
        attempts.last(),
        Some(&(Some(third), some("effect_unknown")))
    );
    assert_eq!(follow().await, 0, "held is where it rests");
    store.release_team_queue_hold(third).await.unwrap();
    follow().await;
    stands(gitlab, "settled", Some("failed")).await;

    // Cancelled while held: uncertain, not cancelled. The queue kept the claim (#700)
    // and the record copies that; resolving it as done completes the work.
    let held = enqueue("acme/app#3", "acme/app").await;
    let fourth = started(held).await;
    follow().await;
    assert!(store
        .hold_team_queue_item(fourth, "write_unconfirmed")
        .await
        .unwrap());
    store
        .cancel_team_queue_item(org, held, Some("stop"))
        .await
        .unwrap()
        .unwrap();
    follow().await;
    stands(held, "uncertain", None).await;
    sqlx::query(
        "UPDATE team_queue_items SET status = 'succeeded', recovery_hold = NULL, \
             held_run_id = NULL, resolution = 'reconciled' WHERE id = $1",
    )
    .bind(held)
    .execute(store.pool())
    .await
    .unwrap();
    follow().await;
    stands(held, "settled", Some("completed")).await;

    // An item that is removed takes its open record with it.
    let removed = enqueue("acme/app#4", "acme/app").await;
    follow().await;
    assert!(store
        .delete_pending_team_queue_item(org, removed)
        .await
        .unwrap());
    follow().await;
    stands(removed, "settled", Some("cancelled")).await;

    // An item that came and ended between two passes still gets its record (ADR 0026); one
    // that ended more than an hour ago is history and gets none.
    for (key, ended, recorded) in [
        ("acme/app#5", "58 minutes", true),
        ("acme/app#7", "61 minutes", false),
    ] {
        let unseen = enqueue(key, "acme/app").await;
        let run = started(unseen).await;
        assert!(store
            .close_team_queue_item_by_run(run, "succeeded", None)
            .await
            .unwrap());
        sqlx::query("UPDATE team_queue_items SET updated_at = now() - $2::interval WHERE id = $1")
            .bind(unseen)
            .bind(ended)
            .execute(store.pool())
            .await
            .unwrap();
        follow().await;
        if recorded {
            assert_eq!(
                stands(unseen, "settled", Some("completed")).await,
                vec![(Some(run), some("succeeded"))]
            );
        } else {
            assert!(record(unseen).await.is_none());
        }
    }

    // Two replicas that see a new item at once make one record.
    let raced = enqueue("acme/app#6", "acme/app").await;
    let (a, b) = tokio::join!(
        store.project_queue_work(raced),
        store.project_queue_work(raced)
    );
    let admitted = [a, b]
        .into_iter()
        .filter(|done| matches!(done, Ok(done) if done.admitted && done.moves > 0))
        .count();
    assert_eq!(admitted, 1);
    follow().await;
    stands(raced, "blocked", None).await;
    let records: i64 =
        sqlx::query_scalar("SELECT count(*) FROM work_items WHERE queue_item_id = $1")
            .bind(raced)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(records, 1);

    // Every step of every record is one the ledger allows, and says who made it.
    let actors: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT DISTINCT t.actor FROM work_transitions t JOIN work_items w ON w.id = t.work_id \
         WHERE w.org_id = $1 AND t.event <> 'admit'",
    )
    .bind(org)
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(actors, vec![some("team-queue")]);
}

/// A holder whose outcome lease expired and was taken over must not clear the new
/// holder's lease when it finally releases its own.
#[tokio::test]
async fn a_stale_outcome_lease_holder_cannot_release_the_new_one() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(
            org,
            &format!("Team {}", uuid::Uuid::now_v7()),
            "outcome lease",
            &serde_json::json!({ "steps": [] }),
            Some(user),
        )
        .await
        .unwrap();
    let run = store
        .create_team_run(
            org,
            team.id,
            &serde_json::json!({ "task": "t" }),
            Some(user),
        )
        .await
        .unwrap();
    let first = store.claim_team_run_outcome(run.id).await.unwrap().unwrap();
    assert!(store
        .claim_team_run_outcome(run.id)
        .await
        .unwrap()
        .is_none());
    // The first holder stalls past the lease; a second caller takes it over.
    sqlx::query(
        "UPDATE team_runs SET outcome_claimed_at = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(run.id)
    .execute(store.pool())
    .await
    .unwrap();
    let second = store.claim_team_run_outcome(run.id).await.unwrap().unwrap();
    // The first holder now releases what it believes is its lease.
    assert!(!store
        .release_team_run_outcome(run.id, first, true)
        .await
        .unwrap());
    assert!(
        store
            .claim_team_run_outcome(run.id)
            .await
            .unwrap()
            .is_none(),
        "the stale holder released the new holder's lease"
    );
    // The holder of the lease releases it, and the run can be claimed again.
    assert!(store
        .release_team_run_outcome(run.id, second, true)
        .await
        .unwrap());
    assert!(store
        .claim_team_run_outcome(run.id)
        .await
        .unwrap()
        .is_some());
}

/// #997: an outcome that was tried and not settled goes behind the ones that wait, so
/// those that keep failing cannot hold back the rest. A run that ended is listed until
/// its outcome is applied, with or without a queue item.
#[tokio::test]
async fn a_tried_outcome_goes_behind_the_ones_that_wait() {
    use serde_json::json;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "outcomes", "", &json!({}), Some(user))
        .await
        .unwrap();
    let mut queued = Vec::new();
    let mut direct = Vec::new();
    for n in 0..4 {
        let run = store
            .create_team_run(org, team.id, &json!({}), Some(user))
            .await
            .unwrap();
        if n < 2 {
            let item = store
                .try_enqueue_team_item(org, team.id, &format!("a#{n}"), None, &json!({}), 3)
                .await
                .unwrap()
                .unwrap();
            sqlx::query("UPDATE team_queue_items SET status='running', team_run_id=$2 WHERE id=$1")
                .bind(item.id)
                .bind(run.id)
                .execute(store.pool())
                .await
                .unwrap();
            queued.push(run.id);
        } else {
            direct.push(run.id);
        }
        store
            .finish_team_run(run.id, "succeeded", None, None)
            .await
            .unwrap()
            .unwrap();
    }
    let ids = |runs: Vec<orbit_store::TeamRun>| runs.into_iter().map(|r| r.id).collect::<Vec<_>>();
    let try_once = |run, settled| {
        let store = &store;
        async move {
            let lease = store.claim_team_run_outcome(run).await.unwrap().unwrap();
            assert!(store
                .release_team_run_outcome(run, lease, settled)
                .await
                .unwrap());
        }
    };
    // One that failed waits a minute, then it is due behind the others.
    let after_a_minute = || async {
        sqlx::query(
            "UPDATE team_runs SET outcome_due_at = outcome_due_at - interval '1 minute' \
             WHERE org_id = $1 AND outcome_due_at > now()",
        )
        .bind(org)
        .execute(store.pool())
        .await
        .unwrap();
    };
    try_once(queued[0], false).await;
    let left = store.list_team_runs_pending_outcome(9, Some(org)).await;
    assert_eq!(ids(left.unwrap()), [queued[1]]);
    after_a_minute().await;
    let left = store.list_team_runs_pending_outcome(9, Some(org)).await;
    assert_eq!(ids(left.unwrap()), [queued[1], queued[0]]);
    try_once(direct[0], false).await;
    let left = store.list_team_runs_pending_delivery(9, Some(org)).await;
    assert_eq!(ids(left.unwrap()), [direct[1]]);
    after_a_minute().await;
    let left = store.list_team_runs_pending_delivery(9, Some(org)).await;
    assert_eq!(ids(left.unwrap()), [direct[1], direct[0]]);
    // Settled leaves the list; a delivery that is still pending does not.
    sqlx::query("UPDATE team_runs SET delivery='{\"result\":\"pending\"}' WHERE id=$1")
        .bind(direct[0])
        .execute(store.pool())
        .await
        .unwrap();
    for run in &direct {
        try_once(*run, true).await;
    }
    let left = store.list_team_runs_pending_delivery(9, Some(org)).await;
    assert_eq!(ids(left.unwrap()), [direct[0]]);
}

/// #997: the search of team runs takes `%`, `_` and `\` as they are written.
#[tokio::test]
async fn team_run_search_matches_wildcards_literally() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(org, "Search", "", &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    for task in ["100% done", "1000 items", r"a\b_c"] {
        store
            .create_team_run(
                org,
                team.id,
                &serde_json::json!({ "task": task }),
                Some(user),
            )
            .await
            .unwrap();
    }
    for (query, expected) in [
        ("100%", 1),
        ("100", 2),
        ("_", 1),
        (r"a\b", 1),
        ("SEARCH", 3),
    ] {
        let (runs, _, total) = store
            .list_team_runs(org, None, None, None, Some(query), 10, None)
            .await
            .unwrap();
        assert_eq!((runs.len(), total), (expected, expected as i64), "{query}");
    }
}

/// Settled schedule occurrences are deleted once old, in bounded batches. A pending
/// occurrence stays whatever its age.
#[tokio::test]
async fn old_settled_schedule_occurrences_are_pruned() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, _) = seed_org(&store).await;
    let trigger = uuid::Uuid::now_v7();
    let insert = |scheduled: &'static str, finished: Option<&'static str>| {
        let store = &store;
        async move {
            sqlx::query(
                "INSERT INTO schedule_occurrences
                     (org_id, trigger_id, scheduled_at, agent_id, outcome, reason, finished_at)
                 VALUES ($1, $2, $3::timestamptz, $4, $5, $6, $7::timestamptz)",
            )
            .bind(org)
            .bind(trigger)
            .bind(scheduled)
            .bind(uuid::Uuid::now_v7())
            .bind(finished.map(|_| "skipped"))
            .bind(finished.map(|_| "agent_inactive"))
            .bind(finished)
            .execute(store.pool())
            .await
            .unwrap();
        }
    };
    // Settled long ago (two), settled recently, and pending since long ago.
    insert("2000-01-01T00:00:00Z", Some("2000-01-01T00:00:01Z")).await;
    insert("2000-01-02T00:00:00Z", Some("2000-01-02T00:00:01Z")).await;
    insert("2000-03-01T00:00:00Z", Some("2000-03-01T00:00:01Z")).await;
    insert("2000-01-03T00:00:00Z", None).await;
    let cutoff = "2000-02-01T00:00:00Z".parse().unwrap();
    assert_eq!(
        store
            .prune_schedule_occurrences_before(cutoff, 1)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .prune_schedule_occurrences_before(cutoff, 10)
            .await
            .unwrap(),
        1
    );
    let left: Vec<(chrono::DateTime<chrono::Utc>, Option<String>)> = sqlx::query_as(
        "SELECT scheduled_at, outcome FROM schedule_occurrences
         WHERE trigger_id = $1 ORDER BY scheduled_at",
    )
    .bind(trigger)
    .fetch_all(store.pool())
    .await
    .unwrap();
    let at = |value: &str| value.parse::<chrono::DateTime<chrono::Utc>>().unwrap();
    assert_eq!(
        left,
        vec![
            (at("2000-01-03T00:00:00Z"), None),
            (at("2000-03-01T00:00:00Z"), Some("skipped".into())),
        ]
    );

    // #997: the newest start of a schedule is its "last run" and stays, for as long as the
    // schedule itself does.
    let agent = store
        .create_agent(org, None, &definition("Rare Schedule"))
        .await
        .unwrap()
        .0;
    let trigger = store
        .create_trigger(
            org,
            None,
            agent.id,
            "schedule",
            None,
            schedule_config("0 0 1 */3 *", None),
            true,
        )
        .await
        .unwrap();
    for (of, day) in [
        (trigger.id, "2000-01-04"),
        (trigger.id, "2000-01-05"),
        (uuid::Uuid::now_v7(), "2000-01-06"),
    ] {
        sqlx::query(
            "INSERT INTO schedule_occurrences
                 (org_id, trigger_id, scheduled_at, agent_id, outcome, run_id, finished_at)
             VALUES ($1, $2, $3::timestamptz, $4, 'started', $5, $3::timestamptz)",
        )
        .bind(org)
        .bind(of)
        .bind(at(&format!("{day}T00:00:00Z")))
        .bind(agent.id)
        .bind(uuid::Uuid::now_v7())
        .execute(store.pool())
        .await
        .unwrap();
    }
    let pruned = store.prune_schedule_occurrences_before(cutoff, 10).await;
    assert_eq!(pruned.unwrap(), 2);
    let listed = store
        .list_triggers(org, Some(agent.id), None, None)
        .await
        .unwrap();
    assert_eq!(listed[0].last_run_at, Some(at("2000-01-05T00:00:00Z")));
}

/// The database digests an artifact's content as the API does, also for text that is
/// not ASCII, so an intact artifact is found intact without reading its content.
#[tokio::test]
async fn artifact_content_digests_match_the_digest_the_api_writes() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Digest Agent"))
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "digest" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 300,
            requested_by: Some(user),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    store
        .claim_execution(execution.id, "worker-digest")
        .await
        .unwrap();
    store
        .mark_execution_running(execution.id, None)
        .await
        .unwrap();
    let mut stored = Vec::new();
    for (name, content) in [
        ("ascii", "plain report"),
        ("unicode", "Bericht: Größe 5 µm, 東京 ✓\n"),
    ] {
        let digest = orbit_contracts::artifact::digest_of(content);
        let written = store
            .store_artifact(&orbit_store::artifacts::NewArtifact {
                org_id: org,
                execution_id: execution.id,
                agent_id: agent.id,
                team_run_id: None,
                step_node: None,
                step_attempt: None,
                work: None,
                name,
                kind: "report",
                version: 1,
                digest: &digest,
                content,
            })
            .await
            .unwrap();
        let orbit_store::artifacts::ArtifactWrite::Stored(artifact) = written else {
            panic!("{name} was not stored: {written:?}");
        };
        stored.push((artifact.id, digest));
    }
    let digests = store
        .execution_artifact_content_digests(org, execution.id)
        .await
        .unwrap();
    assert_eq!(digests, stored.into_iter().collect());
    let (other, _) = seed_org(&store).await;
    assert!(store
        .execution_artifact_content_digests(other, execution.id)
        .await
        .unwrap()
        .is_empty());
}

/// The completion comment of a run without a delivery policy is recorded once; the
/// first time stays.
#[tokio::test]
async fn a_run_records_its_completion_comment_once() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let team = store
        .create_agent_team(
            org,
            &format!("Team {}", uuid::Uuid::now_v7()),
            "outcome comment",
            &serde_json::json!({ "steps": [] }),
            Some(user),
        )
        .await
        .unwrap();
    let run = store
        .create_team_run(org, team.id, &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    let posted_at = || async {
        sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
            "SELECT outcome_comment_posted_at FROM team_runs WHERE id = $1",
        )
        .bind(run.id)
        .fetch_one(store.pool())
        .await
        .unwrap()
    };
    assert!(!store.team_run_outcome_comment_posted(run.id).await.unwrap());
    store.record_team_run_outcome_comment(run.id).await.unwrap();
    assert!(store.team_run_outcome_comment_posted(run.id).await.unwrap());
    let first = posted_at().await;
    assert!(first.is_some());
    store.record_team_run_outcome_comment(run.id).await.unwrap();
    assert_eq!(posted_at().await, first);
    // A run that does not exist has posted nothing.
    assert!(!store
        .team_run_outcome_comment_posted(uuid::Uuid::now_v7())
        .await
        .unwrap());
}

/// A schedule a person paused stays paused when its agent or team is saved again; one that
/// repeated failures switched off is tried again (#966).
#[tokio::test]
async fn a_schedule_a_person_paused_survives_a_save() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let schedule = TriggerSpec::Schedule {
        cron: "0 8 * * *".into(),
        timezone: None,
        task: Some("report".into()),
    };
    let mut spec = definition("Paused Schedule");
    spec.spec.triggers = vec![schedule.clone()];
    let (agent, _) = store.create_agent(org, Some(user), &spec).await.unwrap();
    let team = store
        .create_agent_team(org, "Paused team", "", &serde_json::json!({}), Some(user))
        .await
        .unwrap();
    // A save needs a change; the schedule itself stays the same.
    let save = |note: &'static str| {
        let mut next = spec.clone();
        next.spec.instructions.system = note.into();
        let (store, schedule) = (&store, &schedule);
        async move {
            store
                .add_agent_version(org, agent.id, Some(user), &next)
                .await
                .unwrap();
            store
                .sync_team_triggers(
                    org,
                    team.id,
                    std::slice::from_ref(schedule),
                    Some(user),
                    None,
                    "org",
                )
                .await
                .unwrap();
        }
    };
    save("first").await;
    let triggers = store.list_triggers(org, None, None, None).await.unwrap();
    assert_eq!(triggers.len(), 2);
    for trigger in &triggers {
        store
            .set_trigger_enabled(org, trigger.id, false)
            .await
            .unwrap();
    }
    save("second").await;
    let after = store.list_triggers(org, None, None, None).await.unwrap();
    assert!(after.iter().all(|trigger| !trigger.enabled), "{after:?}");

    // Another time is still the same schedule: it keeps its row and the pause.
    let moved = orbit_domain::TriggerSpec::Schedule {
        cron: "30 6 * * 2".into(),
        timezone: None,
        task: None,
    };
    store
        .sync_team_triggers(
            org,
            team.id,
            std::slice::from_ref(&moved),
            Some(user),
            None,
            "org",
        )
        .await
        .unwrap();
    let mut next = spec.clone();
    next.spec.triggers = vec![moved.clone()];
    store
        .add_agent_version(org, agent.id, Some(user), &next)
        .await
        .unwrap();
    let edited = store.list_triggers(org, None, None, None).await.unwrap();
    let ids = |list: &[orbit_store::Trigger]| {
        let mut ids: Vec<_> = list.iter().map(|trigger| trigger.id).collect();
        ids.sort();
        ids
    };
    assert_eq!(ids(&edited), ids(&after));
    assert!(
        edited
            .iter()
            .all(|trigger| !trigger.enabled && trigger.config["cron"] == "30 6 * * 2"),
        "{edited:?}"
    );
    save("back").await;

    // Switched off by failures days ago: the save brings it back for its next time, not
    // for the one it missed (#997).
    sqlx::query(
        "UPDATE triggers SET paused_by_person = false, next_run_at = now() - interval '1 hour' \
         WHERE org_id = $1",
    )
    .bind(org)
    .execute(store.pool())
    .await
    .unwrap();
    save("third").await;
    let after = store.list_triggers(org, None, None, None).await.unwrap();
    assert!(after.iter().all(|trigger| trigger.enabled), "{after:?}");
    let now = chrono::Utc::now();
    assert!(
        after.iter().all(|trigger| trigger.next_run_at > Some(now)),
        "{after:?}"
    );
}

/// A row names the agent and run it is about, and the log narrows by person and period.
#[tokio::test]
async fn audit_rows_name_their_run_and_filter_by_person_and_period() {
    use orbit_store::audit::AuditFilter;
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let (agent, version) = store
        .create_agent(org, Some(user), &definition("Audited Agent"))
        .await
        .unwrap();
    let execution = store
        .create_execution(NewExecution {
            org_id: org,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: HarnessKind::Mock,
            trigger_source: TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: serde_json::json!({ "task": "audited" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 3600,
            requested_by: Some(user),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    for (actor, email, action, kind, target, metadata) in [
        (
            "worker",
            None,
            "tool.call.executed",
            "connection",
            None,
            serde_json::json!({ "capability": "x", "executionId": execution.id }),
        ),
        (
            "worker",
            None,
            "tool.call.failed",
            "connection",
            None,
            serde_json::json!({ "executionId": "not an id" }),
        ),
        (
            "user",
            Some("Ada.Person@test.local"),
            "execution.requested",
            "execution",
            Some(execution.id),
            serde_json::json!({}),
        ),
    ] {
        store
            .append_audit_log(
                org,
                actor,
                None,
                email,
                action,
                Some(kind),
                target,
                metadata,
                None,
                None,
            )
            .await
            .unwrap();
    }
    let page = |filter: AuditFilter<'static>| {
        let store = &store;
        async move {
            let (rows, _) = store
                .list_audit_log_page(org, 10, None, &filter)
                .await
                .unwrap();
            let total = store.count_audit_logs(org, &filter).await.unwrap();
            assert_eq!(rows.len() as i64, total);
            rows
        }
    };
    let named = page(AuditFilter {
        area: Some("tool"),
        ..Default::default()
    })
    .await;
    // Newest first: the malformed one names no run and does not break the page.
    assert_eq!(named[0].execution_id, None);
    assert_eq!(named[1].execution_id, Some(execution.id));
    assert_eq!(named[1].agent_name.as_deref(), Some("Audited Agent"));
    let by_person = page(AuditFilter {
        actor: Some("ada.person"),
        ..Default::default()
    })
    .await;
    assert_eq!(by_person.len(), 1);
    assert_eq!(by_person[0].execution_id, Some(execution.id));
    let later = Some(chrono::Utc::now() + chrono::Duration::minutes(5));
    assert!(page(AuditFilter {
        since: later,
        ..Default::default()
    })
    .await
    .is_empty());
    assert!(!page(AuditFilter {
        until: later,
        ..Default::default()
    })
    .await
    .is_empty());
}
