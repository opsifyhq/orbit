//! The worker API, worker profiles and launches, runtimes, and approvals with their
//! proposals and reviews.
//!
//!     cargo test -p orbit-api --test api_integration worker_approvals::

use super::*;
use std::sync::Arc;

#[tokio::test]
async fn approvals_can_be_listed_and_decided() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _policy = approvals_without_four_eyes(&app).await;
    let (status, execution) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "approval test" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{execution}");
    let execution_id = Uuid::parse_str(execution["id"].as_str().unwrap()).unwrap();
    let approval = app
        .store
        .create_approval(
            app.org_id,
            execution_id,
            json!({ "capability": "issues.comment", "effect": "write" }),
            None,
        )
        .await
        .unwrap();

    let (status, body) = send(&app.router, get("/api/v1/approvals?status=pending")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["id"] == approval.id.to_string()));

    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/approvals/{}/approve", approval.id),
            json!({ "comment": "looks good" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "approved");
    assert_eq!(body["comment"], "looks good");

    // Deciding twice is a conflict, not a silent overwrite.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/approvals/{}/approve", approval.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "conflict");
}

#[tokio::test]
async fn poisoned_runtimes_do_not_block_healthy_ones() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let user = app
        .store
        .ensure_user(app.org_id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    let pool = raw_pool().await;

    // Oldest runtime: unknown harness (permanent error).
    let bad_harness = create_demo_agent(&app.store, app.org_id, user.id).await;
    let rt_harness = app
        .store
        .create_agent_runtime(app.org_id, bad_harness, "t", "bogus", 60, None)
        .await
        .unwrap();
    // Second: current spec that no longer deserialises (transient, backs off).
    let bad_spec = create_demo_agent(&app.store, app.org_id, user.id).await;
    sqlx::query("UPDATE agent_versions SET spec = '{\"bogus\": true}'::jsonb WHERE agent_id = $1")
        .bind(bad_spec)
        .execute(&pool)
        .await
        .unwrap();
    app.store
        .create_agent_runtime(app.org_id, bad_spec, "t", "mock", 10, None)
        .await
        .unwrap();
    // Healthy runtime created last.
    let healthy = create_demo_agent(&app.store, app.org_id, user.id).await;
    app.store
        .create_agent_runtime(app.org_id, healthy, "t", "mock", 60, None)
        .await
        .unwrap();

    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();

    let ok = app
        .store
        .get_agent_runtime(app.org_id, healthy)
        .await
        .unwrap()
        .unwrap();
    assert!(
        ok.last_execution_id.is_some(),
        "healthy runtime must advance"
    );
    assert!(ok.last_error.is_none());

    let spec = app
        .store
        .get_agent_runtime(app.org_id, bad_spec)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(spec.status, "running");
    assert!(spec.last_error.as_deref().unwrap().contains("invalid"));
    assert!(spec.next_run_at > chrono::Utc::now() + chrono::Duration::seconds(30));
    assert!(spec.last_execution_id.is_none());

    let (status, error): (String, Option<String>) =
        sqlx::query_as("SELECT status, last_error FROM agent_runtimes WHERE id = $1")
            .bind(rt_harness.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "stopped");
    assert!(error.unwrap().contains("unknown harness"));
}

#[tokio::test]
async fn runtime_tick_retry_reuses_execution() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let user = app
        .store
        .ensure_user(app.org_id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    let agent_id = create_demo_agent(&app.store, app.org_id, user.id).await;
    let runtime = app
        .store
        .create_agent_runtime(app.org_id, agent_id, "t", "mock", 60, None)
        .await
        .unwrap();
    let pool = raw_pool().await;

    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    let first = app
        .store
        .get_agent_runtime(app.org_id, agent_id)
        .await
        .unwrap()
        .unwrap()
        .last_execution_id
        .unwrap();

    // Simulate a crash between create_execution and update_agent_runtime: the execution
    // exists but the runtime row still points at nothing and is due again.
    sqlx::query("UPDATE agent_runtimes SET last_execution_id = NULL, next_run_at = now() - interval '1 second' WHERE id = $1")
        .bind(runtime.id)
        .execute(&pool)
        .await
        .unwrap();
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();

    let retried = app
        .store
        .get_agent_runtime(app.org_id, agent_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        retried.last_execution_id,
        Some(first),
        "retry reuses the execution"
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM executions WHERE org_id = $1 AND agent_id = $2")
            .bind(app.org_id)
            .bind(agent_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 1, "no duplicate execution");
}

#[tokio::test]
async fn runtime_stops_after_consecutive_failures() {
    runtime_stops_after_consecutive("failed").await;
}

#[tokio::test]
async fn runtime_stops_after_consecutive_timeouts() {
    runtime_stops_after_consecutive("timed_out").await;
}

#[tokio::test]
async fn approval_decisions_require_use_and_optional_four_eyes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = APPROVAL_SETTINGS_LOCK.write().await;
    reset_approval_policy(&app).await;
    app.store
        .create_custom_role(
            app.org_id,
            "Approver",
            &[
                "agents:read".into(),
                "executions:read".into(),
                "approvals:decide".into(),
            ],
        )
        .await
        .unwrap();
    let carol = app
        .store
        .ensure_user(
            app.org_id,
            "appr-carol@test.local",
            "Carol",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, carol.id, "Approver")
        .await
        .unwrap();
    let carol_token = token_for(&app.store, app.org_id, carol.id, "carol").await;
    let team = app
        .store
        .create_access_team(
            app.org_id,
            "Approvers",
            &format!("appr-{}", Uuid::now_v7()),
            None,
        )
        .await
        .unwrap();
    // Someone other than Carol owns the agent, so only her team role grants access.
    let dave = app
        .store
        .ensure_user(
            app.org_id,
            "appr-dave@test.local",
            "Dave",
            UserRole::Operator,
        )
        .await
        .unwrap();
    app.store
        .assign_resource_owner(app.org_id, "agents", app.agent_id, dave.id)
        .await
        .unwrap();
    app.store
        .set_resource_visibility(app.org_id, "agents", app.agent_id, "team", Some(team.id))
        .await
        .unwrap();
    app.store
        .upsert_team_member(team.id, carol.id, "viewer")
        .await
        .unwrap();

    let execution_id = new_execution(&app, app.agent_id).await;
    let approval_id = new_approval(&app, execution_id).await;

    // Team viewer: can see the agent but cannot use it -> 403.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/approvals/{approval_id}/approve"),
            &carol_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // Not in the team at all -> the agent is invisible -> 404.
    app.store
        .remove_team_member(team.id, carol.id)
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/approvals/{approval_id}/approve"),
            &carol_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Team member: allowed (four-eyes off by default; requester is the dev owner).
    app.store
        .upsert_team_member(team.id, carol.id, "member")
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/approvals/{approval_id}/approve"),
            &carol_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Default setting is off.
    let (status, body) = send(&app.router, get("/api/v1/settings/approvals")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["approvalsRequireDifferentApprover"], false);

    // Four-eyes off: the requester (dev owner) may approve their own execution.
    let own = new_approval(&app, execution_id).await;
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/approvals/{own}/approve"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Four-eyes on: the requester is refused, another user is not.
    let request = Request::builder()
        .method("PUT")
        .uri("/api/v1/settings/approvals")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "approvalsRequireDifferentApprover": true }).to_string(),
        ))
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["approvalsRequireDifferentApprover"], true);

    let gated = new_approval(&app, execution_id).await;
    for decision in ["approve", "reject"] {
        let (status, body) = send(
            &app.router,
            post(&format!("/api/v1/approvals/{gated}/{decision}"), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("different approver"));
    }
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/approvals/{gated}/approve"),
            &carol_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "approved");
    // Off again before the lock is released: other test binaries decide approvals too.
    reset_approval_policy(&app).await;
}

#[tokio::test]
async fn expired_approval_cannot_be_decided_via_api() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _policy = approvals_without_four_eyes(&app).await;
    let execution_id = new_execution(&app, app.agent_id).await;
    let approval = app
        .store
        .create_approval(
            app.org_id,
            execution_id,
            json!({ "action": "late" }),
            Some(chrono::Utc::now() - chrono::Duration::seconds(30)),
        )
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/approvals/{}/approve", approval.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("approval expired"));
    assert_eq!(
        app.store
            .get_approval(app.org_id, approval.id)
            .await
            .unwrap()
            .status,
        "expired"
    );
}

/// Claim `execution` for a new worker token, report it running, and ask for approval of a
/// push over `connection`, as the broker of that worker does.
async fn propose_push(app: &TestApp, execution: Uuid, connection: Uuid) -> (StatusCode, Value) {
    use orbit_contracts::proposal::{policy_hash, GitProposal};
    let store = &app.store;
    let org = app.org_id;
    if store.get_execution(org, execution).await.unwrap().status == "queued" {
        store
            .claim_execution(execution, "proposal-worker")
            .await
            .unwrap()
            .unwrap();
    }
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "proposal-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    store
        .bind_execution_worker_token(execution, worker.id)
        .await
        .unwrap();
    if store.get_execution(org, execution).await.unwrap().status == "dispatched" {
        store.mark_execution_running(execution, None).await.unwrap();
    }
    let record = store.get_execution(org, execution).await.unwrap();
    let version = store
        .get_agent_version_by_id(org, record.agent_version_id)
        .await
        .unwrap();
    let mut spec: orbit_domain::AgentSpec = serde_json::from_value(version.spec).unwrap();
    orbit_domain::apply_run_autonomy(&mut spec.autonomy, &record.input);
    let args = json!({"branch":"orbit/12"});
    let p = GitProposal {
        version: 1,
        operation: "repo.push".into(),
        connection_id: connection,
        repository: "acme/app".into(),
        base: "main".into(),
        branch: "orbit/12".into(),
        base_sha: "1".repeat(40),
        head: "2".repeat(40),
        tree: "3".repeat(40),
        paths: vec!["README.md".into()],
        dispatched_at: record.started_at.unwrap(),
        arguments_hash: orbit_domain::canonical_checksum(&args),
        policy_hash: policy_hash(
            version.id,
            spec.autonomy.level,
            spec.autonomy.approval_mode,
            &store
                .effective_tool_policy_rules(org, record.agent_id)
                .await
                .unwrap(),
            &store.get_connection(org, connection).await.unwrap().config,
        ),
    };
    send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/approvals",
            &issued.token,
            Some(json!({"executionId":execution,"action":{
                "connector":"github","capability":"repo.push","connectionId":connection,
                "arguments":args,"argumentsTruncated":false,"proposal":p,
                "proposalDigest":p.digest()}})),
        ),
    )
    .await
}

/// A Git write of a scheduled run is checked against the owner of the schedule, for whom
/// the run started and got its credentials, and not against the owner of the agent.
#[tokio::test]
async fn a_git_proposal_follows_the_person_the_run_acts_for() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let person = |role: &'static str| {
        let app = &app;
        async move { operator(app, &format!("{role}-{}@example.test", Uuid::now_v7())).await }
    };
    let (scheduler, author) = (person("scheduler").await, person("author").await);
    let connection =
        private_github_connection(&app, scheduler.id, &format!("push-{}", Uuid::now_v7())).await;
    let mut def: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    def.spec.autonomy.level = 3;
    def.spec.connectors = vec![orbit_domain::ConnectorBinding {
        connector: "github".into(),
        connection_id: Some(connection),
        alias: None,
        capabilities: vec!["repo.push".into()],
    }];
    let (agent, version) = store
        .create_agent(app.org_id, Some(author.id), &def)
        .await
        .unwrap();
    store
        .assign_resource_owner(app.org_id, "agents", agent.id, author.id)
        .await
        .unwrap();
    let trigger = store
        .create_trigger(app.org_id, None, agent.id, "manual", None, json!({}), true)
        .await
        .unwrap();
    let own = |sql: &'static str, id: Uuid, user: Uuid| async move {
        sqlx::query(sql)
            .bind(id)
            .bind(user)
            .execute(store.pool())
            .await
            .unwrap();
    };
    let schedule_of = |user: Uuid| {
        own(
            "UPDATE triggers SET owner_user_id = $2 WHERE id = $1",
            trigger.id,
            user,
        )
    };
    let execution = store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Schedule,
            placement: "auto",
            trigger_id: Some(trigger.id),
            input: json!({ "task": "scheduled" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: None,
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap()
        .id;

    // The owner of the agent left; the owner of the schedule may use the connection.
    schedule_of(scheduler.id).await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(author.id)
        .execute(store.pool())
        .await
        .unwrap();
    let (status, body) = propose_push(&app, execution, connection).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The owner of the schedule may not use the agent.
    store
        .set_resource_visibility(app.org_id, "agents", agent.id, "private", None)
        .await
        .unwrap();
    let (status, body) = propose_push(&app, execution, connection).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    store
        .set_resource_visibility(app.org_id, "agents", agent.id, "org", None)
        .await
        .unwrap();

    // The owner of the schedule may not use the connection, whatever the owner of the
    // agent may do.
    let other = person("other").await;
    schedule_of(other.id).await;
    own(
        "UPDATE agents SET owner_user_id = $2 WHERE id = $1",
        agent.id,
        scheduler.id,
    )
    .await;
    let (status, body) = propose_push(&app, execution, connection).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
}

/// A helper of a native team that has connections of its own can propose a Git write with
/// them, within what the team, the helper's binding and the person the run acts for allow.
#[tokio::test]
async fn a_native_helper_can_propose_a_git_write() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let owner = owner_user(&app).await;
    let connection =
        private_github_connection(&app, owner.id, &format!("helper-{}", Uuid::now_v7())).await;
    let mut agents = Vec::new();
    for helper in [false, true] {
        let mut value = definition();
        value["metadata"]["name"] = json!(if helper {
            "Pushing helper"
        } else {
            "Native lead"
        });
        value["spec"]["harness"] = json!({ "type": "opencode" });
        value["spec"]["autonomy"]["level"] = json!(3);
        if helper {
            value["spec"]["connectors"] = json!([{
                "connector": "github", "connectionId": connection, "alias": "helper",
                "capabilities": ["repo.push"]
            }]);
        }
        let def: orbit_domain::AgentDefinition = serde_json::from_value(value).unwrap();
        let (agent, version) = store
            .create_agent(app.org_id, Some(owner.id), &def)
            .await
            .unwrap();
        store
            .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
            .await
            .unwrap();
        agents.push((agent.id, version.id));
    }
    let team = make_team(
        &app,
        agents.iter().map(|(id, _)| *id).collect(),
        json!({ "mode": "native", "harness": "opencode", "nativeSubagentConnections": true }),
    )
    .await;
    let run = start_run(&app, team).await;
    let (execution, ..) = run_execution(run).await;
    let (status, body) = propose_push(&app, execution, connection).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let set = |sql: &'static str, id: Uuid| async move {
        sqlx::query(sql)
            .bind(id)
            .execute(store.pool())
            .await
            .unwrap();
    };
    // The helper's own binding does not name the operation.
    let (_, helper) = agents[1];
    set(
        "UPDATE agent_versions SET spec = jsonb_set(spec, '{connectors,0,capabilities}', '[\"issues.get\"]') WHERE id = $1",
        helper,
    )
    .await;
    let (status, body) = propose_push(&app, execution, connection).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    set(
        "UPDATE agent_versions SET spec = jsonb_set(spec, '{connectors,0,capabilities}', '[\"repo.push\"]') WHERE id = $1",
        helper,
    )
    .await;

    // The connection lets agents read only (ADR 0031).
    set(
        "UPDATE connections SET scopes = '{issues.get}' WHERE id = $1",
        connection,
    )
    .await;
    let (status, body) = propose_push(&app, execution, connection).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    set(
        "UPDATE connections SET scopes = '{}' WHERE id = $1",
        connection,
    )
    .await;

    // The person the run acts for may not use the helper's connection.
    let outsider = operator(&app, &format!("outsider-{}@example.test", Uuid::now_v7())).await;
    let requested_by = |user: Uuid| async move {
        sqlx::query("UPDATE executions SET requested_by = $2 WHERE id = $1")
            .bind(execution)
            .bind(user)
            .execute(store.pool())
            .await
            .unwrap();
    };
    requested_by(outsider.id).await;
    let (status, body) = propose_push(&app, execution, connection).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    requested_by(owner.id).await;
    let (status, body) = propose_push(&app, execution, connection).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The team gives its helpers no connections of their own.
    set(
        "UPDATE executions SET input = input #- '{team,nativeSubagentConnections}' WHERE id = $1",
        execution,
    )
    .await;
    let (status, body) = propose_push(&app, execution, connection).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
}

#[tokio::test]
async fn github_proposals_require_review_and_single_use() {
    use orbit_contracts::proposal::{policy_hash, GitProposal};
    let Some(app) = test_app(true).await else {
        return;
    };
    let _policy = approvals_without_four_eyes(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let owner = owner_user(&app).await;
    let connection = private_github_connection(&app, owner.id, "review").await;
    let mut def: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    def.metadata.name = "Reviewed".into();
    def.spec.autonomy.level = 3;
    def.spec.connectors = vec![orbit_domain::ConnectorBinding {
        connector: "github".into(),
        connection_id: Some(connection),
        alias: None,
        capabilities: vec!["repo.push".into()],
    }];
    let (agent, version) = store.create_agent(org, Some(owner.id), &def).await.unwrap();
    store
        .set_agent_status(org, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    let execution = new_execution(&app, agent.id).await;
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "review-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    store
        .claim_execution(execution, "review-worker")
        .await
        .unwrap()
        .unwrap();
    store
        .bind_execution_worker_token(execution, worker.id)
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{execution}/running"),
            &token,
            Some(json!({})),
        ),
    )
    .await;
    assert!(status.is_success());
    let record = store.get_execution(org, execution).await.unwrap();
    let conn = store.get_connection(org, connection).await.unwrap();
    let args = json!({"branch":"orbit/12"});
    let mut p = GitProposal {
        version: 1,
        operation: "repo.push".into(),
        connection_id: connection,
        repository: "acme/app".into(),
        base: "main".into(),
        branch: "orbit/12".into(),
        base_sha: "1".repeat(40),
        head: "2".repeat(40),
        tree: "3".repeat(40),
        paths: vec!["README.md".into()],
        dispatched_at: record.started_at.unwrap(),
        arguments_hash: orbit_domain::canonical_checksum(&args),
        policy_hash: policy_hash(
            version.id,
            3,
            def.spec.autonomy.approval_mode,
            &store
                .effective_tool_policy_rules(org, agent.id)
                .await
                .unwrap(),
            &conn.config,
        ),
    };
    let request = |p: &GitProposal| {
        json!({"executionId":execution,"action":{"connector":"github","capability":"repo.push","connectionId":connection,
        "arguments":args,"argumentsTruncated":false,"proposal":p,"proposalDigest":p.digest()}})
    };
    let submit =
        |body: Value| worker_request("POST", "/api/v1/worker/approvals", &token, Some(body));
    for field in ["proposal", "argumentsTruncated", "proposalDigest"] {
        let mut bad = request(&p);
        bad["action"][field] = json!(true);
        assert!(send(&app.router, submit(bad)).await.0.is_client_error());
    }
    let (status, first) = send(&app.router, submit(request(&p))).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(
        send(&app.router, submit(request(&p))).await.1["id"],
        first["id"]
    );
    p.head = "4".repeat(40);
    let next = send(&app.router, submit(request(&p))).await.1;
    let id = next["id"].as_str().unwrap();
    assert_ne!(next["id"], first["id"]);
    assert_eq!(
        store
            .get_approval(org, first["id"].as_str().unwrap().parse().unwrap())
            .await
            .unwrap()
            .status,
        "expired"
    );
    let approve = |id: &str, comment: &str| {
        post(
            &format!("/api/v1/approvals/{id}/approve"),
            json!({"comment":comment}),
        )
    };
    assert_eq!(
        send(&app.router, approve(id, "yes")).await.0,
        StatusCode::CONFLICT
    );
    // The connection's list is read again at the decision and when the worker carries it
    // out (ADR 0031): a limit set in between refuses the change.
    let allow = |scopes: &'static [&'static str]| {
        let pool = store.pool().clone();
        async move {
            sqlx::query("UPDATE connections SET scopes = $2 WHERE id = $1")
                .bind(connection)
                .bind(scopes)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    allow(&["issues.get"]).await;
    let (status, body) = send(&app.router, approve(id, &p.review_comment())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    allow(&["issues.get", "repo.push"]).await;
    let (status, body) = send(&app.router, approve(id, &p.review_comment())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let consume = |id: &str, digest: &str| {
        worker_request(
            "POST",
            &format!("/api/v1/worker/approvals/{id}/consume"),
            &token,
            Some(json!({"executionId":execution,"digest":digest})),
        )
    };
    allow(&["issues.get"]).await;
    assert_eq!(
        send(&app.router, consume(id, &p.digest())).await.0,
        StatusCode::CONFLICT
    );
    allow(&["issues.get", "repo.push"]).await;
    assert_eq!(
        send(&app.router, consume(id, "wrong")).await.0,
        StatusCode::CONFLICT
    );
    let (one, two) = tokio::join!(
        send(&app.router, consume(id, &p.digest())),
        send(&app.router, consume(id, &p.digest()))
    );
    assert!(
        matches!((one.0.as_u16(), two.0.as_u16()), (204, 409) | (409, 204)),
        "{one:?} {two:?}"
    );
    let saved = store.get_approval(org, id.parse().unwrap()).await.unwrap();
    assert!(saved.requested_action["consumedAt"].is_string());
    assert_eq!(saved.requested_action["proposalDigest"], p.digest());
    // #657: a consumed decision covers one write receipt, for exactly its proposal.
    let write = |write: Uuid, approval: &str, sha: &str| {
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{execution}/github-writes"),
            &token,
            Some(
                json!({"phase":"intent","version":1,"writeId":write,"capability":"repo.push",
                "dispatchedAt":p.dispatched_at,"connectionId":connection,"repository":"acme/app",
                "branch":"orbit/12","sha":sha,"approvalId":approval,"proposalDigest":p.digest()}),
            ),
        )
    };
    let reviewed_write = Uuid::now_v7();
    for (approval, sha) in [
        (id, "2".repeat(40)),
        (first["id"].as_str().unwrap(), p.head.clone()),
    ] {
        assert_eq!(
            send(&app.router, write(reviewed_write, approval, &sha))
                .await
                .0,
            StatusCode::CONFLICT
        );
    }
    assert_eq!(
        send(&app.router, write(reviewed_write, id, &p.head))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(&app.router, write(Uuid::now_v7(), id, &p.head))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let other = send(&app.router, submit(request(&p))).await.1;
    let other = other["id"].as_str().unwrap();
    // Approved but never consumed: it covers no write yet.
    assert_eq!(
        send(&app.router, write(Uuid::now_v7(), other, &p.head))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(&app.router, approve(other, &p.review_comment()))
            .await
            .0,
        StatusCode::OK
    );
    store
        .create_tool_policy(
            org,
            None,
            Some(agent.id),
            "stop",
            1,
            true,
            "deny",
            &json!({}),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        send(&app.router, consume(other, &p.digest())).await.0,
        StatusCode::CONFLICT
    );
}

/// #672: one request for a commit, a push and a pull request. The agent must hold the
/// three capabilities it stands for, the reviewer confirms the commit, the decision is
/// spent once, and it covers one receipt for the push and one for the pull request.
#[tokio::test]
async fn a_combined_delivery_is_one_decision_for_two_recorded_writes() {
    use orbit_contracts::proposal::{policy_hash, GitProposal, DELIVER};
    let Some(app) = test_app(true).await else {
        return;
    };
    let _policy = approvals_without_four_eyes(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let owner = owner_user(&app).await;
    let connection = private_github_connection(&app, owner.id, "combined").await;
    static ALL: [&str; 4] = ["repo.commit", "repo.push", "pulls.create", DELIVER];
    let all = ALL;
    let mut executions = Vec::new();
    for (name, capabilities) in [("Combined", &all[..]), ("Combined only", &all[3..])] {
        let mut def: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
        def.metadata.name = name.into();
        def.spec.autonomy.level = 3;
        def.spec.connectors = vec![orbit_domain::ConnectorBinding {
            connector: "github".into(),
            connection_id: Some(connection),
            alias: None,
            capabilities: capabilities.iter().map(|c| (*c).to_owned()).collect(),
        }];
        let (agent, version) = store.create_agent(org, Some(owner.id), &def).await.unwrap();
        store
            .set_agent_status(org, agent.id, orbit_domain::AgentStatus::Active)
            .await
            .unwrap();
        let execution = new_execution(&app, agent.id).await;
        let issued = orbit_security::issue_worker_token();
        let worker = store
            .create_worker_token(org, None, name, &issued.prefix, &issued.hash, &[])
            .await
            .unwrap();
        store
            .claim_execution(execution, name)
            .await
            .unwrap()
            .unwrap();
        store
            .bind_execution_worker_token(execution, worker.id)
            .await
            .unwrap();
        store.mark_execution_running(execution, None).await.unwrap();
        let record = store.get_execution(org, execution).await.unwrap();
        let hash = policy_hash(
            version.id,
            3,
            def.spec.autonomy.approval_mode,
            &store
                .effective_tool_policy_rules(org, agent.id)
                .await
                .unwrap(),
            &store.get_connection(org, connection).await.unwrap().config,
        );
        executions.push((execution, issued.token, record.started_at.unwrap(), hash));
    }
    let args = json!({"message": "Fix the intro", "branch": "orbit/12", "base": "main",
        "title": "Fix the intro"});
    let proposal = |n: usize| GitProposal {
        version: 1,
        operation: DELIVER.into(),
        connection_id: connection,
        repository: "acme/app".into(),
        base: "main".into(),
        branch: "orbit/12".into(),
        base_sha: "1".repeat(40),
        head: "2".repeat(40),
        tree: "3".repeat(40),
        paths: vec!["README.md".into()],
        dispatched_at: executions[n].2,
        arguments_hash: orbit_domain::canonical_checksum(&args),
        policy_hash: executions[n].3.clone(),
    };
    let submit = |n: usize, p: &GitProposal, args: &Value| {
        let body = json!({"executionId": executions[n].0, "action": {"connector": "github",
            "capability": DELIVER, "connectionId": connection, "arguments": args,
            "argumentsTruncated": false, "proposal": p, "proposalDigest": p.digest()}});
        worker_request(
            "POST",
            "/api/v1/worker/approvals",
            &executions[n].1,
            Some(body),
        )
    };
    // The combined capability alone is not enough: the agent holds no commit, push or
    // pull request tool.
    let (status, body) = send(&app.router, submit(1, &proposal(1), &args)).await;
    assert!(status.is_client_error(), "{body}");
    // Arguments other than the reviewed ones, or a pull request into its own branch.
    let mut renamed = args.clone();
    renamed["branch"] = json!("orbit/13");
    let (status, body) = send(&app.router, submit(0, &proposal(0), &renamed)).await;
    assert!(status.is_client_error(), "{body}");
    let mut own = proposal(0);
    own.base = "orbit/12".into();
    let mut into_itself = args.clone();
    into_itself["base"] = json!("orbit/12");
    let (status, body) = send(&app.router, submit(0, &own, &into_itself)).await;
    assert!(status.is_client_error(), "{body}");

    let p = proposal(0);
    let (execution, token) = (executions[0].0, executions[0].1.as_str());
    // A connection that does not allow one of the steps does not allow the combined
    // call (ADR 0031), when it is asked for and again when it is decided.
    let allow = |scopes: &'static [&'static str]| {
        let pool = store.pool().clone();
        async move {
            sqlx::query("UPDATE connections SET scopes = $2 WHERE id = $1")
                .bind(connection)
                .bind(scopes)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    let without_push: &[&str] = &["repo.commit", "pulls.create", DELIVER];
    allow(without_push).await;
    let (status, body) = send(&app.router, submit(0, &p, &args)).await;
    assert!(status.is_client_error(), "{body}");
    allow(&ALL).await;
    let (status, asked) = send(&app.router, submit(0, &p, &args)).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let id = asked["id"].as_str().unwrap();
    let approve = |comment: String| {
        post(
            &format!("/api/v1/approvals/{id}/approve"),
            json!({ "comment": comment }),
        )
    };
    // The reviewer confirms the commit that will be pushed, not its tree.
    let (status, _) = send(&app.router, approve(format!("reviewed {}", p.tree))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    allow(without_push).await;
    let (status, _) = send(&app.router, approve(p.review_comment())).await;
    assert_eq!(status, StatusCode::CONFLICT, "a limit set while it waited");
    allow(&ALL).await;
    let (status, body) = send(&app.router, approve(p.review_comment())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let write = |capability: &'static str, sha: &str| {
        let mut intent = json!({"phase": "intent", "version": 1, "writeId": Uuid::now_v7(),
            "capability": capability, "dispatchedAt": p.dispatched_at,
            "connectionId": connection, "repository": "acme/app", "branch": "orbit/12",
            "sha": sha, "approvalId": id, "proposalDigest": p.digest()});
        if capability == "pulls.create" {
            intent["base"] = json!("main");
        }
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{execution}/github-writes"),
            token,
            Some(intent),
        )
    };
    // Approved but not spent, it covers nothing yet.
    let (status, _) = send(&app.router, write("repo.push", &p.head)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let consume = || {
        worker_request(
            "POST",
            &format!("/api/v1/worker/approvals/{id}/consume"),
            token,
            Some(json!({"executionId": execution, "digest": p.digest()})),
        )
    };
    assert_eq!(send(&app.router, consume()).await.0, StatusCode::NO_CONTENT);
    assert_eq!(send(&app.router, consume()).await.0, StatusCode::CONFLICT);
    for capability in ["repo.push", "pulls.create"] {
        let other = "9".repeat(40);
        let (status, _) = send(&app.router, write(capability, &other)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{capability}: another commit");
        let (status, body) = send(&app.router, write(capability, &p.head)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{capability}: {body}");
        let (status, _) = send(&app.router, write(capability, &p.head)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{capability}: a second write");
    }
}

/// #659: a reviewer decides in the web app from what the worker uploaded for exactly the
/// proposed objects. The diff is bound to the proposal, shown only to people who may
/// decide, and a lost race or a replaced proposal is reported as what actually happened.
#[tokio::test]
async fn git_review_shows_the_diff_checks_and_the_actual_decision() {
    use orbit_contracts::proposal::{policy_hash, GitProposal};
    let Some(app) = test_app(true).await else {
        return;
    };
    let _policy = approvals_without_four_eyes(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let owner = owner_user(&app).await;
    let connection = private_github_connection(&app, owner.id, "web-review").await;
    let mut def: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    def.metadata.name = "Web reviewed".into();
    def.spec.autonomy.level = 3;
    def.spec.connectors = vec![orbit_domain::ConnectorBinding {
        connector: "github".into(),
        connection_id: Some(connection),
        alias: None,
        capabilities: vec!["repo.push".into(), "issues.comment".into()],
    }];
    let (agent, version) = store.create_agent(org, Some(owner.id), &def).await.unwrap();
    store
        .set_agent_status(org, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    let execution = new_execution(&app, agent.id).await;
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "web-review-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let stranger = worker_token(store, org, "web-review-stranger").await;
    store
        .claim_execution(execution, "web-review-worker")
        .await
        .unwrap()
        .unwrap();
    store
        .bind_execution_worker_token(execution, worker.id)
        .await
        .unwrap();
    let base = format!("/api/v1/worker/executions/{execution}");
    let (status, _) = send(
        &app.router,
        worker_request("POST", &format!("{base}/running"), &token, Some(json!({}))),
    )
    .await;
    assert!(status.is_success());
    let record = store.get_execution(org, execution).await.unwrap();
    let conn = store.get_connection(org, connection).await.unwrap();
    let args = json!({"branch":"orbit/12"});
    let rules = store
        .effective_tool_policy_rules(org, agent.id)
        .await
        .unwrap();
    let proposal = |head: &str| GitProposal {
        version: 1,
        operation: "repo.push".into(),
        connection_id: connection,
        repository: "acme/app".into(),
        base: "main".into(),
        branch: "orbit/12".into(),
        base_sha: "1".repeat(40),
        head: head.repeat(40),
        tree: "3".repeat(40),
        paths: vec!["README.md".into(), "logo.png".into()],
        dispatched_at: record.started_at.unwrap(),
        arguments_hash: orbit_domain::canonical_checksum(&args),
        policy_hash: policy_hash(
            version.id,
            3,
            def.spec.autonomy.approval_mode,
            &rules,
            &conn.config,
        ),
    };
    let evidence = |p: &GitProposal| {
        json!({"version":1,"digest":p.digest(),"base":p.base_sha,"target":p.head,"filesOmitted":0,"files":[
            {"path":"README.md","change":"modified","kind":"text","oldMode":"100644","newMode":"100644",
             "oldId":"a".repeat(40),"newId":"b".repeat(40),"oldBytes":4,"newBytes":9,"additions":1,"deletions":1,
             "sameContentAs":null,"patch":"@@ -1 +1 @@\n-old\n+new line\n","withheld":null,"redacted":false},
            {"path":"logo.png","change":"deleted","kind":"binary","oldMode":"100644","newMode":null,
             "oldId":"c".repeat(40),"newId":null,"oldBytes":900,"newBytes":null,"additions":null,"deletions":null,
             "sameContentAs":null,"patch":null,"withheld":"binary","redacted":false}]})
    };
    let upload = |key: &str, p: &GitProposal, evidence: Value| {
        worker_request(
            "POST",
            &format!("{base}/review-evidence"),
            key,
            Some(json!({"proposal":p,"evidence":evidence})),
        )
    };
    let p = proposal("2");

    // Only the worker holding the dispatch may supply evidence, and only evidence that
    // describes exactly the proposal it names.
    assert_eq!(
        send(&app.router, upload(&stranger, &p, evidence(&p)))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let mut fewer = evidence(&p);
    fewer["files"].as_array_mut().unwrap().pop();
    let mut another = evidence(&p);
    another["digest"] = json!(proposal("9").digest());
    let mut elsewhere = evidence(&p);
    elsewhere["target"] = json!(p.tree);
    for bad in [fewer, another, elsewhere] {
        let (status, body) = send(&app.router, upload(&token, &p, bad)).await;
        assert!(status.is_client_error(), "{status} {body}");
    }
    for _ in 0..2 {
        let (status, body) = send(&app.router, upload(&token, &p, evidence(&p))).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    let mut rewritten = evidence(&p);
    rewritten["files"][0]["patch"] = json!("@@ -1 +1 @@\n-old\n+harmless\n");
    assert_eq!(
        send(&app.router, upload(&token, &p, rewritten)).await.0,
        StatusCode::CONFLICT
    );

    let request = |p: &GitProposal| {
        json!({"executionId":execution,"action":{"connector":"github","capability":"repo.push","connectionId":connection,
        "connectionName":"web-review","effect":"write","arguments":args,"argumentsTruncated":false,
        "proposal":p,"proposalDigest":p.digest()}})
    };
    let submit =
        |body: Value| worker_request("POST", "/api/v1/worker/approvals", &token, Some(body));
    let (status, first) = send(&app.router, submit(request(&p))).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let first = first["id"].as_str().unwrap().to_owned();
    let review = |id: &str| get(&format!("/api/v1/approvals/{id}/review"));

    let (status, shown) = send(&app.router, review(&first)).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    for (field, value) in [
        ("status", json!("pending")),
        ("operation", json!("repo.push")),
        ("effect", json!("write")),
        ("agentName", json!("Web reviewed")),
        ("connectionName", json!("web-review")),
        ("repository", json!("acme/app")),
        ("branch", json!("orbit/12")),
        ("base", json!("main")),
        ("baseSha", json!(p.base_sha)),
        ("reviewedKind", json!("commit")),
        ("reviewedObject", json!(p.head)),
        ("digest", json!(p.digest())),
        ("staleReason", Value::Null),
        ("supersededBy", Value::Null),
        ("consumedAt", Value::Null),
        // A removed binary file is fully described by its path.
        ("evidenceComplete", json!(true)),
    ] {
        assert_eq!(shown[field], value, "{field}: {shown}");
    }
    assert_eq!(
        shown["evidence"]["files"][0]["patch"],
        "@@ -1 +1 @@\n-old\n+new line\n"
    );
    assert_eq!(shown["evidence"]["files"][1]["withheld"], "binary");
    assert_eq!(
        shown["checks"],
        json!({"policy":"none","applicable":true,"items":[]})
    );

    // A client that polls for state leaves the unchanging diff out.
    let (_, light) = send(
        &app.router,
        get(&format!("/api/v1/approvals/{first}/review?evidence=false")),
    )
    .await;
    assert_eq!(
        (&light["evidence"], &light["evidenceComplete"]),
        (&Value::Null, &json!(true))
    );

    // The patch stays in its own record: not in the queue, the events or the audit log.
    let (_, queue) = send(&app.router, get("/api/v1/approvals?status=pending")).await;
    assert!(queue.to_string().contains(&first));
    let (_, events) = send(
        &app.router,
        get(&format!("/api/v1/executions/{execution}/events")),
    )
    .await;
    let (_, audit) = send(&app.router, get("/api/v1/audit-logs")).await;
    for body in [&queue, &events, &audit] {
        assert!(!body.to_string().contains("new line"), "{body}");
    }

    // Seeing the diff needs what deciding needs.
    let viewer = operator(&app, "web-review-viewer@test.local").await;
    let viewer_token = token_for(store, org, viewer.id, "viewer").await;
    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/approvals/{first}/review"), &viewer_token),
    )
    .await;
    assert!(
        matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
        "{status}"
    );
    // Another kind of request has no Git review.
    let (_, plain) = send(
        &app.router,
        submit(json!({"executionId":execution,"action":{"connector":"github","capability":"issues.comment","arguments":{"number":1}}})),
    )
    .await;
    assert_eq!(
        send(&app.router, review(plain["id"].as_str().unwrap()))
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    // The agent changes the proposal: the first request is replaced, not timed out, and
    // the evidence of the first change is not shown for the second.
    let changed = proposal("4");
    let (_, second) = send(&app.router, submit(request(&changed))).await;
    let second = second["id"].as_str().unwrap().to_owned();
    let (_, old) = send(&app.router, review(&first)).await;
    assert_eq!(
        (old["status"].as_str(), old["supersededBy"].as_str()),
        (Some("expired"), Some(second.as_str()))
    );
    let decide =
        |id: &str, verb: &str, body: Value| post(&format!("/api/v1/approvals/{id}/{verb}"), body);
    let (status, refused) = send(
        &app.router,
        decide(&first, "approve", json!({"comment":p.review_comment()})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("changed this proposal"),
        "{refused}"
    );
    assert_eq!(
        refused["error"]["details"][0],
        json!({"path":"status","message":"superseded"})
    );
    assert_eq!(
        refused["error"]["details"][1],
        json!({"path":"supersededBy","message":second})
    );
    let (_, fresh) = send(&app.router, review(&second)).await;
    assert_eq!(fresh["reviewedObject"], changed.head);
    assert_eq!(fresh["evidence"], Value::Null, "{fresh}");
    assert_eq!(fresh["evidenceComplete"], false);

    // Two reviewers: the first decision stands and the second reviewer is told which.
    let long = "x".repeat(2001);
    let (status, _) = send(&app.router, decide(&second, "reject", json!({"note":long}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, rejected) = send(
        &app.router,
        decide(&second, "reject", json!({"note":"  wrong branch  "})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rejected}");
    assert_eq!(rejected["reviewNote"], "wrong branch");
    let (status, late) = send(
        &app.router,
        decide(
            &second,
            "approve",
            json!({"comment":changed.review_comment()}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        late["error"]["message"],
        format!("approval was already rejected by {}", owner.email)
    );
    assert_eq!(
        late["error"]["details"][0],
        json!({"path":"status","message":"rejected"})
    );
    assert_eq!(
        late["error"]["details"][1],
        json!({"path":"decidedBy","message":owner.email})
    );
    let (_, history) = send(&app.router, get("/api/v1/approvals?status=decided")).await;
    assert!(history.to_string().contains("wrong branch"), "{history}");

    // A note travels with an approval too, beside the object confirmation.
    let third = proposal("5");
    let (_, body) = send(&app.router, submit(request(&third))).await;
    let third_id = body["id"].as_str().unwrap().to_owned();
    let (status, approved) = send(
        &app.router,
        decide(
            &third_id,
            "approve",
            json!({"comment":third.review_comment(),"note":"read all of it"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(
        (
            approved["comment"].as_str(),
            approved["reviewNote"].as_str()
        ),
        (
            Some(third.review_comment().as_str()),
            Some("read all of it")
        )
    );
    let (_, unused) = send(&app.router, review(&third_id)).await;
    assert_eq!(
        (unused["status"].as_str(), &unused["consumedAt"]),
        (Some("approved"), &Value::Null)
    );
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/approvals/{third_id}/consume"),
            &token,
            Some(json!({"executionId":execution,"digest":third.digest()})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, used) = send(&app.router, review(&third_id)).await;
    assert!(used["consumedAt"].is_string(), "{used}");

    // A policy change after the request makes it unapprovable; the reviewer sees why
    // before deciding.
    let fourth = proposal("6");
    let (_, body) = send(&app.router, submit(request(&fourth))).await;
    let fourth_id = body["id"].as_str().unwrap().to_owned();
    store
        .create_tool_policy(
            org,
            None,
            Some(agent.id),
            "stop",
            1,
            true,
            "deny",
            &json!({}),
            None,
            None,
        )
        .await
        .unwrap();
    let (_, stale) = send(&app.router, review(&fourth_id)).await;
    assert_eq!(
        (stale["status"].as_str(), stale["staleReason"].as_str()),
        (
            Some("pending"),
            Some("GitHub proposal no longer matches the execution, policy or target")
        )
    );
}

/// #659: checks are shown per required check for exactly the proposed revision.
#[tokio::test]
async fn git_review_reports_checks_for_the_proposed_revision_only() {
    use orbit_contracts::proposal::GitProposal;
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let _policy = approvals_without_four_eyes(&app).await;
    let (team, _) = github_outcome_fixture(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
    source["completionPolicy"] = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main","headPrefix":"orbit/","requiredChecks":["node-test-v1","cargo-test-v1","python-unittest-v1"]}});
    let path = format!("/api/v1/agent-teams/{team}");
    let (status, body) = send(&app.router, patch_json(&path, json!({"workSource":source}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let item = store
        .try_enqueue_team_item(org, team, "acme/app#12", Some("acme/app"), &json!({}), 3)
        .await
        .unwrap()
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(&format!("{path}/queue/{}/run", item.id), json!({})),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let token = worker_token(store, org, "review-check-worker").await;
    let id = claim_as(&app, &token, "review-check-worker").await.unwrap();
    let base = format!("/api/v1/worker/executions/{id}");
    let (_, context) = send(
        &app.router,
        worker_request("GET", &format!("{base}/context"), &token, None),
    )
    .await;
    let (status, _) = send(
        &app.router,
        worker_request("POST", &format!("{base}/running"), &token, Some(json!({}))),
    )
    .await;
    assert!(status.is_success());
    let dispatched = context["execution"]["startedAt"].clone();
    let (head, tree, earlier) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
    let now = chrono::Utc::now();
    let receipt = |check: &str, commit: &str, code: i32| {
        json!({"check":check,"phase":"final","dispatchedAt":dispatched,"startedAt":now,"finishedAt":now,
            "commit":commit,"tree":tree,"exitCode":code,"result":if code == 0 {"passed"} else {"failed"}})
    };
    for report in [
        receipt("node-test-v1", &head, 0),
        receipt("cargo-test-v1", &earlier, 0),
    ] {
        let (status, body) = send(
            &app.router,
            worker_request("POST", &format!("{base}/checks"), &token, Some(report)),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    let record = store.get_execution(org, id).await.unwrap();
    let connection: Uuid = context["checkPlan"]["connectionId"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let action = |operation: &str| {
        let args = if operation == "repo.commit" {
            json!({"message":"fix"})
        } else if operation == orbit_contracts::proposal::DELIVER {
            json!({"message":"fix","branch":"orbit/12","base":"main","title":"fix"})
        } else {
            json!({"branch":"orbit/12"})
        };
        let p = GitProposal {
            version: 1,
            operation: operation.into(),
            connection_id: connection,
            repository: "acme/app".into(),
            base: "main".into(),
            branch: "orbit/12".into(),
            base_sha: "1".repeat(40),
            head: head.clone(),
            tree: tree.clone(),
            paths: vec!["README.md".into()],
            dispatched_at: record.started_at.unwrap(),
            arguments_hash: orbit_domain::canonical_checksum(&args),
            policy_hash: "0".repeat(64),
        };
        json!({"connector":"github","capability":operation,"connectionId":connection,"arguments":args,
            "argumentsTruncated":false,"proposal":p,"proposalDigest":p.digest()})
    };
    let expires = Some(now + chrono::Duration::minutes(5));
    let push = store
        .create_approval(org, id, action("repo.push"), expires)
        .await
        .unwrap();
    let (status, shown) = send(
        &app.router,
        get(&format!("/api/v1/approvals/{}/review", push.id)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(
        shown["sourceIssue"],
        json!({"repository":"acme/app","number":12})
    );
    assert_eq!(
        (
            shown["checks"]["policy"].as_str(),
            &shown["checks"]["applicable"]
        ),
        (Some("required"), &json!(true))
    );
    let items = shown["checks"]["items"].as_array().unwrap();
    let state = |i: usize| {
        (
            items[i]["check"].as_str().unwrap(),
            items[i]["state"].as_str().unwrap(),
            items[i]["commit"].as_str(),
        )
    };
    // Passed on exactly this commit; passed on an earlier commit; never reported.
    assert_eq!(state(0), ("node-test-v1", "passed", Some(head.as_str())));
    assert_eq!(
        state(1),
        ("cargo-test-v1", "other_revision", Some(earlier.as_str()))
    );
    assert_eq!(state(2), ("python-unittest-v1", "missing", None));
    assert_eq!(items[0]["command"], json!(["node", "--test"]));
    assert!(items[0]["finishedAt"].is_string() && items[2]["finishedAt"].is_null());
    // The policy hash above is not the run's: the request is shown as no longer current.
    assert!(shown["staleReason"].is_string(), "{shown}");

    // A commit does not exist until it is approved, so no check can vouch for it.
    let commit = store
        .create_approval(org, id, action("repo.commit"), expires)
        .await
        .unwrap();
    let (_, shown) = send(
        &app.router,
        get(&format!("/api/v1/approvals/{}/review", commit.id)),
    )
    .await;
    assert_eq!(
        (
            shown["reviewedKind"].as_str(),
            shown["reviewedObject"].as_str()
        ),
        (Some("tree"), Some(tree.as_str()))
    );
    assert_eq!(shown["checks"]["applicable"], false);
    assert_eq!(shown["checks"]["items"][0]["state"], "other_revision");
    // The starter is named only to people who may see the members.
    let owner = app
        .store
        .ensure_user(org, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    for (scopes, named) in [
        (
            vec!["agents:read", "executions:read", "approvals:decide"],
            false,
        ),
        (
            vec![
                "agents:read",
                "executions:read",
                "approvals:decide",
                "members:read",
            ],
            true,
        ),
    ] {
        let reader = token_with_scopes(store, org, owner.id, "reviewer", &scopes).await;
        let (status, seen) = send(
            &app.router,
            auth_get(&format!("/api/v1/approvals/{}/review", push.id), &reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{seen}");
        assert_eq!(!seen["requestedBy"].is_null(), named, "{seen}");
    }
    // Nor for a combined delivery: nothing of it is on the code host yet.
    let deliver = store
        .create_approval(org, id, action(orbit_contracts::proposal::DELIVER), expires)
        .await
        .unwrap();
    let (status, shown) = send(
        &app.router,
        get(&format!("/api/v1/approvals/{}/review", deliver.id)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["checks"]["applicable"], false, "{shown}");
}

#[tokio::test]
async fn worker_approvals_are_bound_to_the_execution_and_clamped() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let issued = orbit_security::issue_worker_token();
    let token_record = app
        .store
        .create_worker_token(
            app.org_id,
            None,
            "approvals-test",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let execution_a = new_execution(&app, app.agent_id).await;
    let zed = app
        .store
        .ensure_user(
            app.org_id,
            "worker-zed@test.local",
            "Zed",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let other_agent = create_demo_agent(&app.store, app.org_id, zed.id).await;
    let execution_b = new_execution(&app, other_agent).await;
    for execution_id in [execution_a, execution_b] {
        app.store
            .claim_execution(execution_id, "approvals-test-worker")
            .await
            .unwrap()
            .expect("execution is queued");
        app.store
            .bind_execution_worker_token(execution_id, token_record.id)
            .await
            .unwrap();
    }

    // u64::MAX must neither panic nor produce an absurd deadline.
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/approvals",
            &issued.token,
            Some(json!({
                "executionId": execution_a,
                "action": { "capability": "x" },
                "waitSeconds": u64::MAX
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let expires: chrono::DateTime<chrono::Utc> =
        body["expiresAt"].as_str().unwrap().parse().unwrap();
    assert!(
        expires <= chrono::Utc::now() + chrono::Duration::hours(24) + chrono::Duration::minutes(1)
    );
    let approval_id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();

    // Decide it so the wait returns immediately for the matching execution.
    app.store
        .decide_approval(app.org_id, approval_id, "approved", zed.id, None)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        worker_request(
            "GET",
            &format!(
                "/api/v1/worker/approvals/{approval_id}/wait?executionId={execution_a}&seconds=1"
            ),
            &issued.token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Another execution in the same org cannot read this approval's status.
    let (status, _) = send(
        &app.router,
        worker_request(
            "GET",
            &format!(
                "/api/v1/worker/approvals/{approval_id}/wait?executionId={execution_b}&seconds=1"
            ),
            &issued.token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Per-execution cap on pending approvals.
    for _ in 0..49 {
        app.store
            .create_approval(app.org_id, execution_b, json!({ "n": 1 }), None)
            .await
            .unwrap();
    }
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/approvals",
            &issued.token,
            Some(json!({ "executionId": execution_b, "action": {} })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/approvals",
            &issued.token,
            Some(json!({ "executionId": execution_b, "action": {} })),
        ),
    )
    .await;
    // 49 + 1 created above = 50 pending -> the next request is refused.
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
}

#[tokio::test]
async fn stop_during_inflight_tick_is_not_overwritten_by_launch() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let pool = raw_pool().await;
    let (runtime, agent_id, exec) = runtime_with_first_execution(&app).await;

    // Rewind to "tick claimed, execution created, runtime row not yet updated".
    sqlx::query("UPDATE agent_runtimes SET last_execution_id = NULL, next_run_at = now() - interval '1 second' WHERE id = $1")
        .bind(runtime.id)
        .execute(&pool)
        .await
        .unwrap();
    let claimed = app
        .store
        .claim_agent_runtime_tick(
            runtime.id,
            None,
            chrono::Utc::now() + chrono::Duration::seconds(5),
        )
        .await
        .unwrap()
        .expect("claimed");

    // Operator presses Stop while the tick is in flight.
    let stopping = app
        .store
        .request_agent_runtime_stop(runtime.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopping.status, "stopping");

    // The tick's final write must not revive the runtime, but must record the execution.
    let recorded = app
        .store
        .record_agent_runtime_launch(
            runtime.id,
            exec,
            true,
            chrono::Utc::now() + chrono::Duration::seconds(60),
        )
        .await
        .unwrap()
        .expect("launch is recorded for a stopping runtime");
    assert_eq!(recorded.status, "stopping");
    assert_eq!(recorded.last_execution_id, Some(exec));
    assert_eq!(
        recorded.next_run_at, claimed.next_run_at,
        "schedule untouched"
    );

    // The stopping branch cancels the raced execution, then finishes the stop.
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    assert_eq!(runtime_row(&app, agent_id).await.status, "stopping");
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    let row = runtime_row(&app, agent_id).await;
    assert_eq!(row.status, "stopped");
    assert!(row.stopped_at.is_some());
    let status: String = sqlx::query_scalar("SELECT status FROM executions WHERE id = $1")
        .bind(exec)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "cancelled");

    // No further executions, ever.
    make_runtime_due(&pool, runtime.id).await;
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    assert_eq!(runtime_row(&app, agent_id).await.status, "stopped");
    assert_eq!(execution_count(&pool, agent_id).await, 1);
}

/// Restart answers the failure that a tick has just seen, so that tick's write is refused.
#[tokio::test]
async fn a_restart_is_not_overwritten_by_the_tick_that_saw_the_failure() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let pool = raw_pool().await;
    let (runtime, agent_id, first) = runtime_with_first_execution(&app).await;
    fail_execution(&pool, first).await;
    app.store
        .restart_agent_runtime(runtime.id)
        .await
        .unwrap()
        .unwrap();
    let later = chrono::Utc::now() + chrono::Duration::seconds(300);
    assert!(app
        .store
        .record_agent_runtime_failure(runtime.id, true, first, 5, "boom", later)
        .await
        .unwrap()
        .is_none());
    let row = runtime_row(&app, agent_id).await;
    assert_eq!(
        (row.status.as_str(), row.consecutive_failures),
        ("running", 0)
    );
}

#[tokio::test]
async fn stop_during_inflight_tick_is_not_overwritten_by_backoff() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let pool = raw_pool().await;
    let (runtime, agent_id, first) = runtime_with_first_execution(&app).await;
    fail_execution(&pool, first).await;
    make_runtime_due(&pool, runtime.id).await;
    let claimed = app
        .store
        .claim_agent_runtime_tick(
            runtime.id,
            Some(first),
            chrono::Utc::now() + chrono::Duration::seconds(5),
        )
        .await
        .unwrap()
        .expect("claimed");

    app.store
        .request_agent_runtime_stop(runtime.id)
        .await
        .unwrap()
        .unwrap();

    // Failure accounting, plain backoff and the stop-at-limit write are all refused.
    let later = chrono::Utc::now() + chrono::Duration::seconds(300);
    assert!(app
        .store
        .record_agent_runtime_failure(runtime.id, false, first, 1, "boom", later)
        .await
        .unwrap()
        .is_none());
    assert!(app
        .store
        .record_agent_runtime_failure(runtime.id, true, first, 5, "boom", later)
        .await
        .unwrap()
        .is_none());
    assert!(app
        .store
        .advance_agent_runtime(runtime.id, Some("transient"), later)
        .await
        .unwrap()
        .is_none());
    assert!(app
        .store
        .halt_running_agent_runtime(runtime.id, "permanent")
        .await
        .unwrap()
        .is_none());

    let row = runtime_row(&app, agent_id).await;
    assert_eq!(row.status, "stopping");
    assert_eq!(row.consecutive_failures, 0);
    assert_eq!(row.next_run_at, claimed.next_run_at);

    // The last execution is terminal, so the next tick completes the stop.
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    assert_eq!(runtime_row(&app, agent_id).await.status, "stopped");
    assert_eq!(execution_count(&pool, agent_id).await, 1);
}

/// A 24/7 agent whose session is gone starts a new one, instead of asking for the lost
/// session until it is stopped.
#[tokio::test]
async fn a_runtime_whose_session_is_gone_starts_a_new_one() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let (_, agent_id, first) = runtime_with_first_execution(&app).await;
    let fail = |execution: Uuid, details: Value| {
        let app = &app;
        async move {
            let error = json!({ "kind": "execution_failed", "message": "no", "details": details });
            app.store
                .claim_execution(execution, "session-worker")
                .await
                .unwrap()
                .unwrap();
            app.store
                .finish_execution(
                    execution,
                    orbit_domain::ExecutionStatus::Failed,
                    None,
                    Some(&error),
                    None,
                    Some("session-1"),
                )
                .await
                .unwrap()
                .unwrap();
            // Once to count the failure, once to start the next run.
            for _ in 0..2 {
                sqlx::query("UPDATE agent_runtimes SET next_run_at = now() WHERE agent_id = $1")
                    .bind(agent_id)
                    .execute(app.store.pool())
                    .await
                    .unwrap();
                orbit_api::background::runtime_tick(&app.state)
                    .await
                    .unwrap();
            }
            let next = runtime_row(app, agent_id).await.last_execution_id.unwrap();
            assert_ne!(next, execution);
            app.store.get_execution(app.org_id, next).await.unwrap()
        }
    };
    // Any other failure goes on in the same session.
    let second = fail(first, json!({})).await;
    assert_eq!(second.session_ref.as_deref(), Some("session-1"));
    let third = fail(
        second.id,
        json!({ "code": orbit_contracts::SESSION_MISSING_CODE }),
    )
    .await;
    assert_eq!(third.session_ref, None);
    let events = app
        .store
        .list_execution_events(app.org_id, third.id, 0, 50)
        .await
        .unwrap();
    assert!(events
        .iter()
        .any(|event| event.message.contains("starts a new one")));
}

#[tokio::test]
async fn runtime_status_transitions_are_guarded() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let (runtime, agent_id, exec) = runtime_with_first_execution(&app).await;
    let soon = chrono::Utc::now() + chrono::Duration::seconds(60);

    // stopping -> stopped only from stopping.
    assert!(app
        .store
        .finish_agent_runtime_stop(runtime.id)
        .await
        .unwrap()
        .is_none());
    assert_eq!(runtime_row(&app, agent_id).await.status, "running");

    app.store
        .request_agent_runtime_stop(runtime.id)
        .await
        .unwrap()
        .unwrap();
    // Stop is idempotent while stopping.
    assert_eq!(
        app.store
            .request_agent_runtime_stop(runtime.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "stopping"
    );
    app.store
        .finish_agent_runtime_stop(runtime.id)
        .await
        .unwrap()
        .unwrap();

    // Once stopped nothing moves it: no restart, no schedule, no launch, no second stop.
    assert!(app
        .store
        .record_agent_runtime_launch(runtime.id, exec, true, soon)
        .await
        .unwrap()
        .is_none());
    assert!(app
        .store
        .advance_agent_runtime(runtime.id, None, soon)
        .await
        .unwrap()
        .is_none());
    assert!(app
        .store
        .halt_agent_runtime(runtime.id, "x")
        .await
        .unwrap()
        .is_none());
    assert!(app
        .store
        .request_agent_runtime_stop(runtime.id)
        .await
        .unwrap()
        .is_none());
    assert_eq!(runtime_row(&app, agent_id).await.status, "stopped");
}

#[tokio::test]
async fn worker_context_withholds_credential_from_unauthorized_principal() {
    let Some(f) = provider_fixture().await else {
        return;
    };
    let issued = orbit_security::issue_worker_token();
    let token = f
        .app
        .store
        .create_worker_token(
            f.app.org_id,
            None,
            "provider-test",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let context_path = |id: Uuid| format!("/api/v1/worker/executions/{id}/context");

    for management in ["harness", "platform"] {
        let definition: orbit_domain::AgentDefinition =
            serde_json::from_value(provider_definition(management, &f.provider_name)).unwrap();
        // Agent owned by the victim, so only the requester differs between the cases.
        let (agent, _) = f
            .app
            .store
            .create_agent(f.app.org_id, Some(f.owner.id), &definition)
            .await
            .unwrap();

        // Allowed: requested by the provider owner. Credential present.
        let allowed = queued_execution(&f, agent.id, Some(f.owner.id), json!({}), token.id).await;
        let (status, body) = send(
            &f.app.router,
            worker_request("GET", &context_path(allowed), &issued.token, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{management}: {body}");
        assert_eq!(
            body["model"]["credential"]["value"], "sk-victim-secret",
            "{management}"
        );

        // Denied: requested by an operator who cannot view the provider.
        let denied = queued_execution(&f, agent.id, Some(f.operator.id), json!({}), token.id).await;
        let (status, body) = send(
            &f.app.router,
            worker_request("GET", &context_path(denied), &issued.token, None),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{management}: {body}");
        assert!(!body.to_string().contains("sk-victim-secret"));
    }

    // Subagent model: the lead agent is harmless, the team subagent names the provider.
    let sub_definition: orbit_domain::AgentDefinition =
        serde_json::from_value(provider_definition("harness", &f.provider_name)).unwrap();
    let (sub_agent, _) = f
        .app
        .store
        .create_agent(f.app.org_id, Some(f.owner.id), &sub_definition)
        .await
        .unwrap();
    let input = json!({ "team": { "subagents": [{ "agentId": sub_agent.id, "name": "sub" }] } });
    let denied = queued_execution(
        &f,
        f.app.agent_id,
        Some(f.operator.id),
        input.clone(),
        token.id,
    )
    .await;
    let (status, body) = send(
        &f.app.router,
        worker_request("GET", &context_path(denied), &issued.token, None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(!body.to_string().contains("sk-victim-secret"));
    let allowed = queued_execution(&f, f.app.agent_id, Some(f.owner.id), input, token.id).await;
    let (status, body) = send(
        &f.app.router,
        worker_request("GET", &context_path(allowed), &issued.token, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["subagentModels"][0]["model"]["credential"]["value"],
        "sk-victim-secret"
    );
    // The stored input carries no prompt (#429); the worker context adds the current one.
    assert_eq!(
        body["execution"]["input"]["team"]["subagents"][0]["instructions"],
        sub_definition.spec.instructions.system.as_str()
    );
}

#[tokio::test]
async fn team_run_auto_approve_requires_approvals_decide() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let operator = app
        .store
        .ensure_user(app.org_id, "op194@test.local", "Op", UserRole::Operator)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, operator.id, "op194").await;
    // The permission check runs before any team lookup, so the team id need not exist.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/runs", Uuid::now_v7()),
            &token,
            json!({ "task": "x", "autoApprove": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("approvals:decide"));
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/runs", Uuid::now_v7()),
            &token,
            json!({ "task": "x" }),
        ),
    )
    .await;
    assert_ne!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn rerun_strips_approval_override_without_approvals_decide() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let operator = app
        .store
        .ensure_user(app.org_id, "rr194@test.local", "Op", UserRole::Operator)
        .await
        .unwrap();
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(operator.id), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    let agent_id = agent.id;
    app.store
        .set_resource_visibility(app.org_id, "agents", agent_id, "org", None)
        .await
        .unwrap();
    let original = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "t", "approvalOverride": "auto", "autonomyOverride": 4 }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(operator.id),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    app.store
        .claim_execution(original.id, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(original.id, Some("s"))
        .await
        .unwrap();
    app.store
        .finish_execution(
            original.id,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({})),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    let op_token = token_for(&app.store, app.org_id, operator.id, "rr194").await;
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/executions/{}/rerun", original.id),
            &op_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert!(body["input"].get("approvalOverride").is_none());
    assert!(body["input"].get("autonomyOverride").is_none());
    assert_eq!(body["input"]["rerunOf"], original.id.to_string());

    // Free the agent's single concurrency slot before the second rerun.
    let first = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    app.store
        .claim_execution(first, "test-worker")
        .await
        .unwrap();
    app.store.mark_execution_running(first, None).await.unwrap();
    app.store
        .finish_execution(
            first,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({})),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    // The owner holds approvals:decide: the override is kept, the legacy numeric one is not.
    let owner_token = token_for(&app.store, app.org_id, owner.id, "rr194-owner").await;
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/executions/{}/rerun", original.id),
            &owner_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["input"]["approvalOverride"], "auto");
    assert!(body["input"].get("autonomyOverride").is_none());
}

/// #431: a direct run whose worker launch fails is ended before the error is returned,
/// with its steps closed, so a retry does not leave a second run behind.
#[tokio::test]
async fn failed_launch_of_a_direct_run_ends_the_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "autoLaunch": true, "workerProfileId": Uuid::now_v7() }),
    )
    .await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/runs"),
            json!({ "task": "launch fails" }),
        ),
    )
    .await;
    assert!(!status.is_success(), "{status} {body}");
    let runs =
        sqlx::query_as::<_, (Uuid, String)>("SELECT id, status FROM team_runs WHERE team_id = $1")
            .bind(team)
            .fetch_all(&raw_pool().await)
            .await
            .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].1, "failed");
    let steps = app.store.list_team_steps(runs[0].0).await.unwrap();
    assert!(steps.iter().all(|step| step.status != "running"));
}

#[tokio::test]
async fn failed_launch_leaves_no_running_orphan() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // auto_launch with a worker profile that does not exist: launch fails after the run
    // and its step/execution were created.
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "autoLaunch": true, "workerProfileId": Uuid::now_v7() }),
    )
    .await;
    let item = queue_item(&app, team, "gh#2", 3).await;
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/run"),
            json!({}),
        ),
    )
    .await;
    assert!(!status.is_success(), "{status}");
    let stored = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(stored.status, "failed");
    assert!(stored.team_run_id.is_none());
    assert!(stored.error.is_some());
    let running: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM team_runs WHERE team_id = $1 AND status = 'running'",
    )
    .bind(team)
    .fetch_one(&raw_pool().await)
    .await
    .unwrap();
    assert_eq!(running, 0);
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM executions e JOIN team_runs r ON r.id = e.team_run_id
         WHERE r.team_id = $1
           AND e.status NOT IN ('cancelled','failed','succeeded','timed_out','rejected')",
    )
    .bind(team)
    .fetch_one(&raw_pool().await)
    .await
    .unwrap();
    assert_eq!(live, 0, "no executable orphan execution");
    // The failed item is retryable.
    assert!(app
        .store
        .claim_team_queue_item(app.org_id, item)
        .await
        .unwrap()
        .is_some());
}

/// #306: unknown event and memory kinds are validation errors, not database errors.
#[tokio::test]
async fn dispatch_manifests_pin_skills_and_policy_without_private_content() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let user = owner_user(&app).await;
    let skill = store
        .create_skill(
            org,
            "pinned",
            "Pinned",
            "",
            "sentinel-skill",
            &json!({"note":"sentinel-file"}),
        )
        .await
        .unwrap();
    let mut def = definition();
    def["metadata"]["name"] = json!("History");
    def["spec"]["instructions"]["system"] = json!("sentinel-prompt");
    def["spec"]["skills"] = json!(["pinned"]);
    def["spec"]["resources"]["maxConcurrentExecutions"] = json!(2);
    let (agent, version) = store
        .create_agent(org, Some(user.id), &serde_json::from_value(def).unwrap())
        .await
        .unwrap();
    let token = worker_token(store, org, "manifest-worker").await;
    let mut records = Vec::new();
    for index in 0..2 {
        if index == 1 {
            store
                .update_skill(org, skill.id, None, None, Some("sentinel-new"), None)
                .await
                .unwrap();
            store
                .create_tool_policy(
                    org,
                    None,
                    Some(agent.id),
                    "sentinel-rule",
                    1,
                    true,
                    "deny",
                    &json!({"tool":"github_*"}),
                    Some("sentinel-reason"),
                    None,
                )
                .await
                .unwrap();
        }
        let id = new_execution(&app, agent.id).await;
        assert_eq!(claim_as(&app, &token, "manifest-worker").await, Some(id));
        let path = format!("/api/v1/executions/{id}/manifests");
        let (status, result) = send(&app.router, get(&path)).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result[0]["manifest"]["agentVersionId"], json!(version.id));
        assert!(!result.to_string().contains("sentinel"));
        records.push((id, result));
    }
    let (id, original) = &records[0];
    let latest = &records[1].1;
    for field in ["policySha256", "skills"] {
        assert_ne!(original[0]["manifest"][field], latest[0]["manifest"][field]);
    }
    assert_eq!(original[0]["manifest"]["skills"][0]["version"], 1);
    assert_eq!(latest[0]["manifest"]["skills"][0]["version"], 2);
    let (status, _) = send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{id}/context"),
            &token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        send(
            &app.router,
            get(&format!("/api/v1/executions/{id}/manifests"))
        )
        .await
        .1,
        *original
    );
    let stored: String =
        sqlx::query_scalar("SELECT manifest::text FROM dispatch_manifests WHERE execution_id=$1")
            .bind(id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(!stored.contains("sentinel"));
}

#[tokio::test]
async fn worker_event_and_memory_kinds_are_validated() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "worker-kinds").await;
    queue_execution(&app, "kinds").await;
    let claimed = claim_as(&app, &token, "worker-kinds")
        .await
        .expect("claimed");
    let events = format!("/api/v1/worker/executions/{claimed}/events");
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &events,
            &token,
            Some(json!({ "kind": "worker_oom", "level": "error", "message": "x" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &events,
            &token,
            Some(json!({ "kind": "error", "level": "error", "message": "x", "data": { "code": "worker_oom" } })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/memory/store",
            &token,
            Some(json!({ "executionId": claimed, "kind": "long_term", "content": "x" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

/// #306: generating bootstrap output must not revoke the tokens of running workers, is a
/// POST (a GET must not change state), and a live launch cannot be deleted.
#[tokio::test]
async fn bootstrap_keeps_existing_worker_tokens_and_live_launches_are_kept() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(app) = test_app(true).await else {
        return;
    };
    let profile = d2_profile(&app, &format!("bootstrap-{}", Uuid::now_v7())).await;
    let issued = orbit_security::issue_worker_token();
    let launched = app
        .store
        .create_worker_token(
            app.org_id,
            Some(profile),
            "launch:running",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let path = format!("/api/v1/worker-profiles/{profile}/bootstrap");
    for _ in 0..2 {
        let (status, body) = send(&app.router, post(&path, json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let tokens = app
        .store
        .list_worker_tokens(app.org_id, true)
        .await
        .unwrap();
    let profile_tokens: Vec<_> = tokens
        .iter()
        .filter(|token| token.profile_id == Some(profile))
        .collect();
    assert_eq!(
        profile_tokens.len(),
        3,
        "one launch token plus one per generation"
    );
    assert!(
        profile_tokens
            .iter()
            .all(|token| token.revoked_at.is_none()),
        "bootstrap output must not revoke other tokens"
    );
    assert!(profile_tokens.iter().any(|token| token.id == launched.id));
    let (status, _) = send(&app.router, get(&path)).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    let launch = app
        .store
        .create_worker_launch(
            app.org_id,
            profile,
            "orbit-worker-live",
            "docker",
            "orbit-worker:test",
            Some(launched.id),
            None,
            false,
        )
        .await
        .unwrap();
    let delete = |id: Uuid| {
        Request::builder()
            .method("DELETE")
            .uri(format!("/api/v1/worker-launches/{id}"))
            .body(Body::empty())
            .unwrap()
    };
    let (status, body) = send(&app.router, delete(launch.id)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    sqlx::query("UPDATE worker_launches SET status = 'stopped' WHERE id = $1")
        .bind(launch.id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let (status, body) = send(&app.router, delete(launch.id)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

#[tokio::test]
async fn worker_cannot_act_on_execution_claimed_by_another_worker() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token_a = worker_token(&app.store, app.org_id, "worker-a").await;
    let token_b = worker_token(&app.store, app.org_id, "worker-b").await;
    let queued = queue_execution(&app, "bound execution").await;

    // Unclaimed executions are not reachable through the worker surface.
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{queued}/events"),
            &token_a,
            Some(json!({ "kind": "log", "level": "info", "message": "early" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let claimed = claim_as(&app, &token_a, "worker-a").await.expect("claimed");
    assert_eq!(claimed, queued);

    let base = format!("/api/v1/worker/executions/{claimed}");
    // Worker B is rejected on every execution-scoped endpoint, with the error envelope.
    let attempts = [
        ("GET", format!("{base}/context"), None),
        ("GET", format!("{base}/cancel"), None),
        (
            "POST",
            format!("{base}/running"),
            Some(json!({ "sessionRef": "s" })),
        ),
        (
            "POST",
            format!("{base}/events"),
            Some(json!({ "kind": "log", "level": "info", "message": "forged" })),
        ),
        (
            "POST",
            format!("{base}/complete"),
            Some(json!({ "status": "succeeded", "output": { "forged": true } })),
        ),
        (
            "POST",
            "/api/v1/worker/approvals".to_string(),
            Some(json!({ "executionId": claimed, "action": { "a": 1 } })),
        ),
        (
            "POST",
            "/api/v1/worker/audit".to_string(),
            Some(json!({ "executionId": claimed, "action": "x" })),
        ),
    ];
    for (method, path, body) in attempts {
        let (status, body) = send(&app.router, worker_request(method, &path, &token_b, body)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        assert!(body["error"]["code"].is_string(), "{path}: {body}");
    }
    let untouched = app.store.get_execution(app.org_id, claimed).await.unwrap();
    assert_eq!(untouched.status, "dispatched");
    assert!(untouched.output.is_none());

    // The claiming worker still drives its execution end to end, starting with the
    // one-query cancel poll (#447).
    let (status, body) = send(
        &app.router,
        worker_request("GET", &format!("{base}/cancel"), &token_a, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["cancelRequested"], json!(false));
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("{base}/running"),
            &token_a,
            Some(json!({ "sessionRef": "s" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("{base}/events"),
            &token_a,
            Some(json!({ "kind": "log", "level": "info", "message": "ok" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("{base}/complete"),
            &token_a,
            Some(json!({ "status": "succeeded", "output": { "ok": true } })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["updated"], true);
}

/// #447: every worker request authenticates against the token row, but `last_used_at`
/// must be written at most once a minute. `xmin` changes only when that row is updated,
/// so it detects any extra write after the first one.
#[tokio::test]
async fn worker_requests_touch_token_row_at_most_once_a_minute() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            None,
            "throttle-test",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    assert!(token.last_used_at.is_none());

    async fn row_version(store: &Store, id: Uuid) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT xmin::text::bigint FROM worker_tokens WHERE id = $1")
            .bind(id)
            .fetch_one(store.pool())
            .await
            .unwrap()
    }

    let (status, body) = send(
        &app.router,
        worker_request("GET", "/api/v1/worker/session", &issued.token, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The touch is spawned, so wait until it is visible before taking the baseline.
    let mut touched = false;
    for _ in 0..40 {
        touched = app
            .store
            .find_worker_token_by_hash(&issued.hash)
            .await
            .unwrap()
            .unwrap()
            .last_used_at
            .is_some();
        if touched {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(touched, "worker token was never touched");
    let baseline = row_version(&app.store, token.id).await;

    for _ in 0..49 {
        let (status, body) = send(
            &app.router,
            worker_request("GET", "/api/v1/worker/session", &issued.token, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    // Any touches spawned by stale reads before the first commit have settled by now;
    // a losing conditional UPDATE does not create a new row version.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let after = row_version(&app.store, token.id).await;
    assert_eq!(
        after, baseline,
        "worker requests rewrote last_used_at in the same minute"
    );
}

#[tokio::test]
async fn illegal_status_transitions_are_rejected() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // queued -> succeeded is refused by the store.
    let queued = queue_execution(&app, "illegal transition").await;
    let result = app
        .store
        .finish_execution(
            queued,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({ "forged": true })),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert!(result.is_none());
    let current = app.store.get_execution(app.org_id, queued).await.unwrap();
    assert_eq!(current.status, "queued");
    assert!(current.output.is_none());

    // Cancellation from queued is still allowed (and frees the agent's concurrency slot).
    let cancelled = app
        .store
        .request_execution_cancel(app.org_id, queued)
        .await
        .unwrap();
    assert_eq!(cancelled.status, "cancelled");

    // dispatched -> succeeded (skipping `running`) is refused through the API too.
    queue_execution(&app, "dispatched transition").await;
    let token = worker_token(&app.store, app.org_id, "worker-t").await;
    let claimed = claim_as(&app, &token, "worker-t").await.unwrap();
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{claimed}/complete"),
            &token,
            Some(json!({ "status": "succeeded", "output": { "x": 1 } })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["updated"], false);
    let current = app.store.get_execution(app.org_id, claimed).await.unwrap();
    assert_eq!(current.status, "dispatched");
}

#[tokio::test]
async fn worker_memory_requires_a_bound_execution_and_uses_its_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token_a = worker_token(&app.store, app.org_id, "mem-a").await;
    let token_b = worker_token(&app.store, app.org_id, "mem-b").await;
    let execution = queue_execution(&app, "memory").await;
    claim_as(&app, &token_a, "mem-a").await.expect("claimed");
    let owner = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let other_agent = create_demo_agent(&app.store, app.org_id, owner).await;

    // execution_id is mandatory.
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/memory/store",
            &token_a,
            Some(json!({ "agentId": other_agent, "kind": "short_term", "content": "x" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Another worker cannot use the execution to reach the agent's memory.
    for path in ["list", "store"] {
        let (status, _) = send(
            &app.router,
            worker_request(
                "POST",
                &format!("/api/v1/worker/memory/{path}"),
                &token_b,
                Some(json!({ "executionId": execution, "kind": "k", "content": "x" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }

    // A caller-supplied agent id that differs from the execution's agent is refused.
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/memory/store",
            &token_a,
            Some(json!({
                "executionId": execution,
                "agentId": other_agent,
                "kind": "short_term",
                "content": "poison"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(app
        .store
        .list_memory(app.org_id, other_agent, None, 20)
        .await
        .unwrap()
        .is_empty());

    // Without agentId the entry lands on the execution's own agent.
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/memory/store",
            &token_a,
            Some(json!({ "executionId": execution, "kind": "short_term", "content": "mine" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, listed) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/memory/list",
            &token_a,
            Some(json!({ "executionId": execution })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed[0]["content"], "mine");

    // Oversize content is rejected with a 413 envelope.
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/memory/store",
            &token_a,
            Some(json!({
                "executionId": execution,
                "kind": "short_term",
                "content": "x".repeat(64 * 1024 + 1)
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body["error"]["code"], "payload_too_large");
}

/// #989: a queued run's page says "busy" only for a worker whose slots are all in use.
#[tokio::test]
async fn the_worker_list_says_how_many_more_runs_a_worker_takes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "hb-slots").await;
    let worker_id = format!("slots-worker-{}", Uuid::now_v7());
    let listed = || async {
        let (status, body) = send(&app.router, get("/api/v1/workers")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|worker| worker["workerId"] == worker_id)
            .cloned()
    };
    let beat = |concurrency: Value| {
        let mut body = json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "local" });
        if !concurrency.is_null() {
            body["concurrency"] = concurrency;
        }
        send(
            &app.router,
            worker_request("POST", "/api/v1/worker/heartbeat", &token, Some(body)),
        )
    };
    let free = |worker: Option<Value>| worker.expect("listed")["freeSlots"].clone();

    assert!(listed().await.is_none(), "no worker yet");
    assert_eq!(beat(json!(2)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(free(listed().await), 2);

    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let mut held = Vec::new();
    for left in [1, 0] {
        let run = start_run(&app, team).await;
        let step = app.store.current_team_step(run).await.unwrap().unwrap();
        let execution = step.execution_id.unwrap();
        app.store
            .claim_execution(execution, &worker_id)
            .await
            .unwrap();
        held.push(execution);
        assert_eq!(free(listed().await), left);
    }
    // A lower limit than the runs it holds is a full worker, not a negative one.
    assert_eq!(beat(json!(1)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(free(listed().await), 0);
    assert_eq!(beat(json!(2)).await.0, StatusCode::NO_CONTENT);
    app.store
        .finish_execution(
            held[0],
            orbit_domain::ExecutionStatus::Failed,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(free(listed().await), 1);

    // An older worker says nothing, and a limit of none is no limit it reported.
    for unknown in [Value::Null, json!(0)] {
        assert_eq!(beat(unknown).await.0, StatusCode::NO_CONTENT);
        assert_eq!(free(listed().await), Value::Null);
    }
}

/// #989: a worker keeps a run "running" while it waits for a person, so the team run, its
/// step and the approval have to say who is waited for and point at each other.
#[tokio::test]
async fn a_team_run_says_which_step_waits_for_approval() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id, app.agent_id], json!({})).await;
    let run = start_run(&app, team).await;
    let detail = || async {
        let (status, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    };
    let in_list = || async {
        let uri = format!("/api/v1/team-runs?teamId={team}");
        let (status, body) = send(&app.router, get(&uri)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["items"][0].clone()
    };
    let before = detail().await;
    assert_eq!(
        before["steps"][0]["executionStartedAt"],
        Value::Null,
        "{before}"
    );
    assert_eq!(before["run"]["waitingForApproval"], false, "{before}");

    let step = app.store.current_team_step(run).await.unwrap().unwrap();
    let execution = step.execution_id.unwrap();
    app.store
        .claim_execution(execution, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(execution, None)
        .await
        .unwrap();
    let approval = app
        .store
        .create_approval(
            app.org_id,
            execution,
            json!({ "connector": "github", "capability": "issues.comment", "effect": "write" }),
            Some(Utc::now() + Duration::seconds(600)),
        )
        .await
        .unwrap();

    let waiting = detail().await;
    assert_eq!(waiting["run"]["status"], "running", "{waiting}");
    assert_eq!(waiting["run"]["waitingForApproval"], true, "{waiting}");
    assert_eq!(waiting["steps"][0]["waitingForApproval"], true, "{waiting}");
    assert!(
        waiting["steps"][0]["executionStartedAt"].is_string(),
        "{waiting}"
    );
    assert_eq!(in_list().await["waitingForApproval"], true);
    let (_, approvals) = send(&app.router, get("/api/v1/approvals?status=pending")).await;
    let card = approvals["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == approval.id.to_string())
        .expect("listed");
    assert_eq!(card["teamRunId"], run.to_string(), "{card}");

    let approve = format!("/api/v1/approvals/{}/approve", approval.id);
    let (status, body) = send(&app.router, post(&approve, json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let after = detail().await;
    assert_eq!(after["run"]["waitingForApproval"], false, "{after}");
    assert_eq!(after["steps"][0]["waitingForApproval"], false, "{after}");
    assert_eq!(in_list().await["waitingForApproval"], false);
}

#[tokio::test]
async fn worker_heartbeat_reports_tools_and_the_list_shows_them_sanitized() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "hb-tools").await;
    let worker_id = format!("tools-worker-{}", Uuid::now_v7());
    let beat = json!({
        "workerId": worker_id,
        "harnesses": ["mock"],
        "target": "docker",
        "tools": [
            { "slug": "kubectl", "version": "1.31.0" },
            { "slug": "jq" },
            { "slug": "kubectl", "version": "9.9.9" },
            { "slug": "Not A Slug", "version": "1.0" },
            { "slug": "rg", "version": "$(id)" }
        ]
    });
    let (status, _) = send(
        &app.router,
        worker_request("POST", "/api/v1/worker/heartbeat", &token, Some(beat)),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = send(&app.router, get("/api/v1/workers")).await;
    assert_eq!(status, StatusCode::OK);
    let worker = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|worker| worker["workerId"] == worker_id)
        .expect("listed");
    assert_eq!(
        worker["tools"],
        json!([
            { "slug": "kubectl", "version": "1.31.0" },
            { "slug": "jq" },
            { "slug": "rg" }
        ])
    );

    // A worker that predates tool reporting sends no `tools`: the list is empty, not missing.
    let legacy = json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "docker" });
    let (status, _) = send(
        &app.router,
        worker_request("POST", "/api/v1/worker/heartbeat", &token, Some(legacy)),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = send(&app.router, get("/api/v1/workers")).await;
    let worker = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|worker| worker["workerId"] == worker_id)
        .expect("listed");
    assert_eq!(worker["tools"], json!([]));
}

#[tokio::test]
async fn worker_offline_and_heartbeat_are_owner_scoped() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token_a = worker_token(&app.store, app.org_id, "hb-a").await;
    let token_b = worker_token(&app.store, app.org_id, "hb-b").await;
    let worker_id = format!("hb-worker-{}", Uuid::now_v7());
    let beat = json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "local" });
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/heartbeat",
            &token_a,
            Some(beat.clone()),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Another token can neither take over nor delete the record.
    let (status, _) = send(
        &app.router,
        worker_request("POST", "/api/v1/worker/heartbeat", &token_b, Some(beat)),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(
        &app.router,
        worker_request(
            "DELETE",
            &format!("/api/v1/worker/heartbeat/{worker_id}"),
            &token_b,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let listed = app.store.list_worker_heartbeats(app.org_id).await.unwrap();
    assert!(listed.iter().any(|w| w.worker_id == worker_id));
    assert!(app
        .store
        .list_worker_heartbeats(Uuid::now_v7())
        .await
        .unwrap()
        .is_empty());

    let (status, _) = send(
        &app.router,
        worker_request(
            "DELETE",
            &format!("/api/v1/worker/heartbeat/{worker_id}"),
            &token_a,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn heartbeat_with_new_boot_fails_previous_boot_team_execution() {
    let Some(app) = test_app_with_license(true, Some(licensed(&["teams"], json!({})))).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "boot-worker").await;
    let worker_id = format!("boot-worker-{}", Uuid::now_v7());
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    // maxAttempts > 1: the platform-ended run must still close the item without retrying.
    let item = queue_item(&app, team, "gh#boot", 3).await;
    app.store
        .claim_team_queue_item(app.org_id, item)
        .await
        .unwrap()
        .unwrap();
    let run_id = start_run(&app, team).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert!(app
        .store
        .attach_team_run_to_queue_item(app.org_id, item, run.id)
        .await
        .unwrap());
    let step = app.store.current_team_step(run.id).await.unwrap().unwrap();
    let execution_id = step.execution_id.unwrap();
    assert_eq!(claim_as(&app, &token, &worker_id).await, Some(execution_id));
    app.store
        .mark_execution_running(execution_id, None)
        .await
        .unwrap();

    let first = json!({
        "workerId": worker_id,
        "harnesses": ["mock"],
        "target": "local",
        "bootId": Uuid::now_v7(),
        "startedAt": Utc::now() - Duration::seconds(30),
        "activeExecutionIds": [execution_id],
    });
    let (status, body) = send(
        &app.router,
        worker_request("POST", "/api/v1/worker/heartbeat", &token, Some(first)),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/heartbeat",
            &token,
            Some(json!({
                "workerId": worker_id,
                "harnesses": ["mock"],
                "target": "local",
                "bootId": Uuid::now_v7(),
                "startedAt": Utc::now(),
                "activeExecutionIds": [],
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let execution = app
        .store
        .get_execution(app.org_id, execution_id)
        .await
        .unwrap();
    assert_eq!(execution.status, "failed");
    assert_eq!(execution.error.as_ref().unwrap()["code"], "worker_lost");
    let step = app.store.current_team_step(run.id).await.unwrap().unwrap();
    assert_eq!(step.status, "failed");
    let run = app.store.get_team_run(app.org_id, run.id).await.unwrap();
    assert_eq!(run.status, "failed");
    reconcile_own_outcomes(&app).await.unwrap();
    let queue = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(queue.status, "failed");
    assert_eq!(queue.error.as_deref(), run.error.as_deref());
}

/// A worker repeats `complete` when the answer was lost, and stores the run's memory only
/// when it hears that its result was taken. Another result for an ended run is still refused.
#[tokio::test]
async fn a_repeated_completion_is_answered_like_the_first() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "repeats").await;
    let execution = queue_execution(&app, "repeat the report").await;
    assert_eq!(
        claim_as(&app, &token, &format!("repeats-{}", Uuid::now_v7())).await,
        Some(execution)
    );
    app.store
        .mark_execution_running(execution, None)
        .await
        .unwrap();
    let done = json!({ "status": "succeeded", "output": { "text": "done", "score": 1.5 } });
    let failed = json!({ "status": "failed", "error": { "message": "worker shutdown" } });
    let other = json!({ "status": "succeeded", "output": { "text": "something else" } });
    for (body, taken) in [
        (&done, true),
        (&done, true),
        (&other, false),
        (&failed, false),
    ] {
        let (status, answer) = send(
            &app.router,
            worker_request(
                "POST",
                &format!("/api/v1/worker/executions/{execution}/complete"),
                &token,
                Some(body.clone()),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["updated"], taken, "{body}");
    }
    let run = app
        .store
        .get_execution(app.org_id, execution)
        .await
        .unwrap();
    assert_eq!((run.status.as_str(), run.error), ("succeeded", None));
}

/// The repeat may arrive while the first report is still being stored.
#[tokio::test]
async fn a_repeat_that_overtakes_the_first_completion_is_confirmed_too() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "overlaps").await;
    let execution = queue_execution(&app, "report twice at once").await;
    assert_eq!(
        claim_as(&app, &token, &format!("overlaps-{}", Uuid::now_v7())).await,
        Some(execution)
    );
    app.store
        .mark_execution_running(execution, None)
        .await
        .unwrap();
    let mut first = app.store.pool().begin().await.unwrap();
    sqlx::query(
        "UPDATE executions SET status = 'succeeded', output = $2, finished_at = now() WHERE id = $1",
    )
    .bind(execution)
    .bind(json!({ "text": "done" }))
    .execute(&mut *first)
    .await
    .unwrap();
    let router = app.router.clone();
    let repeat = tokio::spawn(async move {
        let body = json!({ "status": "succeeded", "output": { "text": "done" } });
        send(
            &router,
            worker_request(
                "POST",
                &format!("/api/v1/worker/executions/{execution}/complete"),
                &token,
                Some(body),
            ),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!repeat.is_finished(), "the repeat waits for the first");
    first.commit().await.unwrap();
    let (status, answer) = repeat.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["updated"], true, "{answer}");
}

/// A worker that restarts before its next heartbeat never listed the run it just took. The
/// claim says which process took it, so the run ends at once instead of at its timeout.
#[tokio::test]
async fn a_restart_right_after_a_claim_ends_the_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "quick-restart").await;
    let worker_id = format!("quick-restart-{}", Uuid::now_v7());
    let execution = queue_execution(&app, "quick restart").await;
    let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
    let started = Utc::now() - Duration::seconds(30);
    let call = |path: &'static str, boot: Uuid, started: chrono::DateTime<Utc>| {
        let body = json!({
            "workerId": worker_id, "harnesses": ["mock"], "target": "local",
            "guarantees": current_guarantees(), "bootId": boot, "startedAt": started,
        });
        send(
            &app.router,
            worker_request("POST", path, &token, Some(body)),
        )
    };
    let (status, _) = call("/api/v1/worker/heartbeat", first, started).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, claimed) = call("/api/v1/worker/claim", first, started).await;
    assert_eq!(
        claimed["execution"]["execution"]["id"],
        json!(execution),
        "{claimed}"
    );
    app.store
        .mark_execution_running(execution, None)
        .await
        .unwrap();

    let (status, _) = call("/api/v1/worker/heartbeat", second, Utc::now()).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let run = app
        .store
        .get_execution(app.org_id, execution)
        .await
        .unwrap();
    assert_eq!(run.status, "failed");
    assert_eq!(run.error.unwrap()["code"], "worker_lost");
}

#[tokio::test]
async fn startup_reconciliation_reaps_expired_leases_but_not_live_ones() {
    let Some(app) = test_app_with_license(true, Some(licensed(&[], json!({})))).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "lease-worker").await;
    let worker_id = format!("lease-worker-{}", Uuid::now_v7());
    // The demo agent allows one active execution, so use a second agent for the live one.
    let second_agent = create_demo_agent(
        &app.store,
        app.org_id,
        app.state.dev_identity.as_ref().unwrap().user_id,
    )
    .await;
    let stale = queue_execution(&app, "lease-stale").await;
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{second_agent}/executions"),
            "test-token",
            json!({ "task": "lease-live" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let live = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let claimed = vec![
        claim_as(&app, &token, &worker_id).await.unwrap(),
        claim_as(&app, &token, &worker_id).await.unwrap(),
    ];
    assert!(claimed.contains(&stale) && claimed.contains(&live));
    for execution_id in &claimed {
        app.store
            .mark_execution_running(*execution_id, None)
            .await
            .unwrap();
    }
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/heartbeat",
            &token,
            Some(json!({
                "workerId": worker_id,
                "harnesses": ["mock"],
                "target": "local",
                "bootId": Uuid::now_v7(),
                "startedAt": Utc::now(),
                "activeExecutionIds": claimed,
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    // The worker is alive and its heartbeat is fresh; only this execution stopped
    // reporting. Its lease expired well beyond the stale threshold.
    sqlx::query(
        "UPDATE executions
         SET last_execution_heartbeat_at = now() - interval '2 minutes',
             execution_lease_until = now() - interval '2 minutes'
         WHERE id = $1",
    )
    .bind(stale)
    .execute(&raw_pool().await)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE executions
         SET last_execution_heartbeat_at = now(),
             execution_lease_until = now() + interval '90 seconds'
         WHERE id = $1",
    )
    .bind(live)
    .execute(&raw_pool().await)
    .await
    .unwrap();

    orbit_api::background::reconcile_startup(&app.state).await;

    let stale = app.store.get_execution(app.org_id, stale).await.unwrap();
    assert_eq!(stale.status, "failed");
    assert_eq!(
        stale.error.as_ref().unwrap()["code"],
        "harness_unresponsive"
    );
    let live = app.store.get_execution(app.org_id, live).await.unwrap();
    assert_eq!(live.status, "running");
    assert!(live.error.is_none());
}

/// While the API was away no worker could report, so an old heartbeat at start-up does not
/// say that the worker is gone. The regular pass decides once the workers had time to.
#[tokio::test]
async fn startup_reconciliation_gives_workers_time_to_report_again() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "outage-worker").await;
    let worker_id = format!("outage-worker-{}", Uuid::now_v7());
    let execution = queue_execution(&app, "outage").await;
    assert_eq!(claim_as(&app, &token, &worker_id).await, Some(execution));
    app.store
        .mark_execution_running(execution, None)
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/heartbeat",
            &token,
            Some(json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "local" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let pool = raw_pool().await;
    sqlx::query("UPDATE worker_heartbeats SET last_heartbeat_at = now() - interval '120 seconds' WHERE worker_id = $1")
        .bind(&worker_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE executions SET started_at = now() - interval '300 seconds' WHERE id = $1")
        .bind(execution)
        .execute(&pool)
        .await
        .unwrap();

    orbit_api::background::reconcile_startup(&app.state).await;
    let run = app
        .store
        .get_execution(app.org_id, execution)
        .await
        .unwrap();
    assert_eq!(run.status, "running", "{:?}", run.error);

    // Still silent after that time: lost.
    let lost = app
        .store
        .reap_orphaned_executions_for_org(app.org_id, 90)
        .await
        .unwrap();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].id, execution);
}

/// The launch list pages in the database over the launches the caller may see: older
/// launches past the first hundred are reachable, a team member sees their team's
/// launches however many other teams started since, and `total` counts what the caller
/// may see.
#[tokio::test]
async fn worker_launch_list_pages_over_the_visible_launches() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut members = Vec::new();
    let mut profiles = Vec::new();
    for slug in ["launch-red", "launch-blue"] {
        let suffix = Uuid::now_v7().simple().to_string();
        let team = access_team(&app, &format!("{slug}-{suffix}")).await;
        let member = app
            .store
            .ensure_user(
                app.org_id,
                &format!("{slug}-{suffix}@example.test"),
                slug,
                UserRole::Viewer,
            )
            .await
            .unwrap();
        app.store
            .upsert_team_member(team, member.id, "member")
            .await
            .unwrap();
        let profile = app
            .store
            .create_worker_profile(
                app.org_id,
                None,
                &format!("{slug} worker {suffix}"),
                "mock",
                "local",
                "process",
                "orbit-worker",
                "test",
                "all",
                &[],
                None,
                &json!({}),
                &json!({}),
                &json!({}),
                false,
                false,
                false,
                false,
                &json!({}),
            )
            .await
            .unwrap();
        app.store
            .set_resource_visibility(
                app.org_id,
                "worker_profiles",
                profile.id,
                "team",
                Some(team),
            )
            .await
            .unwrap();
        members.push(token_for(&app.store, app.org_id, member.id, slug).await);
        profiles.push(profile);
    }
    // Red's five launches are older than blue's 120 (single-execution launches, so a
    // profile may have many live ones).
    for (profile, count) in [(&profiles[0], 5), (&profiles[1], 120)] {
        for index in 0..count {
            app.store
                .create_worker_launch(
                    app.org_id,
                    profile.id,
                    &format!("{} {index}", profile.name),
                    "local",
                    "orbit-worker:test",
                    None,
                    None,
                    true,
                )
                .await
                .unwrap();
        }
    }
    let list = |token: String, query: String| {
        let router = app.router.clone();
        async move {
            let (status, body) = send(
                &router,
                auth_get(&format!("/api/v1/worker-launches?{query}"), &token),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    let names = |body: &Value| -> Vec<String> {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap().to_string())
            .collect()
    };

    let red = list(members[0].clone(), "includeInactive=true".into()).await;
    assert_eq!(red["total"], 5, "{red}");
    assert_eq!(names(&red).len(), 5);
    assert!(names(&red)
        .iter()
        .all(|name| name.starts_with(&profiles[0].name)));

    // Blue pages through all 120 of its launches and sees no other team's.
    let mut seen = std::collections::BTreeSet::new();
    let mut cursor: Option<String> = None;
    loop {
        let query = match &cursor {
            Some(cursor) => format!("includeInactive=true&limit=50&cursor={cursor}"),
            None => "includeInactive=true&limit=50".into(),
        };
        let page = list(members[1].clone(), query).await;
        assert_eq!(page["total"], 120, "{page}");
        for name in names(&page) {
            assert!(name.starts_with(&profiles[1].name), "{name}");
            assert!(seen.insert(name), "a launch was listed twice");
        }
        match page["nextCursor"].as_str() {
            Some(next) => cursor = Some(next.to_string()),
            None => break,
        }
    }
    assert_eq!(seen.len(), 120);
}

#[tokio::test]
async fn worker_launches_follow_profile_visibility() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "launch-alice@test.local",
            "Alice",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            "launch-bob@test.local",
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            "Bob private worker",
            "mock",
            "local",
            "process",
            "orbit-worker",
            "test",
            "all",
            &[],
            None,
            &json!({}),
            &json!({}),
            &json!({}),
            false,
            false,
            false,
            false,
            &json!({}),
        )
        .await
        .unwrap();
    make_private(
        &app.store,
        app.org_id,
        "worker_profiles",
        profile.id,
        bob.id,
    )
    .await;
    let launch = app
        .store
        .create_worker_launch(
            app.org_id,
            profile.id,
            &profile.name,
            "local",
            "orbit-worker:test",
            None,
            Some(bob.id),
            false,
        )
        .await
        .unwrap();

    let (status, listed) = send(
        &app.router,
        auth_get("/api/v1/worker-launches?includeInactive=true", &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["id"] != launch.id.to_string()));
    for suffix in ["", "/logs"] {
        let (status, _) = send(
            &app.router,
            auth_get(
                &format!("/api/v1/worker-launches/{}{suffix}", launch.id),
                &alice_token,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "alice {suffix}");
    }

    // The profile owner sees it (logs then fail only because no launcher is configured).
    let (status, listed) = send(
        &app.router,
        auth_get("/api/v1/worker-launches?includeInactive=true", &bob_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == launch.id.to_string()));
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/worker-launches/{}", launch.id),
            &bob_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/worker-launches/{}/logs", launch.id),
            &bob_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn launcher_termination_fails_work_and_never_retries_it() {
    for (reason, detail, exit_code, audit_action) in [
        ("worker_oom", "OOMKilled", 137, "worker.oom_killed"),
        ("worker_evicted", "Evicted", 137, "worker.evicted"),
        ("worker_exited", "Error", 2, "worker.exited"),
        ("worker_lost", "NodeLost", 1, "execution.worker_lost"),
    ] {
        let Some(app) = test_app_with_license(true, Some(licensed(&["teams"], json!({})))).await
        else {
            return;
        };
        let token = worker_token(&app.store, app.org_id, "terminated-worker").await;
        let worker_id = format!("terminated-{}", Uuid::now_v7());
        let (item, run_id, execution_id) = team_work_on_worker(&app, &token, &worker_id).await;
        app.store
            .mark_execution_running(execution_id, None)
            .await
            .unwrap();
        let launch = live_launch_for_worker(&app, &worker_id, "kubernetes").await;

        let url = mock_launcher_status(json!({
            "status": "failed",
            "runtimeId": "orbit-worker-abc123",
            "workerId": worker_id,
            "error": format!("worker pod was terminated ({detail})"),
            "termination": {
                "reason": reason,
                "workerName": "orbit-worker-abc123",
                "restartCount": 2,
                "terminatedAt": "2026-11-23T10:00:00Z",
                "exitCode": exit_code,
                "detail": detail,
            },
        }))
        .await;
        let mut state = app.state.clone();
        state.launcher_url = Some(url);
        state.launcher_token = Some("launcher-token".into());
        let router = build_router(state);

        // Opening the launch (Workers page) refreshes it and ends the in-flight work.
        let (status, body) = send(
            &router,
            get(&format!("/api/v1/worker-launches/{}", launch.id)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "failed", "{reason}");

        let execution = app
            .store
            .get_execution(app.org_id, execution_id)
            .await
            .unwrap();
        assert_eq!(execution.status, "failed", "{reason}");
        let error = execution.error.as_ref().unwrap();
        assert_eq!(error["code"], reason);
        assert_eq!(error["workerName"], "orbit-worker-abc123");
        assert_eq!(error["restartCount"], 2);
        assert_eq!(error["exitCode"], exit_code);
        assert_eq!(error["terminatedAt"], "2026-11-23T10:00:00Z");
        assert_eq!(error["retryable"], false);
        assert_eq!(error["workerId"], worker_id);
        assert!(!error.to_string().contains("ORBIT_WORKER_TOKEN"));

        // The timeline carries the same structured cause.
        let events = execution_events(&app, &execution_id.to_string(), "&kind=error").await;
        assert!(
            events.iter().any(|event| event["data"]["code"] == reason),
            "{reason}: {events:?}"
        );

        // Team step, run and queue item are terminal; maxAttempts=3 must not rerun it.
        let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
        assert_eq!(step.status, "failed", "{reason}");
        let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
        assert_eq!(run.status, "failed", "{reason}");
        reconcile_own_outcomes(&app).await.unwrap();
        let queue = app
            .store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap();
        assert_eq!(queue.status, "failed", "{reason}");
        // A retry would reset the item to `pending`, bump attempts and detach the run.
        assert_eq!(queue.attempts, 0, "{reason}");
        assert_eq!(queue.team_run_id, Some(run_id), "{reason}");

        let (rows, _) = app
            .store
            .list_audit_logs(app.org_id, 10, None, Some(audit_action))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{reason}");
        assert_eq!(rows[0].metadata["code"], reason);
        assert_eq!(rows[0].target_id, Some(execution_id));
    }
}

/// #394: the platform failed a team step's execution because its worker went away, and
/// the team poller sees the failed execution before `report_ended_execution` closes the run
/// without retry (or the API restarted in between, so that never happens). The queue item
/// must still end terminal without a retry; an ordinary failure keeps its retry.
#[tokio::test]
async fn a_lost_worker_run_is_not_retried_when_the_team_poller_sees_it_first() {
    let Some(app) = test_app_with_license(true, Some(licensed(&["teams"], json!({})))).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "poller-first").await;
    for (code, error, retried) in [
        (
            "worker_lost",
            orbit_store::workers::worker_lost_error(),
            false,
        ),
        (
            "harness_unresponsive",
            orbit_store::workers::harness_unresponsive_error(),
            false,
        ),
        (
            "worker_oom",
            json!({ "code": "worker_oom", "message": "OOMKilled", "retryable": false }),
            false,
        ),
        // Control: a run whose step failed in the harness keeps its queue retry.
        (
            "harness_error",
            json!({ "code": "harness_error", "message": "the agent failed" }),
            true,
        ),
    ] {
        let worker_id = format!("poller-first-{}", Uuid::now_v7());
        let (item, run_id, execution_id) = team_work_on_worker(&app, &token, &worker_id).await;
        app.store
            .mark_execution_running(execution_id, None)
            .await
            .unwrap();
        // Only the store transaction of the reaper or launch poller ran.
        app.store
            .finish_execution(
                execution_id,
                orbit_domain::ExecutionStatus::Failed,
                None,
                Some(&error),
                None,
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
        orbit_api::team_runs::advance(&app.state, run)
            .await
            .unwrap();
        reconcile_own_outcomes(&app).await.unwrap();

        let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
        assert_eq!(run.status, "failed", "{code}");
        let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
        assert_eq!(step.status, "failed", "{code}");
        let (status, attempts, attached) = queue_state(&app, item).await;
        if retried {
            // A retry puts the item back to `pending`, counts the attempt and detaches it.
            assert_eq!(
                (status.as_str(), attempts, attached),
                ("pending", 1, None),
                "{code}"
            );
        } else {
            assert_eq!(
                (status.as_str(), attempts, attached),
                ("failed", 0, Some(run_id)),
                "{code}"
            );
        }
    }
}

/// #394: the run was already failed but the API stopped before closing its queue item, so
/// the outcome reconciler closes it later. That path must not retry a lost worker's run.
#[tokio::test]
async fn the_outcome_reconciler_does_not_retry_a_lost_worker_run() {
    let Some(app) = test_app_with_license(true, Some(licensed(&["teams"], json!({})))).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "reconciler").await;
    let worker_id = format!("reconciler-{}", Uuid::now_v7());
    let (item, run_id, execution_id) = team_work_on_worker(&app, &token, &worker_id).await;
    app.store
        .finish_execution(
            execution_id,
            orbit_domain::ExecutionStatus::Failed,
            None,
            Some(&orbit_store::workers::worker_restarted_error()),
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    app.store
        .finish_team_run(run_id, "failed", None, Some("worker restarted"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(queue_state(&app, item).await.0, "running");

    reconcile_own_outcomes(&app).await.unwrap();
    assert_eq!(
        queue_state(&app, item).await,
        ("failed".to_string(), 0, Some(run_id))
    );
}

/// #394: refreshes of a terminated launch run from the termination poller on every replica
/// and from the Workers page, so two can overlap, and the worker's own `succeeded` report
/// can land between a refresh listing the execution and failing it. Only the call that
/// failed the execution reports it: an execution that succeeded gets no termination event,
/// audit entry or failed team run, and a failed one gets exactly one of each.
#[tokio::test]
async fn overlapping_launch_refreshes_report_only_the_failure_they_caused() {
    let mut outcomes = std::collections::BTreeMap::<String, usize>::new();
    for round in 0..8 {
        // One app per round: the launch helper creates a uniquely named worker profile.
        let Some(app) = test_app_with_license(true, Some(licensed(&["teams"], json!({})))).await
        else {
            return;
        };
        let token = worker_token(&app.store, app.org_id, "overlapping").await;
        let worker_id = format!("overlapping-{}", Uuid::now_v7());
        let (item, run_id, execution_id) = team_work_on_worker(&app, &token, &worker_id).await;
        app.store
            .mark_execution_running(execution_id, None)
            .await
            .unwrap();
        let launch = live_launch_for_worker(&app, &worker_id, "kubernetes").await;
        let url = mock_launcher_status(json!({
            "status": "failed",
            "runtimeId": "orbit-worker-abc123",
            "workerId": worker_id,
            "error": "worker pod was terminated (OOMKilled)",
            "termination": {
                "reason": "worker_oom",
                "workerName": "orbit-worker-abc123",
                "detail": "OOMKilled",
            },
        }))
        .await;
        let mut state = app.state.clone();
        state.launcher_url = Some(url);
        state.launcher_token = Some("launcher-token".into());
        let router = build_router(state);
        let path = format!("/api/v1/worker-launches/{}", launch.id);
        let complete = async {
            // Vary where the worker's report lands relative to the two refreshes.
            tokio::time::sleep(std::time::Duration::from_millis(round * 3)).await;
            app.store
                .finish_execution(
                    execution_id,
                    orbit_domain::ExecutionStatus::Succeeded,
                    Some(&json!({ "text": "done" })),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap()
        };
        let (first, second, _) = tokio::join!(
            send(&router, get(&path)),
            send(&router, get(&path)),
            complete
        );
        assert_eq!(first.0, StatusCode::OK, "{}", first.1);
        assert_eq!(second.0, StatusCode::OK, "{}", second.1);

        let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
        orbit_api::team_runs::advance(&app.state, run)
            .await
            .unwrap();
        reconcile_own_outcomes(&app).await.unwrap();

        let execution = app
            .store
            .get_execution(app.org_id, execution_id)
            .await
            .unwrap();
        let reported = execution_events(&app, &execution_id.to_string(), "&kind=error")
            .await
            .into_iter()
            .filter(|event| event["data"]["code"] == "worker_oom")
            .count();
        let (rows, _) = app
            .store
            .list_audit_logs(app.org_id, 100, None, Some("worker.oom_killed"))
            .await
            .unwrap();
        let audited = rows
            .iter()
            .filter(|row| row.target_id == Some(execution_id))
            .count();
        let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
        let (queue, attempts, _) = queue_state(&app, item).await;
        match execution.status.as_str() {
            "succeeded" => {
                assert_eq!((reported, audited), (0, 0), "round {round}");
                assert_eq!(run.status, "succeeded", "round {round}");
                assert_eq!(queue, "succeeded", "round {round}");
            }
            "failed" => {
                assert_eq!((reported, audited), (1, 1), "round {round}");
                assert_eq!(run.status, "failed", "round {round}");
                assert_eq!((queue.as_str(), attempts), ("failed", 0), "round {round}");
            }
            other => panic!("round {round}: execution is {other}"),
        }
        *outcomes.entry(execution.status).or_default() += 1;
    }
    eprintln!("overlapping refresh outcomes: {outcomes:?}");
}

#[tokio::test]
async fn termination_poller_ends_dispatched_work_without_the_workers_page() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "polled-worker").await;
    let worker_id = format!("polled-{}", Uuid::now_v7());
    // Claimed but never started: the worker died before it could report anything.
    let execution_id = queue_execution(&app, "polled-oom").await;
    assert_eq!(claim_as(&app, &token, &worker_id).await, Some(execution_id));
    let launch = live_launch_for_worker(&app, &worker_id, "kubernetes").await;

    // An older launcher only reports a human-readable OOM message.
    let url = mock_launcher_status(json!({
        "status": "failed",
        "runtimeId": "orbit-worker-abc123",
        "workerId": worker_id,
        "error": "worker container was OOMKilled (memory limit 1Gi); increase the worker profile memory limit",
    }))
    .await;
    let mut state = app.state.clone();
    state.launcher_url = Some(url);
    state.launcher_token = Some("launcher-token".into());

    assert!(orbit_api::launches::refresh_active_launches_in(&state, Some(app.org_id)).await);

    let execution = app
        .store
        .get_execution(app.org_id, execution_id)
        .await
        .unwrap();
    assert_eq!(execution.status, "failed");
    let error = execution.error.as_ref().unwrap();
    assert_eq!(error["code"], "worker_oom");
    assert_eq!(error["workerName"], "orbit-worker-abc123");
    assert_eq!(error["retryable"], false);
    let stored = app
        .store
        .get_worker_launch(app.org_id, launch.id)
        .await
        .unwrap();
    assert_eq!(stored.status, "failed");
    // A terminal launch is not polled again.
    assert!(app
        .store
        .list_active_worker_launches_installation(Some(app.org_id), None, 200)
        .await
        .unwrap()
        .iter()
        .all(|launch| launch.id != stored.id));
}

#[tokio::test]
async fn a_clean_stop_does_not_fail_the_workers_executions() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "stopped-worker").await;
    let worker_id = format!("stopped-{}", Uuid::now_v7());
    let execution_id = queue_execution(&app, "clean-stop").await;
    assert_eq!(claim_as(&app, &token, &worker_id).await, Some(execution_id));
    app.store
        .mark_execution_running(execution_id, None)
        .await
        .unwrap();
    live_launch_for_worker(&app, &worker_id, "docker").await;

    let url = mock_launcher_status(json!({
        "status": "stopped",
        "runtimeId": "orbit-worker-abc123",
        "workerId": worker_id,
    }))
    .await;
    let mut state = app.state.clone();
    state.launcher_url = Some(url);
    state.launcher_token = Some("launcher-token".into());
    assert!(orbit_api::launches::refresh_active_launches_in(&state, Some(app.org_id)).await);

    let execution = app
        .store
        .get_execution(app.org_id, execution_id)
        .await
        .unwrap();
    assert_eq!(execution.status, "running");
    assert!(execution.error.is_none());
}

#[tokio::test]
async fn approval_list_applies_visibility_in_sql() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "appr-alice@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(app.org_id, "appr-bob@test.local", "Bob", UserRole::Operator)
        .await
        .unwrap();
    let agent_a = create_demo_agent(&app.store, app.org_id, alice.id).await;
    let agent_b = create_demo_agent(&app.store, app.org_id, bob.id).await;
    make_private(&app.store, app.org_id, "agents", agent_a, alice.id).await;
    make_private(&app.store, app.org_id, "agents", agent_b, bob.id).await;

    let mut visible = Vec::new();
    for _ in 0..2 {
        let execution = seed_execution(&app.store, app.org_id, agent_a).await;
        let approval = app
            .store
            .create_approval(app.org_id, execution, json!({ "action": "a" }), None)
            .await
            .unwrap();
        visible.push(approval.id);
    }
    for _ in 0..5 {
        let execution = seed_execution(&app.store, app.org_id, agent_b).await;
        app.store
            .create_approval(app.org_id, execution, json!({ "action": "b" }), None)
            .await
            .unwrap();
    }

    // Operators cannot decide approvals over HTTP, so exercise the store predicate the
    // handler passes for non-privileged callers: newer hidden rows must not consume the
    // page limit.
    let alice_access =
        orbit_store::access::ResourceAccess::new(alice.id, false, vec![]).with_team_isolation(true);
    let rows = app
        .store
        .list_approvals(app.org_id, Some("pending"), None, 2, Some(&alice_access))
        .await
        .unwrap();
    let mut got: Vec<Uuid> = rows.iter().map(|r| r.approval.id).collect();
    got.sort();
    visible.sort();
    assert_eq!(got, visible);
    assert!(rows.iter().all(|r| r.agent_id == agent_a));

    // Internal access and the privileged owner see all 7 rows.
    let all = app
        .store
        .list_approvals(app.org_id, Some("pending"), None, 50, None)
        .await
        .unwrap();
    assert_eq!(all.len(), 7);
    let (status, body) = send(&app.router, get("/api/v1/approvals?status=pending")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 7);
}

#[tokio::test]
async fn runtime_backs_off_then_continues_after_failed_execution() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let user = app
        .store
        .ensure_user(app.org_id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    let agent_id = create_demo_agent(&app.store, app.org_id, user.id).await;
    let runtime = app
        .store
        .create_agent_runtime(app.org_id, agent_id, "t", "mock", 60, None)
        .await
        .unwrap();
    let pool = raw_pool().await;

    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    let first = runtime_row(&app, agent_id).await.last_execution_id.unwrap();
    fail_execution(&pool, first).await;
    make_runtime_due(&pool, runtime.id).await;

    // Failure is accounted for and delays the next run; no new execution yet.
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    let row = runtime_row(&app, agent_id).await;
    assert_eq!(row.status, "running");
    assert_eq!(row.consecutive_failures, 1);
    assert_eq!(row.failed_execution_id, Some(first));
    assert_eq!(row.last_execution_id, Some(first));
    assert!(row.last_error.as_deref().unwrap().contains("boom"));
    assert!(row.next_run_at > chrono::Utc::now() + chrono::Duration::seconds(30));

    // Not yet due: still nothing new, and the failure is not double counted.
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    let row = runtime_row(&app, agent_id).await;
    assert_eq!(row.consecutive_failures, 1);
    assert_eq!(row.last_execution_id, Some(first));

    // Backoff elapsed: the next tick creates a new execution.
    make_runtime_due(&pool, runtime.id).await;
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    let row = runtime_row(&app, agent_id).await;
    let second = row.last_execution_id.unwrap();
    assert_ne!(second, first, "runtime must continue after a failure");
    assert_eq!(row.consecutive_failures, 1, "reset only after a success");
    assert!(row.last_error.is_none());

    // A successful execution resets the counter on the following launch.
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(second)
        .execute(&pool)
        .await
        .unwrap();
    make_runtime_due(&pool, runtime.id).await;
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    let row = runtime_row(&app, agent_id).await;
    assert_ne!(row.last_execution_id, Some(second));
    assert_eq!(row.consecutive_failures, 0);
    assert!(row.failed_execution_id.is_none());
}

#[tokio::test]
async fn worker_context_injects_gh_token_from_agent_connection() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let user = owner_user(&app).await;
    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .expect("github connector");
    let reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("gh-test-token"),
            "test github connection",
        )
        .await
        .unwrap();
    let connection = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            "Agent GitHub",
            &json!({ "defaultRepository": "opsifyhq/orbit" }),
            &["repo.checkout".to_string(), "repo.push".to_string()],
            Some(&reference),
            Some(user.id),
        )
        .await
        .unwrap();

    let own_server = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &own_server,
            &orbit_security::SecretValue::new("own-server-token"),
            "test github server connection",
        )
        .await
        .unwrap();
    let own_server = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            "Agent GitHub server",
            &json!({ "baseUrl": "https://ghe.example.test/api/v3" }),
            &["repo.checkout".to_string(), "repo.push".to_string()],
            Some(&own_server),
            Some(user.id),
        )
        .await
        .unwrap();

    let gitlab = app
        .store
        .get_connector_by_slug(app.org_id, "gitlab")
        .await
        .unwrap()
        .expect("gitlab connector");
    let gitlab_reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &gitlab_reference,
            &orbit_security::SecretValue::new("glab-test-token"),
            "test gitlab connection",
        )
        .await
        .unwrap();
    let gitlab_connection = app
        .store
        .create_connection(
            app.org_id,
            gitlab.id,
            "Agent GitLab",
            &json!({}),
            &["repo.checkout".to_string(), "repo.push".to_string()],
            Some(&gitlab_reference),
            Some(user.id),
        )
        .await
        .unwrap();

    let mut definition: orbit_domain::AgentDefinition =
        serde_json::from_value(definition()).unwrap();
    definition.spec.connectors = vec![
        orbit_domain::ConnectorBinding {
            connector: "github".into(),
            connection_id: Some(connection.id),
            alias: None,
            capabilities: vec!["repo.checkout".into()],
        },
        orbit_domain::ConnectorBinding {
            connector: "gitlab".into(),
            connection_id: Some(gitlab_connection.id),
            alias: None,
            capabilities: vec!["repo.checkout".into()],
        },
        orbit_domain::ConnectorBinding {
            connector: "github".into(),
            connection_id: Some(own_server.id),
            alias: Some("own".into()),
            capabilities: vec!["repo.checkout".into()],
        },
    ];
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(user.id), &definition)
        .await
        .unwrap();
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            "gh worker",
            "mock",
            "local",
            "process",
            "orbit-worker",
            "0.1.0",
            "selected",
            &[agent.id],
            None,
            &json!({}),
            &json!([]),
            &json!({}),
            false,
            false,
            true,
            true,
            &json!({}),
        )
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            Some(profile.id),
            "gh-worker",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let execution = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "pr" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user.id),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    app.store
        .claim_execution(execution.id, "gh-worker")
        .await
        .unwrap()
        .expect("queued");
    app.store
        .bind_execution_worker_token(execution.id, token.id)
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{}/context", execution.id),
            &issued.token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let env = body["env"].as_array().unwrap();
    assert!(env
        .iter()
        .any(|item| item["envVar"] == "GH_TOKEN" && item["value"] == "gh-test-token"));
    assert!(env
        .iter()
        .any(|item| item["envVar"] == "GITLAB_TOKEN" && item["value"] == "glab-test-token"));
    // `gh` has one login: the first connection the agent names, never the token of one
    // server with the address of another.
    let gh = |env: &[Value]| -> Vec<(String, String)> {
        env.iter()
            .filter(|item| item["envVar"].as_str().unwrap().starts_with("GH_"))
            .map(|item| {
                let text = |key: &str| item[key].as_str().unwrap().to_string();
                (text("envVar"), text("value"))
            })
            .collect()
    };
    assert_eq!(gh(env), [("GH_TOKEN".into(), "gh-test-token".into())]);
    // One marked revoked hands nothing out: the next one serves, with its own address.
    sqlx::query("UPDATE connections SET status = 'revoked' WHERE id = $1")
        .bind(connection.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, second) = send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{}/context", execution.id),
            &issued.token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    let mut served = gh(second["env"].as_array().unwrap());
    served.sort();
    assert_eq!(
        served,
        [
            ("GH_HOST".into(), "ghe.example.test".into()),
            ("GH_TOKEN".to_string(), "own-server-token".to_string()),
        ]
    );
    let history = app
        .store
        .dispatches(app.org_id, execution.id)
        .await
        .unwrap();
    let snapshot = &history[0].manifest;
    assert!(snapshot.direct_github_cli && snapshot.direct_gitlab_cli);
    assert_eq!(snapshot.worker_profile_id, Some(profile.id));
    let stored = serde_json::to_string(snapshot).unwrap();
    for secret in [
        "gh-test-token",
        "glab-test-token",
        reference.as_str(),
        gitlab_reference.as_str(),
    ] {
        assert!(!stored.contains(secret));
    }
}

/// The context of a run whose agent binds the given connections (connector slug,
/// config, token), served to a worker whose profile allows `gh` and `glab`.
async fn cli_context(app: &TestApp, connections: &[(&str, Value, &str)]) -> (StatusCode, Value) {
    let user = owner_user(app).await;
    let mut bindings = Vec::new();
    for (slug, config, token) in connections {
        let connector = app
            .store
            .get_connector_by_slug(app.org_id, slug)
            .await
            .unwrap()
            .expect("connector");
        let reference = orbit_security::new_secret_ref("connection");
        app.store
            .put_secret(
                Some(app.org_id),
                &reference,
                &orbit_security::SecretValue::new(*token),
                "test code host connection",
            )
            .await
            .unwrap();
        let connection = app
            .store
            .create_connection(
                app.org_id,
                connector.id,
                &format!("CLI {slug} {}", Uuid::now_v7()),
                config,
                &["repo.checkout".to_string(), "repo.push".to_string()],
                Some(&reference),
                Some(user.id),
            )
            .await
            .unwrap();
        bindings.push(orbit_domain::ConnectorBinding {
            connector: (*slug).into(),
            connection_id: Some(connection.id),
            alias: None,
            capabilities: vec!["repo.checkout".into()],
        });
    }
    let mut definition: orbit_domain::AgentDefinition =
        serde_json::from_value(definition()).unwrap();
    definition.metadata.name = format!("cli-{}", Uuid::now_v7());
    definition.spec.connectors = bindings;
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(user.id), &definition)
        .await
        .unwrap();
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            &format!("cli worker {}", Uuid::now_v7()),
            "mock",
            "local",
            "process",
            "orbit-worker",
            "0.1.0",
            "selected",
            &[agent.id],
            None,
            &json!({}),
            &json!([]),
            &json!({}),
            false,
            false,
            true,
            true,
            &json!({}),
        )
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let worker = format!("cli-worker-{}", Uuid::now_v7());
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            Some(profile.id),
            &worker,
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let execution = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "pr" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(user.id),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    app.store
        .claim_execution(execution.id, &worker)
        .await
        .unwrap()
        .expect("queued");
    app.store
        .bind_execution_worker_token(execution.id, token.id)
        .await
        .unwrap();
    send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{}/context", execution.id),
            &issued.token,
            None,
        ),
    )
    .await
}

fn env_value<'a>(body: &'a Value, name: &str) -> Option<&'a str> {
    body["env"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["envVar"] == name)
        .and_then(|item| item["value"].as_str())
}

/// The CLI token goes only where the CLI is told to send it. A GitLab clone base the
/// code host rules refuse falls back to the API base for `GITLAB_HOST`; when no base
/// a connection sets gives a host, the token is not handed out (the CLI would send it
/// to its default host) and the context says which connection to fix, without the URL.
#[tokio::test]
async fn cli_tokens_need_a_host_from_the_connection() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let (status, body) = cli_context(
        &app,
        &[(
            "gitlab",
            json!({
                "cloneBaseUrl": "https://gitlab.example.test/~group",
                "baseUrl": "https://gitlab.example.test/api/v4",
            }),
            "glab-fallback-token",
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env_value(&body, "GITLAB_HOST"),
        Some("https://gitlab.example.test")
    );
    assert_eq!(
        env_value(&body, "GITLAB_TOKEN"),
        Some("glab-fallback-token")
    );

    // No base at all is the connector's default host, which is the CLI's too.
    let (status, body) = cli_context(&app, &[("gitlab", json!({}), "glab-default-token")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(env_value(&body, "GITLAB_HOST"), None);
    assert_eq!(env_value(&body, "GITLAB_TOKEN"), Some("glab-default-token"));

    for (slug, config, token) in [
        (
            "gitlab",
            json!({
                "cloneBaseUrl": "https://gitlab.example.test/~group",
                "baseUrl": "https://gitlab.example.test/api/v4?private=1",
            }),
            "glab-refused-token",
        ),
        (
            "github",
            json!({ "baseUrl": "https://ghe.example.test/~enterprise/api/v3" }),
            "gh-refused-token",
        ),
    ] {
        let (status, body) = cli_context(&app, &[(slug, config, token)]).await;
        assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("host"), "{message}");
        assert!(!body.to_string().contains(token), "{body}");
        assert!(!body.to_string().contains("example.test"), "{body}");
    }
}

/// A team step nobody requested, from a team that has no owner (its owner was removed,
/// or it predates owners), acts for the agent's owner, not with platform authority:
/// the agent's owner may not hand the step an environment mapping they cannot use.
#[tokio::test]
async fn an_ownerless_teams_step_acts_for_the_agents_owner() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let carol = operator(&app, &format!("step-carol-{}@example.test", Uuid::now_v7())).await;
    let secret_ref = format!("test/step-env-{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &secret_ref,
            &orbit_security::SecretValue::new("step-env-value"),
            "t",
        )
        .await
        .unwrap();
    let mapping = app
        .store
        .create_env_mapping(
            app.org_id,
            None,
            &format!("step-private-{}", Uuid::now_v7().simple()),
            "",
            &json!([{ "envVar": "TOKEN", "secretKey": secret_ref }]),
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "env_mappings", mapping.id, owner.id).await;
    let mut definition: orbit_domain::AgentDefinition =
        serde_json::from_value(definition()).unwrap();
    definition.metadata.name = format!("step-agent-{}", Uuid::now_v7().simple());
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(carol.id), &definition)
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET owner_user_id = $2, visibility = 'org' WHERE id = $1")
        .bind(agent.id)
        .bind(carol.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let team_id = make_team(&app, vec![agent.id], json!({})).await;
    sqlx::query("UPDATE agent_teams SET owner_user_id = NULL, owner_team_id = NULL WHERE id = $1")
        .bind(team_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let run = app
        .store
        .create_team_run(app.org_id, team_id, &json!({}), None)
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let worker = format!("step-worker-{}", Uuid::now_v7());
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            None,
            &worker,
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let execution = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "x", "team": { "envMappingIds": [mapping.id] } }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: None,
            idempotency_key: None,
            team_run_id: Some(run.id),
            team_step_index: Some(0),
        })
        .await
        .unwrap();
    app.store
        .claim_execution(execution.id, &worker)
        .await
        .unwrap()
        .expect("queued");
    app.store
        .bind_execution_worker_token(execution.id, token.id)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{}/context", execution.id),
            &issued.token,
            None,
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert!(body.to_string().contains(&mapping.name), "{body}");
    assert!(!body.to_string().contains("step-env-value"), "{body}");
}

/// A run a trigger started acts for the trigger's owner, as the fire-time preflight
/// (#140) does: the owner's private connection bound to another user's agent is handed
/// to the run, and the agent owner's own access does not stand in for the owner's.
#[tokio::test]
async fn a_triggered_run_gets_credentials_for_the_triggers_owner() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let member = operator(
        &app,
        &format!("trigger-agent-{}@example.test", Uuid::now_v7()),
    )
    .await;
    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .expect("github connector");
    let reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("gh-trigger-token"),
            "test github connection",
        )
        .await
        .unwrap();
    let connection = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            &format!("Trigger owner's GitHub {}", Uuid::now_v7()),
            &json!({ "defaultRepository": "example/repo" }),
            &["repo.checkout".to_string(), "repo.push".to_string()],
            Some(&reference),
            Some(owner.id),
        )
        .await
        .unwrap();
    make_private(
        &app.store,
        app.org_id,
        "connections",
        connection.id,
        owner.id,
    )
    .await;
    let mut definition: orbit_domain::AgentDefinition =
        serde_json::from_value(definition()).unwrap();
    definition.spec.connectors = vec![orbit_domain::ConnectorBinding {
        connector: "github".into(),
        connection_id: Some(connection.id),
        alias: None,
        capabilities: vec!["repo.checkout".into()],
    }];
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(member.id), &definition)
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET owner_user_id = $2 WHERE id = $1")
        .bind(agent.id)
        .bind(member.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            &format!("trigger worker {}", Uuid::now_v7()),
            "mock",
            "local",
            "process",
            "orbit-worker",
            "0.1.0",
            "selected",
            &[agent.id],
            None,
            &json!({}),
            &json!([]),
            &json!({}),
            false,
            false,
            true,
            true,
            &json!({}),
        )
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            Some(profile.id),
            "trigger-worker",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let trigger = app
        .store
        .create_trigger(app.org_id, None, agent.id, "manual", None, json!({}), true)
        .await
        .unwrap();
    let set_trigger_owner = |user: Uuid| {
        let store = app.store.clone();
        async move {
            sqlx::query("UPDATE triggers SET owner_user_id = $2 WHERE id = $1")
                .bind(trigger.id)
                .bind(user)
                .execute(store.pool())
                .await
                .unwrap();
        }
    };
    set_trigger_owner(owner.id).await;
    let execution = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Schedule,
            placement: "auto",
            trigger_id: Some(trigger.id),
            input: json!({ "task": "triggered" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: None,
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    app.store
        .claim_execution(execution.id, "trigger-worker")
        .await
        .unwrap()
        .expect("queued");
    app.store
        .bind_execution_worker_token(execution.id, token.id)
        .await
        .unwrap();
    let lease = || {
        worker_request(
            "GET",
            &format!(
                "/api/v1/worker/connections/{}?executionId={}",
                connection.id, execution.id
            ),
            &issued.token,
            None,
        )
    };
    let (status, body) = send(&app.router, lease()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["credential"]["value"], "gh-trigger-token");

    // Owned by the agent's owner instead, the trigger's run gets nothing.
    set_trigger_owner(member.id).await;
    let (status, body) = send(&app.router, lease()).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert!(!body.to_string().contains("gh-trigger-token"), "{body}");

    // A credential reference whose secret is gone is refused, not leased as no
    // credential (the broker would call GitHub unauthenticated).
    set_trigger_owner(owner.id).await;
    app.store.delete_secret(&reference).await.unwrap();
    let (status, body) = send(&app.router, lease()).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
}

/// The control plane narrows a run to what its connection lets agents use (ADR 0031),
/// whatever the agent's own list and level say: for its own binding and for a connection
/// its team shares. A list that only reads also keeps the token out of `gh`.
#[tokio::test]
async fn a_connection_limits_what_its_agents_get() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let user = owner_user(&app).await;
    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .expect("github connector");
    let reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("gh-limited-token"),
            "test github connection",
        )
        .await
        .unwrap();
    let connection = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            &format!("Limited GitHub {}", Uuid::now_v7()),
            &json!({ "defaultRepository": "example/repo" }),
            &["issues.get".to_string()],
            Some(&reference),
            Some(user.id),
        )
        .await
        .unwrap();
    let mut own: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    own.spec.autonomy.level = 4;
    let mut shared = own.clone();
    own.spec.connectors = vec![orbit_domain::ConnectorBinding {
        connector: "github".into(),
        connection_id: Some(connection.id),
        alias: None,
        capabilities: vec!["issues.get".into(), "issues.create".into()],
    }];
    shared.spec.connectors = vec![];
    let mut agents = Vec::new();
    for definition in [&own, &shared] {
        agents.push(
            app.store
                .create_agent(app.org_id, Some(user.id), definition)
                .await
                .unwrap(),
        );
    }
    let ids: Vec<Uuid> = agents.iter().map(|(agent, _)| agent.id).collect();
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            &format!("limited worker {}", Uuid::now_v7()),
            "mock",
            "local",
            "process",
            "orbit-worker",
            "0.1.0",
            "selected",
            &ids,
            None,
            &json!({}),
            &json!([]),
            &json!({}),
            false,
            false,
            true,
            true,
            &json!({}),
        )
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            Some(profile.id),
            "limited-worker",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let mut runs = Vec::new();
    for ((agent, version), input) in agents.iter().zip([
        json!({ "task": "own" }),
        json!({ "task": "shared", "team": { "connectionIds": [connection.id], "envMappingIds": [] } }),
    ]) {
        let execution = app
            .store
            .create_execution(orbit_store::executions::NewExecution {
                org_id: app.org_id,
                agent_id: agent.id,
                agent_version_id: version.id,
                agent_name: &agent.name,
                harness_kind: orbit_domain::HarnessKind::Mock,
                trigger_source: orbit_domain::TriggerSource::Manual,
                placement: "auto",
                trigger_id: None,
                input,
                session_ref: None,
                skills: &[],
                timeout_seconds: 30,
                requested_by: Some(user.id),
                idempotency_key: None,
                team_run_id: None,
                team_step_index: None,
            })
            .await
            .unwrap();
        app.store
            .claim_execution(execution.id, "limited-worker")
            .await
            .unwrap()
            .expect("queued");
        app.store
            .bind_execution_worker_token(execution.id, token.id)
            .await
            .unwrap();
        runs.push(execution.id);
    }
    let context = |run: Uuid| {
        let router = app.router.clone();
        let token = issued.token.clone();
        async move {
            let path = format!("/api/v1/worker/executions/{run}/context");
            let (status, body) = send(&router, worker_request("GET", &path, &token, None)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    for run in &runs {
        let body = context(*run).await;
        assert_eq!(
            body["spec"]["connectors"][0]["capabilities"],
            json!(["issues.get"]),
            "{body}"
        );
        let granted: Vec<&str> = body["grants"]
            .as_array()
            .unwrap()
            .iter()
            .map(|grant| grant["capability"].as_str().unwrap())
            .collect();
        assert_eq!(granted, ["issues.get"]);
        assert!(!body.to_string().contains("gh-limited-token"));
        // Reading still works: the broker gets its credential.
        let path = format!(
            "/api/v1/worker/connections/{}?executionId={run}",
            connection.id
        );
        let (status, body) = send(
            &app.router,
            worker_request("GET", &path, &issued.token, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["credential"]["value"], "gh-limited-token");
    }

    // The usage list says what each agent asks for, so the page can name who gets less.
    let (status, usage) = send(
        &app.router,
        auth_get("/api/v1/connections/usage", "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    let row = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["connectionId"] == connection.id.to_string())
        .unwrap();
    let agent = row["usedBy"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == ids[0].to_string())
        .unwrap();
    assert_eq!(
        agent["capabilities"],
        json!(["issues.create", "issues.get"])
    );

    // A limit is changed, not cleared: an empty list would mean no limit.
    let path = format!("/api/v1/connections/{}", connection.id);
    let (status, body) = send(
        &app.router,
        auth_json("PATCH", &path, "test-token", json!({ "scopes": [] })),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    let wider = json!({ "scopes": ["issues.get", "issues.create"] });
    let (status, body) = send(&app.router, auth_json("PATCH", &path, "test-token", wider)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = context(runs[0]).await;
    assert_eq!(
        body["spec"]["connectors"][0]["capabilities"],
        json!(["issues.get", "issues.create"])
    );
    assert!(body["env"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["envVar"] == "GH_TOKEN"));
}

/// A connection's credential is handed out only while the run's principal may use the
/// connection, and only until the run ends or is asked to stop: through the broker's
/// connection lease and through the GH_TOKEN of the run's context alike.
#[tokio::test]
async fn worker_credentials_follow_the_principals_access_and_the_runs_end() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let member = operator(&app, "lease-member@test.local").await;
    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .expect("github connector");
    let reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("gh-lease-token"),
            "test github connection",
        )
        .await
        .unwrap();
    let connection = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            &format!("Leased GitHub {}", Uuid::now_v7()),
            &json!({ "defaultRepository": "example/repo" }),
            &["repo.checkout".to_string(), "repo.push".to_string()],
            Some(&reference),
            Some(owner.id),
        )
        .await
        .unwrap();
    let mut definition: orbit_domain::AgentDefinition =
        serde_json::from_value(definition()).unwrap();
    definition.spec.connectors = vec![orbit_domain::ConnectorBinding {
        connector: "github".into(),
        connection_id: Some(connection.id),
        alias: None,
        capabilities: vec!["repo.checkout".into()],
    }];
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(member.id), &definition)
        .await
        .unwrap();
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            &format!("lease worker {}", Uuid::now_v7()),
            "mock",
            "local",
            "process",
            "orbit-worker",
            "0.1.0",
            "selected",
            &[agent.id],
            None,
            &json!({}),
            &json!([]),
            &json!({}),
            false,
            false,
            true,
            true,
            &json!({}),
        )
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            Some(profile.id),
            "lease-worker",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let execution = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "lease" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(member.id),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    app.store
        .claim_execution(execution.id, "lease-worker")
        .await
        .unwrap()
        .expect("queued");
    app.store
        .bind_execution_worker_token(execution.id, token.id)
        .await
        .unwrap();
    let lease = || {
        worker_request(
            "GET",
            &format!(
                "/api/v1/worker/connections/{}?executionId={}",
                connection.id, execution.id
            ),
            &issued.token,
            None,
        )
    };
    let context = || {
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{}/context", execution.id),
            &issued.token,
            None,
        )
    };
    let (status, body) = send(&app.router, lease()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["credential"]["value"], "gh-lease-token");

    // The member loses access to the connection.
    make_private(
        &app.store,
        app.org_id,
        "connections",
        connection.id,
        owner.id,
    )
    .await;
    let (status, body) = send(&app.router, lease()).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert!(!body.to_string().contains("gh-lease-token"), "{body}");
    let (status, body) = send(&app.router, context()).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert!(!body.to_string().contains("gh-lease-token"), "{body}");

    // Access returns; then the run is asked to stop, and ends.
    share_org(&app, "connections", connection.id).await;
    let (status, body) = send(&app.router, lease()).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A credential that cannot be read fails the context instead of starting the run
    // without its GH_TOKEN.
    let pool = raw_pool().await;
    let (ciphertext,): (String,) =
        sqlx::query_as("SELECT ciphertext FROM secrets WHERE org_id = $1 AND reference = $2")
            .bind(app.org_id)
            .bind(&reference)
            .fetch_one(&pool)
            .await
            .unwrap();
    let set_ciphertext = |value: String| {
        let pool = pool.clone();
        let org_id = app.org_id;
        let reference = reference.clone();
        async move {
            sqlx::query("UPDATE secrets SET ciphertext = $3 WHERE org_id = $1 AND reference = $2")
                .bind(org_id)
                .bind(reference)
                .bind(value)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    set_ciphertext("not-a-ciphertext".into()).await;
    let (status, body) = send(&app.router, context()).await;
    assert_envelope(status, &body, StatusCode::INTERNAL_SERVER_ERROR, "internal");
    // A profile that hands out no CLI token does not read the credential or check the
    // connection for one: an unreadable or unusable connection leaves its context alone.
    let set_cli = |allow: bool| {
        let pool = pool.clone();
        let profile_id = profile.id;
        async move {
            sqlx::query("UPDATE worker_profiles SET allow_gh = $2, allow_glab = $2 WHERE id = $1")
                .bind(profile_id)
                .bind(allow)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    set_cli(false).await;
    let (status, body) = send(&app.router, context()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.to_string().contains("GH_TOKEN"), "{body}");
    make_private(
        &app.store,
        app.org_id,
        "connections",
        connection.id,
        owner.id,
    )
    .await;
    let (status, body) = send(&app.router, context()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    share_org(&app, "connections", connection.id).await;
    set_cli(true).await;
    set_ciphertext(ciphertext).await;
    let (status, body) = send(&app.router, context()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["env"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["envVar"] == "GH_TOKEN" && item["value"] == "gh-lease-token"));
    app.store
        .request_execution_cancel(app.org_id, execution.id)
        .await
        .unwrap();
    for request in [lease(), context()] {
        let (status, body) = send(&app.router, request).await;
        assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
        assert!(!body.to_string().contains("gh-lease-token"), "{body}");
    }
    app.store
        .finish_execution(
            execution.id,
            orbit_domain::ExecutionStatus::Cancelled,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let (status, body) = send(&app.router, lease()).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
}

#[tokio::test]
async fn worker_memory_honours_the_agents_retention_days() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let mut definition = definition();
    definition["metadata"]["name"] = json!("Retention Agent");
    definition["spec"]["memory"] =
        json!({ "enabled": true, "strategy": "short_term", "retentionDays": 2 });
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(definition).unwrap();
    let (agent, _) = app
        .store
        .create_agent(app.org_id, Some(owner), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{}/executions", agent.id),
            "test-token",
            json!({ "task": "retention" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let token = worker_token(&app.store, app.org_id, "retention-worker").await;
    // Other queued executions in this org (the demo agent's) may be claimed first.
    let execution = loop {
        let claimed = claim_as(&app, &token, "retention-worker")
            .await
            .expect("execution to claim");
        if app
            .store
            .get_execution(app.org_id, claimed)
            .await
            .unwrap()
            .agent_id
            == agent.id
        {
            break claimed;
        }
    };

    // A stored entry expires after the agent's retention window, whatever the worker sends.
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/memory/store",
            &token,
            Some(json!({
                "executionId": execution,
                "kind": "short_term",
                "content": "fresh",
                "retentionDays": 3650
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let entries = app
        .store
        .list_memory(app.org_id, agent.id, None, 20)
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    let expires = entries[0].expires_at.expect("retention sets expires_at");
    let days = (expires - chrono::Utc::now()).num_hours() as f64 / 24.0;
    assert!((1.9..=2.1).contains(&days), "expires in {days} days");

    // Entries older than the window (legacy rows without expires_at) are not injected.
    let stale = app
        .store
        .store_memory(
            app.org_id,
            agent.id,
            "short_term",
            "stale",
            &json!({}),
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE agent_memory SET created_at = now() - interval '5 days' WHERE id = $1")
        .bind(stale.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, listed) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/memory/list",
            &token,
            Some(json!({ "executionId": execution })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let contents: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["content"].as_str().unwrap())
        .collect();
    assert_eq!(contents, vec!["fresh"]);
}

#[tokio::test]
async fn archiving_a_live_worker_launch_is_a_conflict() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(app) = test_app(true).await else {
        return;
    };
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            "Archive API",
            "pi",
            "docker",
            "process",
            "orbit-worker-pi",
            "0.3.0",
            "all",
            &[],
            None,
            &json!({}),
            &json!([]),
            &json!({}),
            false,
            false,
            false,
            false,
            &json!({}),
        )
        .await
        .unwrap();
    let launch = app
        .store
        .create_worker_launch(
            app.org_id,
            profile.id,
            &profile.name,
            "docker",
            "img:1",
            None,
            None,
            false,
        )
        .await
        .unwrap();
    let path = format!("/api/v1/worker-launches/{}/archive", launch.id);
    let (status, body) = send(&app.router, auth_post(&path, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");

    app.store
        .update_worker_launch(
            app.org_id, launch.id, "stopped", None, None, None, false, true,
        )
        .await
        .unwrap();
    let (status, body) = send(&app.router, auth_post(&path, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["archivedAt"].is_string());

    // An archived launch can be put back into the history.
    let path = format!("/api/v1/worker-launches/{}/unarchive", launch.id);
    let (status, body) = send(&app.router, auth_post(&path, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["archivedAt"].is_null(), "{body}");
    let missing = format!("/api/v1/worker-launches/{}/unarchive", Uuid::now_v7());
    let (status, body) = send(&app.router, auth_post(&missing, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // The editor can ask which harness auth Secret names are allowed and already bound.
    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/worker-profiles/auth-secrets", "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["patterns"]
            .as_array()
            .is_some_and(|list| !list.is_empty()),
        "{body}"
    );
    assert!(body["inUse"].is_array(), "{body}");
}

/// Lists are filtered where the data lives: the web app used to fetch a capped page and
/// filter it in the browser, so anything beyond the cap silently disappeared.
#[tokio::test]
async fn execution_team_run_and_approval_lists_filter_server_side() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let pool = raw_pool().await;

    // Executions: one status, or several separated by commas.
    // The demo agent runs one execution at a time: finish each before starting the next.
    let mut finished = Vec::new();
    for status in ["failed", "timed_out"] {
        let id = new_execution(&app, app.agent_id).await;
        sqlx::query("UPDATE executions SET status = $2, finished_at = now() WHERE id = $1")
            .bind(id)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        finished.push(id);
    }
    let (failed, timed_out) = (finished[0], finished[1]);
    let queued = new_execution(&app, app.agent_id).await;
    let ids = |body: &Value| -> Vec<Uuid> {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().parse().unwrap())
            .collect()
    };
    let (status, body) = send(
        &app.router,
        get("/api/v1/executions?status=failed,timed_out"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = ids(&body);
    assert!(listed.contains(&failed) && listed.contains(&timed_out));
    assert!(!listed.contains(&queued));
    assert_eq!(body["total"], 2);

    let (_, body) = send(&app.router, get("/api/v1/executions?status=queued")).await;
    assert_eq!(ids(&body), vec![queued]);

    let (status, body) = send(&app.router, get("/api/v1/executions?status=failed,nope")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"]["message"].as_str().unwrap().contains("nope"));

    // Approvals: only those of one execution.
    for execution in [failed, queued] {
        app.store
            .create_approval(
                app.org_id,
                execution,
                json!({ "capability": "issues.create" }),
                None,
            )
            .await
            .unwrap();
    }
    let (status, body) = send(
        &app.router,
        get(&format!(
            "/api/v1/approvals?status=pending&executionId={queued}"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["items"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["executionId"], queued.to_string());

    // Team runs: only those of one team, newest first, with a limit.
    let user = owner_user(&app).await;
    let mut teams = Vec::new();
    for name in ["Filter Team A", "Filter Team B"] {
        let team = app
            .store
            .create_agent_team(app.org_id, name, "", &json!({}), Some(user.id))
            .await
            .unwrap();
        for _ in 0..2 {
            sqlx::query(
                "INSERT INTO team_runs (id, org_id, team_id, status, input) VALUES ($1, $2, $3, 'succeeded', '{}'::jsonb)",
            )
            .bind(Uuid::now_v7())
            .bind(app.org_id)
            .bind(team.id)
            .execute(&pool)
            .await
            .unwrap();
        }
        teams.push(team.id);
    }
    let (status, body) = send(
        &app.router,
        get(&format!("/api/v1/team-runs?teamId={}", teams[0])),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let runs = body["items"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|run| run["teamId"] == teams[0].to_string()));
    assert_eq!(body["total"], 2);

    let (_, body) = send(&app.router, get("/api/v1/team-runs?limit=3")).await;
    let first = body["items"].as_array().unwrap();
    assert_eq!(first.len(), 3);
    assert_eq!(body["total"], 4);

    // The cursor reaches the older half without repeating the first page.
    let cursor = body["nextCursor"].as_str().expect("a next page exists");
    let (_, body) = send(
        &app.router,
        get(&format!("/api/v1/team-runs?limit=3&cursor={cursor}")),
    )
    .await;
    let second = body["items"].as_array().unwrap();
    assert_eq!(second.len(), 1);
    assert!(body["nextCursor"].is_null());
    let first_ids: Vec<_> = first
        .iter()
        .map(|run| run["id"].as_str().unwrap())
        .collect();
    assert!(second
        .iter()
        .all(|run| !first_ids.contains(&run["id"].as_str().unwrap())));
}

#[tokio::test]
async fn worker_profile_env_values_are_never_returned_and_updates_keep_them() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let name = format!("env-redact-{}", Uuid::now_v7());
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            profile_body(
                &name,
                json!({ "API_KEY": "sk-canary-one", "OTHER": "sk-canary-two", "EMPTY": "" }),
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(
        created["env"],
        json!({
            "API_KEY": { "hasValue": true },
            "OTHER": { "hasValue": true },
            "EMPTY": { "hasValue": false },
        })
    );

    // Update: keep API_KEY (null), replace OTHER, add NEW, drop EMPTY by leaving it out.
    let (status, updated) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/worker-profiles/{id}"),
            profile_body(
                &name,
                json!({ "API_KEY": null, "OTHER": "sk-canary-three", "NEW": "sk-canary-four" }),
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(
        updated["env"],
        json!({
            "API_KEY": { "hasValue": true },
            "NEW": { "hasValue": true },
            "OTHER": { "hasValue": true },
        })
    );

    // Nothing that can be read back contains a value: get, list, enable, disable.
    let mut bodies = vec![created.to_string(), updated.to_string()];
    let (_, got) = send(&app.router, get(&format!("/api/v1/worker-profiles/{id}"))).await;
    bodies.push(got.to_string());
    let (_, listed) = send(&app.router, get("/api/v1/worker-profiles")).await;
    bodies.push(listed.to_string());
    for action in ["disable", "enable"] {
        let (status, body) = send(
            &app.router,
            post(&format!("/api/v1/worker-profiles/{id}/{action}"), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        bodies.push(body.to_string());
    }
    for body in &bodies {
        assert!(!body.contains("sk-canary"), "value leaked: {body}");
    }

    // Stored values are what the update said (kept, replaced, added, removed).
    let stored = app
        .store
        .get_worker_profile(app.org_id, id.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(
        stored.env,
        json!({ "API_KEY": "sk-canary-one", "OTHER": "sk-canary-three", "NEW": "sk-canary-four" })
    );

    // Audit entries never carry values.
    let pool = raw_pool().await;
    let audit: Vec<String> = sqlx::query_scalar(
        "SELECT metadata::text FROM audit_logs WHERE org_id = $1 AND action LIKE 'worker_profile.%'",
    )
    .bind(app.org_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(!audit.is_empty());
    assert!(audit.iter().all(|entry| !entry.contains("sk-canary")));
}

#[tokio::test]
async fn worker_profile_env_update_validates_keep_and_value_types() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let name = format!("env-validate-{}", Uuid::now_v7());
    // Keeping a variable that has no stored value is a field error on create...
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            profile_body(&name, json!({ "MISSING": null })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "env.MISSING");

    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            profile_body(&name, json!({ "A": "sk-canary-a" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap();
    // ...and on update; non-string values (including the old response shape) are refused.
    for (env, path) in [
        (json!({ "A": null, "B": null }), "env.B"),
        (json!({ "A": { "hasValue": true } }), "env.A"),
        (json!({ "A": 5 }), "env.A"),
    ] {
        let (status, body) = send(
            &app.router,
            patch_json(
                &format!("/api/v1/worker-profiles/{id}"),
                profile_body(&name, env),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"]["details"][0]["path"], path);
        assert!(!body.to_string().contains("sk-canary"));
    }
    // A refused update changed nothing.
    let stored = app
        .store
        .get_worker_profile(app.org_id, id.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(stored.env, json!({ "A": "sk-canary-a" }));
}

#[tokio::test]
async fn worker_facing_paths_still_receive_env_values_and_resolved_secrets() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(app) = test_app(true).await else {
        return;
    };
    // Launcher payload: a mock launcher records the request the API sends it.
    let captured: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let sink = captured.clone();
    let mock = axum::Router::new().route(
        "/launches",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let sink = sink.clone();
            async move {
                sink.lock().unwrap().push(body);
                axum::Json(json!({ "status": "running", "runtimeId": "pod-1", "workerId": "w-1" }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let mut state = app.state.clone();
    state.launcher_url = Some(format!("http://{addr}"));
    state.launcher_token = Some("launcher-token".into());
    let router = build_router(state);

    let secret_ref = format!("test/env-{}", Uuid::now_v7());
    provider_secret(&app, &secret_ref, "resolved-secret-value").await;
    let (status, created) = send(
        &router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("worker-facing-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "target": "kubernetes",
                "authSecretName": "orbit-pi-auth",
                "env": { "PROFILE_VAR": "plain-profile-value" },
                "envMappings": [{ "envVar": "MAPPED", "secretKey": secret_ref }],
                "tools": ["yq"],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["envMappings"][0]["envVar"], "MAPPED");
    let id = created["id"].as_str().unwrap();
    let (status, body) = send(
        &router,
        post(&format!("/api/v1/worker-profiles/{id}/enable"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, token) = send(
        &router,
        post(&format!("/api/v1/worker-profiles/{id}/token"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{token}");

    // Worker env resolution resolves the referenced secret for the worker.
    let (status, resolved) = send(
        &router,
        worker_request(
            "GET",
            "/api/v1/worker/env",
            token["token"].as_str().unwrap(),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert!(resolved
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["envVar"] == "MAPPED" && item["value"] == "resolved-secret-value"));

    // The launcher payload still carries the stored profile env, un-redacted.
    let (status, launch) = send(
        &router,
        post(&format!("/api/v1/worker-profiles/{id}/launch"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{launch}");
    assert!(!launch.to_string().contains("plain-profile-value"));
    let sent = captured.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["env"]["PROFILE_VAR"], "plain-profile-value");
    assert_eq!(sent[0]["authSecretName"], "orbit-pi-auth");
    // The launcher gets the slugs only; it picks the tools image itself.
    assert_eq!(sent[0]["tools"], json!(["yq"]));
    assert!(sent[0].get("toolsImage").is_none());
}

#[tokio::test]
async fn worker_env_refuses_a_mapping_it_cannot_resolve() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let secret_ref = format!("test/env-gone-{}", Uuid::now_v7());
    provider_secret(&app, &secret_ref, "soon-deleted-value").await;
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("env-gone-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "envMappings": [{ "envVar": "GONE_TOKEN", "secretKey": secret_ref }],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/worker-profiles/{id}/enable"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, token) = send(
        &app.router,
        post(&format!("/api/v1/worker-profiles/{id}/token"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{token}");
    let token = token["token"].as_str().unwrap().to_string();
    let (status, resolved) = send(
        &app.router,
        worker_request("GET", "/api/v1/worker/env", &token, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert_eq!(resolved[0]["envVar"], "GONE_TOKEN");

    // The secret disappears: the worker gets an error naming the variable (#436), not
    // a 200 with a shorter list that would start the run without it.
    sqlx::query("DELETE FROM secrets WHERE org_id = $1 AND reference = $2")
        .bind(app.org_id)
        .bind(&secret_ref)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        worker_request("GET", "/api/v1/worker/env", &token, None),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("GONE_TOKEN"),
        "{body}"
    );
    assert!(!body.to_string().contains("soon-deleted-value"));
}

/// A disabled profile's token gets nothing from the worker API, its environment secrets
/// included: disabling does not revoke the token, so the profile check has to.
#[tokio::test]
async fn worker_env_refuses_a_disabled_profile() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let secret_ref = format!("test/env-disabled-{}", Uuid::now_v7());
    provider_secret(&app, &secret_ref, "disabled-profile-value").await;
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("env-disabled-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "envMappings": [{ "envVar": "DISABLED_TOKEN", "secretKey": secret_ref }],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/worker-profiles/{id}/enable"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, token) = send(
        &app.router,
        post(&format!("/api/v1/worker-profiles/{id}/token"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{token}");
    let token = token["token"].as_str().unwrap().to_string();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/worker-profiles/{id}/disable"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app.router,
        worker_request("GET", "/api/v1/worker/env", &token, None),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert!(!body.to_string().contains("disabled-profile-value"));
}

/// A worker whose setup is switched off, or no longer lists the agent, takes nothing new,
/// but finishes and reports what it holds.
#[tokio::test]
async fn a_disabled_setup_lets_its_worker_finish_what_it_holds() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("held-{}", Uuid::now_v7()), "harnessKind": "mock",
                "agentScope": "selected", "agentIds": [app.agent_id],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap();
    let act = |action: &'static str| {
        let request = post(&format!("/api/v1/worker-profiles/{id}/{action}"), json!({}));
        send(&app.router, request)
    };
    assert_eq!(act("enable").await.0, StatusCode::OK);
    let token = act("token").await.1["token"].as_str().unwrap().to_string();
    sqlx::query(
        "UPDATE agent_versions SET spec = jsonb_set(spec, '{resources,maxConcurrentExecutions}', '2')
         WHERE agent_id = $1",
    )
    .bind(app.agent_id)
    .execute(app.store.pool())
    .await
    .unwrap();
    let run = || async {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agents/{}/executions", app.agent_id),
                json!({ "task": "go" }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    };
    run().await;
    let worker_id = format!("held-{}", Uuid::now_v7());
    let held = claim_as(&app, &token, &worker_id).await.unwrap();
    let call = |path: String, body: Value| {
        send(
            &app.router,
            worker_request("POST", &path, &token, Some(body)),
        )
    };
    let of_run = |path: &str| format!("/api/v1/worker/executions/{held}/{path}");
    assert!(call(of_run("running"), json!({})).await.0.is_success());

    // Another agent takes this one's place on the list, and the setup is switched off.
    let owner = app
        .store
        .ensure_user(app.org_id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    let other = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/worker-profiles/{id}"),
            json!({ "agentIds": [other] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(act("disable").await.0, StatusCode::OK);
    run().await;

    let beat = json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "local",
        "executions": [held] });
    let (status, body) = call("/api/v1/worker/heartbeat".into(), beat).await;
    assert!(status.is_success(), "{body}");
    let event = json!({ "kind": "status", "level": "info", "message": "still here", "data": {} });
    let (status, body) = call(of_run("events"), event).await;
    assert!(status.is_success(), "{body}");
    let (status, body) = call(
        of_run("complete"),
        json!({ "status": "succeeded", "output": { "text": "done" } }),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let ended = app.store.get_execution(app.org_id, held).await.unwrap();
    assert_eq!(ended.status, "succeeded");

    // Nothing new, and no variables.
    let (status, _) = call(
        "/api/v1/worker/claim".into(),
        json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "local" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// A worker profile's env names follow the launcher's rule (a letter or `_`, then
/// letters, digits or `_`), so a name the launcher would refuse at start is refused when
/// the profile is saved.
#[tokio::test]
async fn worker_profile_env_names_follow_the_launchers_rule() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for name in ["1START", "has-dash", "has space", "dot.name"] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/worker-profiles",
                profile_body(&format!("env-{}", Uuid::now_v7()), json!({ name: "x" })),
            ),
        )
        .await;
        assert_envelope(
            status,
            &body,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
        );
        assert_eq!(
            body["error"]["details"][0]["path"],
            format!("env.{name}"),
            "{body}"
        );
    }
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            profile_body(
                &format!("env-ok-{}", Uuid::now_v7()),
                json!({ "_PRIVATE": "a", "Mixed_Case9": "b" }),
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!(
                "/api/v1/worker-profiles/{}",
                created["id"].as_str().unwrap()
            ),
            json!({ "env": { "_PRIVATE": null, "bad-name": "c" } }),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    assert_eq!(
        body["error"]["details"][0]["path"], "env.bad-name",
        "{body}"
    );
}

/// `agentScope: selected` is an allowlist: with no agent on it the profile serves no
/// agent. Saving one is refused, and a row stored before that claims nothing (it used
/// to serve every agent).
#[tokio::test]
async fn a_selected_scope_with_no_agents_serves_no_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("none-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "agentScope": "selected",
                "agentIds": [],
            }),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    assert_eq!(body["error"]["details"][0]["path"], "agentIds", "{body}");

    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            &format!("legacy none {}", Uuid::now_v7()),
            "mock",
            "local",
            "process",
            "orbit-worker",
            "0.1.0",
            "selected",
            &[],
            None,
            &json!({}),
            &json!([]),
            &json!({}),
            false,
            false,
            false,
            false,
            &json!({}),
        )
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            Some(profile.id),
            "none-worker",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent)
        .await
        .unwrap();
    let execution = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "nobody" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: None,
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/claim",
            &issued.token,
            Some(json!({ "workerId": "none-worker", "harnesses": ["mock"], "target": "local" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["execution"].is_null(), "{body}");
    let stored = app
        .store
        .get_execution(app.org_id, execution.id)
        .await
        .unwrap();
    assert_eq!(stored.status, "queued");

    // A run the worker claimed before the upgrade still reports: only new claims stop.
    app.store
        .claim_execution(execution.id, "none-worker")
        .await
        .unwrap()
        .expect("queued");
    app.store
        .bind_execution_worker_token(execution.id, token.id)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{}/running", execution.id),
            &issued.token,
            Some(json!({})),
        ),
    )
    .await;
    assert!(status.is_success(), "{status}: {body}");

    // A row claimed before token binding is held by no known token: any token of the
    // organization reaches it, so the legacy exemption does not apply to it.
    let unbound = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "unbound" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: None,
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    app.store
        .claim_execution(unbound.id, "another-worker")
        .await
        .unwrap()
        .expect("queued");
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{}/running", unbound.id),
            &issued.token,
            Some(json!({})),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
}

/// Turning a worker profile on or off and issuing, rotating or revoking its tokens are
/// audited, like creating a token or deleting the profile.
#[tokio::test]
async fn worker_profile_and_token_changes_are_audited() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({ "name": format!("audited-{}", Uuid::now_v7()), "harnessKind": "mock" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap();
    for (path, expected) in [
        ("enable", StatusCode::OK),
        ("token", StatusCode::OK),
        ("bootstrap", StatusCode::OK),
    ] {
        let (status, body) = send(
            &app.router,
            post(&format!("/api/v1/worker-profiles/{id}/{path}"), json!({})),
        )
        .await;
        assert_eq!(status, expected, "{path}: {body}");
    }
    let (status, issued) = send(
        &app.router,
        post(
            "/api/v1/worker-tokens",
            json!({ "name": "audited", "profileId": id }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issued}");
    let token_id = issued["tokenId"].as_str().unwrap();
    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("DELETE")
            .uri(format!("/api/v1/worker-tokens/{token_id}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/worker-profiles/{id}/disable"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (records, _) = app
        .store
        .list_audit_logs(app.org_id, 100, None, None)
        .await
        .unwrap();
    let actions: Vec<&str> = records
        .iter()
        .map(|record| record.action.as_str())
        .collect();
    for action in [
        "worker_profile.enabled",
        "worker_token.rotated",
        "worker_token.issued",
        "worker_token.revoked",
        "worker_profile.disabled",
    ] {
        assert!(actions.contains(&action), "{action}: {actions:?}");
    }
    let text =
        serde_json::to_string(&records.iter().map(|r| &r.metadata).collect::<Vec<_>>()).unwrap();
    assert!(!text.contains("orbit_wk_"), "{text}");
}

#[tokio::test]
async fn worker_profile_tools_come_from_the_catalog_and_the_installer_policy() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // The catalog says which tools the default policy (`utility`) allows.
    let (status, catalog) = send(&app.router, get("/api/v1/worker-tools")).await;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    let allowed = |slug: &str| {
        catalog["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["slug"] == slug)
            .map(|tool| tool["allowed"].clone())
    };
    assert_eq!(allowed("yq"), Some(json!(true)));
    assert_eq!(allowed("kubectl"), Some(json!(false)));
    let kubectl = catalog["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["slug"] == "kubectl")
        .unwrap();
    assert_eq!(kubectl["risk"], "infrastructure");
    assert!(kubectl["suggestedApprovalRegex"].is_string());

    for (tools, message) in [
        (json!(["kubectl"]), "infrastructure"),
        (json!(["wget"]), "not in the worker tool catalog"),
        (json!(["yq", "yq"]), "listed twice"),
    ] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/worker-profiles",
                json!({
                    "name": format!("tools-bad-{}", Uuid::now_v7()),
                    "harnessKind": "mock",
                    "tools": tools,
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{tools}: {body}");
        assert_eq!(body["error"]["details"][0]["path"], "tools", "{body}");
        assert!(
            body["error"]["details"][0]["message"]
                .as_str()
                .unwrap()
                .contains(message),
            "{body}"
        );
    }

    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("tools-ok-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "tools": ["yq"],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["tools"], json!(["yq"]));
    let id = created["id"].as_str().unwrap();

    // A PATCH that does not mention tools keeps them.
    let (status, renamed) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/worker-profiles/{id}"),
            json!({ "name": format!("tools-renamed-{}", Uuid::now_v7()) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["tools"], json!(["yq"]));

    let (status, cleared) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/worker-profiles/{id}"),
            json!({ "tools": [] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["tools"], json!([]));
}

#[tokio::test]
async fn worker_profile_auth_secret_name_must_be_allowed() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for bad in [
        "orbit-orbit",
        "orbit-secrets",
        "postgres",
        "Bad_Name",
        "../x",
        "orbit-pi-auth-",
    ] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/worker-profiles",
                json!({
                    "name": format!("auth-bad-{}", Uuid::now_v7()),
                    "harnessKind": "mock",
                    "authSecretName": bad,
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {body}");
        assert_eq!(
            body["error"]["details"][0]["path"], "authSecretName",
            "{bad}"
        );
    }
    let mut ids = Vec::new();
    for ok in [
        "orbit-opencode-auth",
        "orbit-pi-auth",
        "orbit-pi-auth-team-a",
    ] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/worker-profiles",
                json!({
                    "name": format!("auth-ok-{}", Uuid::now_v7()),
                    "harnessKind": "mock",
                    "authSecretName": ok,
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{ok}: {body}");
        ids.push(body["id"].as_str().unwrap().to_string());
    }
    // Update applies the same rule.
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/worker-profiles/{}", ids[0]),
            json!({ "name": "renamed-auth", "harnessKind": "mock", "authSecretName": "orbit-orbit" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn profile_editors_cannot_bind_another_teams_auth_secret() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let m = fx.mallory_token.as_str();
    let suffix = Uuid::now_v7().simple().to_string();
    let team_a_secret = format!("orbit-pi-auth-a{}", &suffix[..20]);
    let team_b_secret = format!("orbit-pi-auth-b{}", &suffix[..20]);
    let profile_url = |id: &dyn std::fmt::Display| format!("/api/v1/worker-profiles/{id}");

    // An Owner binds team A's Secret to team A's profile.
    let (status, body) = send(
        &app.router,
        patch_json(
            &profile_url(&fx.profile_id),
            json!({ "name": "Team A worker", "harnessKind": "mock", "authSecretName": team_a_secret }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Mallory leads team B and manages its profile, but not team A's.
    let team_b = app
        .store
        .create_access_team(app.org_id, "Team B", &format!("team-b-{suffix}"), None)
        .await
        .unwrap()
        .id;
    app.store
        .upsert_team_member(team_b, fx.mallory.id, "lead")
        .await
        .unwrap();
    let team_b_profile = d2_profile(&app, "Team B worker").await;
    app.store
        .set_resource_visibility(
            app.org_id,
            "worker_profiles",
            team_b_profile,
            "team",
            Some(team_b),
        )
        .await
        .unwrap();

    // Pointing team B's profile, or a new profile, at team A's Secret is refused.
    let (status, body) = send(
        &app.router,
        auth_json(
            "PATCH",
            &profile_url(&team_b_profile),
            m,
            json!({ "name": "Team B worker", "harnessKind": "mock", "authSecretName": team_a_secret }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/worker-profiles",
            m,
            json!({ "name": format!("steal-{suffix}"), "harnessKind": "mock", "authSecretName": team_a_secret }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // A Secret no profile is bound to yet also needs an Owner.
    let (status, _) = send(
        &app.router,
        auth_json(
            "PATCH",
            &profile_url(&team_b_profile),
            m,
            json!({ "name": "Team B worker", "harnessKind": "mock", "authSecretName": team_b_secret }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let stored = app
        .store
        .get_worker_profile(app.org_id, team_b_profile)
        .await
        .unwrap();
    assert_eq!(stored.auth_secret_name, None);

    // Once an Owner binds team B's Secret, Mallory keeps it on edits, reuses it on a
    // profile of her own, and may clear it.
    let (status, body) = send(
        &app.router,
        patch_json(
            &profile_url(&team_b_profile),
            json!({ "name": "Team B worker", "harnessKind": "mock", "authSecretName": team_b_secret }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app.router,
        auth_json(
            "PATCH",
            &profile_url(&team_b_profile),
            m,
            json!({ "name": "Team B worker renamed", "harnessKind": "mock", "authSecretName": team_b_secret }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/worker-profiles",
            m,
            json!({ "name": format!("reuse-{suffix}"), "harnessKind": "mock", "authSecretName": team_b_secret }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = send(
        &app.router,
        auth_json(
            "PATCH",
            &profile_url(&team_b_profile),
            m,
            json!({ "name": "Team B worker", "harnessKind": "mock", "authSecretName": null }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["authSecretName"], Value::Null);
}

#[tokio::test]
async fn decided_approvals_are_listed_apart_from_pending_ones() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user = app
        .store
        .ensure_user(app.org_id, "decided@test.local", "Decider", UserRole::Owner)
        .await
        .unwrap();
    let agent = create_demo_agent(&app.store, app.org_id, user.id).await;
    let mut decided = Vec::new();
    for decision in ["approved", "rejected"] {
        let execution = seed_execution(&app.store, app.org_id, agent).await;
        let approval = app
            .store
            .create_approval(app.org_id, execution, json!({ "action": "d" }), None)
            .await
            .unwrap();
        app.store
            .decide_approval(app.org_id, approval.id, decision, user.id, None)
            .await
            .unwrap();
        decided.push(approval.id);
    }
    // Newer pending approvals than the limit must not crowd the decisions out.
    for _ in 0..5 {
        let execution = seed_execution(&app.store, app.org_id, agent).await;
        app.store
            .create_approval(app.org_id, execution, json!({ "action": "p" }), None)
            .await
            .unwrap();
    }

    let (status, body) = send(&app.router, get("/api/v1/approvals?status=decided&limit=2")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["items"].as_array().unwrap();
    let ids: Vec<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
    // Newest decision first.
    assert_eq!(
        ids,
        vec![
            decided[1].to_string().as_str(),
            decided[0].to_string().as_str()
        ]
    );
    assert!(rows.iter().all(|row| row["status"] != "pending"));

    let (status, body) = send(
        &app.router,
        get("/api/v1/approvals?status=pending&limit=200"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 5);
}

/// ADR 0018 step 3: skills and agents declare the command-line tools they need, the run
/// keeps their union, and a worker claims it only when it reported all of them.
#[tokio::test]
async fn runs_wait_for_a_worker_with_the_required_tools() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let suffix = &Uuid::now_v7().simple().to_string()[20..];
    let skill = |slug: String, tools: Value| json!({ "name": "Deploy", "slug": slug, "content": "Run helm.\n", "requiredTools": tools });
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/skills",
            skill(format!("bad-{suffix}"), json!(["wget"])),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "requiredTools");

    let slug = format!("deploy-{suffix}");
    let (status, body) = send(
        &app.router,
        post("/api/v1/skills", skill(slug.clone(), json!(["helm"]))),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["requiredTools"], json!(["helm"]));
    let skill_id = body["id"].as_str().unwrap().to_string();

    // Changing only the requirement is a new version.
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/skills/{skill_id}"),
            "test-token",
            json!({ "requiredTools": ["helm", "kubectl"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], 2);
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/skills/{skill_id}"),
            "test-token",
            json!({ "requiredTools": ["helm"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["requiredTools"], json!(["helm"]));

    let mut invalid = definition();
    invalid["metadata"]["name"] = json!(format!("Bad tools {suffix}"));
    invalid["spec"]["requiredTools"] = json!(["kubectl", "kubectl"]);
    let (status, body) = send(&app.router, post("/api/v1/agents", invalid)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let mut agent = definition();
    agent["metadata"]["name"] = json!(format!("Cluster {suffix}"));
    agent["spec"]["triggers"] = json!([]);
    agent["spec"]["skills"] = json!([slug]);
    agent["spec"]["requiredTools"] = json!(["kubectl"]);
    let (status, body) = send(&app.router, post("/api/v1/agents", agent)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let agent_id = body["id"].as_str().unwrap().to_string();
    let (status, body) = send(&app.router, get("/api/v1/agents?limit=100")).await;
    assert_eq!(status, StatusCode::OK);
    let summary = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == agent_id.as_str())
        .unwrap();
    assert_eq!(summary["requiredTools"], json!(["kubectl"]));

    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{agent_id}/executions"),
            "test-token",
            json!({ "task": "deploy" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["requiredTools"], json!(["helm", "kubectl"]));
    let execution = body["id"].as_str().unwrap().to_string();

    let token = worker_token(&app.store, app.org_id, "tools-worker").await;
    let claim = |tools: Option<Value>| {
        let mut body =
            json!({ "workerId": "tools-worker", "harnesses": ["mock"], "target": "local" });
        if let Some(tools) = tools {
            body["tools"] = tools;
        }
        worker_request("POST", "/api/v1/worker/claim", &token, Some(body))
    };
    // An older worker sends no tools; a worker with only kubectl lacks helm. Unknown
    // slugs are ignored rather than refused.
    for tools in [None, Some(json!(["kubectl", "wget"]))] {
        let (status, body) = send(&app.router, claim(tools)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["execution"].is_null(), "{body}");
    }
    let (status, body) = send(&app.router, claim(Some(json!(["helm", "kubectl"])))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["execution"]["execution"]["id"], execution.as_str());
    assert_eq!(
        body["execution"]["execution"]["requiredTools"],
        json!(["helm", "kubectl"])
    );
}

/// E18: a decided approval names the decider by email, in the decision response and the
/// list.
#[tokio::test]
async fn decided_approvals_carry_the_decider_email() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _policy = approvals_without_four_eyes(&app).await;
    let (status, execution) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "decider email" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{execution}");
    let execution_id = Uuid::parse_str(execution["id"].as_str().unwrap()).unwrap();
    let approval = app
        .store
        .create_approval(
            app.org_id,
            execution_id,
            json!({ "capability": "issues.comment", "effect": "write" }),
            None,
        )
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/approvals/{}/approve", approval.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["decidedByEmail"], "api@test.local", "{body}");
    let (_, list) = send(
        &app.router,
        get(&format!(
            "/api/v1/approvals?status=decided&executionId={execution_id}"
        )),
    )
    .await;
    let listed = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == approval.id.to_string())
        .expect("listed");
    assert_eq!(listed["decidedByEmail"], "api@test.local");
}

/// #88: the worker API grants a runtime's instance lease to one worker, fences off a
/// previous holder, takes the instance away when the runtime stops, and the runtime
/// API shows who holds it.
#[tokio::test]
async fn runtime_instance_lease_is_granted_to_one_worker_and_shown() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token_a = worker_token(&app.store, app.org_id, "lease-a").await;
    let token_b = worker_token(&app.store, app.org_id, "lease-b").await;
    let user = app
        .store
        .ensure_user(app.org_id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    let agent_id = create_demo_agent(&app.store, app.org_id, user.id).await;
    let runtime = app
        .store
        .create_agent_runtime(app.org_id, agent_id, "watch", "mock", 3600, None)
        .await
        .unwrap();
    let base = format!("/api/v1/worker/runtimes/{}/instance", runtime.id);
    let post = |path: String, token: &str, body: Value| {
        send(
            &app.router,
            worker_request("POST", &path, token, Some(body)),
        )
    };

    // No worker token, no lease.
    let (status, _) = post(
        format!("{base}/lease"),
        "not-a-token",
        json!({ "workerId": "a" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = post(
        format!("{base}/lease"),
        &token_a,
        json!({ "workerId": " " }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let (status, body) = post(
        format!("{base}/lease"),
        &token_a,
        json!({ "workerId": "a" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["fence"], 1);
    assert_eq!(body["leaseSeconds"], 90);

    // The second worker is refused with the error envelope.
    let (status, body) = post(
        format!("{base}/lease"),
        &token_b,
        json!({ "workerId": "b" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    assert!(body["error"]["requestId"].is_string());

    // Renewal reports the state; a worker that is not the holder is told it holds nothing.
    let (status, body) = post(
        format!("{base}/renew"),
        &token_a,
        json!({ "workerId": "a", "fence": 1, "state": "idle" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["held"], true);
    let (status, body) = post(
        format!("{base}/renew"),
        &token_b,
        json!({ "workerId": "a", "fence": 1, "state": "busy" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["held"], false);
    let (status, body) = post(
        format!("{base}/renew"),
        &token_a,
        json!({ "workerId": "a", "fence": 1, "state": "running" }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown state: {body}"
    );

    // The runtime API shows the instance, and nothing that identifies the token.
    let (status, shown) = send(
        &app.router,
        auth_get(&format!("/api/v1/agents/{agent_id}/runtime"), "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["instance"]["workerId"], "a");
    assert_eq!(shown["instance"]["state"], "idle");
    assert!(shown["instance"]["leaseUntil"].is_string());
    let text = shown.to_string();
    for hidden in [
        "instanceTokenId",
        "instanceFence",
        "instanceWorkerId",
        "token",
    ] {
        assert!(!text.contains(hidden), "{hidden} is exposed: {text}");
    }

    // A runtime in another organization does not exist for this worker.
    let other = app
        .store
        .create_organization(
            &format!("lease-other-{}", Uuid::now_v7()),
            "Other",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap();
    let foreign = worker_token(&app.store, other.id, "lease-foreign").await;
    for path in ["lease", "renew", "release"] {
        let (status, body) = post(
            format!("{base}/{path}"),
            &foreign,
            json!({ "workerId": "a", "fence": 1, "state": "idle" }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
    }

    // Stopping the runtime takes the instance away at the next renewal.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{agent_id}/runtime/stop"),
            "test-token",
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("instance").is_none(), "{body}");
    let (_, body) = post(
        format!("{base}/renew"),
        &token_a,
        json!({ "workerId": "a", "fence": 1, "state": "idle" }),
    )
    .await;
    assert_eq!(body["held"], false);
    let (status, body) = post(
        format!("{base}/lease"),
        &token_a,
        json!({ "workerId": "a" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _) = post(
        format!("{base}/release"),
        &token_a,
        json!({ "workerId": "a", "fence": 1 }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// Reading an agent's runtime needs sight of the agent, like its executions; starting,
/// stopping and restarting it need manage access.
#[tokio::test]
async fn an_agents_runtime_is_readable_by_whoever_sees_the_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // Other tests tick every running runtime; this one is stopped before the lock ends.
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let owner = owner_user(&app).await;
    let agent_id = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let path = format!("/api/v1/agents/{agent_id}/runtime");
    // An interval outside 5 to 86400 seconds is refused, not silently clamped (#443).
    for interval in [0, 4, 86_401] {
        let (status, body) = send(
            &app.router,
            post(
                &path,
                json!({ "harness": "mock", "intervalSeconds": interval }),
            ),
        )
        .await;
        assert_envelope(
            status,
            &body,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
        );
        assert_eq!(
            body["error"]["details"][0]["path"], "intervalSeconds",
            "{body}"
        );
    }
    let (status, started) = send(&app.router, post(&path, json!({ "harness": "mock" }))).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let viewer = app
        .store
        .ensure_user(
            app.org_id,
            &format!("runtime-viewer-{}@test.local", Uuid::now_v7()),
            "Viewer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, viewer.id, "runtime-viewer").await;
    let (status, body) = send(&app.router, auth_get(&path, &token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], started["id"]);
    let (status, body) = send(
        &app.router,
        auth_post(&format!("{path}/stop"), &token, json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(&app.router, post(&format!("{path}/stop"), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// #88: every runtime response says what the runtime is doing (`phase`), and Restart
/// acts on a running runtime in place: its run is cancelled, the backoff is cleared
/// without counting the failure again, the next run is due at once, and the worker
/// that keeps its instance loses the lease.
#[tokio::test]
async fn restarting_a_runtime_keeps_it_clears_the_backoff_and_takes_the_instance() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let pool = raw_pool().await;
    let user = app
        .store
        .ensure_user(app.org_id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    let agent_id = create_demo_agent(&app.store, app.org_id, user.id).await;
    let path = format!("/api/v1/agents/{agent_id}/runtime");
    let restart = format!("{path}/restart");
    let tick = || async {
        orbit_api::background::runtime_tick(&app.state)
            .await
            .unwrap()
    };
    let shown = || async {
        let (status, body) = send(&app.router, auth_get(&path, "test-token")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    };

    // Nothing to restart yet.
    let (status, body) = send(&app.router, auth_post(&restart, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Started: `starting` until its first execution exists, then `running`.
    let (status, started) = send(
        &app.router,
        auth_post(&path, "test-token", json!({ "harness": "mock" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    assert_eq!(started["status"], "running");
    assert_eq!(started["phase"], "starting");
    assert!(started["phaseReason"]
        .as_str()
        .unwrap()
        .contains("first execution"));
    let runtime_id: Uuid = started["id"].as_str().unwrap().parse().unwrap();
    tick().await;
    let first = runtime_row(&app, agent_id).await.last_execution_id.unwrap();
    let body = shown().await;
    assert_eq!(body["phase"], "running");
    assert!(body.get("phaseReason").is_none(), "{body}");
    assert!(body.get("restartedAt").is_none_or(Value::is_null), "{body}");

    // A worker takes the instance: `starting` until it reports the instance as up.
    let worker = worker_token(&app.store, app.org_id, "restart-a").await;
    let lease = |action: &'static str, body: Value| {
        send(
            &app.router,
            worker_request(
                "POST",
                &format!("/api/v1/worker/runtimes/{runtime_id}/instance/{action}"),
                &worker,
                Some(body),
            ),
        )
    };
    let (status, grant) = lease("lease", json!({ "workerId": "a" })).await;
    assert_eq!(status, StatusCode::OK, "{grant}");
    assert_eq!(grant["fence"], 1);
    let body = shown().await;
    assert_eq!(body["phase"], "starting");
    assert_eq!(body["phaseReason"], "its harness instance is starting");
    let (_, renewed) = lease(
        "renew",
        json!({ "workerId": "a", "fence": 1, "state": "degraded" }),
    )
    .await;
    assert_eq!(renewed["held"], true);
    let body = shown().await;
    assert_eq!(body["phase"], "degraded");
    assert_eq!(body["phaseReason"], "its harness instance is degraded");
    lease(
        "renew",
        json!({ "workerId": "a", "fence": 1, "state": "idle" }),
    )
    .await;
    assert_eq!(shown().await["phase"], "running");

    // A failed execution degrades the runtime at once. The loop counts it only when the
    // next execution is due, an interval later; then it is backing off.
    fail_execution(&pool, first).await;
    let body = shown().await;
    assert_eq!(body["phase"], "degraded");
    assert_eq!(body["phaseReason"], "the last execution failed");
    assert_eq!(body["consecutiveFailures"], 0, "not counted yet");
    make_runtime_due(&pool, runtime_id).await;
    tick().await;
    let body = shown().await;
    assert_eq!(body["phase"], "degraded");
    assert_eq!(
        body["phaseReason"],
        "the last execution failed; retrying with backoff"
    );
    assert_eq!(body["consecutiveFailures"], 1);

    // Restart ends one execution and causes the next: it needs both permissions.
    for (name, scopes) in [
        (
            "restart-no-create",
            ["agents:read", "executions:read", "executions:cancel"],
        ),
        (
            "restart-no-cancel",
            ["agents:read", "executions:read", "executions:create"],
        ),
    ] {
        let token = token_with_scopes(&app.store, app.org_id, user.id, name, &scopes).await;
        let (status, body) = send(&app.router, auth_post(&restart, &token, json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{name}: {body}");
    }
    assert_eq!(runtime_row(&app, agent_id).await.consecutive_failures, 1);

    let (status, body) = send(&app.router, auth_post(&restart, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], runtime_id.to_string(), "restarted in place");
    assert_eq!(body["status"], "running");
    assert_eq!(body["phase"], "starting");
    assert!(body["phaseReason"].as_str().unwrap().contains("restarted"));
    assert!(body["restartedAt"].is_string());
    assert_eq!(body["consecutiveFailures"], 0);
    assert!(body.get("lastError").is_none_or(Value::is_null), "{body}");
    assert!(body.get("instance").is_none(), "{body}");
    let row = runtime_row(&app, agent_id).await;
    assert_eq!(row.failed_execution_id, Some(first));
    assert!(row.next_run_at <= chrono::Utc::now());
    assert!(row.instance_worker_id.is_none() && row.instance_lease_until.is_none());
    assert_eq!(row.instance_fence, 1, "the fence only grows with a grant");

    // The holder learns it at its next renewal and can take a new lease.
    let (_, renewed) = lease(
        "renew",
        json!({ "workerId": "a", "fence": 1, "state": "idle" }),
    )
    .await;
    assert_eq!(renewed["held"], false);
    let (status, _) = lease("release", json!({ "workerId": "a", "fence": 1 })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // The next execution is created at once, and the failure is not counted again.
    tick().await;
    let row = runtime_row(&app, agent_id).await;
    let second = row.last_execution_id.unwrap();
    assert_ne!(second, first);
    assert_eq!(row.consecutive_failures, 0);
    assert_eq!(shown().await["phase"], "running");
    let (status, grant) = lease("lease", json!({ "workerId": "a" })).await;
    assert_eq!(status, StatusCode::OK, "{grant}");
    assert_eq!(grant["fence"], 2);

    // A failure the tick has not seen yet is answered by the restart, not counted
    // afterwards: no backoff follows.
    fail_execution(&pool, second).await;
    let (status, body) = send(&app.router, auth_post(&restart, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick().await;
    let row = runtime_row(&app, agent_id).await;
    let third = row.last_execution_id.unwrap();
    assert_ne!(third, second);
    assert_eq!(row.consecutive_failures, 0);
    assert!(row.last_error.is_none());

    // An execution in progress is cancelled, and a cancelled one is not a failure.
    let (status, _) = send(&app.router, auth_post(&restart, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let (state, cancel): (String, bool) =
        sqlx::query_as("SELECT status, cancel_requested FROM executions WHERE id = $1")
            .bind(third)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((state.as_str(), cancel), ("cancelled", true));
    tick().await;
    let row = runtime_row(&app, agent_id).await;
    assert_ne!(row.last_execution_id, Some(third));
    assert_eq!(row.consecutive_failures, 0);
    assert_eq!(execution_count(&pool, agent_id).await, 4);

    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("agent.runtime_restarted"))
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .filter(|row| row.target_id == Some(agent_id))
            .count(),
        3
    );

    // A stopping runtime is not revived, and a stopped one is gone.
    let (status, body) = send(
        &app.router,
        auth_post(&format!("{path}/stop"), "test-token", json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["phase"], "stopping");
    let (status, body) = send(&app.router, auth_post(&restart, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    assert_eq!(runtime_row(&app, agent_id).await.status, "stopping");
    tick().await;
    assert_eq!(runtime_row(&app, agent_id).await.status, "stopped");
    let (status, _) = send(&app.router, auth_post(&restart, "test-token", json!({}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// #88: the failure count on the runtime row lags. The loop counts a failure when the
/// next execution is due and clears the count when it creates the execution after a
/// successful one. The phase reads the latest execution, so a runtime that recovered is
/// not shown as degraded for another interval.
#[tokio::test]
async fn a_runtimes_phase_follows_its_latest_execution_not_the_lagging_count() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let pool = raw_pool().await;
    let user = app
        .store
        .ensure_user(app.org_id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    let agent_id = create_demo_agent(&app.store, app.org_id, user.id).await;
    let path = format!("/api/v1/agents/{agent_id}/runtime");
    let tick = || async {
        orbit_api::background::runtime_tick(&app.state)
            .await
            .unwrap()
    };
    let shown = || async {
        let (status, body) = send(&app.router, auth_get(&path, "test-token")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    };
    let (status, started) = send(
        &app.router,
        auth_post(
            &path,
            "test-token",
            json!({ "harness": "mock", "intervalSeconds": 3600 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let runtime_id: Uuid = started["id"].as_str().unwrap().parse().unwrap();
    tick().await;
    let first = runtime_row(&app, agent_id).await.last_execution_id.unwrap();

    // Failed and counted: backing off.
    fail_execution(&pool, first).await;
    make_runtime_due(&pool, runtime_id).await;
    tick().await;
    assert_eq!(shown().await["phase"], "degraded");

    // The retry is created after the backoff. Until it ends, nothing says it worked.
    make_runtime_due(&pool, runtime_id).await;
    tick().await;
    let retry = runtime_row(&app, agent_id).await.last_execution_id.unwrap();
    assert_ne!(retry, first);
    let body = shown().await;
    assert_eq!(body["phase"], "degraded");
    assert_eq!(body["phaseReason"], "retrying after a failed execution");

    // It succeeds. The count stays until the next execution is created, an hour from
    // now; the runtime is running now.
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(retry)
        .execute(&pool)
        .await
        .unwrap();
    tick().await;
    let row = runtime_row(&app, agent_id).await;
    assert_eq!(
        row.last_execution_id,
        Some(retry),
        "the next one is not due"
    );
    assert_eq!(row.consecutive_failures, 1, "the count is cleared later");
    let body = shown().await;
    assert_eq!(body["phase"], "running");
    assert!(body.get("phaseReason").is_none(), "{body}");
    assert_eq!(body["consecutiveFailures"], 1);

    // The loop could not create the next execution and says why: not `running`.
    state_store_delay(&app, runtime_id).await;
    let body = shown().await;
    assert_eq!(body["phase"], "degraded");
    assert_eq!(
        body["phaseReason"],
        "the runtime loop reported a problem; see the last error"
    );
    assert_eq!(body["lastError"], "run delayed: too many runs this hour");

    let (status, _) = send(
        &app.router,
        auth_post(&format!("{path}/stop"), "test-token", json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    tick().await;
    assert_eq!(runtime_row(&app, agent_id).await.status, "stopped");
}

/// #697: a GitLab commit, push or merge request is approvable only with a version 2
/// proposal that names the project by instance and id, for the run's own attempt
/// when it has one. It is confirmed with the exact object, spent once, and refused
/// when the target, the policy or the worker changed. A request without a proposal,
/// as an older worker sends it, can only be rejected.
#[tokio::test]
async fn gitlab_proposals_are_bound_to_the_project_and_attempt_and_used_once() {
    use orbit_contracts::binding::DeliveryBinding;
    use orbit_contracts::proposal::{policy_hash, BoundProposal, GitProposal};
    use orbit_domain::work::{CodeHost, CodeHostKind};
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let _policy = approvals_without_four_eyes(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let owner = owner_user(&app).await;
    let gitlab = GitlabIntentFixture::start().await;
    const PROJECT: &str = GitlabIntentFixture::PROJECT;
    const ID: u64 = GitlabIntentFixture::PROJECT_ID;
    let policy = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":["node-test-v1"]}});
    let (team, team_connection) = gitlab.team(&app, Some(&policy)).await;
    // A connection of a self-managed instance with an allowlist, for a run that is not
    // held to a delivery binding.
    let connector = store
        .get_connector_by_slug(org, "gitlab")
        .await
        .unwrap()
        .unwrap();
    const BASE: &str = "https://gitlab.review.example/api/v4";
    let free_connection = store
        .create_connection(
            org,
            connector.id,
            &format!("gitlab-review-{}", Uuid::now_v7()),
            &json!({ "baseUrl": BASE, "allowedProjects": [PROJECT] }),
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .id;
    let operations = ["repo.commit", "repo.push", "merge_requests.create"];
    let mut def: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    def.metadata.name = format!("GitLab reviewed {}", Uuid::now_v7());
    def.spec.autonomy.level = 3;
    def.spec.connectors = [free_connection, team_connection]
        .into_iter()
        .map(|connection| orbit_domain::ConnectorBinding {
            connector: "gitlab".into(),
            connection_id: Some(connection),
            alias: None,
            // The three reviewed writes, and the three as one call (#672).
            capabilities: operations
                .iter()
                .chain([&orbit_contracts::proposal::DELIVER])
                .map(|op| op.to_string())
                .collect(),
        })
        .collect();
    let (agent, version) = store.create_agent(org, Some(owner.id), &def).await.unwrap();
    store
        .set_agent_status(org, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    let rules = store
        .effective_tool_policy_rules(org, agent.id)
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "gitlab-review-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let stranger = worker_token(store, org, "gitlab-review-stranger").await;
    // An execution claimed by the worker and running: its dispatch time and context.
    let begin = |execution: Uuid| {
        let (app, token) = (&app, token.clone());
        let worker = worker.id;
        async move {
            app.store
                .claim_execution(execution, "gitlab-review-worker")
                .await
                .unwrap()
                .unwrap();
            app.store
                .bind_execution_worker_token(execution, worker)
                .await
                .unwrap();
            let base = format!("/api/v1/worker/executions/{execution}");
            let running =
                worker_request("POST", &format!("{base}/running"), &token, Some(json!({})));
            assert!(send(&app.router, running).await.0.is_success());
            let context = worker_request("GET", &format!("{base}/context"), &token, None);
            let (status, context) = send(&app.router, context).await;
            assert_eq!(status, StatusCode::OK, "{context}");
            let started = app
                .store
                .get_execution(app.org_id, execution)
                .await
                .unwrap()
                .started_at
                .unwrap();
            (started, context)
        }
    };
    let submit =
        |body: Value| worker_request("POST", "/api/v1/worker/approvals", &token, Some(body));
    let approve = |id: &str, comment: &str| {
        post(
            &format!("/api/v1/approvals/{id}/approve"),
            json!({"comment":comment}),
        )
    };
    let consume_as = |key: &str, execution: Uuid, id: &str, digest: &str| {
        worker_request(
            "POST",
            &format!("/api/v1/worker/approvals/{id}/consume"),
            key,
            Some(json!({"executionId":execution,"digest":digest})),
        )
    };
    let arguments = |operation: &str| match operation {
        "repo.commit" => json!({"message": "Fix the intro"}),
        "repo.push" => json!({"branch": "orbit/12"}),
        _ => json!({"sourceBranch": "orbit/12", "title": "Fix the intro"}),
    };
    let request = |execution: Uuid, p: &BoundProposal| {
        json!({"executionId": execution, "action": {
            "connector": "gitlab", "capability": p.change.operation,
            "connectionId": p.change.connection_id,
            "arguments": arguments(&p.change.operation), "argumentsTruncated": false,
            "proposal": p, "proposalDigest": p.digest()}})
    };
    let id_of = |body: &Value| body["id"].as_str().unwrap().to_owned();

    // ---- A run that is not held to a delivery binding ----
    let execution = new_execution(&app, agent.id).await;
    let (started, context) = begin(execution).await;
    assert_eq!(context["deliveryAttempt"], Value::Null, "{context}");
    let free = |operation: &str, head: &str| {
        let args = arguments(operation);
        BoundProposal {
            version: 2,
            instance: CodeHost::from_api_base(CodeHostKind::Gitlab, BASE).unwrap(),
            repository_id: ID,
            attempt_digest: None,
            change: GitProposal {
                version: 2,
                operation: operation.into(),
                repository: PROJECT.into(),
                connection_id: free_connection,
                base: "main".into(),
                branch: "orbit/12".into(),
                base_sha: "1".repeat(40),
                head: head.repeat(40),
                tree: "3".repeat(40),
                paths: if operation == "merge_requests.create" {
                    vec![]
                } else {
                    vec!["README.md".into()]
                },
                dispatched_at: started,
                arguments_hash: orbit_domain::canonical_checksum(&args),
                policy_hash: policy_hash(
                    version.id,
                    3,
                    def.spec.autonomy.approval_mode,
                    &rules,
                    &json!({ "baseUrl": BASE, "allowedProjects": [PROJECT] }),
                ),
            },
        }
    };

    // No proposal, as a worker from before this change sends it: never a request a
    // person can approve. The same for a GitHub-shaped proposal.
    for operation in operations {
        let p = free(operation, "2");
        let mut bare = request(execution, &p);
        for key in ["proposal", "proposalDigest"] {
            bare["action"].as_object_mut().unwrap().remove(key);
        }
        let (status, body) = send(&app.router, submit(bare.clone())).await;
        assert_eq!(status, StatusCode::CONFLICT, "{operation} {body}");
        let mut github_shaped = request(execution, &p);
        let mut change = p.change.clone();
        change.version = 1;
        change.repository = "acme/api".into();
        github_shaped["action"]["proposal"] = json!(change);
        github_shaped["action"]["proposalDigest"] = json!(change.digest());
        assert!(
            send(&app.router, submit(github_shaped))
                .await
                .0
                .is_client_error(),
            "{operation}"
        );
        // One recorded before the upgrade stays visible and can only be rejected.
        let legacy = store
            .create_approval(org, execution, bare["action"].clone(), None)
            .await
            .unwrap();
        let (status, body) = send(&app.router, approve(&legacy.id.to_string(), "yes")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{operation} {body}");
        let wait = worker_request(
            "GET",
            &format!(
                "/api/v1/worker/approvals/{}/wait?executionId={execution}&seconds=1",
                legacy.id
            ),
            &token,
            None,
        );
        assert_eq!(send(&app.router, wait).await.0, StatusCode::CONFLICT);
        let reject = post(
            &format!("/api/v1/approvals/{}/reject", legacy.id),
            json!({}),
        );
        assert_eq!(send(&app.router, reject).await.0, StatusCode::OK);
    }
    assert_eq!(
        store.count_pending_approvals(org, execution).await.unwrap(),
        0
    );

    // Refused: another instance, a project outside the connection's allowlist, an
    // attempt digest on a run that has no attempt, and another policy.
    let p = free("repo.push", "2");
    let mut elsewhere = p.clone();
    elsewhere.instance =
        CodeHost::from_api_base(CodeHostKind::Gitlab, "https://gitlab.com/api/v4").unwrap();
    let mut outside = p.clone();
    outside.change.repository = "acme/platform/other".into();
    let mut claimed = p.clone();
    claimed.attempt_digest = Some("d".repeat(64));
    let mut loosened = p.clone();
    loosened.change.policy_hash = "0".repeat(64);
    for (what, bad) in [
        ("instance", elsewhere),
        ("allowlist", outside),
        ("attempt", claimed),
        ("policy", loosened),
    ] {
        let (status, body) = send(&app.router, submit(request(execution, &bad))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{what} {body}");
    }

    // Accepted, reconnected, and replaced when the commit changes.
    let (status, first) = send(&app.router, submit(request(execution, &p))).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let again = send(&app.router, submit(request(execution, &p))).await.1;
    assert_eq!(again["id"], first["id"]);
    let p = free("repo.push", "4");
    let next = send(&app.router, submit(request(execution, &p))).await.1;
    let id = id_of(&next);
    assert_ne!(next["id"], first["id"]);
    let status_of = |id: String| async move {
        store
            .get_approval(org, id.parse().unwrap())
            .await
            .unwrap()
            .status
    };
    assert_eq!(status_of(id_of(&first)).await, "expired");

    // The reviewer is shown the project by instance and id, and the worker's diff for
    // exactly this proposal. Evidence for the Git change alone is not accepted.
    let evidence = |digest: String| {
        json!({"version":1,"digest":digest,"base":p.change.base_sha,"target":p.change.head,
            "filesOmitted":0,"files":[
            {"path":"README.md","change":"modified","kind":"text","oldMode":"100644","newMode":"100644",
             "oldId":"a".repeat(40),"newId":"b".repeat(40),"oldBytes":4,"newBytes":9,"additions":1,"deletions":1,
             "sameContentAs":null,"patch":"@@ -1 +1 @@\n-old\n+new line\n","withheld":null,"redacted":false}]})
    };
    let upload = |key: &str, evidence: Value| {
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{execution}/review-evidence"),
            key,
            Some(json!({"proposal": p, "evidence": evidence})),
        )
    };
    assert!(
        send(&app.router, upload(&token, evidence(p.change.digest())))
            .await
            .0
            .is_client_error()
    );
    assert_eq!(
        send(&app.router, upload(&stranger, evidence(p.digest())))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, body) = send(&app.router, upload(&token, evidence(p.digest()))).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, review) = send(&app.router, get(&format!("/api/v1/approvals/{id}/review"))).await;
    assert_eq!(status, StatusCode::OK, "{review}");
    assert_eq!(
        json!([
            review["codeHost"],
            review["instance"],
            review["repositoryId"],
            review["repository"],
            review["operation"],
            review["branch"],
            review["base"],
            review["head"],
            review["reviewedKind"],
            review["digest"],
            review["staleReason"],
            review["evidenceComplete"],
            review["evidence"]["files"][0]["path"]
        ]),
        json!([
            "gitlab",
            "https://gitlab.review.example",
            ID,
            PROJECT,
            "repo.push",
            "orbit/12",
            "main",
            p.change.head,
            "commit",
            p.digest(),
            null,
            true,
            "README.md"
        ])
    );

    // Confirmed with the exact object, then spent once by the worker that holds it.
    assert_eq!(
        send(&app.router, approve(&id, "yes")).await.0,
        StatusCode::CONFLICT
    );
    let (status, body) = send(&app.router, approve(&id, &p.change.review_comment())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for (key, digest) in [
        (&token, "wrong".to_owned()),
        (&token, p.change.digest()),
        (&stranger, p.digest()),
    ] {
        let status = send(&app.router, consume_as(key, execution, &id, &digest))
            .await
            .0;
        assert!(status.is_client_error(), "{status}");
    }
    let (one, two) = tokio::join!(
        send(&app.router, consume_as(&token, execution, &id, &p.digest())),
        send(&app.router, consume_as(&token, execution, &id, &p.digest()))
    );
    assert!(
        matches!((one.0.as_u16(), two.0.as_u16()), (204, 409) | (409, 204)),
        "{one:?} {two:?}"
    );
    let saved = store.get_approval(org, id.parse().unwrap()).await.unwrap();
    assert!(saved.requested_action["consumedAt"].is_string());

    // A merge request and a commit are reviewed the same way. Two reviewers who decide
    // at the same moment: one decision stands.
    let merge = free("merge_requests.create", "4");
    let (status, asked) = send(&app.router, submit(request(execution, &merge))).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let merge_id = id_of(&asked);
    let (yes, no) = tokio::join!(
        send(
            &app.router,
            approve(&merge_id, &merge.change.review_comment())
        ),
        send(
            &app.router,
            post(&format!("/api/v1/approvals/{merge_id}/reject"), json!({}))
        )
    );
    assert!(
        matches!((yes.0.as_u16(), no.0.as_u16()), (200, 409) | (409, 200)),
        "{yes:?} {no:?}"
    );
    let decided = status_of(merge_id.clone()).await;
    assert_eq!(
        decided,
        if yes.0 == StatusCode::OK {
            "approved"
        } else {
            "rejected"
        }
    );
    let spend = send(
        &app.router,
        consume_as(&token, execution, &merge_id, &merge.digest()),
    )
    .await
    .0;
    assert_eq!(
        spend == StatusCode::NO_CONTENT,
        decided == "approved",
        "{spend}"
    );
    let commit = free("repo.commit", "4");
    let (status, asked) = send(&app.router, submit(request(execution, &commit))).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    // A commit is confirmed by its tree, not by the parent commit.
    let commit_id = id_of(&asked);
    let by_head = format!("reviewed {}", commit.change.head);
    assert_eq!(
        send(&app.router, approve(&commit_id, &by_head)).await.0,
        StatusCode::CONFLICT
    );
    let by_tree = format!("reviewed {}", commit.change.tree);
    assert_eq!(
        send(&app.router, approve(&commit_id, &by_tree)).await.0,
        StatusCode::OK
    );

    // ---- #672: one request for the commit, the push and the merge request ----
    // It passes the same checks of instance, project and policy, needs every step's
    // capability on the connection, is confirmed with the commit, and its one
    // decision covers one receipt for the push and one for the merge request.
    let deliver = orbit_contracts::proposal::DELIVER;
    let deliver_args = json!({"message": "Fix the intro", "branch": "orbit/12",
        "base": "main", "title": "Fix the intro"});
    let mut delivery = free("repo.push", "7");
    delivery.change.operation = deliver.into();
    delivery.change.arguments_hash = orbit_domain::canonical_checksum(&deliver_args);
    let ask = |p: &BoundProposal| {
        submit(json!({"executionId": execution, "action": {
            "connector": "gitlab", "capability": deliver, "connectionId": free_connection,
            "arguments": deliver_args, "argumentsTruncated": false,
            "proposal": p, "proposalDigest": p.digest()}}))
    };
    let limit = |scopes: &'static [&'static str]| {
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE connections SET scopes = $2 WHERE id = $1")
                .bind(free_connection)
                .bind(scopes)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    limit(&["repo.commit", "repo.push", "repo.deliver"]).await;
    let (status, body) = send(&app.router, ask(&delivery)).await;
    assert_eq!(status, StatusCode::CONFLICT, "no merge request: {body}");
    limit(&[]).await;
    let mut elsewhere = delivery.clone();
    elsewhere.instance =
        CodeHost::from_api_base(CodeHostKind::Gitlab, "https://gitlab.com/api/v4").unwrap();
    let (status, body) = send(&app.router, ask(&elsewhere)).await;
    assert_eq!(status, StatusCode::CONFLICT, "another instance: {body}");
    let (status, asked) = send(&app.router, ask(&delivery)).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let delivery_id = id_of(&asked);
    // The card: the worker's diff for this proposal, and the commit to confirm.
    let diff = json!({"proposal": delivery, "evidence": {"version": 1,
        "digest": delivery.digest(), "base": delivery.change.base_sha,
        "target": delivery.change.head, "filesOmitted": 0, "files": [
        {"path": "README.md", "change": "modified", "kind": "text", "oldMode": "100644",
         "newMode": "100644", "oldId": "a".repeat(40), "newId": "b".repeat(40),
         "oldBytes": 4, "newBytes": 9, "additions": 1, "deletions": 1,
         "sameContentAs": null, "patch": "@@ -1 +1 @@\n-old\n+new line\n",
         "withheld": null, "redacted": false}]}});
    let uploaded = worker_request(
        "POST",
        &format!("/api/v1/worker/executions/{execution}/review-evidence"),
        &token,
        Some(diff),
    );
    let (status, body) = send(&app.router, uploaded).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, review) = send(
        &app.router,
        get(&format!("/api/v1/approvals/{delivery_id}/review")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{review}");
    assert_eq!(
        json!([
            review["operation"],
            review["repositoryId"],
            review["branch"],
            review["base"],
            review["head"],
            review["reviewedKind"],
            review["staleReason"],
            review["evidenceComplete"],
            review["evidence"]["files"][0]["path"]
        ]),
        json!([
            deliver,
            ID,
            "orbit/12",
            "main",
            delivery.change.head,
            "commit",
            null,
            true,
            "README.md"
        ]),
        "{review}"
    );
    let by_tree = format!("reviewed {}", delivery.change.tree);
    assert_eq!(
        send(&app.router, approve(&delivery_id, &by_tree)).await.0,
        StatusCode::CONFLICT
    );
    let (status, body) = send(
        &app.router,
        approve(&delivery_id, &delivery.change.review_comment()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let spend = consume_as(&token, execution, &delivery_id, &delivery.digest());
    assert_eq!(send(&app.router, spend).await.0, StatusCode::NO_CONTENT);
    let post_write = |body: Value| {
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{execution}/bound-writes"),
            &token,
            Some(body),
        )
    };
    let intent = |capability: &'static str, sha: &str| {
        let mut intent = json!({"phase": "intent", "version": 2, "writeId": Uuid::now_v7(),
            "capability": capability, "dispatchedAt": started,
            "connectionId": free_connection, "instance": delivery.instance,
            "repositoryId": ID, "repository": PROJECT, "branch": "orbit/12", "sha": sha,
            "approvalId": delivery_id, "proposalDigest": delivery.digest()});
        if capability == "merge_requests.create" {
            intent["base"] = json!("main");
        }
        intent
    };
    let head = delivery.change.head.clone();
    for capability in ["repo.push", "merge_requests.create"] {
        let other = intent(capability, &"9".repeat(40));
        let (status, _) = send(&app.router, post_write(other)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{capability}: another commit");
        let reserved = intent(capability, &head);
        let (status, body) = send(&app.router, post_write(reserved.clone())).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{capability}: {body}");
        let mut done = json!({"phase": "confirmation", "writeId": reserved["writeId"],
            "capability": capability, "repositoryId": ID, "branch": "orbit/12", "sha": head});
        if capability == "merge_requests.create" {
            done["changeRequest"] = json!({"number": 7, "id": 9007, "base": "main",
                "baseSha": delivery.change.base_sha, "sourceRepositoryId": ID,
                "targetRepositoryId": ID});
        }
        let (status, body) = send(&app.router, post_write(done)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{capability}: {body}");
        // The same step again is another write, which the one decision does not cover.
        let (status, body) = send(&app.router, post_write(intent(capability, &head))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{capability}: {body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .is_some_and(|m| !m.contains("no confirmed result")),
            "{capability}: {body}"
        );
    }

    // An expired request is neither approved nor spent.
    let late = free("repo.push", "5");
    let late_id = id_of(&send(&app.router, submit(request(execution, &late))).await.1);
    sqlx::query("UPDATE approvals SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(late_id.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    assert!(send(
        &app.router,
        approve(&late_id, &late.change.review_comment())
    )
    .await
    .0
    .is_client_error());
    assert_eq!(
        send(
            &app.router,
            consume_as(&token, execution, &late_id, &late.digest())
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    // The connection is pointed at another instance after the approval: not spent.
    // Pointed back, the same approval is still good, once.
    let moved = free("repo.push", "6");
    let moved_id = id_of(
        &send(&app.router, submit(request(execution, &moved)))
            .await
            .1,
    );
    let (status, body) = send(
        &app.router,
        approve(&moved_id, &moved.change.review_comment()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let point_at = |base: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE connections SET config = jsonb_set(config, '{baseUrl}', $1) WHERE id = $2",
            )
            .bind(json!(base))
            .bind(free_connection)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    point_at("https://gitlab.other.example/api/v4").await;
    assert_eq!(
        send(
            &app.router,
            consume_as(&token, execution, &moved_id, &moved.digest())
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    point_at(BASE).await;
    assert_eq!(
        send(
            &app.router,
            consume_as(&token, execution, &moved_id, &moved.digest())
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );

    // ---- A run held to a delivery binding ----
    let source = store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team}"),
            json!({"workSource": source, "steps": [{"agentId": agent.id}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::query("UPDATE agent_teams SET last_poll_at = now() WHERE id = $1")
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    let (status, body, _) = run_queue_item(
        &app,
        team,
        &format!("{PROJECT}#7"),
        json!({"task": "fix it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let frozen =
        DeliveryBinding::from_run_input(run, &store.get_team_run(org, run).await.unwrap().input)
            .unwrap()
            .unwrap();
    let step = store
        .current_team_step(run)
        .await
        .unwrap()
        .unwrap()
        .execution_id
        .unwrap();
    let (started, context) = begin(step).await;
    // The worker is told which attempt and project its proposals are for.
    assert_eq!(
        context["deliveryAttempt"],
        json!({"version": 2, "attemptDigest": frozen.attempt_digest(),
            "instance": {"kind": "gitlab", "origin": gitlab.origin()},
            "repositoryId": ID, "repository": PROJECT, "connectionId": team_connection})
    );
    let team_config = store
        .get_connection(org, team_connection)
        .await
        .unwrap()
        .config;
    let bound = |operation: &str| {
        let mut p = free(operation, "7");
        p.instance = frozen.work.repository.instance.clone();
        p.attempt_digest = Some(frozen.attempt_digest());
        p.change.connection_id = team_connection;
        p.change.dispatched_at = started;
        p.change.policy_hash = policy_hash(
            version.id,
            3,
            def.spec.autonomy.approval_mode,
            &rules,
            &team_config,
        );
        p
    };
    let good = bound("repo.push");
    let mut unbound = good.clone();
    unbound.attempt_digest = None;
    let mut other_attempt = good.clone();
    other_attempt.attempt_digest = Some(frozen.for_attempt(Uuid::now_v7()).attempt_digest());
    let mut resource = good.clone();
    resource.attempt_digest = Some(frozen.resource_digest());
    let mut other_project = good.clone();
    other_project.repository_id = ID + 1;
    let mut other_base = good.clone();
    other_base.change.base = "release".into();
    for (what, bad) in [
        ("no attempt", unbound),
        ("another attempt", other_attempt),
        ("the resource digest", resource),
        ("another project id under the same path", other_project),
        ("another base branch", other_base),
    ] {
        let (status, body) = send(&app.router, submit(request(step, &bad))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{what} {body}");
    }
    // A branch outside the policy's prefix cannot be pushed or proposed.
    for operation in ["repo.push", "merge_requests.create"] {
        let mut stray = bound(operation);
        stray.change.branch = "feature/x".into();
        let mut body = request(step, &stray);
        let args = match operation {
            "repo.push" => json!({"branch": "feature/x"}),
            _ => json!({"sourceBranch": "feature/x", "title": "Fix the intro"}),
        };
        stray.change.arguments_hash = orbit_domain::canonical_checksum(&args);
        body["action"]["arguments"] = args;
        body["action"]["proposal"] = json!(stray);
        body["action"]["proposalDigest"] = json!(stray.digest());
        let (status, body) = send(&app.router, submit(body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{operation} {body}");
    }
    for operation in operations {
        let p = bound(operation);
        let (status, asked) = send(&app.router, submit(request(step, &p))).await;
        assert_eq!(status, StatusCode::OK, "{operation} {asked}");
        let id = id_of(&asked);
        let (status, review) =
            send(&app.router, get(&format!("/api/v1/approvals/{id}/review"))).await;
        assert_eq!(status, StatusCode::OK, "{review}");
        assert_eq!(
            json!([
                review["codeHost"],
                review["instance"],
                review["repositoryId"],
                review["operation"],
                review["staleReason"]
            ]),
            json!(["gitlab", gitlab.origin(), ID, operation, null])
        );
        // The version 2 plan of the run is the one the review reports on.
        assert_eq!(review["checks"]["policy"], "required", "{review}");
        let (status, body) = send(&app.router, approve(&id, &p.review_comment_for_test())).await;
        assert_eq!(status, StatusCode::OK, "{operation} {body}");
    }
    // The policy is revoked after the approval: the last one is never spent.
    let last = bound("merge_requests.create");
    let last_id = id_of(&send(&app.router, submit(request(step, &last))).await.1);
    let (status, body) = send(
        &app.router,
        approve(&last_id, &last.review_comment_for_test()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stop = store
        .create_tool_policy(
            org,
            None,
            Some(agent.id),
            "stop",
            1,
            true,
            "deny",
            &json!({}),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        send(
            &app.router,
            consume_as(&token, step, &last_id, &last.digest())
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    // ---- The worker is lost while approvals wait (#697) ----
    // The policy is back. One request is approved and not spent; another, for a later
    // commit, waits for a person.
    store.delete_tool_policy(org, stop.id).await.unwrap();
    let mut later = bound("repo.push");
    later.change.head = "5".repeat(40);
    let (status, asked) = send(&app.router, submit(request(step, &later))).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let waiting = id_of(&asked);
    assert_eq!(
        (
            status_of(last_id.clone()).await,
            status_of(waiting.clone()).await
        ),
        ("approved".to_owned(), "pending".to_owned())
    );
    // The worker never reported a heartbeat and its run started a minute ago.
    sqlx::query("UPDATE executions SET started_at = now() - interval '1 minute' WHERE id = $1")
        .bind(step)
        .execute(&pool)
        .await
        .unwrap();
    let lost = store
        .reap_orphaned_executions_for_org(org, 60)
        .await
        .unwrap();
    assert_eq!(
        lost.iter()
            .map(|execution| (
                execution.id,
                execution.error.as_ref().unwrap()["code"].clone()
            ))
            .collect::<Vec<_>>(),
        [(step, json!("worker_lost"))]
    );
    // The waiting request ended with the run: nobody can approve it any more.
    assert_eq!(status_of(waiting.clone()).await, "expired");
    let (status, body) = send(
        &app.router,
        approve(&waiting, &later.review_comment_for_test()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["message"], "approval expired");
    // The approved one was never spent and cannot be, by the worker that held it or
    // through a new request: its execution has ended.
    for refused in [
        consume_as(&token, step, &last_id, &last.digest()),
        submit(request(step, &later)),
    ] {
        let (status, body) = send(&app.router, refused).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }
    let unspent = store
        .get_approval(org, last_id.parse().unwrap())
        .await
        .unwrap();
    assert!(unspent.requested_action.get("consumedAt").is_none());
    // The run ends with the loss on record. No write was approved and spent, so the
    // result is incomplete, for a person to look at: the item is closed, not held,
    // and not started again.
    let ended = store.get_team_run(org, run).await.unwrap();
    orbit_api::team_runs::advance(&app.state, ended)
        .await
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let (status, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let delivery = &shown["run"]["delivery"];
    assert_eq!(
        json!([
            shown["run"]["status"],
            delivery["result"],
            delivery["retry"],
            delivery["nextAction"],
            delivery["evidence"]["workerLost"],
            delivery["evidence"]["writes"]["recorded"],
            delivery["evidence"]["writes"]["approvedWithoutRecord"]
        ]),
        json!(["failed", "incomplete", false, "inspect_remote", true, 0, 0]),
        "{delivery}"
    );
    let items: Vec<(String, Option<String>, Option<Uuid>)> = sqlx::query_as(
        "SELECT status, recovery_hold, team_run_id FROM team_queue_items WHERE team_id = $1",
    )
    .bind(team)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(items, [("failed".to_owned(), None, Some(run))]);
    // GitLab was told about the issue and nothing else: no commit, push or merge
    // request was sent for any of these approvals.
    let writes = gitlab.writes();
    assert!(
        writes
            .iter()
            .all(|(_, path, _)| path.ends_with("/issues/7")),
        "{writes:?}"
    );
}

/// #706: a worker profile pinned by digest keeps it. The tag field takes
/// `<tag>@sha256:<digest>` through the API, the profile is not one that follows the
/// platform tag, and what is started for it names the image by both.
#[tokio::test]
async fn a_worker_profile_image_can_be_pinned_by_digest() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let digest = format!("sha256:{}", "b".repeat(64));
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("pinned-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "target": "kubernetes",
                "image": "registry.site.example/orbit/orbit-worker-pi",
                "imageTag": format!("0.41.1@{digest}"),
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["imageTag"], format!("0.41.1@{digest}"));
    let profile: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let follows = app.store.list_platform_follow_profiles().await.unwrap();
    assert!(follows.iter().all(|p| p.id != profile));
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/worker-profiles/{profile}/bootstrap"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let pinned = format!("registry.site.example/orbit/orbit-worker-pi:0.41.1@{digest}");
    for output in ["docker", "compose", "kubernetes"] {
        let text = body[output].as_str().unwrap_or_else(|| panic!("{body}"));
        assert!(text.contains(&pinned), "{output}: {text}");
    }
}

async fn make_runtime_due(pool: &sqlx::PgPool, runtime_id: uuid::Uuid) {
    sqlx::query(
        "UPDATE agent_runtimes SET next_run_at = now() - interval '1 second' WHERE id = $1",
    )
    .bind(runtime_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn runtime_stops_after_consecutive(ended_as: &str) {
    let Some(app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let user = app
        .store
        .ensure_user(app.org_id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    let agent_id = create_demo_agent(&app.store, app.org_id, user.id).await;
    let runtime = app
        .store
        .create_agent_runtime(app.org_id, agent_id, "t", "mock", 60, None)
        .await
        .unwrap();
    let pool = raw_pool().await;
    let limit = orbit_api::background::RUNTIME_MAX_CONSECUTIVE_FAILURES;

    for round in 1..=limit {
        make_runtime_due(&pool, runtime.id).await;
        orbit_api::background::runtime_tick(&app.state)
            .await
            .unwrap();
        let id = runtime_row(&app, agent_id).await.last_execution_id.unwrap();
        end_execution(&pool, id, ended_as).await;
        make_runtime_due(&pool, runtime.id).await;
        orbit_api::background::runtime_tick(&app.state)
            .await
            .unwrap();
        let row = runtime_row(&app, agent_id).await;
        assert_eq!(row.consecutive_failures, round);
        if round < limit {
            assert_eq!(row.status, "running");
        }
    }
    let row = runtime_row(&app, agent_id).await;
    assert_eq!(row.status, "stopped");
    assert!(row.last_error.as_deref().unwrap().contains(&format!(
        "stopped after {limit} consecutive failed executions"
    )));
}

async fn new_approval(app: &TestApp, execution_id: Uuid) -> Uuid {
    app.store
        .create_approval(
            app.org_id,
            execution_id,
            json!({ "action": "deploy" }),
            None,
        )
        .await
        .unwrap()
        .id
}

async fn runtime_with_first_execution(
    app: &TestApp,
) -> (
    orbit_store::agent_runtimes::AgentRuntime,
    uuid::Uuid,
    uuid::Uuid,
) {
    let user = app
        .store
        .ensure_user(app.org_id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();
    let agent_id = create_demo_agent(&app.store, app.org_id, user.id).await;
    let runtime = app
        .store
        .create_agent_runtime(app.org_id, agent_id, "t", "mock", 60, None)
        .await
        .unwrap();
    orbit_api::background::runtime_tick(&app.state)
        .await
        .unwrap();
    let first = runtime_row(app, agent_id).await.last_execution_id.unwrap();
    (runtime, agent_id, first)
}

// ---------------------------------------------------------------------------
// #343: runtime termination reasons (OOM, eviction, exit, node loss)
// ---------------------------------------------------------------------------

/// A mock launcher answering `GET /launches/{id}` with one canned status.
async fn mock_launcher_status(status: Value) -> String {
    let mock = axum::Router::new().route(
        "/launches/{id}",
        axum::routing::get(
            move |axum::extract::Path(_id): axum::extract::Path<String>| {
                let status = status.clone();
                async move { axum::Json(status) }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    format!("http://{addr}")
}

/// A live launch already bound to `worker_id`, as the launcher would have reported it.
async fn live_launch_for_worker(
    app: &TestApp,
    worker_id: &str,
    target: &str,
) -> orbit_store::WorkerLaunch {
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            "Terminated worker",
            "mock",
            target,
            "process",
            "orbit-worker",
            "test",
            "all",
            &[],
            None,
            &json!({}),
            &json!({}),
            &json!({}),
            false,
            false,
            false,
            false,
            &json!({}),
        )
        .await
        .unwrap();
    let launch = app
        .store
        .create_worker_launch(
            app.org_id,
            profile.id,
            &profile.name,
            target,
            "orbit-worker:test",
            None,
            None,
            false,
        )
        .await
        .unwrap();
    app.store
        .update_worker_launch(
            app.org_id,
            launch.id,
            "running",
            Some("orbit-worker-abc123"),
            Some(worker_id),
            None,
            true,
            false,
        )
        .await
        .unwrap()
}

/// A team run whose current step is claimed by `worker_id`, plus a queue item that would
/// retry three times if the platform let it.
async fn team_work_on_worker(app: &TestApp, token: &str, worker_id: &str) -> (Uuid, Uuid, Uuid) {
    let team = make_team(app, vec![app.agent_id], json!({})).await;
    let item = queue_item(app, team, "gh#terminated", 3).await;
    app.store
        .claim_team_queue_item(app.org_id, item)
        .await
        .unwrap()
        .unwrap();
    let run_id = start_run(app, team).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert!(app
        .store
        .attach_team_run_to_queue_item(app.org_id, item, run.id)
        .await
        .unwrap());
    let step = app.store.current_team_step(run.id).await.unwrap().unwrap();
    let execution_id = step.execution_id.unwrap();
    assert_eq!(claim_as(app, token, worker_id).await, Some(execution_id));
    (item, run.id, execution_id)
}

/// Queue item status, attempts and attached run, for retry assertions.
async fn queue_state(app: &TestApp, item: Uuid) -> (String, i32, Option<Uuid>) {
    let queue = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    (queue.status, queue.attempts, queue.team_run_id)
}

/// What the runtime loop records when a quota delays the next execution.
async fn state_store_delay(app: &TestApp, runtime_id: Uuid) {
    app.store
        .advance_agent_runtime(
            runtime_id,
            Some("run delayed: too many runs this hour"),
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn start_config_error_is_transient_then_failed_launch_is_cleaned_up() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let worker_id = format!("config-error-{}", Uuid::now_v7());
    let launch = live_launch_for_worker(&app, &worker_id, "kubernetes").await;
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            Some(launch.profile_id),
            "failed-cleanup",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    sqlx::query("UPDATE worker_launches SET worker_token_id = $2 WHERE id = $1")
        .bind(launch.id)
        .bind(token.id)
        .execute(app.store.pool())
        .await
        .unwrap();

    let stops = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stop_counter = stops.clone();
    let status = json!({
        "status": "failed",
        "runtimeId": "orbit-worker-config-error",
        "workerId": worker_id,
        "error": "worker container is CreateContainerConfigError: secret not found",
        "termination": {
            "reason": "worker_did_not_start",
            "workerName": "orbit-worker-config-error",
            "detail": "CreateContainerConfigError"
        }
    });
    let mock = axum::Router::new()
        .route(
            "/launches/{id}",
            axum::routing::get(move || {
                let status = status.clone();
                async move { axum::Json(status) }
            }),
        )
        .route(
            "/launches/{id}/stop",
            axum::routing::post(move || {
                stop_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { axum::Json(json!({ "status": "stopped" })) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let mut state = app.state.clone();
    state.launcher_url = Some(format!("http://{addr}"));
    state.launcher_token = Some("launcher-token".into());

    // Inside the startup grace period, the missing per-launch Secret is not terminal.
    assert!(orbit_api::launches::refresh_active_launches_in(&state, Some(app.org_id)).await);
    let still_live = app
        .store
        .get_worker_launch(app.org_id, launch.id)
        .await
        .unwrap();
    assert_eq!(still_live.status, "running");
    let revoked: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT revoked_at FROM worker_tokens WHERE id = $1")
            .bind(token.id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert!(revoked.is_none());
    assert_eq!(stops.load(std::sync::atomic::Ordering::SeqCst), 0);

    // After the grace window the failure is real: revoke its token and remove its workload.
    sqlx::query(
        "UPDATE worker_launches SET created_at = now() - interval '2 minutes' WHERE id = $1",
    )
    .bind(launch.id)
    .execute(app.store.pool())
    .await
    .unwrap();
    assert!(orbit_api::launches::refresh_active_launches_in(&state, Some(app.org_id)).await);
    let failed = app
        .store
        .get_worker_launch(app.org_id, launch.id)
        .await
        .unwrap();
    assert_eq!(failed.status, "failed");
    let revoked: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT revoked_at FROM worker_tokens WHERE id = $1")
            .bind(token.id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert!(revoked.is_some());
    assert_eq!(stops.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn managed_kubernetes_secrets_are_never_worker_environment_values() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let reference = format!("test/managed-{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("synthetic-canary"),
            "test",
        )
        .await
        .unwrap();
    let connector = app
        .store
        .get_connector_by_slug(app.org_id, "kubernetes")
        .await
        .unwrap()
        .unwrap();
    let connection = app
        .store
        .create_connection(
            app.org_id,
            connector.id,
            "restricted",
            &json!({}),
            &[],
            Some(&reference),
            None,
        )
        .await
        .unwrap();
    for mapping in [
        json!({"envVar":"OTHER","connectionId":connection.id}),
        json!({"envVar":"ALIAS","secretKey":reference}),
    ] {
        let (status,profile)=send(&app.router,post("/api/v1/worker-profiles",json!({"name":format!("scope-{}",Uuid::now_v7()),"harnessKind":"mock","envMappings":[mapping]}))).await;
        assert_eq!(status, StatusCode::CREATED);
        let id = profile["id"].as_str().unwrap();
        let (status, _) = send(
            &app.router,
            post(&format!("/api/v1/worker-profiles/{id}/enable"), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, token) = send(
            &app.router,
            post(&format!("/api/v1/worker-profiles/{id}/token"), json!({})),
        )
        .await;
        let (status, body) = send(
            &app.router,
            worker_request(
                "GET",
                "/api/v1/worker/env",
                token["token"].as_str().unwrap(),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!body.to_string().contains("synthetic-canary"));
    }
}

#[tokio::test]
async fn older_worker_tool_events_cannot_persist_private_content() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "private-events").await;
    queue_execution(&app, "event projection").await;
    let id = claim_as(&app, &token, "private-events").await.unwrap();
    let path = format!("/api/v1/worker/executions/{id}/events");
    for data in [
        json!({"tool":"orbit_store_artifact","input":{"content":"CANARY"}}),
        json!({"status":"completed","output":"CANARY"}),
        json!({"capability":"pods.logs","result":{"logs":"CANARY"}}),
    ] {
        let message = if data.get("capability").is_none() {
            "title CANARY"
        } else {
            "tool executed"
        };
        let (status, response) = send(
            &app.router,
            worker_request(
                "POST",
                &path,
                &token,
                Some(json!({"kind":"tool_call","level":"info","message":message,"data":data})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!response.to_string().contains("CANARY"));
    }
    let (status, history) =
        send(&app.router, get(&format!("/api/v1/executions/{id}/events"))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(history.to_string().contains("redacted"));
    assert!(!history.to_string().contains("CANARY"));
}

/// The bootstrap output of one profile on an installation with this public address.
async fn bootstrap_output_at(public_base_url: &str) -> Option<Value> {
    let mut app = test_app(true).await?;
    app.state.public_base_url = public_base_url.into();
    app.state.worker_api_url = "http://orbit-api.orbit.svc:8080".into();
    app.router = build_router(app.state.clone());
    let profile = d2_profile(&app, &format!("address-{}", Uuid::now_v7())).await;
    sqlx::query("UPDATE worker_profiles SET env = $2 WHERE id = $1")
        .bind(profile)
        .bind(json!({ "HTTPS_PROXY": "http://proxy.example.test:3128" }))
        .execute(app.store.pool())
        .await
        .unwrap();
    app.store
        .set_worker_profile_enabled(app.org_id, profile, true)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/worker-profiles/{profile}/bootstrap"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    Some(body)
}

/// #950 U4: a worker started by hand is told the installation's public address, not a
/// fixed `host.docker.internal:8080`.
#[tokio::test]
async fn bootstrap_output_uses_the_public_address() {
    let Some(body) = bootstrap_output_at("https://orbit.example.com/").await else {
        return;
    };
    let docker = body["docker"].as_str().unwrap();
    let compose = body["compose"].as_str().unwrap();
    let kubernetes = body["kubernetes"].as_str().unwrap();
    assert!(
        docker.contains("-e ORBIT_API_URL=https://orbit.example.com \\"),
        "{docker}"
    );
    assert!(
        compose.contains("ORBIT_API_URL: https://orbit.example.com\n"),
        "{compose}"
    );
    // Nothing maps the Docker host when the address is not on it.
    for output in [docker, compose, kubernetes] {
        assert!(!output.contains("host.docker.internal"), "{output}");
        assert!(!output.contains("host-gateway"), "{output}");
    }
    // A pod uses the address launched workers get, never the Docker host name.
    assert!(
        kubernetes.contains("value: \"http://orbit-api.orbit.svc:8080\""),
        "{kubernetes}"
    );
    let notes = body["notes"].to_string();
    assert!(notes.contains("https://orbit.example.com"), "{notes}");
    // The setup's fixed variables are named, without their values.
    assert!(notes.contains("HTTPS_PROXY"), "{notes}");
    assert!(!body.to_string().contains("proxy.example.test"), "{body}");
}

/// A public address on loopback is the one case where a container needs the Docker
/// host's name: scheme and port are kept and the snippets map the name themselves.
#[tokio::test]
async fn bootstrap_output_reaches_a_loopback_api_through_the_docker_host() {
    let Some(body) = bootstrap_output_at("http://localhost:9080").await else {
        return;
    };
    let docker = body["docker"].as_str().unwrap();
    let compose = body["compose"].as_str().unwrap();
    let kubernetes = body["kubernetes"].as_str().unwrap();
    assert!(
        docker.contains("-e ORBIT_API_URL=http://host.docker.internal:9080 \\"),
        "{docker}"
    );
    assert!(
        docker.contains("--add-host host.docker.internal:host-gateway"),
        "{docker}"
    );
    assert!(
        compose.contains("ORBIT_API_URL: http://host.docker.internal:9080\n"),
        "{compose}"
    );
    assert!(
        compose.contains("extra_hosts:\n      - \"host.docker.internal:host-gateway\""),
        "{compose}"
    );
    assert!(!kubernetes.contains("host.docker.internal"), "{kubernetes}");
    assert!(!kubernetes.contains("localhost"), "{kubernetes}");
    assert!(
        kubernetes.contains("value: \"http://orbit-api.orbit.svc:8080\""),
        "{kubernetes}"
    );
}

/// #950 U4: the web app reads from meta whether Launch can work at all.
#[tokio::test]
async fn meta_says_whether_a_worker_launcher_is_configured() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(&app.router, get("/api/v1/meta")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["features"]["workerLauncher"], false, "{body}");

    // A URL without its token is not a launcher the API can call.
    app.state.launcher_url = Some("http://launcher.invalid:8090".into());
    app.router = build_router(app.state.clone());
    let (_, body) = send(&app.router, get("/api/v1/meta")).await;
    assert_eq!(body["features"]["workerLauncher"], false, "{body}");

    app.state.launcher_token = Some("launcher-test-token".into());
    app.router = build_router(app.state.clone());
    let (_, body) = send(&app.router, get("/api/v1/meta")).await;
    assert_eq!(body["features"]["workerLauncher"], true, "{body}");
    assert_eq!(body["launcherTarget"], Value::Null, "{body}");

    // Where it starts workers is said only while there is a launcher to start them.
    app.state.launcher_target = Some("docker".into());
    app.router = build_router(app.state.clone());
    let (_, body) = send(&app.router, get("/api/v1/meta")).await;
    assert_eq!(body["launcherTarget"], "docker", "{body}");
    app.state.launcher_url = None;
    app.router = build_router(app.state.clone());
    let (_, body) = send(&app.router, get("/api/v1/meta")).await;
    assert_eq!(body["launcherTarget"], Value::Null, "{body}");
}

/// #950: the seeded setup starts where the launcher starts workers, and never replaces a
/// setup that is there.
#[tokio::test]
async fn the_seeded_worker_setup_runs_where_the_launcher_starts_workers() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let org = app
        .store
        .create_organization(
            &format!("seeded-setup-{}", Uuid::now_v7()),
            "Seeded setup",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap();
    for target in ["docker", "kubernetes"] {
        orbit_api::bootstrap::seed_worker_profile(&app.store, org.id, target, "test")
            .await
            .unwrap();
        let setups = app.store.list_worker_profiles(org.id, None).await.unwrap();
        assert_eq!(setups.len(), 1);
        assert_eq!(setups[0].target, "docker");
        assert!(setups[0].enabled);
    }
}

/// A launcher whose workload appears only when its `POST /launches` answers, as with a real
/// `kubectl create`. The test holds that answer back, and status reads find nothing until
/// then. `stops` counts the stop calls.
struct GatedLauncher {
    url: String,
    called: tokio::sync::mpsc::UnboundedReceiver<()>,
    answer: Arc<tokio::sync::Notify>,
    exists: Arc<std::sync::atomic::AtomicBool>,
    stops: Arc<std::sync::atomic::AtomicUsize>,
}

async fn gated_launcher() -> GatedLauncher {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let (seen, called) = tokio::sync::mpsc::unbounded_channel();
    let answer = Arc::new(tokio::sync::Notify::new());
    let exists = Arc::new(AtomicBool::new(false));
    let stops = Arc::new(AtomicUsize::new(0));
    let (gate, created, reads) = (answer.clone(), exists.clone(), exists.clone());
    let (removed, counter) = (exists.clone(), stops.clone());
    let (draining, drained) = (seen.clone(), answer.clone());
    let mock =
        axum::Router::new()
            .route(
                "/launches/{id}/drain",
                axum::routing::post(move || {
                    let (started, done) = (draining.clone(), drained.clone());
                    async move {
                        let _ = started.send(());
                        done.notified().await;
                        axum::Json(json!({"status":"stopped"}))
                    }
                }),
            )
            .route(
                "/launches",
                axum::routing::post(move || {
                    let (seen, gate, created) = (seen.clone(), gate.clone(), created.clone());
                    async move {
                        let _ = seen.send(());
                        gate.notified().await;
                        created.store(true, Ordering::SeqCst);
                        axum::Json(
                            json!({ "status": "starting", "runtimeId": "orbit-worker-gated" }),
                        )
                    }
                }),
            )
            .route(
                "/launches/{id}",
                axum::routing::get(move || {
                    let found = reads.load(Ordering::SeqCst);
                    async move {
                        axum::Json(json!({ "status": if found { "running" } else { "stopped" } }))
                    }
                }),
            )
            .route(
                "/launches/{id}/stop",
                axum::routing::post(move || {
                    removed.store(false, Ordering::SeqCst);
                    counter.fetch_add(1, Ordering::SeqCst);
                    async { axum::Json(json!({ "status": "stopped" })) }
                }),
            );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    GatedLauncher {
        url: format!("http://{addr}"),
        called,
        answer,
        exists,
        stops,
    }
}

/// Start a launch of a new setup and return once the launcher has been called: the launch
/// row exists and its workload does not.
async fn launch_until_called(
    app: &mut TestApp,
    launcher: &mut GatedLauncher,
) -> (orbit_store::WorkerLaunch, tokio::task::JoinHandle<Value>) {
    app.state.launcher_url = Some(launcher.url.clone());
    app.state.launcher_token = Some("launcher-token".into());
    app.router = build_router(app.state.clone());
    let (status, profile) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({ "name": "Gated worker", "harnessKind": "mock", "target": "kubernetes" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{profile}");
    let id = profile["id"].as_str().unwrap().to_string();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/worker-profiles/{id}/enable"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let router = app.router.clone();
    let path = format!("/api/v1/worker-profiles/{id}/launch");
    let launching = tokio::spawn(async move {
        let (status, body) = send(&router, post(&path, json!({}))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), launcher.called.recv())
        .await
        .expect("the launcher must be called")
        .unwrap();
    let launch = app
        .store
        .find_live_launch_for_profile(app.org_id, id.parse().unwrap())
        .await
        .unwrap()
        .expect("the launch row exists before its workload");
    (launch, launching)
}

async fn launch_token_revoked(app: &TestApp, launch: &orbit_store::WorkerLaunch) -> bool {
    sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM worker_tokens WHERE id = $1")
        .bind(launch.worker_token_id.unwrap())
        .fetch_one(app.store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_polling_worker_keeps_authority_until_the_launcher_finishes_draining() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let mut launcher = gated_launcher().await;
    let (launch, launching) = launch_until_called(&mut app, &mut launcher).await;
    launcher.answer.notify_one();
    assert_eq!(launching.await.unwrap()["status"], "starting");
    let router = app.router.clone();
    let path = format!("/api/v1/worker-launches/{}/stop", launch.id);
    let stopping = tokio::spawn(async move { send(&router, post(&path, json!({}))).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), launcher.called.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(!launch_token_revoked(&app, &launch).await);
    launcher.answer.notify_one();
    let (status, body) = stopping.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(launch_token_revoked(&app, &launch).await);
    for action in ["worker_launch.started", "worker_launch.stopped"] {
        let (rows, _) = app
            .store
            .list_audit_logs(app.org_id, 50, None, Some(action))
            .await
            .unwrap();
        assert!(
            rows.iter().any(|row| row.target_id == Some(launch.id)),
            "{action}"
        );
    }
}

/// Every open Workers page asks for the list every few seconds. The launcher is asked for a
/// worker's state only when nobody did so a moment ago.
#[tokio::test]
async fn the_launch_list_does_not_ask_the_launcher_again_at_once() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let launch = live_launch_for_worker(&app, "listed-worker", "docker").await;
    let mut state = app.state.clone();
    state.launcher_url = Some(mock_launcher_status(json!({ "status": "stopped" })).await);
    state.launcher_token = Some("launcher-token".into());
    let router = build_router(state);
    let list = || async {
        let (_, page) = send(&router, get("/api/v1/worker-launches?includeInactive=true")).await;
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == launch.id.to_string())
            .expect("the launch is listed")["status"]
            .clone()
    };
    assert_eq!(list().await, "running");
    let one = format!("/api/v1/worker-launches/{}", launch.id);
    let (_, shown) = send(&app.router, get(&one)).await;
    assert_eq!(shown["singleExecution"], false, "{shown}");
    sqlx::query(
        "UPDATE worker_launches SET created_at = now() - interval '1 hour', \
             updated_at = now() - interval '11 seconds' WHERE id = $1",
    )
    .bind(launch.id)
    .execute(app.store.pool())
    .await
    .unwrap();
    assert_eq!(list().await, "stopped");
}

/// #950: a status read while the launcher is still creating the workload finds nothing. It
/// must not end the launch: the worker would run on without a launch to stop it by.
#[tokio::test]
async fn a_status_read_before_the_workload_exists_does_not_end_the_launch() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let mut launcher = gated_launcher().await;
    let (launch, launching) = launch_until_called(&mut app, &mut launcher).await;

    // The Workers page and the background pass both read in that gap.
    let (_, page) = send(&app.router, get("/api/v1/worker-launches")).await;
    let listed = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == launch.id.to_string())
        .expect("the launch is listed");
    assert_eq!(listed["status"], "pending", "{page}");
    assert!(orbit_api::launches::refresh_active_launches_in(&app.state, Some(app.org_id)).await);

    launcher.answer.notify_one();
    let body = launching.await.unwrap();
    assert_eq!(body["status"], "starting", "{body}");
    let path = format!("/api/v1/worker-launches/{}", launch.id);
    let (_, body) = send(&app.router, get(&path)).await;
    assert_eq!(body["status"], "running", "{body}");
    assert!(!launch_token_revoked(&app, &launch).await);

    // Once the launcher has answered, a workload that is gone does end the launch.
    launcher
        .exists
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let (_, body) = send(&app.router, get(&path)).await;
    assert_eq!(body["status"], "stopped", "{body}");
}

/// A launch the launcher never answered for (the API restarted) still ends after the grace
/// period, so it does not hold its setup and a license seat forever.
#[tokio::test]
async fn a_launch_without_a_workload_ends_after_the_grace_period() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let mut launcher = gated_launcher().await;
    let (launch, launching) = launch_until_called(&mut app, &mut launcher).await;
    launching.abort();
    sqlx::query(
        "UPDATE worker_launches SET created_at = now() - interval '2 minutes' WHERE id = $1",
    )
    .bind(launch.id)
    .execute(app.store.pool())
    .await
    .unwrap();
    let path = format!("/api/v1/worker-launches/{}", launch.id);
    let (_, body) = send(&app.router, get(&path)).await;
    assert_eq!(body["status"], "stopped", "{body}");
}

/// Stop while the launcher is still creating the workload finds nothing to remove. The
/// launch removes it when the launcher answers, so no worker is left behind.
#[tokio::test]
async fn stopping_a_launch_that_is_still_being_created_leaves_no_worker() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let mut launcher = gated_launcher().await;
    let (launch, launching) = launch_until_called(&mut app, &mut launcher).await;
    let stop = format!("/api/v1/worker-launches/{}/stop", launch.id);
    let (status, body) = send(&app.router, post(&stop, json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    launcher.answer.notify_one();
    let body = launching.await.unwrap();
    assert_eq!(body["status"], "stopped", "{body}");
    assert!(!launcher.exists.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(launcher.stops.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(launch_token_revoked(&app, &launch).await);
}

/// A launcher that notes what it is asked for: the launch requests and the stopped ids.
/// It refuses the first `refused_stops` stops, and every launch when `fails` is set.
struct NotingLauncher {
    launches: Arc<std::sync::Mutex<Vec<Value>>>,
    stops: Arc<std::sync::Mutex<Vec<String>>>,
}

async fn noting_launcher(app: &mut TestApp, fails: bool, refused_stops: usize) -> NotingLauncher {
    use axum::routing::{get, post};
    let launches = Arc::new(std::sync::Mutex::new(Vec::new()));
    let stops = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (launched, stopped) = (launches.clone(), stops.clone());
    let mock = axum::Router::new()
        .route(
            "/launches",
            post(move |axum::Json(request): axum::Json<Value>| {
                launched.lock().unwrap().push(request);
                async move {
                    if fails {
                        return Err(StatusCode::BAD_GATEWAY);
                    }
                    Ok(axum::Json(json!({ "status": "running" })))
                }
            }),
        )
        .route(
            "/launches/{id}",
            get(|| async { axum::Json(json!({ "status": "running" })) }),
        )
        .route(
            "/launches/{id}/stop",
            post(
                move |axum::extract::Path(id): axum::extract::Path<String>| {
                    let mut stopped = stopped.lock().unwrap();
                    stopped.push(id);
                    let refused = stopped.len() <= refused_stops;
                    async move {
                        if refused {
                            return Err(StatusCode::BAD_GATEWAY);
                        }
                        Ok(axum::Json(json!({ "status": "stopped" })))
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    app.state.launcher_url = Some(format!("http://{addr}"));
    app.state.launcher_token = Some("launcher-token".into());
    app.router = build_router(app.state.clone());
    NotingLauncher { launches, stops }
}

/// An enabled setup without an image tag, so its workers follow the platform version.
async fn following_setup(app: &TestApp) -> String {
    let (status, profile) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({ "name": "Following worker", "harnessKind": "mock", "target": "kubernetes" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{profile}");
    let id = profile["id"].as_str().unwrap().to_string();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/worker-profiles/{id}/enable"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    id
}

/// After an upgrade a worker finishes the runs it has before it is replaced. It takes no
/// new ones meanwhile.
#[tokio::test]
async fn a_worker_finishes_its_runs_before_an_upgrade_replaces_it() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let launcher = noting_launcher(&mut app, false, 0).await;
    let setup = following_setup(&app).await;
    let (status, launch) = send(
        &app.router,
        post(
            &format!("/api/v1/worker-profiles/{setup}/launch"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{launch}");
    let request = launcher.launches.lock().unwrap()[0].clone();
    let token = request["workerToken"].as_str().unwrap().to_string();
    let worker_id = request["workerId"].as_str().unwrap().to_string();
    // A launch for one run of the same setup is not part of the update.
    let single = app
        .store
        .create_worker_launch(
            app.org_id,
            setup.parse().unwrap(),
            "single",
            "kubernetes",
            "orbit-worker:old",
            None,
            None,
            true,
        )
        .await
        .unwrap();

    let running = queue_execution(&app, "before the upgrade").await;
    assert_eq!(claim_as(&app, &token, &worker_id).await, Some(running));
    app.store
        .mark_execution_running(running, None)
        .await
        .unwrap();
    let user = app.state.dev_identity.as_ref().unwrap().user_id;
    let second_agent = create_demo_agent(&app.store, app.org_id, user).await;
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{second_agent}/executions"),
            "test-token",
            json!({ "task": "after the upgrade" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");

    let review = app
        .store
        .create_approval(
            app.org_id,
            running,
            json!({"action":"review"}),
            Some(chrono::Utc::now() + chrono::Duration::minutes(15)),
        )
        .await
        .unwrap();
    let upgrade = || async {
        orbit_api::background::reconcile_worker_tags_in(&app.state, Some(app.org_id), "next")
            .await
            .unwrap();
    };
    for _ in 0..3 {
        upgrade().await;
        let beat = json!({
            "workerId": worker_id, "harnesses": ["mock"], "target": "kubernetes",
            "activeExecutionIds": [running],
        });
        let (status, body) = send(
            &app.router,
            worker_request("POST", "/api/v1/worker/heartbeat", &token, Some(beat)),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_eq!(claim_as(&app, &token, &worker_id).await, None);
        let pending = app.store.get_approval(app.org_id, review.id).await.unwrap();
        assert_eq!(pending.status, "pending");
        assert_eq!(pending.expires_at, review.expires_at);
        assert!(launcher.stops.lock().unwrap().is_empty());
    }

    let decision = app
        .store
        .decide_approval(app.org_id, review.id, "approved", user, None)
        .await
        .unwrap();
    assert_eq!(decision.status, "approved");
    assert_eq!(decision.execution_id, running);
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{running}/complete"),
            &token,
            Some(json!({ "status": "succeeded", "output": { "text": "done" } })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    upgrade().await;
    assert_eq!(
        *launcher.stops.lock().unwrap(),
        [launch["id"].as_str().unwrap()]
    );
    let launches = launcher.launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 2, "the worker is replaced");
    let replacement = launches[1]["workerToken"].as_str().unwrap();
    let next_worker = launches[1]["workerId"].as_str().unwrap();
    assert!(claim_as(&app, replacement, next_worker).await.is_some());
    let single = app
        .store
        .get_worker_launch(app.org_id, single.id)
        .await
        .unwrap();
    assert_eq!(single.status, "pending");
}

/// The launcher may have created something before it failed or the API gave up on it. The
/// next passes remove it, also when the launcher refuses the first time.
#[tokio::test]
async fn a_failed_launch_leaves_no_workload_behind() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let launcher = noting_launcher(&mut app, true, 1).await;
    let setup = following_setup(&app).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/worker-profiles/{setup}/launch"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    let id = launcher.launches.lock().unwrap()[0]["launchId"]
        .as_str()
        .unwrap()
        .to_string();
    let pass = || async {
        assert!(orbit_api::launches::refresh_active_launches_in(&app.state, Some(app.org_id)).await)
    };
    // Refused once; tried again after a moment.
    for _ in 0..50 {
        pass().await;
        if launcher.stops.lock().unwrap().len() > 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(*launcher.stops.lock().unwrap(), [id.clone(), id]);
    // Removed: nothing is left to do.
    pass().await;
    assert_eq!(launcher.stops.lock().unwrap().len(), 2);
}

/// Every live launch is checked in a pass, however many there are.
#[tokio::test]
async fn the_status_check_reaches_the_newest_launch() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let _launcher = noting_launcher(&mut app, false, 0).await;
    let setup: Uuid = following_setup(&app).await.parse().unwrap();
    sqlx::query(
        "INSERT INTO worker_launches \
             (id, org_id, profile_id, name, target, image, status, single_execution, created_at) \
         SELECT gen_random_uuid(), $1, $2, 'many', 'kubernetes', 'orbit-worker:test', 'pending', \
                true, now() + make_interval(secs => n) \
         FROM generate_series(1, 205) n",
    )
    .bind(app.org_id)
    .bind(setup)
    .execute(app.store.pool())
    .await
    .unwrap();
    assert!(orbit_api::launches::refresh_active_launches_in(&app.state, Some(app.org_id)).await);
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM worker_launches WHERE org_id = $1 AND status = 'pending'",
    )
    .bind(app.org_id)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    // They count for the whole installation, which other tests share.
    sqlx::query("DELETE FROM worker_launches WHERE org_id = $1")
        .bind(app.org_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    assert_eq!(pending, 0);
}

/// #950: Stop revokes the worker's token, and a worker that can take no work is not live,
/// however recent its last heartbeat.
#[tokio::test]
async fn a_worker_without_a_valid_token_is_not_live() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            None,
            "live-rule",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let worker_id = format!("live-rule-{}", Uuid::now_v7());
    assert!(app
        .store
        .upsert_worker_heartbeat(
            app.org_id,
            token.id,
            &worker_id,
            &["mock".to_string()],
            "docker",
            None,
        )
        .await
        .unwrap());
    for (change, live) in [
        ("revoked_at = NULL", true),
        ("expires_at = now() - interval '1 second'", false),
        ("expires_at = now() + interval '1 hour'", true),
        ("revoked_at = now()", false),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE worker_tokens SET {change} WHERE id = $1"
        )))
        .bind(token.id)
        .execute(app.store.pool())
        .await
        .unwrap();
        let (_, body) = send(&app.router, get("/api/v1/workers")).await;
        let worker = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|worker| worker["workerId"] == worker_id.as_str())
            .unwrap();
        assert_eq!(worker["live"], live, "{change}: {worker}");
    }
}

/// #950: a run that waits for a person says so to everyone who can read it, also to a
/// role that cannot decide and so cannot list approvals. Only the fact is told.
#[tokio::test]
async fn a_waiting_run_says_so_to_a_role_that_cannot_decide() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let viewer = app
        .store
        .ensure_user(
            app.org_id,
            &format!("viewer-{}@example.test", Uuid::now_v7()),
            "Viewer",
            orbit_domain::UserRole::Viewer,
        )
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, viewer.id, "viewer").await;
    let waiting = seed_execution(&app.store, app.org_id, app.agent_id).await;
    let other = seed_execution(&app.store, app.org_id, app.agent_id).await;
    let approval = app
        .store
        .create_approval(
            app.org_id,
            waiting,
            json!({ "capability": "notes.create" }),
            None,
        )
        .await
        .unwrap();

    let (status, body) = send(&app.router, auth_get("/api/v1/approvals", &token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let flags = |body: &Value| -> Vec<(String, bool)> {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["id"].as_str().unwrap().to_string(),
                    row["waitingForApproval"].as_bool().unwrap(),
                )
            })
            .collect()
    };
    let (status, body) = send(&app.router, auth_get("/api/v1/executions", &token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = flags(&body);
    assert!(listed.contains(&(waiting.to_string(), true)), "{body}");
    assert!(listed.contains(&(other.to_string(), false)), "{body}");
    assert!(!body.to_string().contains("notes.create"), "{body}");

    let one = format!("/api/v1/executions/{waiting}");
    let (status, body) = send(&app.router, auth_get(&one, &token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["waitingForApproval"], true, "{body}");

    // Decided: the run no longer waits.
    let owner = owner_user(&app).await;
    app.store
        .decide_approval(app.org_id, approval.id, "rejected", owner.id, None)
        .await
        .unwrap();
    let (_, body) = send(&app.router, auth_get(&one, &token)).await;
    assert_eq!(body["waitingForApproval"], false, "{body}");
}

/// An `https` public address on loopback is still rewritten, and the note says that the
/// certificate will not match the Docker host name.
#[tokio::test]
async fn bootstrap_output_warns_about_https_on_a_loopback_address() {
    let Some(body) = bootstrap_output_at("https://localhost:9443").await else {
        return;
    };
    let docker = body["docker"].as_str().unwrap();
    assert!(
        docker.contains("-e ORBIT_API_URL=https://host.docker.internal:9443 \\"),
        "{docker}"
    );
    let notes = body["notes"].to_string();
    assert!(notes.contains("the certificate is for the name"), "{notes}");

    let Some(body) = bootstrap_output_at("http://localhost:9080").await else {
        return;
    };
    let notes = body["notes"].to_string();
    assert!(!notes.contains("certificate"), "{notes}");
}
