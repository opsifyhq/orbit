//! Agents, providers, teams, queue items, workers and their profiles, created through the API.

use crate::*;

pub(crate) fn definition() -> Value {
    json!({
        "apiVersion": "orbit.io/v1",
        "kind": "Agent",
        "metadata": { "name": "API Test Agent", "description": "created by tests" },
        "spec": {
            "harness": { "type": "mock", "executionMode": "on_demand", "config": {} },
            "model": { "management": "harness" },
            "instructions": { "system": "You are a test agent." },
            "connectors": [],
            "triggers": [{ "type": "schedule", "cron": "0 * * * *" }],
            "autonomy": { "level": 2 },
            "resources": { "timeoutSeconds": 30, "maxConcurrentExecutions": 1 }
        }
    })
}

pub(crate) async fn create_demo_agent(store: &Store, org_id: Uuid, user_id: Uuid) -> Uuid {
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    let (agent, _) = store
        .create_agent(org_id, Some(user_id), &definition)
        .await
        .unwrap();
    store
        .set_agent_status(org_id, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    agent.id
}

/// What a current worker with nothing within its harness's reach declares (#703).
pub(crate) fn current_guarantees() -> Value {
    json!(orbit_domain::guarantees::WorkerGuarantees::of_this_build(
        orbit_domain::work::CodeHostKind::ALL
    ))
}

/// A request as a current worker sends it: fetching an execution's context carries
/// its guarantees, as a worker started for that one execution does (#703). A test
/// about a worker that declares less builds its request itself.
pub(crate) fn worker_request(
    method: &str,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"));
    if method == "GET" && path.ends_with("/context") {
        builder = builder.header(
            orbit_contracts::WORKER_GUARANTEES_HEADER,
            current_guarantees().to_string(),
        );
    }
    match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

pub(crate) fn provider_definition(management: &str, provider: &str) -> Value {
    let mut definition = definition();
    definition["spec"]["model"] = json!({ "management": management, "provider": provider });
    if management == "platform" {
        definition["spec"]["model"]["model"] = json!("test-model");
    }
    definition
}

pub(crate) struct ProviderFixture {
    pub(crate) app: TestApp,
    pub(crate) owner: orbit_store::User,
    pub(crate) operator: orbit_store::User,
    pub(crate) operator_token: String,
    pub(crate) provider_name: String,
}

/// A private provider with a credential owned by `owner`, plus an Operator who cannot
/// view it.
pub(crate) async fn provider_fixture() -> Option<ProviderFixture> {
    let app = test_app(true).await?;
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            "victim@test.local",
            "Victim",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let operator = app
        .store
        .ensure_user(
            app.org_id,
            "attacker@test.local",
            "Attacker",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let provider_name = format!("provider-b-{}", Uuid::now_v7());
    let reference = format!("provider/{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("sk-victim-secret"),
            "test",
        )
        .await
        .unwrap();
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
            &provider_name,
            "openai_compatible",
            &json!({ "baseUrl": "http://127.0.0.1:9/v1", "model": "m" }),
            Some(&reference),
            true,
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "providers", provider.id, owner.id).await;
    let operator_token = token_for(&app.store, app.org_id, operator.id, "attacker").await;
    Some(ProviderFixture {
        app,
        owner,
        operator,
        operator_token,
        provider_name,
    })
}

pub(crate) async fn queued_execution(
    f: &ProviderFixture,
    agent_id: Uuid,
    requested_by: Option<Uuid>,
    input: Value,
    token_id: Uuid,
) -> Uuid {
    let agent = f.app.store.get_agent(f.app.org_id, agent_id).await.unwrap();
    let version = f
        .app
        .store
        .get_current_version(f.app.org_id, &agent)
        .await
        .unwrap();
    let execution = f
        .app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: f.app.org_id,
            agent_id,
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
            requested_by,
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    f.app
        .store
        .claim_execution(execution.id, "provider-test-worker")
        .await
        .unwrap()
        .expect("queued");
    f.app
        .store
        .bind_execution_worker_token(execution.id, token_id)
        .await
        .unwrap();
    execution.id
}

pub(crate) async fn make_team(app: &TestApp, steps: Vec<Uuid>, extra: Value) -> Uuid {
    let mut definition = json!({
        "mode": "pipeline",
        "instructions": "do the work",
        "steps": steps.iter().map(|id| json!({ "agentId": id })).collect::<Vec<_>>(),
    });
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        definition[key] = value;
    }
    app.store
        .create_agent_team(app.org_id, "T", "", &definition, None)
        .await
        .unwrap()
        .id
}

pub(crate) async fn start_run(app: &TestApp, team_id: Uuid) -> Uuid {
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "go" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["run"]["id"].as_str().unwrap().parse().unwrap()
}

pub(crate) async fn succeed_current_step(app: &TestApp, run_id: Uuid) {
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    // Since #139 the store refuses queued -> succeeded, so walk the real lifecycle first.
    let execution_id = step.execution_id.unwrap();
    app.store
        .claim_execution(execution_id, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(execution_id, None)
        .await
        .unwrap();
    app.store
        .finish_execution(
            step.execution_id.unwrap(),
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({ "summary": "ok" })),
            None,
            None,
            None,
        )
        .await
        .unwrap();
}

pub(crate) async fn queue_item(app: &TestApp, team: Uuid, key: &str, max_attempts: i32) -> Uuid {
    app.store
        .try_enqueue_team_item(
            app.org_id,
            team,
            key,
            None,
            &json!({ "task": key }),
            max_attempts,
        )
        .await
        .unwrap()
        .unwrap()
        .id
}

/// The step execution of a team run, by run id.
pub(crate) async fn run_execution(run: Uuid) -> (Uuid, String, bool) {
    sqlx::query_as::<_, (Uuid, String, bool)>(
        "SELECT id, status, cancel_requested FROM executions WHERE team_run_id = $1",
    )
    .bind(run)
    .fetch_one(&raw_pool().await)
    .await
    .unwrap()
}

pub(crate) async fn start_queue_run(app: &TestApp, team: Uuid, key: &str) -> (Uuid, Uuid) {
    let item = queue_item(app, team, key, 1).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/run"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap()
        .team_run_id
        .expect("run attached");
    (item, run)
}

/// Start a queue item through the API: the status and the response body. The item
/// names the project of its key as its repository, as the dispatcher stores it. With
/// `"itemRepository"` in the payload it names that one, or none when it is null.
pub(crate) async fn run_queue_item(
    app: &TestApp,
    team: Uuid,
    key: &str,
    mut payload: Value,
) -> (StatusCode, Value, Uuid) {
    let named = payload
        .as_object_mut()
        .and_then(|object| object.remove("itemRepository"));
    let project = match named {
        Some(Value::String(other)) => Some(other),
        Some(_) => None,
        None => key.rsplit_once('#').map(|(project, _)| project.to_string()),
    };
    let item = app
        .store
        .try_enqueue_team_item(app.org_id, team, key, project.as_deref(), &payload, 3)
        .await
        .unwrap()
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{}/run", item.id),
            json!({}),
        ),
    )
    .await;
    (status, body, item.id)
}

pub(crate) async fn worker_token(store: &Store, org_id: Uuid, name: &str) -> String {
    let issued = orbit_security::issue_worker_token();
    store
        .create_worker_token(
            org_id,
            None,
            name,
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .expect("worker token");
    issued.token
}

pub(crate) async fn queue_execution(app: &TestApp, key: &str) -> Uuid {
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            "test-token",
            json!({ "task": key }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

pub(crate) async fn claim_as(app: &TestApp, token: &str, worker_id: &str) -> Option<Uuid> {
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/claim",
            token,
            Some(json!({
                "workerId": worker_id, "harnesses": ["mock"], "target": "local",
                "guarantees": current_guarantees(),
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["execution"]["execution"]["id"]
        .as_str()
        .map(|id| Uuid::parse_str(id).unwrap())
}

/// A stored secret with a provider that owns it: a variable may name only such a secret.
pub(crate) async fn provider_secret(app: &TestApp, reference: &str, value: &str) {
    app.store
        .put_secret(
            Some(app.org_id),
            reference,
            &orbit_security::SecretValue::new(value),
            "t",
        )
        .await
        .unwrap();
    app.store
        .create_provider(
            app.org_id,
            None,
            &format!("owner-of-{reference}"),
            "openai_compatible",
            &json!({ "baseUrl": "http://127.0.0.1:9/v1", "model": "m" }),
            Some(reference),
            true,
        )
        .await
        .unwrap();
}

pub(crate) async fn webhook_connection(app: &TestApp, name: &str, owner: Uuid) -> Uuid {
    let connector = app
        .store
        .get_connector_by_slug(app.org_id, "webhook")
        .await
        .unwrap()
        .expect("webhook connector");
    let connection = app
        .store
        .create_connection(
            app.org_id,
            connector.id,
            name,
            &json!({ "url": "http://127.0.0.1:9/hook" }),
            &[],
            None,
            Some(owner),
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "connections", connection.id, owner).await;
    connection.id
}

/// Agent owned by `owner` with optional connection binding and hourly quota.
pub(crate) async fn bound_agent(
    app: &TestApp,
    owner: Uuid,
    connection: Option<Uuid>,
    max_per_hour: Option<u32>,
) -> Uuid {
    let mut value = definition();
    if let Some(connection) = connection {
        value["spec"]["connectors"] =
            json!([{ "connector": "webhook", "connectionId": connection }]);
    }
    if let Some(max) = max_per_hour {
        value["spec"]["autonomy"]["maxExecutionsPerHour"] = json!(max);
    }
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(value).unwrap();
    let (agent, _) = app
        .store
        .create_agent(app.org_id, Some(owner), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    app.store
        .assign_resource_owner(app.org_id, "agents", agent.id, owner)
        .await
        .unwrap();
    agent.id
}

pub(crate) fn profile_body(name: &str, env: Value) -> Value {
    json!({ "name": name, "harnessKind": "mock", "env": env })
}

// ---- #202 / #218: object-level checks behind settings:write, scoped lists ----

pub(crate) struct D2Fixture {
    pub(crate) mallory: orbit_store::User,
    pub(crate) mallory_token: String,
    pub(crate) team_a: Uuid,
    pub(crate) profile_id: Uuid,
}

pub(crate) async fn d2_profile(app: &TestApp, name: &str) -> Uuid {
    app.store
        .create_worker_profile(
            app.org_id,
            None,
            name,
            "mock",
            "local",
            "process",
            "orbit-worker",
            "test",
            "all",
            &[],
            None,
            None,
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
        .unwrap()
        .id
}

/// A custom role with settings:write that is neither an Owner nor in team A, plus a worker
/// profile owned by team A.
pub(crate) async fn d2_fixture(app: &TestApp) -> D2Fixture {
    let role = format!("TeamAdmin-{}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &[
                "agents:read".into(),
                "agents:write".into(),
                "executions:read".into(),
                "harnesses:read".into(),
                "providers:read".into(),
                "connections:read".into(),
                "settings:read".into(),
                "settings:write".into(),
                "members:read".into(),
                "members:write".into(),
            ],
        )
        .await
        .unwrap();
    let mallory = app
        .store
        .ensure_user(
            app.org_id,
            &format!("mallory-{}@test.local", Uuid::now_v7()),
            "Mallory",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, mallory.id, &role)
        .await
        .unwrap();
    let mallory_token = token_for(&app.store, app.org_id, mallory.id, "mallory").await;
    let team_a = app
        .store
        .create_access_team(
            app.org_id,
            "Team A",
            &format!("team-a-{}", Uuid::now_v7()),
            None,
        )
        .await
        .unwrap()
        .id;
    let profile_id = d2_profile(app, "Team A worker").await;
    app.store
        .set_resource_visibility(
            app.org_id,
            "worker_profiles",
            profile_id,
            "team",
            Some(team_a),
        )
        .await
        .unwrap();
    D2Fixture {
        mallory,
        mallory_token,
        team_a,
        profile_id,
    }
}

/// The confirmation a reviewer gives for a version 2 proposal.
pub(crate) trait ReviewCommentForTest {
    fn review_comment_for_test(&self) -> String;
}

impl ReviewCommentForTest for orbit_contracts::proposal::BoundProposal {
    fn review_comment_for_test(&self) -> String {
        orbit_contracts::proposal::Proposal::V2(self.clone()).review_comment()
    }
}
