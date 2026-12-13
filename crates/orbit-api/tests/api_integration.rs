use std::{net::SocketAddr, sync::Arc};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use base64::Engine;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use orbit_api::{
    build_router, config::DEFAULT_ANON_RATE_LIMIT_PER_MINUTE, rate_limit::RateLimiter, AppState,
    DevIdentity,
};
use orbit_domain::UserRole;
use orbit_events::{EventBusError, MemoryEventBus};
use orbit_harness::HarnessRegistry;
use orbit_security::{
    AuthConfig, AuthMode, DevAuthConfig, LicenseHandle, LicenseStatus, SecretCipher,
};
use orbit_store::Store;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

// Tests by area. Each module sees the fixtures and helpers of this file through
// `use super::*`. A test that fits none of them stays here until its area has a module.
#[path = "api_integration/catalog_permissions.rs"]
mod catalog_permissions;
#[path = "api_integration/queue_delivery.rs"]
mod queue_delivery;
#[path = "api_integration/worker_approvals.rs"]
mod worker_approvals;

/// Event bus whose health can be flipped to simulate a NATS outage.
struct SwitchableBus {
    inner: MemoryEventBus,
    healthy: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl orbit_events::EventBus for SwitchableBus {
    fn driver(&self) -> &'static str {
        "memory"
    }
    async fn publish(&self, event: orbit_contracts::OrbitEvent) -> Result<(), EventBusError> {
        self.inner.publish(event).await
    }
    async fn subscribe(
        &self,
        filter: orbit_contracts::SubjectFilter,
    ) -> Result<orbit_events::EventStream, EventBusError> {
        self.inner.subscribe(filter).await
    }
    async fn health(&self) -> Result<(), EventBusError> {
        if self.healthy.load(std::sync::atomic::Ordering::SeqCst) {
            Ok(())
        } else {
            Err(EventBusError::Unavailable("simulated outage".into()))
        }
    }
}

struct TestApp {
    bus_healthy: Arc<std::sync::atomic::AtomicBool>,
    shutdown: tokio_util::sync::CancellationToken,
    router: axum::Router,
    state: AppState,
    store: Store,
    org_id: Uuid,
    agent_id: Uuid,
}

async fn test_app(allow_anonymous: bool) -> Option<TestApp> {
    test_app_with_license(allow_anonymous, None).await
}

/// A test app whose outbound policy exempts 127.0.0.1, for tests that talk to a mock server
/// on loopback. The policy lives in this app's state only, so other tests keep the
/// default policy that refuses loopback (#445).
/// The outcome pass replays every pending run in the database, not one test's. Tests
/// that count writes on a run they leave pending hold `OUTCOME_PASS` for reading, so
/// another test's pass never replays their run in between.
static OUTCOME_PASS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// The global outcome pass, run while no test that opted out of it is running.
async fn reconcile_all_outcomes(state: &orbit_api::AppState) -> anyhow::Result<()> {
    let _pass = OUTCOME_PASS.write().await;
    orbit_api::team_runs::reconcile_team_outcomes(state).await
}

async fn test_app_allowing_loopback() -> Option<TestApp> {
    let mut app = test_app(true).await?;
    app.state.outbound = orbit_security::OutboundPolicy::new(true, "127.0.0.1");
    // The router keeps its own clone of the state, so rebuild it.
    app.router = build_router(app.state.clone());
    Some(app)
}

async fn test_app_with_license(
    allow_anonymous: bool,
    license: Option<LicenseStatus>,
) -> Option<TestApp> {
    let url = orbit_store::test_database_url()?;
    let key = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
    let cipher = Arc::new(SecretCipher::from_base64_key(&key).unwrap());
    let store = Store::connect(&url, 5)
        .await
        .expect("connect")
        .with_cipher(cipher);
    store.migrate().await.expect("migrate");

    let slug = format!("api-test-{}", Uuid::now_v7());
    let org = store
        .create_organization(&slug, "API Test", orbit_domain::OrganizationMode::Personal)
        .await
        .unwrap();
    let user = store
        .ensure_user(org.id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();

    // Seed one connector so connection endpoints work.
    for manifest in orbit_api::connectors::builtin_manifests() {
        store.upsert_connector_manifest(&manifest).await.unwrap();
    }
    store
        .upsert_harness_descriptor(
            &HarnessRegistry::builtin()
                .descriptors()
                .into_iter()
                .find(|d| d.kind == orbit_domain::HarnessKind::Mock)
                .unwrap(),
        )
        .await
        .unwrap();

    let auth_config = AuthConfig {
        mode: AuthMode::Dev,
        dev: DevAuthConfig {
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            org_slug: org.slug.clone(),
            org_name: org.name.clone(),
            role: UserRole::Owner,
            allow_anonymous: true,
            dev_token: "test-token".into(),
        },
        oidc: None,
        allow_api_tokens: true,
    };

    let bus_healthy = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let shutdown = tokio_util::sync::CancellationToken::new();
    let bus = Arc::new(SwitchableBus {
        inner: MemoryEventBus::new(128),
        healthy: bus_healthy.clone(),
    });
    let state = AppState {
        store: store.clone(),
        bus,
        registry: Arc::new(HarnessRegistry::builtin()),
        auth: Arc::new(auth_config),
        jwt: None,
        default_org_id: org.id,
        dev_identity: Some(Arc::new(DevIdentity {
            user_id: user.id,
            org_id: org.id,
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            role: UserRole::Owner,
        })),
        environment: "test".into(),
        events_driver: "memory".into(),
        public_base_url: "http://localhost".into(),
        metrics: Arc::new(orbit_api::metrics::Metrics::new()),
        metrics_access: orbit_api::MetricsAccess::default(),
        max_body_bytes: 2 * 1024 * 1024,
        rate_limiter: Arc::new(RateLimiter::new(DEFAULT_ANON_RATE_LIMIT_PER_MINUTE)),
        cors_origins: vec!["*".into()],
        launcher_url: None,
        launcher_token: None,
        worker_api_url: "http://localhost:8080".into(),
        ca_secret_name: None,
        ca_secret_key: "ca-bundle.crt".into(),
        archive_after_days: None,
        output_delivery_retention_days: None,
        shutdown: shutdown.clone(),
        // The default policy: loopback is refused. Tests that talk to a local mock opt in
        // with `test_app_allowing_loopback` instead of changing the process environment (#445).
        outbound: orbit_security::OutboundPolicy::default(),
        license: license.map(LicenseHandle::from_status).unwrap_or_else(|| {
            orbit_security::LicenseHandle::load(orbit_security::LicenseSource {
                token: None,
                file: None,
            })
        }),
    };
    // In this test harness anonymous is controlled by auth_config.dev.allow_anonymous;
    // rebuild the config accordingly for the negative auth test.
    let mut state = state;
    let mut auth = (*state.auth).clone();
    auth.dev.allow_anonymous = allow_anonymous;
    state.auth = Arc::new(auth);

    let created = create_demo_agent(&store, org.id, user.id).await;
    Some(TestApp {
        bus_healthy,
        shutdown,
        router: build_router(state.clone()),
        state,
        store,
        org_id: org.id,
        agent_id: created,
    })
}

fn definition() -> Value {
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

fn licensed(features: &[&str], limits: Value) -> LicenseStatus {
    let now = Utc::now();
    let features: Vec<String> = features.iter().map(|value| value.to_string()).collect();
    let available_features = features
        .iter()
        .filter(|feature| {
            !orbit_security::RESERVED_FEATURES
                .iter()
                .any(|reserved| reserved == feature)
        })
        .cloned()
        .collect();
    LicenseStatus {
        tier: "enterprise".into(),
        customer: Some("Test customer".into()),
        plan: Some("enterprise".into()),
        license_id: Some("lic_test".into()),
        org_slug: None,
        features,
        available_features,
        limits: serde_json::from_value(limits).unwrap(),
        issued_at: Some(now - Duration::days(1)),
        expires_at: Some(now + Duration::days(30)),
        days_remaining: Some(30),
        grace: false,
        grace_ends_at: Some(now + Duration::days(60)),
        valid: true,
        trial: false,
        error: None,
    }
}

fn expired_license() -> LicenseStatus {
    let mut status = licensed(&["custom_roles", "teams"], json!({}));
    status.valid = false;
    status.tier = "community".into();
    status.features.clear();
    status.available_features.clear();
    status.expires_at = Some(Utc::now() - Duration::days(40));
    status.days_remaining = Some(-40);
    status.grace = false;
    status.error = Some("license expired".into());
    status
}

async fn create_demo_agent(store: &Store, org_id: Uuid, user_id: Uuid) -> Uuid {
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

async fn send(router: &axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = router.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, json)
}

fn get(path: &str) -> Request<Body> {
    Request::builder().uri(path).body(Body::empty()).unwrap()
}

fn post(path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn public_endpoints_and_meta() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(&app.router, get("/healthz")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");

    let (status, body) = send(&app.router, get("/api/v1/meta")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["apiVersion"], "v1");
    assert_eq!(body["auth"]["mode"], "dev");

    let (status, body) = send(&app.router, get("/api/v1/openapi.json")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["paths"]["/api/v1/agents"].is_object());
}

#[tokio::test]
async fn public_routes_return_429_above_configured_rate_per_ip() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut state = app.state.clone();
    state.rate_limiter = Arc::new(RateLimiter::new(2));
    let router = build_router(state);

    let request_from = |octet: u8, path: &str| {
        Request::builder()
            .uri(path)
            .extension(ConnectInfo(SocketAddr::from(([203, 0, 113, octet], 5000))))
            .body(Body::empty())
            .unwrap()
    };

    for _ in 0..2 {
        let (status, body) = send(&router, request_from(10, "/api/v1/auth/oidc/config")).await;
        assert_ne!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    }
    let (status, body) = send(&router, request_from(10, "/api/v1/auth/oidc/config")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "rate_limited", "{body}");
    assert!(
        !body["error"]["requestId"].as_str().unwrap_or("").is_empty(),
        "{body}"
    );

    // The bucket is shared by the whole public surface, not one handler.
    let (status, _) = send(&router, request_from(10, "/healthz")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    // A different source IP has an independent bucket.
    let (status, body) = send(&router, request_from(11, "/api/v1/auth/oidc/config")).await;
    assert_ne!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");

    // Protected routes are untouched, including dev-auth anonymous mode.
    for _ in 0..3 {
        let (status, body) = send(&router, get("/api/v1/agents")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

#[tokio::test]
async fn readyz_depends_on_database_only() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(&app.router, get("/readyz")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ready");
    assert_eq!(body["checks"]["eventBus"], "ok");

    // Bus outage: still ready, but reported as unavailable/degraded.
    app.bus_healthy
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let (status, body) = send(&app.router, get("/readyz")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ready");
    assert_eq!(body["checks"]["database"], "ok");
    assert_eq!(body["checks"]["eventBus"], "unavailable");
    // Dependency error text is logged, never returned to unauthenticated callers.
    assert!(body["checks"].get("eventBusError").is_none(), "{body}");
    assert!(body["checks"].get("databaseError").is_none(), "{body}");
    assert!(!body.to_string().contains("simulated outage"), "{body}");
    assert_eq!(body["degraded"], json!(["eventBus"]));
}

#[tokio::test]
async fn execution_sse_stream_ends_on_shutdown() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "long running" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution_id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    app.store
        .claim_execution(execution_id, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(execution_id, Some("session-sse"))
        .await
        .unwrap();

    let uri = format!("/api/v1/executions/{execution_id}/events/stream");
    let response = app
        .router
        .clone()
        .oneshot(get(&uri))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body();

    // The execution never finishes, so the stream only ends because of the token.
    let shutdown = app.shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        shutdown.cancel();
    });
    let started = std::time::Instant::now();
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(5), body.collect())
        .await
        .expect("SSE stream must end shortly after shutdown")
        .unwrap()
        .to_bytes();
    assert!(started.elapsed() >= std::time::Duration::from_millis(1400));
    assert!(String::from_utf8_lossy(&bytes).contains("event: shutdown"));
}

#[tokio::test]
async fn unauthenticated_requests_are_rejected_when_anonymous_disabled() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let (status, body) = send(&app.router, get("/api/v1/agents")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "unauthorized");
    assert!(!body["error"]["requestId"].as_str().unwrap_or("").is_empty());

    let authed = Request::builder()
        .uri("/api/v1/agents")
        .header("authorization", "Bearer test-token")
        .body(Body::empty())
        .unwrap();
    let (status, _) = send(&app.router, authed).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn dev_auth_without_anonymous_requires_exact_dev_token() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let with_token = |token: &str| {
        Request::builder()
            .uri("/api/v1/agents")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap()
    };
    let (status, _) = send(&app.router, get("/api/v1/agents")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for wrong in [
        "wrong-token",
        "test-toke",
        "test-token-x",
        "orbit_sk_unknown",
    ] {
        let (status, body) = send(&app.router, with_token(wrong)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "token {wrong}");
        assert_eq!(body["error"]["code"], "unauthorized");
    }
    let (status, _) = send(&app.router, with_token("test-token")).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn dev_auth_with_anonymous_accepts_missing_and_non_dev_tokens() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, _) = send(&app.router, get("/api/v1/agents")).await;
    assert_eq!(status, StatusCode::OK);
    let req = Request::builder()
        .uri("/api/v1/agents")
        .header("authorization", "Bearer something-else")
        .body(Body::empty())
        .unwrap();
    let (status, _) = send(&app.router, req).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn agent_crud_validation_and_export() {
    let Some(app) = test_app(true).await else {
        return;
    };

    let (status, body) = send(&app.router, get("/api/v1/agents?limit=10")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["harness"], "mock");

    let (status, body) = send(&app.router, post("/api/v1/agents", definition())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    assert_eq!(body["telegram_test"], Value::Null);
    assert_eq!(body["spec"]["autonomy"]["level"], 2);

    // Unknown harness → validation error envelope.
    let mut invalid = definition();
    invalid["spec"]["harness"]["type"] = json!("not-a-harness");
    let (status, body) = send(&app.router, post("/api/v1/agents", invalid)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "validation_error");

    // Semantic validation (bad cron) → 422 with field details.
    let mut invalid = definition();
    invalid["spec"]["triggers"] = json!([{ "type": "schedule", "cron": "nope" }]);
    invalid["metadata"]["name"] = json!("Invalid Agent");
    let (status, body) = send(&app.router, post("/api/v1/agents", invalid)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "validation_error");
    assert!(body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|issue| issue["path"].as_str().unwrap_or("").contains("triggers")));

    // Export
    let (status, _) = send(&app.router, get(&format!("/api/v1/agents/{id}/export"))).await;
    assert_eq!(status, StatusCode::OK);

    // 404 envelope
    let (status, body) = send(
        &app.router,
        get(&format!("/api/v1/agents/{}", Uuid::now_v7())),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
async fn unsupported_output_cap_blocks_save_and_legacy_runs_but_preserves_reads() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut capped = definition();
    capped["spec"]["resources"]["maxOutputTokens"] = json!(42);
    let (status, body) = send(&app.router, post("/api/v1/agents", capped)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body["error"]["details"][0]["path"],
        "spec.resources.maxOutputTokens"
    );

    // Simulate an existing version from before validation was tightened.
    sqlx::query("UPDATE agent_versions SET spec = jsonb_set(spec, '{resources,maxOutputTokens}', '42') WHERE agent_id = $1")
        .bind(app.agent_id).execute(app.store.pool()).await.unwrap();
    let url = format!("/api/v1/agents/{}", app.agent_id);
    let (status, agent) = send(&app.router, get(&url)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(agent["spec"]["resources"]["maxOutputTokens"], 42);
    assert_eq!(
        send(&app.router, get(&format!("{url}/export"))).await.0,
        StatusCode::OK
    );
    let (status, body) = send(
        &app.router,
        post(
            &format!("{url}/executions"),
            json!({"task":"test","harness":"mock"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body["error"]["details"][0]["path"],
        "spec.resources.maxOutputTokens"
    );
    assert_eq!(execution_count(app.store.pool(), app.agent_id).await, 0);
}

#[tokio::test]
async fn oversized_tasks_are_rejected_before_the_harness() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "x".repeat(150 * 1024) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["path"] == "task")));
}

#[tokio::test]
async fn run_task_is_stored_as_the_single_run_instruction() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let task = "AURORA-259-API-UNIQUE-RUN-INSTRUCTION";
    let configured = "AURORA-259-API-CONFIGURED-SYSTEM-INSTRUCTIONS";
    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .body(Body::from(json!({ "task": task }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let execution = app
        .store
        .get_execution(app.org_id, execution_id)
        .await
        .unwrap();
    let input = execution.input;
    assert_eq!(input["task"], task);
    assert_eq!(input["task"].as_str().unwrap().matches(task).count(), 1);
    // Configured system instructions live in the agent spec, never in run input.
    assert!(input.get("instructions").is_none());
    assert!(!input.to_string().contains(configured));
}

#[tokio::test]
async fn execution_creation_is_idempotent_and_streams_events() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let request = |key: &str| {
        Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .header("idempotency-key", key)
            .body(Body::from(json!({ "task": "test task" }).to_string()))
            .unwrap()
    };
    let (status, body) = send(&app.router, request("api-test-idem")).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution_id = body["id"].as_str().unwrap().to_string();
    assert_eq!(body["status"], "queued");

    let (status, body2) = send(&app.router, request("api-test-idem")).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body2["id"], body["id"]);

    // Simulate the worker's durable writes so we can verify read endpoints.
    let execution_id = Uuid::parse_str(&execution_id).unwrap();
    app.store
        .claim_execution(execution_id, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(execution_id, Some("session-test"))
        .await
        .unwrap();
    app.store
        .append_execution_event(
            app.org_id,
            execution_id,
            "log",
            orbit_domain::LogLevel::Info,
            "hello from test",
            &json!({}),
        )
        .await
        .unwrap();
    app.store
        .finish_execution(
            execution_id,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({ "ok": true })),
            None,
            None,
            Some("session-test"),
        )
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        get(&format!("/api/v1/executions/{execution_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "succeeded");
    assert_eq!(body["output"]["ok"], true);

    let (status, body) = send(
        &app.router,
        get(&format!("/api/v1/executions/{execution_id}/events")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["message"] == "hello from test"));

    // SSE replay includes snapshot, the stored event and a done marker.
    let response = app
        .router
        .clone()
        .oneshot(get(&format!(
            "/api/v1/executions/{execution_id}/events/stream"
        )))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // The envelope middleware must leave streams alone.
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "text/event-stream"
    );
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("event: snapshot"), "{text}");
    assert!(text.contains("event: execution.event"), "{text}");
    assert!(text.contains("event: done"), "{text}");
}

fn auth_get(path: &str, token: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

fn auth_delete(path: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method("DELETE")
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

async fn token_for(store: &Store, org_id: Uuid, user_id: Uuid, name: &str) -> String {
    let issued = orbit_security::issue_api_token();
    store
        .create_api_token(
            org_id,
            user_id,
            name,
            &issued.prefix,
            &issued.hash,
            &[],
            None,
        )
        .await
        .expect("api token");
    issued.token
}

/// #438: team validation names only the fields that are wrong, with the step's index.
#[tokio::test]
async fn team_validation_points_at_the_right_field() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "No steps", "mode": "pipeline" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let paths: Vec<&str> = body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|detail| detail["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["steps"]);

    let unknown = Uuid::now_v7();
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Bad agent", "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }, { "agentId": unknown }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "steps[1].agentId");
}

/// #438: NUL characters, unknown worker-token harnesses and triggers on archived agents
/// are refused with 4xx instead of a 500 or a resource that can never work.
#[tokio::test]
async fn invalid_text_harnesses_and_archived_triggers_are_refused() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut nul = definition();
    nul["metadata"]["name"] = json!("bad\u{0000}name");
    let (status, body) = send(&app.router, post("/api/v1/agents", nul)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "body");
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/skills",
            json!({ "name": "x", "slug": "x", "content": "a\u{0000}" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/worker-tokens",
            json!({ "name": "t", "harnesses": ["zzz"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"][0]["message"]
        .as_str()
        .unwrap()
        .contains("zzz"));

    app.store
        .set_agent_status(
            app.org_id,
            app.agent_id,
            orbit_domain::AgentStatus::Archived,
        )
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/triggers",
            json!({ "agentId": app.agent_id, "kind": "manual", "config": {} }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

/// #438: every resource family uses the same 120-character name limit (it used to be
/// 120 for agents, skills and tool policies and unlimited for the rest), and an encoded
/// NUL in a path or query string is a 422, not a 500 storage error. (Access teams need an
/// enterprise licence here; they use the same check.)
#[tokio::test]
async fn names_share_one_limit_and_nul_in_uris_is_refused() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let long = "n".repeat(orbit_domain::MAX_NAME_CHARS + 1);
    let cases = [
        (
            "/api/v1/providers",
            json!({ "name": long, "kind": "harness_managed", "config": { "harness": "opencode" } }),
        ),
        (
            "/api/v1/connections",
            json!({ "connectorSlug": "github", "name": long }),
        ),
        (
            "/api/v1/outputs",
            json!({ "name": long, "kind": "webhook", "config": {} }),
        ),
        (
            "/api/v1/env-mappings",
            json!({ "name": long, "mappings": [] }),
        ),
        (
            "/api/v1/agent-teams",
            json!({ "name": long, "mode": "pipeline" }),
        ),
        (
            "/api/v1/api-tokens",
            json!({ "name": long, "scopes": ["agents:read"] }),
        ),
        ("/api/v1/worker-profiles", profile_body(&long, json!({}))),
        (
            "/api/v1/worker-tokens",
            json!({ "name": long, "harnesses": ["mock"] }),
        ),
    ];
    for (path, body) in cases {
        let (status, body) = send(&app.router, post(path, body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
        let details = body["error"]["details"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            details.iter().any(|issue| issue["path"] == "name"
                && issue["message"] == "name must be at most 120 characters"),
            "{path}: {body}"
        );
    }

    // A name of exactly the limit is accepted.
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({
                "name": "p".repeat(orbit_domain::MAX_NAME_CHARS),
                "kind": "harness_managed",
                "config": { "harness": "opencode" },
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    // Renames are checked too, and an empty rename is refused instead of stored as "".
    let provider = format!("/api/v1/providers/{}", created["id"].as_str().unwrap());
    for name in [long.as_str(), "  "] {
        let (status, body) =
            send(&app.router, patch_json(&provider, json!({ "name": name }))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name:?}: {body}");
        assert_eq!(body["error"]["details"][0]["path"], "name", "{body}");
    }

    for (uri, field) in [
        ("/api/v1/agents?q=%00", "query"),
        ("/api/v1/executions?status=%00", "query"),
        ("/api/v1/skills/a%00b", "path"),
    ] {
        let (status, body) = send(&app.router, get(uri)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {body}");
        assert_eq!(body["error"]["details"][0]["path"], field, "{uri}: {body}");
    }
    // An encoded "%" followed by "00" is ordinary text.
    let (status, body) = send(&app.router, get("/api/v1/agents?q=%2500")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

fn auth_patch(path: &str, token: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("PATCH")
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn auth_post(path: &str, token: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn make_private(store: &Store, org_id: Uuid, table: &str, id: Uuid, user_id: Uuid) {
    store
        .assign_resource_owner(org_id, table, id, user_id)
        .await
        .unwrap();
    store
        .set_resource_visibility(org_id, table, id, "private", None)
        .await
        .unwrap();
}

#[tokio::test]
async fn community_license_blocks_team_and_sharing_writes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = "test-token";
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/teams",
            token,
            json!({ "name": "Ops", "slug": "ops" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(body["error"]["code"], "license_required");

    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/sharing/agents/{}", app.agent_id),
            token,
            json!({ "visibility": "private" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(body["error"]["code"], "license_required");
}

/// #433: the concurrency limit and the hourly quota are counted and inserted under one
/// per-agent lock, so a burst of parallel requests cannot all pass the count.
#[tokio::test]
async fn parallel_requests_respect_agent_concurrency_and_quota() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app
        .store
        .list_users(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == "owner")
        .unwrap();

    async fn burst(app: &TestApp, agent: Uuid, n: usize) -> Vec<StatusCode> {
        let requests = (0..n).map(|index| {
            let router = app.router.clone();
            async move {
                send(
                    &router,
                    auth_post(
                        &format!("/api/v1/agents/{agent}/executions"),
                        "test-token",
                        json!({ "task": format!("slow parallel {index}") }),
                    ),
                )
                .await
                .0
            }
        });
        futures::future::join_all(requests).await
    }

    // maxConcurrentExecutions: 1 (the default definition).
    let single = bound_agent(&app, owner.id, None, None).await;
    let statuses = burst(&app, single, 20).await;
    let accepted = statuses
        .iter()
        .filter(|status| **status == StatusCode::ACCEPTED)
        .count();
    assert_eq!(accepted, 1, "{statuses:?}");
    assert!(
        statuses
            .iter()
            .all(|status| *status == StatusCode::ACCEPTED
                || *status == StatusCode::TOO_MANY_REQUESTS),
        "{statuses:?}"
    );
    assert_eq!(
        app.store
            .count_active_executions_for_agent(app.org_id, single)
            .await
            .unwrap(),
        1
    );

    // Hourly quota of 3 with room for 20 concurrent runs: exactly 3 are created.
    let mut value = definition();
    value["spec"]["resources"]["maxConcurrentExecutions"] = json!(20);
    value["spec"]["autonomy"]["maxExecutionsPerHour"] = json!(3);
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(value).unwrap();
    let (quota, _) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, quota.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    let statuses = burst(&app, quota.id, 20).await;
    let accepted = statuses
        .iter()
        .filter(|status| **status == StatusCode::ACCEPTED)
        .count();
    assert_eq!(accepted, 3, "{statuses:?}");
    let since = chrono::Utc::now() - chrono::Duration::hours(1);
    assert_eq!(
        app.store
            .count_executions_since(app.org_id, quota.id, since)
            .await
            .unwrap(),
        3
    );
}

#[tokio::test]
async fn same_agent_queues_on_different_harnesses() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut value = definition();
    value["spec"].as_object_mut().unwrap().remove("harness");
    value["spec"]["resources"]["maxConcurrentExecutions"] = json!(2);
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(value).unwrap();
    let owner = app
        .store
        .list_users(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == "owner")
        .unwrap();
    let (agent, _) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    app.store
        .set_platform_setting(
            "harness_default",
            &json!({ "default": "mock" }),
            Some(owner.id),
        )
        .await
        .unwrap();

    let (status, first) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{}/executions", agent.id),
            "test-token",
            json!({ "task": "default harness" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(first["harnessKind"], "mock");

    let (status, second) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{}/executions", agent.id),
            "test-token",
            json!({ "task": "pi override", "harness": "pi" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(second["harnessKind"], "pi");
}

/// `runtime_tick` advances every runtime in the shared test database, so tests that tick
/// (or interleave with a tick) run one at a time.
static RUNTIME_TICK_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// License tests derive a limit from an installation-wide count; tests that lower that
/// count (archiving agents, ending worker launches) must not run in between.
static AGENT_COUNT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static WORKER_LAUNCH_COUNT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The approval policy is a platform-wide setting. The test that turns four-eyes on
/// holds the write lock; a test that decides an approval as the person who started the
/// run takes `approvals_without_four_eyes`, or it is refused while the other runs.
static APPROVAL_SETTINGS_LOCK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());
static APPROVAL_POLICY_RESET: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

/// Four-eyes off, and held off until the guard is dropped. Tests that take this run
/// side by side. The policy is reset once per process, in case an earlier run ended
/// with it on; the test that turns it on turns it off again before it lets go.
async fn approvals_without_four_eyes(app: &TestApp) -> tokio::sync::RwLockReadGuard<'static, ()> {
    APPROVAL_POLICY_RESET
        .get_or_init(|| async {
            let _changing = APPROVAL_SETTINGS_LOCK.write().await;
            reset_approval_policy(app).await;
        })
        .await;
    APPROVAL_SETTINGS_LOCK.read().await
}

async fn reset_approval_policy(app: &TestApp) {
    app.store
        .set_platform_setting(
            "approvals",
            &json!({ "approvalsRequireDifferentApprover": false }),
            None,
        )
        .await
        .unwrap();
}

async fn raw_pool() -> sqlx::PgPool {
    sqlx::PgPool::connect(&orbit_store::test_database_url().unwrap())
        .await
        .unwrap()
}

async fn runtime_row(
    app: &TestApp,
    agent_id: uuid::Uuid,
) -> orbit_store::agent_runtimes::AgentRuntime {
    sqlx::query_as("SELECT * FROM agent_runtimes WHERE org_id = $1 AND agent_id = $2")
        .bind(app.org_id)
        .bind(agent_id)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap()
}

async fn fail_execution(pool: &sqlx::PgPool, execution_id: uuid::Uuid) {
    end_execution(pool, execution_id, "failed").await;
}

async fn end_execution(pool: &sqlx::PgPool, execution_id: uuid::Uuid, status: &str) {
    sqlx::query("UPDATE executions SET status = $2, error = '\"boom\"'::jsonb, finished_at = now() WHERE id = $1")
        .bind(execution_id)
        .bind(status)
        .execute(pool)
        .await
        .unwrap();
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

async fn new_execution(app: &TestApp, agent_id: Uuid) -> Uuid {
    let (status, execution) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{agent_id}/executions"),
            json!({ "task": "approval policy test" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{execution}");
    Uuid::parse_str(execution["id"].as_str().unwrap()).unwrap()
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

/// What a current worker with nothing within its harness's reach declares (#703).
fn current_guarantees() -> Value {
    json!(orbit_domain::guarantees::WorkerGuarantees::of_this_build(
        orbit_domain::work::CodeHostKind::ALL
    ))
}

/// A request as a current worker sends it: fetching an execution's context carries
/// its guarantees, as a worker started for that one execution does (#703). A test
/// about a worker that declares less builds its request itself.
fn worker_request(method: &str, path: &str, token: &str, body: Option<Value>) -> Request<Body> {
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

async fn execution_count(pool: &sqlx::PgPool, agent_id: uuid::Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM executions WHERE agent_id = $1")
        .bind(agent_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn put_json(path: &str, token: &str, body: &Value) -> Request<Body> {
    Request::builder()
        .method("PUT")
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn owner_user(app: &TestApp) -> orbit_store::models::User {
    app.store
        .list_users(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == "owner")
        .unwrap()
}

fn recent_ids(body: &Value) -> Vec<String> {
    body["summary"]["recentExecutions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

async fn seed_team_agent_with_execution(
    app: &TestApp,
    owner_id: Uuid,
    team_id: Uuid,
    task: &str,
) -> (Uuid, Uuid) {
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(owner_id), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    app.store
        .set_resource_visibility(app.org_id, "agents", agent.id, "team", Some(team_id))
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
            input: json!({ "task": task }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(owner_id),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    app.store
        .create_approval(app.org_id, execution.id, json!({}), None)
        .await
        .unwrap();
    (agent.id, execution.id)
}

fn usage_total(body: &Value) -> i64 {
    body["usage"]["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["executions"].as_i64().unwrap())
        .sum()
}

#[tokio::test]
async fn a2a_publishes_cards_and_maps_tasks_to_executions() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent_id = app.agent_id;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{agent_id}/a2a"),
            json!({ "enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert!(body["cardUrl"]
        .as_str()
        .unwrap()
        .ends_with("/.well-known/agent-card.json"));

    let (status, card) = send(
        &app.router,
        get(&format!(
            "/a2a/agents/{agent_id}/.well-known/agent-card.json"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["protocolVersion"], "0.3.0");
    assert!(card["url"]
        .as_str()
        .unwrap()
        .ends_with(&format!("/a2a/agents/{agent_id}/invoke")));

    // A2A version negotiation is explicit in the response and card.
    let versioned_request = Request::builder()
        .uri(format!(
            "/a2a/agents/{agent_id}/.well-known/agent-card.json"
        ))
        .header("a2a-version", "1.0.0")
        .body(Body::empty())
        .unwrap();
    let versioned_response = app.router.clone().oneshot(versioned_request).await.unwrap();
    assert_eq!(versioned_response.status(), StatusCode::OK);
    assert_eq!(versioned_response.headers()["a2a-version"], "1.0.0");
    let versioned_card: Value = serde_json::from_slice(
        &versioned_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(versioned_card["protocolVersion"], "1.0.0");

    let message_id = Uuid::now_v7().to_string();
    let send_body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "message/send",
        "params": { "message": {
            "kind": "message", "messageId": message_id, "role": "user",
            "contextId": "ctx-1", "parts": [{ "kind": "text", "text": "hello there" }]
        }}
    });
    let (status, sent) = send(
        &app.router,
        post(&format!("/a2a/agents/{agent_id}"), send_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let task_id = sent["result"]["id"].as_str().unwrap().to_string();
    assert!(task_id.starts_with("agent:"), "{sent}");
    assert_eq!(sent["result"]["contextId"], "ctx-1");
    assert_eq!(sent["result"]["status"]["state"], "submitted");

    // The same A2A message id returns the same task (idempotent retry).
    let (status, retried) = send(
        &app.router,
        post(&format!("/a2a/agents/{agent_id}"), send_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["result"]["id"], sent["result"]["id"]);

    let (status, polled) = send(
        &app.router,
        post(
            &format!("/a2a/agents/{agent_id}"),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tasks/get", "params": { "id": task_id } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{polled}");
    assert_eq!(polled["result"]["id"], sent["result"]["id"]);

    let (status, cancelled) = send(
        &app.router,
        post(
            &format!("/a2a/agents/{agent_id}"),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tasks/cancel", "params": { "id": task_id } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["result"]["status"]["state"], "canceled");

    // A later message in the same agent/context resumes the recorded session.
    let execution_id = task_id.rsplit(':').next().unwrap().parse::<Uuid>().unwrap();
    sqlx::query(
        "UPDATE executions SET session_ref = 'a2a-session-1', status = 'succeeded', finished_at = now() WHERE id = $1",
    )
        .bind(execution_id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let (status, next) = send(
        &app.router,
        post(
            &format!("/a2a/agents/{agent_id}"),
            json!({
                "jsonrpc": "2.0", "id": 9, "method": "message/send",
                "params": { "message": {
                    "kind": "message", "messageId": Uuid::now_v7().to_string(), "role": "user",
                    "contextId": "ctx-1", "parts": [{ "kind": "text", "text": "follow up" }]
                }}
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{next}");
    let next_execution = next["result"]["id"]
        .as_str()
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let resumed = app
        .store
        .get_execution(app.org_id, next_execution)
        .await
        .unwrap();
    assert_eq!(resumed.session_ref.as_deref(), Some("a2a-session-1"));

    // Unpublishing makes the card disappear.
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{agent_id}/a2a"),
            json!({ "enabled": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app.router,
        get(&format!(
            "/a2a/agents/{agent_id}/.well-known/agent-card.json"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a2a_publishes_and_runs_team_tasks() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/a2a"),
            json!({ "enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, sent) = send(
        &app.router,
        post(
            &format!("/a2a/teams/{team_id}/invoke"),
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "message/send",
                "params": { "message": {
                    "kind": "message", "messageId": Uuid::now_v7().to_string(), "role": "user",
                    "parts": [{ "kind": "text", "text": "do the work" }]
                }}
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert!(sent["result"]["id"].as_str().unwrap().starts_with("team:"));
}

#[tokio::test]
async fn team_schedule_trigger_is_created_and_listed_by_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/triggers",
            "test-token",
            json!({
                "teamId": team_id,
                "kind": "schedule",
                "config": { "cron": "0 9 * * 1-5", "task": "Daily review" }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["agentId"].is_null(), "{body}");
    assert_eq!(body["agentTeamId"], team_id.to_string());
    assert_eq!(body["config"]["task"], "Daily review");
    let trigger_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();

    let (status, listed) = send(
        &app.router,
        auth_get(&format!("/api/v1/triggers?teamId={team_id}"), "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["items"][0]["agentTeamId"], team_id.to_string());

    // The scheduler starts a normal team run from a due team trigger.
    sqlx::query("UPDATE triggers SET next_run_at = now() - interval '1 minute' WHERE id = $1")
        .bind(trigger_id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let trigger = app.store.get_trigger(app.org_id, trigger_id).await.unwrap();
    orbit_api::background::fire_trigger(&app.state, trigger)
        .await
        .unwrap();
    let (runs, _, _) = app
        .store
        .list_team_runs(app.org_id, None, Some(team_id), None, None, 10, None)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(
        runs[0].input["payload"]["triggerId"],
        trigger_id.to_string()
    );

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/triggers",
            "test-token",
            json!({ "teamId": team_id, "kind": "webhook" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn team_definition_saves_and_syncs_schedule_triggers() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agent-teams",
            "test-token",
            json!({
                "name": "Scheduled team",
                "mode": "pipeline",
                "instructions": "do the work",
                "steps": [{ "agentId": app.agent_id }],
                "triggers": [{ "type": "schedule", "cron": "0 9 * * 1-5", "task": "Daily review" }]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let team_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let (status, listed) = send(
        &app.router,
        auth_get(&format!("/api/v1/triggers?teamId={team_id}"), "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["items"][0]["config"]["task"], "Daily review");

    // Saving without the trigger removes the managed schedule.
    let (status, body) = send(
        &app.router,
        auth_json(
            "PATCH",
            &format!("/api/v1/agent-teams/{team_id}"),
            "test-token",
            json!({ "triggers": [] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, listed) = send(
        &app.router,
        auth_get(&format!("/api/v1/triggers?teamId={team_id}"), "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(listed["items"].as_array().unwrap().is_empty(), "{listed}");
}

// ---- issue #193: provider use is checked in both management modes ----

fn provider_definition(management: &str, provider: &str) -> Value {
    let mut definition = definition();
    definition["spec"]["model"] = json!({ "management": management, "provider": provider });
    if management == "platform" {
        definition["spec"]["model"]["model"] = json!("test-model");
    }
    definition
}

struct ProviderFixture {
    app: TestApp,
    owner: orbit_store::User,
    operator: orbit_store::User,
    operator_token: String,
    provider_name: String,
}

/// A private provider with a credential owned by `owner`, plus an Operator who cannot
/// view it.
async fn provider_fixture() -> Option<ProviderFixture> {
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

async fn queued_execution(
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

/// #429: a native team stores its subagents as references; their system prompts never
/// appear in the run, step or execution read by team viewers.
#[tokio::test]
async fn native_team_runs_do_not_store_subagent_prompts() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut primary = definition();
    primary["metadata"]["name"] = json!("Native primary");
    primary["spec"]["harness"]["type"] = json!("opencode");
    let mut secret = definition();
    secret["metadata"]["name"] = json!("Private specialist");
    secret["spec"]["instructions"] =
        json!({ "system": "SECRET-SUBAGENT-PROMPT", "constraints": ["SECRET-CONSTRAINT"] });
    let mut ids = Vec::new();
    for body in [primary, secret] {
        let definition: orbit_domain::AgentDefinition = serde_json::from_value(body).unwrap();
        let (agent, _) = app
            .store
            .create_agent(app.org_id, None, &definition)
            .await
            .unwrap();
        app.store
            .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
            .await
            .unwrap();
        ids.push(agent.id);
    }
    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Native", "mode": "native",
                    "steps": [{ "agentId": ids[0] }, { "agentId": ids[1] }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team_id = team["id"].as_str().unwrap();
    let (status, detail) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "native run" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{detail}");
    let run_id = detail["run"]["id"].as_str().unwrap();
    let execution_id = detail["steps"][0]["executionId"].as_str().unwrap();
    let (_, run) = send(&app.router, get(&format!("/api/v1/team-runs/{run_id}"))).await;
    let (_, execution) = send(
        &app.router,
        get(&format!("/api/v1/executions/{execution_id}")),
    )
    .await;
    assert_eq!(
        execution["input"]["team"]["subagents"][0]["agentId"],
        ids[1].to_string()
    );
    for body in [&detail, &run, &execution] {
        let text = body.to_string();
        assert!(!text.contains("SECRET-SUBAGENT-PROMPT"), "{text}");
        assert!(!text.contains("SECRET-CONSTRAINT"), "{text}");
    }
}

/// #305: a step's model override reaches the worker context, so the step runs the model
/// (and provider credential) the team configured, not only the agent's own.
#[tokio::test]
async fn team_step_model_override_reaches_the_worker() {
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
            "override-test",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    // The step agent has no provider of its own; the team step names one.
    let team = make_team(&f.app, vec![f.app.agent_id], json!({})).await;
    let mut definition = f
        .app
        .store
        .get_agent_team(f.app.org_id, team)
        .await
        .unwrap()
        .definition;
    definition["steps"][0]["model"] =
        json!({ "management": "harness", "provider": f.provider_name });
    sqlx::query("UPDATE agent_teams SET definition = $2 WHERE id = $1")
        .bind(team)
        .bind(&definition)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let run_id = start_run(&f.app, team).await;
    let execution: Uuid = sqlx::query_scalar("SELECT id FROM executions WHERE team_run_id = $1")
        .bind(run_id)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    f.app
        .store
        .claim_execution(execution, "override-worker")
        .await
        .unwrap();
    f.app
        .store
        .bind_execution_worker_token(execution, token.id)
        .await
        .unwrap();
    let (status, body) = send(
        &f.app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{execution}/context"),
            &issued.token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["model"]["credential"]["value"], "sk-victim-secret",
        "the step override's provider is used: {}",
        body["model"]
    );
}

fn anon_put(path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("PUT")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

// ---------------------------------------------------------------------------
// #113: team run / queue state transitions (restored, #191)
// ---------------------------------------------------------------------------

async fn make_team(app: &TestApp, steps: Vec<Uuid>, extra: Value) -> Uuid {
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

async fn start_run(app: &TestApp, team_id: Uuid) -> Uuid {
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

#[tokio::test]
async fn team_run_task_is_not_mixed_with_configured_goal() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let task = "AURORA-259-TEAM-API-UNIQUE-RUN-INSTRUCTION";
    let goal = "AURORA-259-TEAM-API-CONFIGURED-GOAL";
    let team_id = make_team(&app, vec![app.agent_id], json!({ "instructions": goal })).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": task }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run_id: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    let execution = app
        .store
        .get_execution(app.org_id, step.execution_id.unwrap())
        .await
        .unwrap();
    let input = execution.input;
    assert_eq!(input["task"], task);
    assert_eq!(input["task"].as_str().unwrap().matches(task).count(), 1);
    assert!(!input["task"].as_str().unwrap().contains(goal));
    // The configured goal is carried as system context, not as another task.
    assert_eq!(input["team"]["goal"], goal);
}

#[tokio::test]
async fn terminal_team_run_can_be_rerun_with_its_original_input() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let original_id = start_run(&app, team_id).await;
    app.store
        .update_team_run(original_id, "failed", None, Some("boom"))
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{original_id}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rerun_id: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    assert_ne!(rerun_id, original_id);
    assert_eq!(body["run"]["input"]["rerunOf"], original_id.to_string());
    assert_eq!(body["run"]["input"]["task"], "go");
    assert_eq!(body["run"]["teamId"], team_id.to_string());

    // The new run is active, so it cannot itself be rerun yet.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{rerun_id}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

async fn succeed_current_step(app: &TestApp, run_id: Uuid) {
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

async fn advance_concurrently(
    state: &AppState,
    run: &orbit_store::TeamRun,
    n: usize,
) -> Vec<anyhow::Result<()>> {
    let mut tasks = Vec::new();
    for _ in 0..n {
        let state = state.clone();
        let run = run.clone();
        tasks.push(tokio::spawn(async move {
            orbit_api::team_runs::advance(&state, run).await
        }));
    }
    let mut out = Vec::new();
    for task in tasks {
        out.push(task.await.unwrap());
    }
    out
}

#[tokio::test]
async fn concurrent_advance_creates_one_execution_per_step() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id, app.agent_id], json!({})).await;
    let run_id = start_run(&app, team).await;
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    let results = advance_concurrently(&app.state, &run, 4).await;
    assert!(results.iter().all(|result| result.is_ok()), "{results:?}");
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(steps.len(), 2);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM executions WHERE team_run_id = $1 AND team_step_index = 1",
    )
    .bind(run_id)
    .fetch_one(&raw_pool().await)
    .await
    .unwrap();
    assert_eq!(count, 1, "exactly one execution for step 1");

    // Finishing the last step succeeds the run exactly once, even when raced.
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    advance_concurrently(&app.state, &run, 4).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "succeeded");
}

#[tokio::test]
async fn advance_resumes_after_step_finished_without_next_step() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id, app.agent_id], json!({})).await;
    let run_id = start_run(&app, team).await;
    // Simulate a tick that died right after finishing step 0.
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    app.store
        .finish_team_step(step.id, "succeeded", Some(&json!({ "x": 1 })), None)
        .await
        .unwrap()
        .unwrap();
    // A second finish is a no-op instead of overwriting.
    assert!(app
        .store
        .finish_team_step(step.id, "failed", None, Some("late"))
        .await
        .unwrap()
        .is_none());
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 2);
}

/// #305: a step held back by its agent's hourly quota waits for the quota instead of
/// failing the run, and fails only when the longer limit window has passed.
#[tokio::test]
async fn a_temporary_limit_at_a_later_step_does_not_fail_the_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let limited = bound_agent(&app, owner, None, Some(1)).await;
    // Use up the second agent's hourly quota.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{limited}/executions"),
            json!({ "task": "earlier" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");

    let team = make_team(&app, vec![app.agent_id, limited], json!({})).await;
    let run_id = start_run(&app, team).await;
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run.clone())
        .await
        .unwrap();
    assert_eq!(
        app.store
            .get_team_run(app.org_id, run_id)
            .await
            .unwrap()
            .status,
        "running",
        "a quota clears by itself"
    );
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 1);

    // Past the limit window the run fails visibly.
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    sqlx::query("UPDATE team_steps SET finished_at = now() - interval '2 hours' WHERE id = $1")
        .bind(step.id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    assert_eq!(
        app.store
            .get_team_run(app.org_id, run_id)
            .await
            .unwrap()
            .status,
        "failed"
    );
}

/// #305: while the current step's execution is still working, a tick does not write the
/// advance lease.
#[tokio::test]
async fn advancing_a_busy_run_takes_no_lease() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let run_id = start_run(&app, team).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    let claimed: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT advance_claimed_at FROM team_runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&raw_pool().await)
            .await
            .unwrap();
    assert!(claimed.is_none(), "a queued step needs no lease");
}

#[tokio::test]
async fn failed_next_step_start_is_retried_then_fails_the_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // The second step cannot be started (a non-client, i.e. retryable, error). Team-run
    // creation now rejects unknown step agents up front, and a deleted agent is a 404 that
    // fails the run immediately (see #191 notes), so corrupt the second agent's stored
    // spec: start_step then fails with an internal error.
    let owner = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let broken = create_demo_agent(&app.store, app.org_id, owner).await;
    let team = make_team(&app, vec![app.agent_id, broken], json!({})).await;
    let run_id = start_run(&app, team).await;
    sqlx::query("UPDATE agent_versions SET spec = '{}'::jsonb WHERE agent_id = $1")
        .bind(broken)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();

    // Within the retry window: error, run stays running, step stays succeeded (retryable).
    assert!(orbit_api::team_runs::advance(&app.state, run.clone())
        .await
        .is_err());
    let run_now = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run_now.status, "running");
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    assert_eq!(step.status, "succeeded");
    // The lease was released, so the next tick retries.
    assert!(orbit_api::team_runs::advance(&app.state, run.clone())
        .await
        .is_err());

    // Past the window: the run fails with a clear error instead of retrying forever.
    sqlx::query("UPDATE team_steps SET finished_at = now() - interval '1 hour' WHERE id = $1")
        .bind(step.id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    let run_now = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run_now.status, "failed");
    assert!(run_now.error.unwrap().contains("could not start step 2"));
}

async fn queue_item(app: &TestApp, team: Uuid, key: &str, max_attempts: i32) -> Uuid {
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

/// #432: PATCH keeps what it does not name, `null` clears, and a stale
/// `expectedUpdatedAt` is refused instead of overwriting another change.
#[tokio::test]
async fn team_patch_merges_and_refuses_stale_writes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({
                "name": "Merge", "mode": "pipeline", "instructions": "goal",
                "steps": [{ "agentId": app.agent_id }],
                "timeoutSeconds": 120, "repository": "acme/api",
                "autonomy": { "mode": "fixed", "level": 1 }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let id = team["id"].as_str().unwrap();
    let path = format!("/api/v1/agent-teams/{id}");

    let (status, renamed) = send(
        &app.router,
        auth_patch(&path, "orbit-dev-token", json!({ "name": "Renamed" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["name"], "Renamed");
    let definition = &renamed["definition"];
    assert_eq!(definition["timeoutSeconds"], 120);
    assert_eq!(definition["repository"], "acme/api");
    assert_eq!(definition["autonomy"]["level"], 1);
    assert_eq!(definition["instructions"], "goal");

    let (status, cleared) = send(
        &app.router,
        auth_patch(&path, "orbit-dev-token", json!({ "repository": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared["definition"]["repository"].is_null());
    assert_eq!(cleared["definition"]["timeoutSeconds"], 120);

    // A write based on an older read is refused; one based on the current read passes.
    let (status, body) = send(
        &app.router,
        auth_patch(
            &path,
            "orbit-dev-token",
            json!({ "name": "Stale", "expectedUpdatedAt": renamed["updatedAt"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = send(
        &app.router,
        auth_patch(
            &path,
            "orbit-dev-token",
            json!({ "name": "Fresh", "expectedUpdatedAt": cleared["updatedAt"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "Fresh");

    // Team changes and runs are audited.
    start_run(&app, id.parse().unwrap()).await;
    let (status, _) = send(&app.router, auth_delete(&path, "orbit-dev-token")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let team_id: Uuid = id.parse().unwrap();
    for action in ["team.created", "team.updated", "team.deleted"] {
        let (rows, _) = app
            .store
            .list_audit_logs(app.org_id, 10, None, Some(action))
            .await
            .unwrap();
        assert!(
            rows.iter().any(|row| row.target_id == Some(team_id)),
            "{action} not audited"
        );
    }
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("team_run.started"))
        .await
        .unwrap();
    assert!(rows
        .iter()
        .any(|row| row.metadata["teamId"] == json!(team_id)));
}

/// The step execution of a team run, by run id.
async fn run_execution(run: Uuid) -> (Uuid, String, bool) {
    sqlx::query_as::<_, (Uuid, String, bool)>(
        "SELECT id, status, cancel_requested FROM executions WHERE team_run_id = $1",
    )
    .bind(run)
    .fetch_one(&raw_pool().await)
    .await
    .unwrap()
}

async fn start_queue_run(app: &TestApp, team: Uuid, key: &str) -> (Uuid, Uuid) {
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

#[tokio::test]
async fn team_runs_can_be_cancelled_directly() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let (item, run) = start_queue_run(&app, team, "gh#299c").await;
    let (execution, _, _) = run_execution(run).await;
    app.store
        .claim_execution(execution, "worker-299")
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["run"]["status"], "cancelled");
    let (_, _, cancel_requested) = run_execution(run).await;
    assert!(cancel_requested);
    assert_eq!(
        app.store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap()
            .status,
        "cancelled",
        "the queue item of a cancelled run is cancelled too"
    );

    let (status, _) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/cancel"), json!({})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a finished run cannot be cancelled again"
    );
}

#[tokio::test]
async fn deleting_a_team_stops_its_executions() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let (_, run) = start_queue_run(&app, team, "gh#299d").await;
    let (execution, _, _) = run_execution(run).await;
    app.store
        .claim_execution(execution, "worker-299")
        .await
        .unwrap();

    let request = Request::builder()
        .method("DELETE")
        .uri(format!("/api/v1/agent-teams/{team}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let cancel_requested: bool =
        sqlx::query_scalar("SELECT cancel_requested FROM executions WHERE id = $1")
            .bind(execution)
            .fetch_one(&raw_pool().await)
            .await
            .unwrap();
    assert!(
        cancel_requested,
        "a detached execution must still be stopped"
    );
}

/// #445: the outbound policy comes from each app's state, not from the process
/// environment, so a test that exempts loopback cannot loosen the guard for another test
/// running in the same process.
#[tokio::test]
async fn outbound_policy_is_per_app_state() {
    let Some(strict) = test_app(true).await else {
        return;
    };
    let Some(loopback) = test_app_allowing_loopback().await else {
        return;
    };
    let body = |name: &str| {
        json!({
            "name": format!("{name}-{}", Uuid::now_v7()),
            "kind": "webhook",
            "webhookUrl": "http://127.0.0.1:9/hook",
            "enabled": false
        })
    };
    let (status, created) = send(&loopback.router, post("/api/v1/outputs", body("loopback"))).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let (status, refused) = send(&strict.router, post("/api/v1/outputs", body("strict"))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert!(refused["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "webhookUrl")));
}

type RecordedIssueWrites = Arc<std::sync::Mutex<Vec<(String, Value)>>>;

async fn github_outcome_fixture(app: &TestApp) -> (Uuid, RecordedIssueWrites) {
    let writes: RecordedIssueWrites = Arc::default();
    let recorded = writes.clone();
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let recorded = recorded.clone();
        async move {
            let method = request.method().clone();
            let path = request.uri().path().to_string();
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            if method != axum::http::Method::GET {
                recorded
                    .lock()
                    .unwrap()
                    .push((path, serde_json::from_slice(&body).unwrap_or(Value::Null)));
            }
            axum::Json(json!({
                "number": 1,
                "labels": [{ "name": "agent-in-progress" }, { "name": "keep-me" }]
            }))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .expect("github connector");
    let connection = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            &format!("cancel-outcome-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}") }),
            &[],
            None,
            None,
        )
        .await
        .unwrap();
    let team = make_team(
        app,
        vec![app.agent_id],
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection.id,
            "repository": "acme/app", "pollSeconds": 3600
        } }),
    )
    .await;

    (team, writes)
}

/// #695: a stand-in for one GitLab instance: projects by path or id, issues with
/// labels, and notes. It records every request that changes something.
#[derive(Clone, Default)]
struct GitlabIntentFixture {
    state: Arc<std::sync::Mutex<GitlabIntentState>>,
    addr: Arc<std::sync::OnceLock<std::net::SocketAddr>>,
}

#[derive(Default)]
struct GitlabIntentState {
    /// What a project lookup answers with: `None` is 404.
    projects: std::collections::BTreeMap<String, Option<(u64, String)>>,
    labels: std::collections::BTreeMap<(String, u64), Vec<String>>,
    /// Method, path and body of every request that is not a read.
    writes: Vec<(String, String, Value)>,
    /// Path of every read.
    reads: Vec<String>,
    lookups: usize,
    /// When set, every project lookup answers with this status.
    lookup_status: Option<u16>,
    /// #698: fields of the project answer to replace; a null removes the field. By
    /// default the default branch is `main` and referenced issues close automatically.
    project_extra: Option<Value>,
    /// Branch heads, merge requests as the list returns them, and the issues each
    /// merge request would close.
    branches: std::collections::BTreeMap<String, String>,
    merge_requests: Vec<Value>,
    closes: std::collections::BTreeMap<u64, Value>,
    /// Merge requests per page; 0 is 100.
    page_size: usize,
    /// A read whose path ends with the text answers with this status.
    fail: Option<(String, u16)>,
    /// When set, the token every read must carry; reads without it are listed.
    token: Option<String>,
    untokened: Vec<String>,
}

impl GitlabIntentFixture {
    const PROJECT: &'static str = "acme/platform/api";
    const PROJECT_ID: u64 = 4711;

    async fn start() -> Self {
        let fixture = Self::default();
        {
            let mut state = fixture.state.lock().unwrap();
            let known = Some((Self::PROJECT_ID, Self::PROJECT.to_string()));
            state.projects.insert(Self::PROJECT.into(), known.clone());
            state.projects.insert(Self::PROJECT_ID.to_string(), known);
        }
        let shared = fixture.state.clone();
        let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let shared = shared.clone();
            async move {
                use axum::response::IntoResponse;
                let method = request.method().clone();
                let path = request.uri().path().to_string();
                let query = request.uri().query().unwrap_or_default().to_string();
                let sent = request
                    .headers()
                    .get("private-token")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                    .await
                    .unwrap_or_default();
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let mut state = shared.lock().unwrap();
                let missing = || {
                    (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({"message": "404 Project Not Found"})),
                    )
                        .into_response()
                };
                let Some(rest) = path.strip_prefix("/api/v4/projects/") else {
                    return missing();
                };
                let segments: Vec<String> =
                    rest.split('/').map(|s| s.replace("%2F", "/")).collect();
                let project = segments[0].clone();
                if method != axum::http::Method::GET {
                    state
                        .writes
                        .push((method.to_string(), path.clone(), body.clone()));
                } else {
                    state.reads.push(path.clone());
                    if state.token.is_some() && state.token != sent {
                        state.untokened.push(path.clone());
                    }
                    if let Some((_, status)) =
                        state.fail.as_ref().filter(|(end, _)| path.ends_with(end))
                    {
                        return (
                            StatusCode::from_u16(*status).unwrap(),
                            axum::Json(json!({"message": "fixture"})),
                        )
                            .into_response();
                    }
                }
                match (method.as_str(), &segments[1..]) {
                    // Provider CI: a green pipeline. Nothing in ORBIT may read it as
                    // proof of a check (#696).
                    ("GET", [.., pipelines]) if pipelines == "pipelines" => {
                        axum::Json(json!([{"id": 1, "status": "success", "sha": "f".repeat(40)}]))
                            .into_response()
                    }
                    ("GET", []) => {
                        state.lookups += 1;
                        if let Some(status) = state.lookup_status {
                            return (
                                StatusCode::from_u16(status).unwrap(),
                                axum::Json(json!({"message": "fixture"})),
                            )
                                .into_response();
                        }
                        match state.projects.get(&project).cloned().flatten() {
                            Some((id, path)) => {
                                let mut answer = json!({"id": id, "path_with_namespace": path,
                                    "default_branch": "main",
                                    "autoclose_referenced_issues": true});
                                let extra = state.project_extra.clone().unwrap_or(json!({}));
                                for (key, value) in extra.as_object().unwrap() {
                                    if value.is_null() {
                                        answer.as_object_mut().unwrap().remove(key);
                                    } else {
                                        answer[key] = value.clone();
                                    }
                                }
                                axum::Json(answer).into_response()
                            }
                            None => missing(),
                        }
                    }
                    ("GET", [repository, branches, name])
                        if repository == "repository" && branches == "branches" =>
                    {
                        match state.branches.get(name) {
                            Some(sha) => axum::Json(json!({"name": name, "commit": {"id": sha}}))
                                .into_response(),
                            None => missing(),
                        }
                    }
                    // Every merge request of one source branch, a page at a time, with
                    // `x-next-page` and no totals.
                    ("GET", [requests]) if requests == "merge_requests" => {
                        let param = |name: &str| {
                            query.split('&').find_map(|pair| {
                                pair.strip_prefix(name)?
                                    .strip_prefix('=')
                                    .map(|v| v.replace("%2F", "/"))
                            })
                        };
                        assert_eq!(param("state").as_deref(), Some("all"), "{query}");
                        let branch = param("source_branch");
                        let page: usize = param("page").and_then(|p| p.parse().ok()).unwrap_or(1);
                        let size = match state.page_size {
                            0 => 100,
                            size => size,
                        };
                        let all: Vec<Value> = state
                            .merge_requests
                            .iter()
                            .filter(|mr| branch.as_deref().is_none_or(|b| mr["source_branch"] == b))
                            .cloned()
                            .collect();
                        let next = if page * size < all.len() {
                            (page + 1).to_string()
                        } else {
                            String::new()
                        };
                        let listed: Vec<Value> =
                            all.into_iter().skip((page - 1) * size).take(size).collect();
                        ([("x-next-page", next)], axum::Json(listed)).into_response()
                    }
                    ("GET", [requests, iid, closes])
                        if requests == "merge_requests" && closes == "closes_issues" =>
                    {
                        let iid: u64 = iid.parse().unwrap();
                        axum::Json(state.closes.get(&iid).cloned().unwrap_or(json!([])))
                            .into_response()
                    }
                    (verb, [issues, iid]) if issues == "issues" => {
                        let iid: u64 = iid.parse().unwrap();
                        // An issue addressed by the project's id is the same issue.
                        let project = match state.projects.get(&project) {
                            Some(Some((_, path))) => path.clone(),
                            _ => project.clone(),
                        };
                        let labels = state
                            .labels
                            .entry((project.clone(), iid))
                            .or_insert_with(|| vec!["agent-in-progress".into(), "keep".into()]);
                        if verb == "PUT" {
                            let list = |name: &str| -> Vec<String> {
                                body[name]
                                    .as_str()
                                    .unwrap_or_default()
                                    .split(',')
                                    .filter(|label| !label.is_empty())
                                    .map(str::to_string)
                                    .collect()
                            };
                            let (add, remove) = (list("add_labels"), list("remove_labels"));
                            labels.retain(|label| !remove.contains(label));
                            for label in add {
                                if !labels.contains(&label) {
                                    labels.push(label);
                                }
                            }
                        }
                        axum::Json(json!({"iid": iid, "state": "opened", "title": "t",
                            "labels": labels.clone()}))
                        .into_response()
                    }
                    ("POST", [issues, _, notes]) if issues == "issues" && notes == "notes" => {
                        (StatusCode::CREATED, axum::Json(json!({"id": 1}))).into_response()
                    }
                    _ => missing(),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fixture.addr.set(listener.local_addr().unwrap()).unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        fixture
    }

    fn origin(&self) -> String {
        format!("http://{}", self.addr.get().unwrap())
    }

    /// A team with a GitLab work source that only this test starts items for.
    async fn team(&self, app: &TestApp, policy: Option<&Value>) -> (Uuid, Uuid) {
        self.team_for(app, policy, None).await
    }

    /// The same for a group source when `group` is given, and for a project otherwise.
    async fn team_for(
        &self,
        app: &TestApp,
        policy: Option<&Value>,
        group: Option<&str>,
    ) -> (Uuid, Uuid) {
        let gitlab = app
            .store
            .get_connector_by_slug(app.org_id, "gitlab")
            .await
            .unwrap()
            .unwrap();
        let connection = app
            .store
            .create_connection(
                app.org_id,
                gitlab.id,
                &format!("gitlab-intent-{}", Uuid::now_v7()),
                &json!({ "baseUrl": format!("{}/api/v4", self.origin()) }),
                &[],
                None,
                None,
            )
            .await
            .unwrap()
            .id;
        let mut source = json!({
            "provider": "gitlab", "enabled": true, "connectionId": connection,
            "project": Self::PROJECT, "labels": ["ready"], "pollSeconds": 86400,
            "maxAttempts": 3
        });
        if let Some(policy) = policy {
            source["completionPolicy"] = policy.clone();
        }
        if let Some(group) = group {
            source.as_object_mut().unwrap().remove("project");
            source["groupId"] = json!(group);
        }
        let team = make_team(app, vec![app.agent_id], json!({ "workSource": source })).await;
        sqlx::query("UPDATE agent_teams SET last_poll_at = now() WHERE id = $1")
            .bind(team)
            .execute(&raw_pool().await)
            .await
            .unwrap();
        (team, connection)
    }

    fn labels(&self, iid: u64) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .labels
            .get(&(Self::PROJECT.to_string(), iid))
            .cloned()
            .unwrap_or_default()
    }

    fn writes(&self) -> Vec<(String, String, Value)> {
        self.state.lock().unwrap().writes.clone()
    }
}

/// Start a queue item through the API: the status and the response body. The item
/// names the project of its key as its repository, as the dispatcher stores it. With
/// `"itemRepository"` in the payload it names that one, or none when it is null.
async fn run_queue_item(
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

// ---------------------------------------------------------------------------
// Output delivery (#112, restored by #191)
// ---------------------------------------------------------------------------

mod output_delivery {
    use super::*;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::{post as route_post, put as route_put};
    use orbit_api::output_delivery::deliver_pending;
    use orbit_security::SecretValue;
    use orbit_store::Output;
    use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
    use std::sync::Mutex as StdMutex;

    /// deliver_pending is global across orgs; serialize these tests so counts are exact.
    fn guard() -> &'static tokio::sync::Mutex<()> {
        static GUARD: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
        GUARD.get_or_init(|| tokio::sync::Mutex::new(()))
    }

    /// The test hooks listen on 127.0.0.1, which the outbound guard (#142) refuses unless
    /// the app's policy exempts it.
    async fn delivery_app() -> Option<TestApp> {
        test_app_allowing_loopback().await
    }

    #[derive(Clone)]
    struct Hook {
        url: String,
        hits: Arc<StdMutex<Vec<HeaderMap>>>,
        status: Arc<AtomicU16>,
        delay_ms: Arc<AtomicU64>,
    }

    impl Hook {
        fn count(&self) -> usize {
            self.hits.lock().unwrap().len()
        }
    }

    async fn start_hook() -> Hook {
        let hook = Hook {
            url: String::new(),
            hits: Arc::new(StdMutex::new(Vec::new())),
            status: Arc::new(AtomicU16::new(200)),
            delay_ms: Arc::new(AtomicU64::new(0)),
        };
        async fn handle(State(hook): State<Hook>, headers: HeaderMap) -> StatusCode {
            hook.hits.lock().unwrap().push(headers);
            let delay = hook.delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            StatusCode::from_u16(hook.status.load(Ordering::SeqCst)).unwrap()
        }
        let router = axum::Router::new()
            .route("/hook", route_post(handle))
            .with_state(hook.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Hook { url, ..hook }
    }

    async fn start_s3_hook() -> Hook {
        let hook = Hook {
            url: String::new(),
            hits: Arc::new(StdMutex::new(Vec::new())),
            status: Arc::new(AtomicU16::new(200)),
            delay_ms: Arc::new(AtomicU64::new(0)),
        };
        async fn handle(State(hook): State<Hook>, headers: HeaderMap) -> StatusCode {
            hook.hits.lock().unwrap().push(headers);
            StatusCode::from_u16(hook.status.load(Ordering::SeqCst)).unwrap()
        }
        let router = axum::Router::new()
            .route("/{*path}", route_put(handle))
            .with_state(hook.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Hook { url, ..hook }
    }

    async fn make_output(app: &TestApp, hook: &Hook, kind: &str) -> Output {
        let secret_ref = format!("secret://output/{}", Uuid::now_v7());
        app.store
            .put_secret(
                Some(app.org_id),
                &secret_ref,
                &SecretValue::new(hook.url.clone()),
                "test hook",
            )
            .await
            .unwrap();
        app.store
            .create_output(
                app.org_id,
                &format!("hook-{}", Uuid::now_v7()),
                kind,
                None,
                None,
                &["succeeded".to_string(), "failed".to_string()],
                &secret_ref,
                None,
                None,
                None,
                true,
                &serde_json::json!({}),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn s3_output_uploads_one_signed_object() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let hook = start_s3_hook().await;
        let secret_ref = format!("secret://output/s3-{}", Uuid::now_v7());
        app.store
            .put_secret(
                Some(app.org_id),
                &secret_ref,
                &SecretValue::new(
                    json!({
                        "accessKeyId": "AK",
                        "secretAccessKey": "SK"
                    })
                    .to_string(),
                ),
                "test s3",
            )
            .await
            .unwrap();
        let output = app
            .store
            .create_output(
                app.org_id,
                &format!("s3-{}", Uuid::now_v7()),
                "s3",
                None,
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
        app.store
            .set_output_config(
                app.org_id,
                output.id,
                &json!({
                    "provider": "rustfs",
                    "endpoint": hook.url,
                    "region": "us-east-1",
                    "pathStyle": true,
                    "allowedBuckets": ["orbit"],
                    "defaultBucket": "orbit",
                    "keyPrefix": "orbit/"
                }),
            )
            .await
            .unwrap();
        finished_execution(&app).await;
        deliver_pending(&app.state).await;
        let delivery = rows(&app, output.id).await;
        let last_error: Option<String> =
            sqlx::query_scalar("SELECT last_error FROM output_deliveries WHERE output_id = $1")
                .bind(output.id)
                .fetch_one(app.store.pool())
                .await
                .unwrap();
        assert_eq!(
            hook.count(),
            1,
            "S3 PutObject reached the mock server: {delivery:?} {last_error:?}"
        );
        assert_eq!(delivery[0].0, "succeeded", "{delivery:?}");
    }

    /// The body `apps/web/components/outputs/output-form.tsx` sends for an S3 output:
    /// `bucket` in the config and no `allowedBuckets` (#386).
    fn s3_form_body(name: &str, endpoint: &str, bucket: Option<&str>) -> Value {
        let mut config = json!({
            "provider": "rustfs",
            "endpoint": endpoint,
            "region": "us-east-1",
            "keyPrefix": "",
            "pathStyle": true
        });
        if let Some(bucket) = bucket {
            config["bucket"] = json!(bucket);
        }
        json!({
            "name": name,
            "kind": "s3",
            "agentIds": [],
            "teamId": null,
            "events": ["succeeded", "failed"],
            "s3Credential": json!({ "accessKeyId": "AK", "secretAccessKey": "SK" }).to_string(),
            "config": config,
            "template": null,
            "enabled": true
        })
    }

    async fn create_s3_output_like_the_form(app: &TestApp, hook: &Hook) -> Uuid {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/outputs",
                s3_form_body(
                    &format!("s3-form-{}", Uuid::now_v7()),
                    &hook.url,
                    Some("orbit"),
                ),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
    }

    /// Minimal SMTP server for the output Test button. Plaintext only; the test config
    /// explicitly selects `security: none`.
    fn start_smtp_hook() -> (u16, Arc<StdMutex<String>>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(StdMutex::new(String::new()));
        let recorded = received.clone();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let _ = stream.write_all(b"220 test ESMTP\r\n");
            let mut body = String::new();
            let mut in_data = false;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if in_data {
                    if line == ".\r\n" {
                        in_data = false;
                        *recorded.lock().unwrap() = body.clone();
                        let _ = stream.write_all(b"250 queued\r\n");
                    } else {
                        body.push_str(&line);
                    }
                    continue;
                }
                let command = line.trim_end().to_ascii_uppercase();
                if command.starts_with("EHLO") || command.starts_with("HELO") {
                    let _ = stream.write_all(b"250-test\r\n250-AUTH PLAIN LOGIN\r\n250 OK\r\n");
                } else if command.starts_with("AUTH") {
                    let _ = stream.write_all(b"235 authentication successful\r\n");
                } else if command.starts_with("DATA") {
                    in_data = true;
                    let _ = stream.write_all(b"354 send data\r\n");
                } else if command.starts_with("QUIT") {
                    let _ = stream.write_all(b"221 bye\r\n");
                    break;
                } else {
                    let _ = stream.write_all(b"250 OK\r\n");
                }
            }
            *recorded.lock().unwrap() = body;
        });
        (port, received)
    }

    fn smtp_form_body(name: &str, port: u16) -> Value {
        json!({
            "name": name,
            "kind": "smtp",
            "agentIds": [],
            "teamId": null,
            "events": ["succeeded", "failed"],
            "smtpCredential": json!({ "username": "orbit", "password": "secret" }).to_string(),
            "config": {
                "host": "127.0.0.1",
                "port": port,
                "security": "none",
                "from": "orbit@example.test",
                "to": ["ops@example.test"],
                "subject": "ORBIT test"
            },
            "template": null,
            "enabled": true
        })
    }

    #[tokio::test]
    async fn smtp_output_created_like_the_web_form_sends_a_test_message() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let (port, received) = start_smtp_hook();
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/outputs",
                smtp_form_body(&format!("smtp-{}", Uuid::now_v7()), port),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["id"].as_str().unwrap();

        let (status, body) = send(
            &app.router,
            post(&format!("/api/v1/outputs/{id}/test"), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let message = received.lock().unwrap().clone();
        assert!(message.contains("Subject: ORBIT test"), "{message}");
        assert!(message.contains("ops@example.test"), "{message}");

        let mut invalid = smtp_form_body("smtp-invalid", port);
        invalid["config"]["to"] = json!([]);
        let (status, body) = send(&app.router, post("/api/v1/outputs", invalid)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }

    #[tokio::test]
    async fn s3_output_created_like_the_web_form_delivers() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let hook = start_s3_hook().await;
        let output_id = create_s3_output_like_the_form(&app, &hook).await;

        let (status, body) = send(
            &app.router,
            post(&format!("/api/v1/outputs/{output_id}/test"), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_eq!(hook.count(), 1, "the Test button writes one object");

        finished_execution(&app).await;
        deliver_until(&app, output_id, 1).await;
        assert_eq!(rows(&app, output_id).await[0].0, "succeeded");
        assert_eq!(hook.count(), 2);
    }

    #[tokio::test]
    async fn s3_output_config_that_cannot_deliver_is_refused() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let endpoint = "http://127.0.0.1:9";
        for (label, body) in [
            ("no bucket", s3_form_body("s3-none", endpoint, None)),
            (
                "invalid bucket",
                s3_form_body("s3-bad", endpoint, Some("Not_A_Bucket")),
            ),
            ("contradicting allowlist", {
                let mut body = s3_form_body("s3-other", endpoint, Some("orbit"));
                body["config"]["allowedBuckets"] = json!(["other"]);
                body
            }),
        ] {
            let (status, response) = send(&app.router, post("/api/v1/outputs", body)).await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{label}: {response}"
            );
        }

        // An update that keeps the stored credential is checked too.
        let hook = start_s3_hook().await;
        let output_id = create_s3_output_like_the_form(&app, &hook).await;
        let mut body = s3_form_body("s3-update", &hook.url, None);
        body.as_object_mut().unwrap().remove("s3Credential");
        let (status, response) = send(
            &app.router,
            patch_json(&format!("/api/v1/outputs/{output_id}"), body),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{response}");
        let stored = app.store.get_output(app.org_id, output_id).await.unwrap();
        assert_eq!(
            stored.config["bucket"], "orbit",
            "a refused update changes nothing"
        );
    }

    #[tokio::test]
    async fn turning_an_s3_output_off_and_on_keeps_its_settings() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let hook = start_s3_hook().await;
        let output_id = create_s3_output_like_the_form(&app, &hook).await;
        let before = app.store.get_output(app.org_id, output_id).await.unwrap();
        assert_eq!(before.config["bucket"], "orbit");

        // What the web app's on/off toggle sends: no config, no credential (#390).
        for enabled in [false, true] {
            let mut body = s3_form_body("s3-toggle", &hook.url, Some("orbit"));
            let fields = body.as_object_mut().unwrap();
            fields.remove("s3Credential");
            fields.remove("config");
            fields.insert("name".into(), json!(before.name));
            fields.insert("enabled".into(), json!(enabled));
            let (status, response) = send(
                &app.router,
                patch_json(&format!("/api/v1/outputs/{output_id}"), body),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{response}");
            assert_eq!(response["enabled"], enabled);
            let stored = app.store.get_output(app.org_id, output_id).await.unwrap();
            assert_eq!(stored.config, before.config, "enabled={enabled}");
        }

        // A config that is not an object is refused rather than stored as {}.
        let mut body = s3_form_body("s3-toggle", &hook.url, Some("orbit"));
        body.as_object_mut().unwrap().remove("s3Credential");
        body["name"] = json!(before.name);
        body["config"] = json!("bucket=orbit");
        let (status, response) = send(
            &app.router,
            patch_json(&format!("/api/v1/outputs/{output_id}"), body),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{response}");
    }

    #[tokio::test]
    async fn s3_access_denied_is_permanent_and_server_errors_retry() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;

        let hook = start_s3_hook().await;
        hook.status.store(403, Ordering::SeqCst);
        let output_id = create_s3_output_like_the_form(&app, &hook).await;
        finished_execution(&app).await;
        deliver_until(&app, output_id, 1).await;
        assert_eq!(
            rows(&app, output_id).await,
            vec![("failed".to_string(), 1, Some(403))]
        );
        make_due(&app, output_id).await;
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 1, "403 is not retried");

        let hook = start_s3_hook().await;
        hook.status.store(503, Ordering::SeqCst);
        let output_id = create_s3_output_like_the_form(&app, &hook).await;
        finished_execution(&app).await;
        deliver_until(&app, output_id, 1).await;
        assert_eq!(
            rows(&app, output_id).await,
            vec![("pending".to_string(), 1, Some(503))]
        );
    }

    async fn finished_execution(app: &TestApp) -> Uuid {
        let path = format!("/api/v1/agents/{}/executions", app.agent_id);
        let request = Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .header("idempotency-key", Uuid::now_v7().to_string())
            .body(Body::from(json!({ "task": "notify" }).to_string()))
            .unwrap();
        let (status, body) = send(&app.router, request).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
        app.store.claim_execution(id, "test-worker").await.unwrap();
        app.store.mark_execution_running(id, None).await.unwrap();
        app.store
            .finish_execution(
                id,
                orbit_domain::ExecutionStatus::Succeeded,
                Some(&json!({ "text": "done" })),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        id
    }

    /// Pretend the run finished `hours` ago (e.g. while the API was down).
    async fn backdate_execution(app: &TestApp, id: Uuid, hours: i32) {
        sqlx::query(
            "UPDATE executions SET finished_at = now() - make_interval(hours => $2), \
             updated_at = now() - make_interval(hours => $2) WHERE id = $1",
        )
        .bind(id)
        .bind(hours)
        .execute(app.store.pool())
        .await
        .unwrap();
    }

    async fn backdate_output(app: &TestApp, id: Uuid, hours: i32) {
        sqlx::query(
            "UPDATE outputs SET enqueue_from = now() - make_interval(hours => $2), \
             enqueue_cursor = now() - make_interval(hours => $2) WHERE id = $1",
        )
        .bind(id)
        .bind(hours)
        .execute(app.store.pool())
        .await
        .unwrap();
    }

    async fn rows(app: &TestApp, output_id: Uuid) -> Vec<(String, i32, Option<i32>)> {
        sqlx::query_as(
            "SELECT status, attempts, response_status FROM output_deliveries \
             WHERE output_id = $1 ORDER BY created_at",
        )
        .bind(output_id)
        .fetch_all(app.store.pool())
        .await
        .unwrap()
    }

    /// Other tests in the shared database may add deliveries to the same global queue,
    /// so one tick is not guaranteed to reach this output. Stop as soon as its attempt
    /// count advances.
    async fn deliver_until(app: &TestApp, output_id: Uuid, attempts: i32) {
        for _ in 0..100 {
            deliver_pending(&app.state).await;
            if rows(app, output_id)
                .await
                .first()
                .is_some_and(|row| row.1 >= attempts)
            {
                return;
            }
        }
        panic!("delivery for {output_id} did not reach {attempts} attempts");
    }

    async fn make_due(app: &TestApp, output_id: Uuid) {
        sqlx::query("UPDATE output_deliveries SET next_attempt_at = now() WHERE output_id = $1")
            .bind(output_id)
            .execute(app.store.pool())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn concurrent_deliver_pending_sends_each_delivery_once() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let hook = start_hook().await;
        hook.delay_ms.store(300, Ordering::SeqCst);
        let output = make_output(&app, &hook, "webhook").await;
        for _ in 0..3 {
            finished_execution(&app).await;
        }
        tokio::join!(
            deliver_pending(&app.state),
            deliver_pending(&app.state),
            deliver_pending(&app.state)
        );
        assert_eq!(hook.count(), 3, "each delivery sent exactly once");
        let rows = rows(&app, output.id).await;
        assert_eq!(rows.len(), 3);
        assert!(
            rows.iter().all(|r| r.0 == "succeeded" && r.1 == 1),
            "{rows:?}"
        );
        // Idempotency headers carry the delivery id and are unique per delivery.
        let ids: std::collections::HashSet<String> = hook
            .hits
            .lock()
            .unwrap()
            .iter()
            .map(|h| h["idempotency-key"].to_str().unwrap().to_string())
            .collect();
        assert_eq!(ids.len(), 3);
        assert!(hook
            .hits
            .lock()
            .unwrap()
            .iter()
            .all(|h| h.contains_key("x-orbit-delivery-id")));
        // A later tick does not resend.
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 3);
    }

    #[tokio::test]
    async fn interrupted_send_is_retried_after_lease_expiry() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let hook = start_hook().await;
        let output = make_output(&app, &hook, "slack").await;
        finished_execution(&app).await;
        app.store.enqueue_output_deliveries().await.unwrap();
        // A replica claims the row and "crashes" before sending.
        let claimed = app
            .store
            .claim_output_deliveries(10, chrono::Duration::seconds(120))
            .await
            .unwrap();
        assert!(claimed.iter().any(|j| j.output_id == output.id));
        // While the lease is live, nobody else sends it.
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 0);
        assert_eq!(rows(&app, output.id).await[0].0, "sending");
        // Lease expires: the row is reclaimed and delivered; the stale claim cannot finish.
        sqlx::query("UPDATE output_deliveries SET lease_until = now() - interval '1 second' WHERE output_id = $1")
            .bind(output.id)
            .execute(app.store.pool())
            .await
            .unwrap();
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 1);
        let stale = claimed.iter().find(|j| j.output_id == output.id).unwrap();
        let finished = app
            .store
            .finish_output_delivery(
                stale.id,
                stale.claim_token,
                orbit_store::outputs::DeliveryOutcome::Failed,
                None,
                Some("stale"),
                stale.attempts,
            )
            .await
            .unwrap();
        assert!(!finished, "stale claim must not overwrite the result");
        let rows = rows(&app, output.id).await;
        assert_eq!(rows[0].0, "succeeded");
        assert_eq!(rows[0].1, 2, "interrupted attempt counts");
    }

    #[tokio::test]
    async fn runs_finished_during_long_outage_are_delivered_once() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let hook = start_hook().await;
        let output = make_output(&app, &hook, "webhook").await;
        // Output existed 5h ago; the API has been down since; the run finished 2h ago.
        backdate_output(&app, output.id, 5).await;
        let id = finished_execution(&app).await;
        backdate_execution(&app, id, 2).await;
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 1);
        deliver_pending(&app.state).await;
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 1, "exactly once");
        assert_eq!(rows(&app, output.id).await.len(), 1);
    }

    #[tokio::test]
    async fn new_output_does_not_backfill_old_runs() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let hook = start_hook().await;
        finished_execution(&app).await;
        let old = finished_execution(&app).await;
        backdate_execution(&app, old, 2).await;
        let output = make_output(&app, &hook, "webhook").await;
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 0);
        assert!(rows(&app, output.id).await.is_empty());
        // A run that finishes after creation is delivered.
        finished_execution(&app).await;
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 1);
    }

    #[tokio::test]
    async fn client_errors_are_permanent_and_server_errors_retry() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;

        // 404: permanent, never retried.
        let hook = start_hook().await;
        hook.status.store(404, Ordering::SeqCst);
        let output = make_output(&app, &hook, "slack").await;
        finished_execution(&app).await;
        deliver_until(&app, output.id, 1).await;
        assert_eq!(
            rows(&app, output.id).await,
            vec![("failed".to_string(), 1, Some(404))]
        );
        make_due(&app, output.id).await;
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 1, "4xx is not retried");

        // 503: retried with backoff, dead after the final attempt.
        let hook = start_hook().await;
        hook.status.store(503, Ordering::SeqCst);
        let output = make_output(&app, &hook, "mattermost").await;
        finished_execution(&app).await;
        deliver_until(&app, output.id, 1).await;
        assert_eq!(
            rows(&app, output.id).await,
            vec![("pending".to_string(), 1, Some(503))]
        );
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 1, "backoff holds the retry");
        make_due(&app, output.id).await;
        deliver_until(&app, output.id, 2).await;
        assert_eq!(hook.count(), 2);
        sqlx::query("UPDATE output_deliveries SET attempts = 4, next_attempt_at = now() WHERE output_id = $1")
            .bind(output.id)
            .execute(app.store.pool())
            .await
            .unwrap();
        deliver_until(&app, output.id, 5).await;
        assert_eq!(
            rows(&app, output.id).await,
            vec![("dead".to_string(), 5, Some(503))]
        );

        // 429 is retryable.
        let hook = start_hook().await;
        hook.status.store(429, Ordering::SeqCst);
        let output = make_output(&app, &hook, "slack").await;
        finished_execution(&app).await;
        deliver_until(&app, output.id, 1).await;
        assert_eq!(rows(&app, output.id).await[0].0, "pending");
    }

    #[tokio::test]
    async fn deleted_or_disabled_output_leaves_no_pending_rows() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let hook = start_hook().await;

        // Disabled after enqueue: skipped, nothing sent.
        let disabled = make_output(&app, &hook, "webhook").await;
        finished_execution(&app).await;
        app.store.enqueue_output_deliveries().await.unwrap();
        sqlx::query("UPDATE outputs SET enabled = false WHERE id = $1")
            .bind(disabled.id)
            .execute(app.store.pool())
            .await
            .unwrap();
        deliver_pending(&app.state).await;
        assert_eq!(hook.count(), 0);
        let rows_disabled = rows(&app, disabled.id).await;
        assert_eq!(rows_disabled.len(), 1);
        assert_eq!(rows_disabled[0].0, "skipped");

        // Deleted: its rows are removed with it (cascade), nothing pending remains.
        let deleted = make_output(&app, &hook, "webhook").await;
        finished_execution(&app).await;
        app.store.enqueue_output_deliveries().await.unwrap();
        app.store
            .delete_output(app.org_id, deleted.id)
            .await
            .unwrap();
        deliver_pending(&app.state).await;
        assert!(rows(&app, deleted.id).await.is_empty());
        assert_eq!(hook.count(), 0);
    }

    #[tokio::test]
    async fn delivery_history_shows_results_and_hides_runs_from_members() {
        let Some(app) = delivery_app().await else {
            return;
        };
        let _guard = guard().lock().await;
        let hook = start_hook().await;
        hook.status.store(404, Ordering::SeqCst);
        // Organisation-wide: it reports on every agent's runs.
        let output = make_output(&app, &hook, "slack").await;
        let execution = finished_execution(&app).await;
        deliver_pending(&app.state).await;

        // An admin sees the result and the run it reported on.
        let path = format!("/api/v1/outputs/{}/deliveries", output.id);
        let (status, body) = send(&app.router, get(&path)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let rows = body["items"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "failed");
        assert_eq!(rows[0]["attempts"], 1);
        assert_eq!(rows[0]["responseStatus"], 404);
        assert_eq!(rows[0]["error"], "webhook returned HTTP 404 Not Found");
        assert_eq!(rows[0]["executionId"], execution.to_string());
        assert_eq!(rows[0]["task"], "notify");
        assert!(
            rows[0]["nextAttemptAt"].is_null(),
            "only pending rows have one"
        );
        assert!(
            !body.to_string().contains(&hook.url),
            "the webhook URL never appears"
        );

        // The list carries the newest delivery, without run details.
        let (status, body) = send(&app.router, get("/api/v1/outputs")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let listed = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == output.id.to_string())
            .unwrap();
        assert_eq!(listed["lastDelivery"]["status"], "failed");
        assert!(listed["lastDelivery"]["executionId"].is_null());
        assert!(listed["lastDelivery"]["task"].is_null());

        // A member sees that it failed, but not which agent's run it was about.
        let fx = d2_fixture(&app).await;
        let (status, body) = send(&app.router, auth_get(&path, &fx.mallory_token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let rows = body["items"].as_array().unwrap();
        assert_eq!(rows[0]["status"], "failed");
        assert!(rows[0]["executionId"].is_null());
        assert!(rows[0]["task"].is_null());
        assert!(rows[0]["agentName"].is_null());

        let (status, _) = send(
            &app.router,
            get(&format!("/api/v1/outputs/{}/deliveries", Uuid::now_v7())),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

// ---------------------------------------------------------------------------
// #139: worker identity binding, memory scoping, launch visibility (restored, #191)
// ---------------------------------------------------------------------------

async fn worker_token(store: &Store, org_id: Uuid, name: &str) -> String {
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

async fn queue_execution(app: &TestApp, key: &str) -> Uuid {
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

async fn claim_as(app: &TestApp, token: &str, worker_id: &str) -> Option<Uuid> {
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
            "Terminated worker",
            "mock",
            target,
            "process",
            "orbit-worker",
            "test",
            "all",
            &[],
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

// ---------------------------------------------------------------------------
// #44: embedded docs (restored, #191)
// ---------------------------------------------------------------------------

async fn send_raw(
    router: &axum::Router,
    request: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let response = router.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes.to_vec())
}

#[tokio::test]
async fn docs_index_lists_categories_and_excludes_planning() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(&app.router, get("/api/v1/docs")).await;
    assert_eq!(status, StatusCode::OK);
    let categories = body["categories"].as_array().expect("categories");
    assert!(categories.len() >= 4);
    let ids: Vec<&str> = categories.iter().filter_map(|c| c["id"].as_str()).collect();
    // Section ids come from docs/navigation.yaml when present, else from folder names;
    // "architecture" exists under both schemes.
    assert!(ids.contains(&"architecture"), "{ids:?}");
    let slugs: Vec<&str> = categories
        .iter()
        .flat_map(|c| c["pages"].as_array().unwrap())
        .filter_map(|p| p["slug"].as_str())
        .collect();
    assert!(slugs.contains(&"architecture/overview"));
    assert!(!slugs.iter().any(|s| s.starts_with("planning")));
    let first = &categories[0]["pages"][0];
    assert!(first["title"].as_str().is_some_and(|t| !t.is_empty()));
    assert!(first["url"].as_str().unwrap().starts_with("/api/v1/docs/"));

    let (status, headers, bytes) = send_raw(&app.router, get("/api/v1/docs?format=html")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert!(String::from_utf8_lossy(&bytes).contains("architecture/overview"));
}

#[tokio::test]
async fn docs_page_rewrites_links_and_supports_html() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(&app.router, get("/api/v1/docs/index")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["slug"], "index");
    let markdown = body["markdown"].as_str().unwrap();
    assert!(
        markdown.contains("](/api/v1/docs/architecture/overview)"),
        "{markdown}"
    );
    assert!(!markdown.contains("overview.md)"));

    let (status, headers, bytes) = send_raw(
        &app.router,
        get("/api/v1/docs/architecture/overview?format=markdown"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/markdown"));
    assert!(String::from_utf8_lossy(&bytes).starts_with("# "));

    let request = Request::builder()
        .uri("/api/v1/docs/index")
        .header("accept", "text/html")
        .body(Body::empty())
        .unwrap();
    let (status, headers, bytes) = send_raw(&app.router, request).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert!(headers.contains_key("content-security-policy"));
    let html = String::from_utf8_lossy(&bytes);
    assert!(html.contains("<h1 id="));
    assert!(html.contains("href=\"/api/v1/docs/"));
}

#[tokio::test]
async fn docs_assets_are_served_with_content_type() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, headers, bytes) = send_raw(
        &app.router,
        get("/api/v1/docs/assets/architecture/orbit-overview.png"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/png");
    assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));

    let (status, headers, _) = send_raw(
        &app.router,
        get("/api/v1/docs/assets/architecture/orbit-overview.svg"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/svg+xml");

    // A page whose slug starts with `assets/` is still reachable.
    let (status, body) = send(&app.router, get("/api/v1/docs/assets/brand")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["slug"], "assets/brand");
}

#[tokio::test]
async fn docs_reject_traversal_unknown_and_planning() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for path in [
        "/api/v1/docs/../Cargo.toml",
        "/api/v1/docs/..%2F..%2FCargo.toml",
        "/api/v1/docs/%2e%2e/%2e%2e/Cargo.toml",
        "/api/v1/docs/assets/../../Cargo.toml",
        "/api/v1/docs/assets/..%2F..%2FCargo.toml",
        "/api/v1/docs/does/not/exist",
        "/api/v1/docs/planning/provider-ux-and-harness-decoupling",
        "/api/v1/docs/assets/planning/provider-ux-and-harness-decoupling.md",
        "/api/v1/docs/assets/nope.png",
    ] {
        let (status, body) = send(&app.router, get(path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"]["code"], "not_found", "{path}");
        assert!(!body["error"]["requestId"].as_str().unwrap_or("").is_empty());
    }
}

#[tokio::test]
async fn docs_require_authentication_but_swagger_stays_public() {
    let Some(app) = test_app(false).await else {
        return;
    };
    for path in [
        "/api/v1/docs",
        "/api/v1/docs/index",
        "/api/v1/docs/assets/architecture/orbit-overview.png",
    ] {
        let (status, body) = send(&app.router, get(path)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(body["error"]["code"], "unauthorized");
    }
    let (status, _) = send(&app.router, auth_get("/api/v1/docs", "test-token")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app.router, get("/api/v1/openapi.json")).await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = send(&app.router, get("/api/v1/meta")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["docsUrl"], "/api/v1/docs");
}

// ---------------------------------------------------------------------------
// #140: shared execution preflight and permission checks (restored, #191)
// ---------------------------------------------------------------------------

async fn token_with_scopes(
    store: &Store,
    org_id: Uuid,
    user_id: Uuid,
    name: &str,
    scopes: &[&str],
) -> String {
    let issued = orbit_security::issue_api_token();
    let scopes: Vec<String> = scopes.iter().map(|scope| (*scope).to_string()).collect();
    store
        .create_api_token(
            org_id,
            user_id,
            name,
            &issued.prefix,
            &issued.hash,
            &scopes,
            None,
        )
        .await
        .expect("api token");
    issued.token
}

fn auth_json(method: &str, path: &str, token: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn webhook_connection(app: &TestApp, name: &str, owner: Uuid) -> Uuid {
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
async fn bound_agent(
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

async fn share_org(app: &TestApp, table: &str, id: Uuid) {
    app.store
        .set_resource_visibility(app.org_id, table, id, "org", None)
        .await
        .unwrap();
}

async fn operator(app: &TestApp, email: &str) -> orbit_store::User {
    app.store
        .ensure_user(app.org_id, email, email, UserRole::Operator)
        .await
        .unwrap()
}

async fn access_team(app: &TestApp, slug: &str) -> Uuid {
    app.store
        .create_access_team(app.org_id, slug, slug, None)
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn a_claude_code_agent_can_start_an_execution() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut definition = definition();
    definition["spec"]["harness"] = json!({
        "type": "claude_code",
        "executionMode": "on_demand",
        "placement": "auto",
        "config": {}
    });
    definition["metadata"]["name"] = json!("Claude Code start test");
    let (status, agent) = send(&app.router, post("/api/v1/agents", definition)).await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let agent_id = agent["id"].as_str().unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{agent_id}/executions"),
            json!({ "task": "say hello" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["harnessKind"], "claude_code");
}

#[tokio::test]
async fn rerun_applies_the_execute_preflight() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, "pf-rerun-alice@test.local").await;
    let bob = operator(&app, "pf-rerun-bob@test.local").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    // Alice owns the connection and shares it org-wide; bob's agent binds it.
    let connection = webhook_connection(&app, "Shared hook", alice.id).await;
    share_org(&app, "connections", connection).await;
    let agent = bound_agent(&app, bob.id, Some(connection), None).await;

    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{agent}/executions"),
            &bob_token,
            json!({ "task": "first" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    app.store
        .request_execution_cancel(app.org_id, execution_id)
        .await
        .unwrap();

    // Baseline: rerun works while bob can use the connection.
    let rerun = format!("/api/v1/executions/{execution_id}/rerun");
    let (status, body) = send(&app.router, auth_post(&rerun, &bob_token, json!({}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let second: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    app.store
        .request_execution_cancel(app.org_id, second)
        .await
        .unwrap();

    // Connection access revoked (alice makes it private again): the rerun is refused.
    make_private(&app.store, app.org_id, "connections", connection, alice.id).await;
    let (status, body) = send(&app.router, auth_post(&rerun, &bob_token, json!({}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        body["error"]["details"][0]["path"],
        "spec.connectors[0].connectionId"
    );

    // Quota: maxExecutionsPerHour is enforced with 429.
    let limited = bound_agent(&app, bob.id, None, Some(1)).await;
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{limited}/executions"),
            &bob_token,
            json!({ "task": "once" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let first: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    app.store
        .request_execution_cancel(app.org_id, first)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/executions/{first}/rerun"),
            &bob_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");

    // A harness that cannot run executions blocks the rerun.
    let planned = HarnessRegistry::builtin()
        .descriptors()
        .into_iter()
        .find(|descriptor| descriptor.kind == orbit_domain::HarnessKind::Generic)
        .expect("generic descriptor");
    assert_ne!(planned.implementation_status.as_str(), "available");
    app.store.upsert_harness_descriptor(&planned).await.unwrap();
    let plain = bound_agent(&app, bob.id, None, None).await;
    let agent_row = app.store.get_agent(app.org_id, plain).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent_row)
        .await
        .unwrap();
    let blocked = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: plain,
            agent_version_id: version.id,
            agent_name: &agent_row.name,
            harness_kind: orbit_domain::HarnessKind::Generic,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "x" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(bob.id),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    app.store
        .request_execution_cancel(app.org_id, blocked.id)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/executions/{}/rerun", blocked.id),
            &bob_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "harness");
}

#[tokio::test]
async fn restrictive_network_blocks_manual_and_scheduled_starts() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let url = format!("/api/v1/agents/{}", app.agent_id);
    let trigger = app
        .store
        .create_trigger(
            app.org_id,
            app.agent_id,
            "schedule",
            None,
            json!({"cron":"* * * * *"}),
            true,
        )
        .await
        .unwrap();
    for network in [
        json!({"mode":"denied"}),
        json!({"mode":"allowlist","allowedHosts":["example.org"]}),
    ] {
        let mut def = definition();
        def["spec"]["resources"]["network"] = network.clone();
        let (status, body) = send(&app.router, post("/api/v1/agents", def)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"]["details"][0]["path"],
            "spec.resources.network.mode"
        );
        sqlx::query("UPDATE agent_versions SET spec=jsonb_set(spec,'{resources,network}',$2) WHERE agent_id=$1").bind(app.agent_id).bind(network.clone()).execute(app.store.pool()).await.unwrap();
        assert_eq!(
            send(&app.router, get(&url)).await.1["spec"]["resources"]["network"]["mode"],
            network["mode"]
        );
        assert_eq!(
            send(&app.router, get(&format!("{url}/export"))).await.0,
            StatusCode::OK
        );
        let (status, body) = send(
            &app.router,
            post(
                &format!("{url}/executions"),
                json!({"task":"test","harness":"mock"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, body) = send(
            &app.router,
            post(&format!("{url}/runtime/restart"), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(
            orbit_api::background::fire_trigger(&app.state, trigger.clone())
                .await
                .is_err()
        );
    }
    assert_eq!(execution_count(app.store.pool(), app.agent_id).await, 0);
}

// ---------------------------------------------------------------------------
// #123: error envelope and validated settings (restored, #191)
// ---------------------------------------------------------------------------

fn put(path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("PUT")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn assert_envelope(status: StatusCode, body: &Value, expected: StatusCode, code: &str) {
    assert_eq!(status, expected, "{body}");
    assert_eq!(body["error"]["code"], code, "{body}");
    assert!(body["error"]["message"].is_string(), "{body}");
    assert!(body["error"]["details"].is_array(), "{body}");
    assert!(
        !body["error"]["requestId"].as_str().unwrap_or("").is_empty(),
        "{body}"
    );
}

#[tokio::test]
async fn path_query_route_and_method_rejections_use_the_error_envelope() {
    let Some(app) = test_app(true).await else {
        return;
    };

    let (status, body) = send(&app.router, get("/api/v1/agents/not-a-uuid")).await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");

    let (status, body) = send(&app.router, get("/api/v1/agents?limit=abc")).await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");

    let (status, body) = send(&app.router, get("/api/v1/no/such/route")).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");

    let request = Request::builder()
        .method("DELETE")
        .uri("/api/v1/meta")
        .body(Body::empty())
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(response.headers().contains_key("allow"));
    assert!(response.headers().contains_key("x-request-id"));
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_envelope(
        StatusCode::METHOD_NOT_ALLOWED,
        &body,
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
    );

    // Existing envelope errors and successful responses are unchanged.
    let missing = format!("/api/v1/agents/{}", Uuid::now_v7());
    let (status, body) = send(&app.router, get(&missing)).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    let (status, body) = send(&app.router, post("/api/v1/agents", json!({"bad": true}))).await;
    assert!(status.is_client_error(), "{body}");
    assert!(body["error"]["requestId"].is_string(), "{body}");

    let response = app
        .router
        .clone()
        .oneshot(get("/api/v1/agents"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "application/json"
    );
}

/// #443: every growing collection uses the same `{items,nextCursor,total}` envelope and
/// rejects out-of-range page inputs with 400 instead of silently clamping them.
#[tokio::test]
async fn paged_collections_share_one_envelope_and_validate_page_queries() {
    let Some(app) = test_app(true).await else {
        return;
    };

    let paths = [
        "/api/v1/agents",
        "/api/v1/approvals",
        "/api/v1/agent-teams",
        "/api/v1/skills",
        "/api/v1/providers",
        "/api/v1/connections",
        "/api/v1/connectors",
        "/api/v1/harnesses",
        "/api/v1/workers",
        "/api/v1/outputs",
        "/api/v1/env-mappings",
        "/api/v1/tool-policies",
        "/api/v1/triggers",
        "/api/v1/worker-profiles",
        "/api/v1/worker-tokens",
        "/api/v1/worker-launches",
        "/api/v1/api-tokens",
        "/api/v1/teams",
        "/api/v1/users",
        "/api/v1/roles",
        "/api/v1/audit-logs",
    ];
    for path in paths {
        let (status, body) = send(&app.router, get(path)).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert!(body["items"].is_array(), "{path}: {body}");
        assert!(body["total"].is_number(), "{path}: {body}");
        assert!(body.get("nextCursor").is_some(), "{path}: {body}");

        for query in ["limit=0", "limit=-1", "limit=501"] {
            let (status, body) = send(&app.router, get(&format!("{path}?{query}"))).await;
            assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
        }
    }

    // Audit logs keep their replay-specific `before_id` cursor; every other page uses the
    // shared opaque offset cursor.
    for path in paths.iter().filter(|path| **path != "/api/v1/audit-logs") {
        let (status, body) = send(&app.router, get(&format!("{path}?cursor=%25%25%25"))).await;
        assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
    }

    // A cursor from one page fetches the next one, not the first page again. Add an agent
    // so a two-item page exists in every environment.
    let (status, created) = send(&app.router, post("/api/v1/agents", definition())).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let (_, first) = send(&app.router, get("/api/v1/agents?limit=1")).await;
    let cursor = first["nextCursor"].as_str().expect("another agent");
    let (status, second) = send(
        &app.router,
        get(&format!("/api/v1/agents?limit=1&cursor={cursor}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_ne!(first["items"][0]["id"], second["items"][0]["id"]);
}

/// #443: PATCH merges one field onto the stored resource for every resource that used to
/// require a full replacement body.
#[tokio::test]
async fn patch_is_partial_on_formerly_replacing_resources() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let suffix = Uuid::now_v7().simple().to_string();

    async fn create(app: &TestApp, path: &str, body: Value) -> String {
        let (status, body) = send(&app.router, post(path, body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().unwrap().to_string()
    }
    async fn patch(app: &TestApp, path: &str, body: Value) -> Value {
        let (status, body) = send(&app.router, patch_json(path, body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    let profile_id = create(
        &app,
        "/api/v1/worker-profiles",
        json!({ "name": format!("profile-{suffix}"), "harnessKind": "mock" }),
    )
    .await;
    let renamed = format!("renamed-{suffix}");
    let body = patch(
        &app,
        &format!("/api/v1/worker-profiles/{profile_id}"),
        json!({ "name": renamed }),
    )
    .await;
    assert_eq!(body["name"], renamed);
    assert_eq!(body["harnessKind"], "mock", "stored fields must survive");

    let output_id = create(
        &app,
        "/api/v1/outputs",
        json!({
            "name": format!("output-{suffix}"),
            "kind": "webhook",
            // A public address literal: a host name would make this test depend on
            // what the machine's resolver answers (in CI it once returned an address
            // the outbound guard refuses).
            "webhookUrl": "https://1.1.1.1/hook",
        }),
    )
    .await;
    let body = patch(
        &app,
        &format!("/api/v1/outputs/{output_id}"),
        json!({ "enabled": false }),
    )
    .await;
    assert_eq!(body["enabled"], false);
    assert_eq!(body["kind"], "webhook", "stored fields must survive");

    let connection_id = create(
        &app,
        "/api/v1/connections",
        json!({
            "connectorSlug": "telegram",
            "name": format!("connection-{suffix}"),
            "credential": "123456:bot-secret",
            "scopes": ["messages.list"],
        }),
    )
    .await;
    let mapping_id = create(
        &app,
        "/api/v1/env-mappings",
        json!({
            "name": format!("mapping-{suffix}"),
            "description": "before",
            "mappings": [{ "envVar": "TEST_TOKEN", "connectionId": connection_id }],
        }),
    )
    .await;
    let body = patch(
        &app,
        &format!("/api/v1/env-mappings/{mapping_id}"),
        json!({ "description": "after" }),
    )
    .await;
    assert_eq!(body["description"], "after");
    assert_eq!(body["mappings"][0]["envVar"], "TEST_TOKEN");

    let policy_id = create(
        &app,
        "/api/v1/tool-policies",
        json!({
            "name": format!("policy-{suffix}"),
            "action": "deny",
            "matcher": { "tool": "*" },
        }),
    )
    .await;
    let body = patch(
        &app,
        &format!("/api/v1/tool-policies/{policy_id}"),
        json!({ "enabled": false }),
    )
    .await;
    assert_eq!(body["enabled"], false);
    assert_eq!(body["action"], "deny", "stored fields must survive");

    let team_id = create(
        &app,
        "/api/v1/teams",
        json!({ "name": format!("Team {suffix}"), "slug": format!("team-{suffix}") }),
    )
    .await;
    let renamed = format!("Renamed {suffix}");
    let body = patch(
        &app,
        &format!("/api/v1/teams/{team_id}"),
        json!({ "name": renamed }),
    )
    .await;
    assert_eq!(body["name"], renamed);
    assert_eq!(
        body["slug"],
        format!("team-{suffix}"),
        "stored slug must survive"
    );

    let role_id = create(
        &app,
        "/api/v1/roles",
        json!({ "name": format!("role-{suffix}"), "permissions": ["agents:read"] }),
    )
    .await;
    let body = patch(
        &app,
        &format!("/api/v1/roles/{role_id}"),
        json!({ "permissions": ["agents:read", "settings:read"] }),
    )
    .await;
    assert_eq!(body["permissions"], json!(["agents:read", "settings:read"]));
    assert_eq!(
        body["name"],
        format!("role-{suffix}"),
        "stored name must survive"
    );
}

/// #443: invalid state transitions are conflicts and oversized requests are normal
/// envelope errors, not bare framework text or a dropped connection.
#[tokio::test]
async fn invalid_transitions_and_oversize_requests_use_envelopes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user_id = app.state.dev_identity.as_ref().unwrap().user_id;
    let agent_id = create_demo_agent(&app.store, app.org_id, user_id).await;
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/agents/{agent_id}/activate"), json!({})),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agents",
            json!({ "padding": "x".repeat(2 * 1024 * 1024 + 1) }),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::PAYLOAD_TOO_LARGE,
        "payload_too_large",
    );

    let path = format!("/api/v1/agents?padding={}", "x".repeat(9000));
    let (status, body) = send(&app.router, get(&path)).await;
    assert_envelope(status, &body, StatusCode::URI_TOO_LONG, "uri_too_long");
}

/// #443: caller-supplied request ids are only echoed when they are plain ASCII ids.
#[tokio::test]
async fn caller_request_ids_are_validated() {
    let Some(app) = test_app(true).await else {
        return;
    };

    for (incoming, accepted) in [("trace.123-abc", true), ("inj\"ect", false)] {
        let request = Request::builder()
            .uri("/api/v1/no/such/route")
            .header("x-request-id", incoming)
            .body(Body::empty())
            .unwrap();
        let response = app.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let echoed = response
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();

        assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
        if accepted {
            assert_eq!(echoed, incoming);
            assert_eq!(body["error"]["requestId"], incoming);
        } else {
            assert_ne!(echoed, incoming);
            assert_eq!(body["error"]["requestId"], echoed);
        }
    }
}

// ---------------------------------------------------------------------------
// #122: list visibility applied in SQL (restored, #191)
// ---------------------------------------------------------------------------

async fn seed_execution(store: &Store, org_id: Uuid, agent_id: Uuid) -> Uuid {
    let agent = store.get_agent(org_id, agent_id).await.unwrap();
    let version = store.get_current_version(org_id, &agent).await.unwrap();
    store
        .create_execution(orbit_store::executions::NewExecution {
            org_id,
            agent_id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "seeded" }),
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
        .id
}

// ---------------------------------------------------------------------------
// #150: runtime continues after a failed execution (restored, #191)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// #142: provider credential exposure (restored, #191)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn output_can_be_created_off() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            json!({
                "name": format!("off-{}", Uuid::now_v7()),
                "kind": "webhook",
                "webhookUrl": "http://10.0.0.5/hook",
                "enabled": false
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        body["enabled"], false,
        "creating an output off keeps it off"
    );
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    assert!(!app.store.get_output(app.org_id, id).await.unwrap().enabled);
}

#[tokio::test]
async fn output_webhook_urls_are_validated_on_create_and_update() {
    let Some(app) = test_app(true).await else {
        return;
    };

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            json!({
                "name": "Bad hook",
                "kind": "webhook",
                "webhookUrl": "http://169.254.169.254/latest/meta-data"
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "webhookUrl")));

    let secret_ref = format!("secret://output/{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &secret_ref,
            &orbit_security::SecretValue::new("http://93.184.216.34/hook"),
            "test hook",
        )
        .await
        .unwrap();
    let output = app
        .store
        .create_output(
            app.org_id,
            "Patchable hook",
            "webhook",
            None,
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

    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("PATCH")
            .uri(format!("/api/v1/outputs/{}", output.id))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "name": "Patchable hook",
                    "kind": "webhook",
                    "events": ["succeeded"],
                    "enabled": true,
                    "webhookUrl": "http://169.254.169.254/latest/meta-data"
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "webhookUrl")));
}

#[tokio::test]
async fn github_preview_distinguishes_broker_and_cli_for_agent_and_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user = owner_user(&app).await;
    let (status, result) = send(
        &app.router,
        post("/api/v1/github-preview", json!({"agentId":app.agent_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result[0]["bound"], false);
    assert_eq!(result[0]["push"], "deny");
    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .unwrap();
    let reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("sentinel-token"),
            "test",
        )
        .await
        .unwrap();
    let caps = vec!["issues.get".to_string(), "repo.push".to_string()];
    let conn = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            "GH",
            &json!({"allowedRepositories":["example/test"]}),
            &caps,
            Some(&reference),
            Some(user.id),
        )
        .await
        .unwrap();
    let mut def = definition();
    def["metadata"]["name"] = json!("Preview");
    def["spec"]["autonomy"]["level"] = json!(3);
    def["spec"]["connectors"] =
        json!([{"connector":"github","connectionId":conn.id,"capabilities":caps}]);
    let (agent, _) = app
        .store
        .create_agent(
            app.org_id,
            Some(user.id),
            &serde_json::from_value(def).unwrap(),
        )
        .await
        .unwrap();
    let team = app
        .store
        .create_agent_team(
            app.org_id,
            "Preview",
            "",
            &json!({"steps":[{"agentId":app.agent_id}],"connectionIds":[conn.id]}),
            Some(user.id),
        )
        .await
        .unwrap();
    for enabled in [false, true] {
        let profile = app
            .store
            .create_worker_profile(
                app.org_id,
                &format!("preview-{enabled}"),
                "mock",
                "local",
                "process",
                "orbit-worker",
                "dev",
                "all",
                &[],
                &[],
                None,
                None,
                None,
                &json!({}),
                &json!([]),
                &json!({}),
                false,
                false,
                false,
                enabled,
                &json!({}),
            )
            .await
            .unwrap();
        for mut body in [json!({"agentId":agent.id}), json!({"teamId":team.id})] {
            let (_, unknown) =
                send(&app.router, post("/api/v1/github-preview", body.clone())).await;
            assert!(unknown[0]["directCli"].is_null());
            body["profileId"] = json!(profile.id);
            let (status, result) =
                send(&app.router, post("/api/v1/github-preview", body.clone())).await;
            assert_eq!(status, StatusCode::OK, "{result}");
            assert!(!result.to_string().contains("sentinel-token"));
            let row = &result[0];
            assert_eq!(row["directCli"], enabled, "{result}");
            assert_eq!(row["repositories"], json!(["example/test"]));
            assert_eq!(row["readIssue"], "allow");
            assert_eq!(
                row["push"],
                if body.get("teamId").is_some() {
                    "deny"
                } else {
                    "require_approval"
                }
            );
            assert_eq!(row["createPr"], "deny");
        }
    }
}

#[tokio::test]
async fn agent_update_can_return_to_an_earlier_configuration() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut original = definition();
    original["metadata"]["name"] = json!("Revert API Agent");
    let (status, body) = send(&app.router, post("/api/v1/agents", original.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    let patch = |definition: Value| {
        Request::builder()
            .method("PATCH")
            .uri(format!("/api/v1/agents/{id}"))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "definition": definition }).to_string()))
            .unwrap()
    };

    let mut changed = original.clone();
    changed["spec"]["autonomy"]["level"] = json!(3);
    let (status, body) = send(&app.router, patch(changed)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 2);

    // Undoing the change is saved as version 3 instead of being refused.
    let (status, body) = send(&app.router, patch(original.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 3);
    assert_eq!(body["spec"]["autonomy"]["level"], 2);

    // Saving the current configuration again stays a metadata-only update.
    let (status, body) = send(&app.router, patch(original)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 3);
}

#[tokio::test]
async fn execution_event_list_accepts_kind_tool_and_q_filters() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, execution) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "event filters" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{execution}");
    let execution_id = execution["id"].as_str().unwrap();
    for (kind, message, data) in [
        (
            "tool_call",
            "github.issues_list executed",
            json!({ "tool": "github_issues_list", "connector": "github" }),
        ),
        ("output", "the answer", json!({})),
        (
            "error",
            "issues.comment failed",
            json!({ "capability": "issues.comment" }),
        ),
    ] {
        app.store
            .append_execution_event(
                app.org_id,
                Uuid::parse_str(execution_id).unwrap(),
                kind,
                orbit_domain::LogLevel::Info,
                message,
                &data,
            )
            .await
            .unwrap();
    }

    assert_eq!(execution_events(&app, execution_id, "").await.len(), 4); // includes the queued status event
    assert_eq!(
        execution_events(&app, execution_id, "&kind=tool_call,error")
            .await
            .len(),
        2
    );
    assert_eq!(
        execution_events(&app, execution_id, "&tool=GITHUB")
            .await
            .len(),
        1
    );
    assert_eq!(
        execution_events(&app, execution_id, "&q=answer")
            .await
            .len(),
        1
    );
    assert_eq!(
        execution_events(&app, execution_id, "&kind=error&tool=issues.comment")
            .await
            .len(),
        1
    );
    assert_eq!(
        execution_events(&app, execution_id, "&afterSeq=3")
            .await
            .len(),
        1
    );

    let (status, body) = send(
        &app.router,
        get(&format!(
            "/api/v1/executions/{execution_id}/events?kind=bogus"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");
}

async fn execution_events(app: &TestApp, execution_id: &str, query: &str) -> Vec<Value> {
    let (status, body) = send(
        &app.router,
        get(&format!(
            "/api/v1/executions/{execution_id}/events?limit=100{query}"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["items"].as_array().unwrap().clone()
}

// ---------------------------------------------------------------------------
// #249: bulk archive/delete for agents and bulk delete for skills
// ---------------------------------------------------------------------------

async fn bulk_team_agent(app: &TestApp, team_id: Uuid, owner_id: Uuid) -> Uuid {
    let agent = create_demo_agent(&app.store, app.org_id, owner_id).await;
    app.store
        .set_resource_visibility(app.org_id, "agents", agent, "team", Some(team_id))
        .await
        .unwrap();
    agent
}

async fn bulk_team_skill(app: &TestApp, slug: &str, team_id: Uuid) -> Uuid {
    let skill = app
        .store
        .create_skill(app.org_id, slug, slug, "", "content", &json!({}))
        .await
        .unwrap();
    app.store
        .set_resource_visibility(app.org_id, "skills", skill.id, "team", Some(team_id))
        .await
        .unwrap();
    skill.id
}

fn bulk_failed_ids(body: &Value) -> Vec<Uuid> {
    body["failed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

// ---------------------------------------------------------------------------
// #216 memory retention and #215 launch archive guard
// ---------------------------------------------------------------------------

#[tokio::test]
async fn team_step_executions_cannot_be_rerun_alone() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let pool = raw_pool().await;
    let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (input, key) in [
        (
            json!({ "task": "t", "team": { "connectionIds": [Uuid::now_v7()], "envMappingIds": [] } }),
            "team-step",
        ),
        (json!({ "task": "t" }), "plain"),
    ] {
        let key = format!("{key}-{}", Uuid::now_v7());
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
                requested_by: None,
                idempotency_key: Some(&key),
                team_run_id: None,
                team_step_index: None,
            })
            .await
            .unwrap();
        fail_execution(&pool, execution.id).await;
        ids.push(execution.id);
    }

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/executions/{}/rerun", ids[0]), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("re-run the team"));

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/executions/{}/rerun", ids[1]), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
}

/// Start work asks where a run should execute; the answer used to be dropped.
#[tokio::test]
async fn execution_placement_can_be_chosen_per_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let run = |body: Value| {
        let router = app.router.clone();
        let agent = app.agent_id;
        async move {
            send(
                &router,
                post(&format!("/api/v1/agents/{agent}/executions"), body),
            )
            .await
        }
    };

    let (status, body) = run(json!({ "task": "on kubernetes", "placement": "kubernetes" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["placement"], "kubernetes");
    let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();

    // A local worker must not pick it up; a kubernetes worker does.
    let claimed = app
        .store
        .claim_next_queued(
            app.org_id,
            "w-local",
            &["mock".into()],
            "local",
            &[],
            None,
            None,
        )
        .await
        .unwrap();
    assert!(claimed.is_none(), "a local worker claimed a kubernetes run");
    let claimed = app
        .store
        .claim_next_queued(
            app.org_id,
            "w-k8s",
            &["mock".into()],
            "kubernetes",
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .expect("a kubernetes worker claims it");
    assert_eq!(claimed.id, id);
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(id)
        .execute(&raw_pool().await)
        .await
        .unwrap();

    // Without a choice the agent's own placement applies (auto for the demo agent).
    let (status, body) = run(json!({ "task": "anywhere" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["placement"], "auto");

    let (status, body) = run(json!({ "task": "nowhere", "placement": "the moon" })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "placement");
}

/// Two people edit the same agent: the second save must not silently overwrite the first.
#[tokio::test]
async fn agent_update_refuses_an_edit_based_on_an_older_version() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, created) = send(&app.router, post("/api/v1/agents", definition())).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["currentVersion"], 1);
    let path = format!("/api/v1/agents/{id}");
    let edit = |system: &str, expected: Option<i64>| {
        let mut body = definition();
        body["spec"]["instructions"]["system"] = json!(system);
        let mut request = json!({ "definition": body });
        if let Some(version) = expected {
            request["expectedVersion"] = json!(version);
        }
        auth_patch(&path, "test-token", request)
    };

    // Alice saves from version 1: version 2.
    let (status, body) = send(&app.router, edit("Alice's instructions", Some(1))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 2);

    // Bob also started from version 1: refused, and nothing is written.
    let (status, body) = send(&app.router, edit("Bob's instructions", Some(1))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("version 1") && message.contains("version 2"),
        "{message}"
    );
    let (_, current) = send(&app.router, get(&path)).await;
    assert_eq!(current["currentVersion"], 2);
    assert_eq!(
        current["spec"]["instructions"]["system"],
        "Alice's instructions"
    );

    // After reloading, Bob's edit from version 2 goes through.
    let (status, body) = send(&app.router, edit("Bob's instructions", Some(2))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 3);

    // Clients that do not send a version keep the old last-write-wins behaviour.
    let (status, body) = send(&app.router, edit("No version sent", None)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 4);
}

// ---------------------------------------------------------------------------
// Worker profiles: env values are write-only; auth Secret names are allowlisted (#203)
// ---------------------------------------------------------------------------

fn patch_json(path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("PATCH")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn profile_body(name: &str, env: Value) -> Value {
    json!({ "name": name, "harnessKind": "mock", "env": env })
}

// ---- #202 / #218: object-level checks behind settings:write, scoped lists ----

struct D2Fixture {
    mallory: orbit_store::User,
    mallory_token: String,
    team_a: Uuid,
    profile_id: Uuid,
}

async fn d2_profile(app: &TestApp, name: &str) -> Uuid {
    app.store
        .create_worker_profile(
            app.org_id,
            name,
            "mock",
            "local",
            "process",
            "orbit-worker",
            "test",
            "all",
            &[],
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
async fn d2_fixture(app: &TestApp) -> D2Fixture {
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

async fn licensed_test_app() -> Option<TestApp> {
    // The licence is installed as a verified status: signing a token here would need a
    // test key in ORBIT_LICENSE_PUBLIC_KEYS, which is process-wide state (#445).
    test_app_with_license(true, Some(licensed(&["custom_roles", "teams"], json!({})))).await
}

/// An agent created through the API with the given autonomy, visible to the whole org.
async fn agent_with_autonomy(app: &TestApp, name: &str, autonomy: Value) -> Uuid {
    let mut body = definition();
    body["metadata"]["name"] = json!(name);
    body["spec"]["autonomy"] = autonomy;
    let (status, agent) = send(&app.router, post("/api/v1/agents", body)).await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let id: Uuid = agent["id"].as_str().unwrap().parse().unwrap();
    app.store
        .set_resource_visibility(app.org_id, "agents", id, "org", None)
        .await
        .unwrap();
    id
}

/// A user with a custom role that can create teams (settings:write) and read agents, but
/// manages no agent.
async fn team_author_without_manage(app: &TestApp) -> String {
    let role = format!("TeamAuthor-{}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &["agents:read".into(), "settings:write".into()],
        )
        .await
        .unwrap();
    let user = app
        .store
        .ensure_user(
            app.org_id,
            &format!("team-author-{}@test.local", Uuid::now_v7()),
            "Team Author",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, user.id, &role)
        .await
        .unwrap();
    token_for(&app.store, app.org_id, user.id, "team-author").await
}

async fn first_step_input(app: &TestApp, team_id: &str) -> Value {
    let (status, detail) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "autonomy run" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{detail}");
    let execution_id = detail["steps"][0]["executionId"].as_str().unwrap();
    let (status, execution) = send(
        &app.router,
        get(&format!("/api/v1/executions/{execution_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{execution}");
    execution
}

fn definition_at_level(name: &str, level: u8) -> Value {
    let mut body = definition();
    body["metadata"]["name"] = json!(name);
    body["spec"]["autonomy"] = json!({ "level": level });
    body
}

async fn private_github_connection(app: &TestApp, owner: Uuid, name: &str) -> Uuid {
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
            &orbit_security::SecretValue::new("dummy-token"),
            "test",
        )
        .await
        .unwrap();
    let connection = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            name,
            &json!({ "baseUrl": "https://127.0.0.1:9" }),
            &[],
            Some(&reference),
            Some(owner),
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "connections", connection.id, owner).await;
    connection.id
}

fn auto_run_source() -> orbit_api::work_sources::WorkSourceDefinition {
    serde_json::from_value(json!({
        "provider": "github",
        "enabled": true,
        "repository": "acme/issues",
        "autoRun": true,
        "maxItems": 5
    }))
    .unwrap()
}

/// #322: replay only returns an execution of the agent the caller targets, and keys the
/// platform generates cannot be supplied by callers.
#[tokio::test]
async fn idempotent_replay_is_scoped_to_the_target_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let request = |key: &str| {
        Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .header("idempotency-key", key)
            .body(Body::from(json!({ "task": "replay" }).to_string()))
            .unwrap()
    };
    let key = format!("client-{}", Uuid::now_v7());
    let (status, first) = send(&app.router, request(&key)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    let (status, again) = send(&app.router, request(&key)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{again}");
    assert_eq!(again["id"], first["id"], "same agent, same key: replay");

    let other = create_demo_agent(&app.store, app.org_id, owner_user(&app).await.id).await;
    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/agents/{other}/executions"))
            .header("content-type", "application/json")
            .header("idempotency-key", &key)
            .body(Body::from(json!({ "task": "replay" }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(!body.to_string().contains(first["id"].as_str().unwrap()));

    for reserved in ["team:x:0", "trigger:x:1", "runtime:x:first", "Rerun:x:y"] {
        let (status, body) = send(&app.router, request(reserved)).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{reserved}: {body}"
        );
    }
}

/// Claim a fresh execution of `agent` requested by `requested_by` and fetch its worker
/// context with a worker token.
async fn worker_context_for(
    app: &TestApp,
    agent: &orbit_store::Agent,
    version: &orbit_store::AgentVersion,
    requested_by: Uuid,
    input: Value,
) -> (StatusCode, Value) {
    let issued = orbit_security::issue_worker_token();
    let worker = format!("ctx-worker-{}", Uuid::now_v7());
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
            input,
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(requested_by),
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

async fn seed_overview_agent(
    app: &TestApp,
    owner_id: Uuid,
    name: &str,
    team_id: Option<Uuid>,
    visibility: &str,
    updated_seconds_ahead: i32,
) -> Uuid {
    let mut def: orbit_domain::AgentDefinition =
        serde_json::from_value(definition()).expect("definition");
    def.metadata.name = name.into();
    let (agent, _) = app
        .store
        .create_agent(app.org_id, Some(owner_id), &def)
        .await
        .unwrap();
    app.store
        .set_resource_visibility(app.org_id, "agents", agent.id, visibility, team_id)
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET updated_at = now() + ($2 * interval '1 second') WHERE id = $1")
        .bind(agent.id)
        .bind(updated_seconds_ahead)
        .execute(app.store.pool())
        .await
        .unwrap();
    agent.id
}

#[tokio::test]
async fn license_usage_counts_every_organization() {
    let generous = json!({
        "seats": 1_000_000,
        "agents": 1_000_000,
        "workers": 1_000_000,
        "executionsPerDay": 1_000_000
    });
    let Some(app) = test_app_with_license(true, Some(licensed(&["teams"], generous))).await else {
        return;
    };
    let slug = format!("license-org-{}", Uuid::now_v7());
    let org = app
        .store
        .create_organization(
            &slug,
            "Second org",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap();
    app.store
        .ensure_user(org.id, "second@test.local", "Second", UserRole::Owner)
        .await
        .unwrap();
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    app.store
        .create_agent(org.id, None, &definition)
        .await
        .unwrap();

    // The tests share one database and run in parallel, so the installation-wide totals
    // move while this test runs and a before/after comparison fails whenever another
    // test archives an agent or removes a user in between. Only this test touches these
    // two organizations, so their own counts are stable: a total that spans
    // organizations is at least their sum, and a count scoped to the caller's
    // organization would fall short of it.
    let pool = app.store.pool();
    let mut seats = 0;
    let mut agents = 0;
    for org_id in [app.org_id, org.id] {
        let org_seats: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM users WHERE org_id = $1 AND status = 'active'",
        )
        .bind(org_id)
        .fetch_one(pool)
        .await
        .unwrap();
        let org_agents: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM agents WHERE org_id = $1 AND status <> 'archived'",
        )
        .bind(org_id)
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(
            org_seats >= 1 && org_agents >= 1,
            "each organization needs a seat and an agent for the sum to prove anything: \
             {org_seats} seats, {org_agents} agents"
        );
        seats += org_seats;
        agents += org_agents;
    }

    let (status, body) = send(&app.router, get("/api/v1/license")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["usage"]["seats"].as_i64().unwrap() >= seats,
        "seats must aggregate all orgs (these two hold {seats}): {body}"
    );
    assert!(
        body["usage"]["agents"].as_i64().unwrap() >= agents,
        "agents must aggregate all orgs (these two hold {agents}): {body}"
    );
}

#[tokio::test]
async fn zero_limits_reject_creates_with_402() {
    let Some(app) = test_app_with_license(
        true,
        Some(licensed(&[], json!({ "agents": 0, "executionsPerDay": 0 }))),
    )
    .await
    else {
        return;
    };

    let (status, body) = send(&app.router, post("/api/v1/agents", definition())).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .contains("agents"));

    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "blocked by license" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .contains("executions_per_day"));
}

#[tokio::test]
async fn execution_limit_lock_is_inactive_without_a_limit() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    // `create_execution_with_limit` takes this lock. Without a configured limit it is a
    // no-op: no advisory lock and no count.
    let guard = app
        .state
        .license_limit_lock("executions_per_day")
        .await
        .unwrap();
    assert!(guard.is_none());
    drop(guard);

    // Leave room for the executions other tests have already created in this database.
    let used = app
        .store
        .count_all_executions_since_installation(Utc::now() - Duration::hours(24))
        .await
        .unwrap();
    // Leave slack for executions created concurrently by other tests in the shared DB.
    app.state.license =
        LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": used + 1000 })));
    let guard = app
        .state
        .license_limit_lock("executions_per_day")
        .await
        .unwrap();
    assert!(guard.is_some());
    drop(guard);

    // Under the limit, `create_execution_with_limit` counts under the lock and creates.
    let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent)
        .await
        .unwrap();
    let execution = app
        .state
        .create_execution_with_limit(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "within the license limit" }),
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
    assert_eq!(execution.agent_id, agent.id);
}

#[tokio::test]
async fn schedule_outcomes_preserve_failures_and_report_team_contention() {
    use orbit_api::background::{fire_trigger, FireOutcome};
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let t = store
        .create_trigger(
            app.org_id,
            app.agent_id,
            "schedule",
            None,
            json!({"cron":"* * * * *"}),
            true,
        )
        .await
        .unwrap();
    let mut broken = t.clone();
    broken.agent_id = None;
    assert!(fire_trigger(&app.state, broken).await.is_err());
    store
        .set_agent_status(app.org_id, app.agent_id, orbit_domain::AgentStatus::Paused)
        .await
        .unwrap();
    assert_eq!(
        fire_trigger(&app.state, t.clone()).await.unwrap(),
        FireOutcome::Skipped("inactive")
    );
    let streak = || {
        sqlx::query_scalar::<_, i32>("SELECT consecutive_failures FROM triggers WHERE id=$1")
            .bind(t.id)
            .fetch_one(store.pool())
    };
    assert_eq!(streak().await.unwrap(), 1);
    assert_eq!(execution_count(store.pool(), app.agent_id).await, 0);
    store
        .set_agent_status(app.org_id, app.agent_id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    assert!(matches!(
        fire_trigger(&app.state, t.clone()).await.unwrap(),
        FireOutcome::Started(_)
    ));
    assert_eq!(streak().await.unwrap(), 0);
    let user = owner_user(&app).await;
    let team = store
        .create_agent_team(
            app.org_id,
            "Busy",
            "",
            &json!({"steps":[{"agentId":app.agent_id}]}),
            Some(user.id),
        )
        .await
        .unwrap();
    let tt = store
        .create_team_trigger(
            app.org_id,
            team.id,
            "schedule",
            json!({"cron":"* * * * *"}),
            true,
        )
        .await
        .unwrap();
    store
        .create_team_run(app.org_id, team.id, &json!({}), Some(user.id))
        .await
        .unwrap();
    assert_eq!(
        fire_trigger(&app.state, tt).await.unwrap(),
        FireOutcome::Skipped("team_busy")
    );
    assert_eq!(execution_count(store.pool(), app.agent_id).await, 1);
    let metrics = app.state.metrics.render(&[]);
    for line in [
        "orbit_scheduler_triggers_fired_total 1",
        "orbit_scheduler_triggers_failed_total 1",
        r#"orbit_scheduler_triggers_skipped_total{reason="inactive"} 1"#,
        r#"orbit_scheduler_triggers_skipped_total{reason="team_busy"} 1"#,
    ] {
        assert!(metrics.lines().any(|l| l == line), "{line} missing");
    }
    assert_eq!(
        store
            .list_audit_logs(app.org_id, 10, None, Some("trigger.skipped"))
            .await
            .unwrap()
            .0
            .len(),
        2
    );
}

#[tokio::test]
async fn occurrence_recovery_reuses_runs_and_drains_a_crashed_batch() {
    use orbit_api::background::{dispatch_pending, fire_trigger, FireOutcome};
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let user = owner_user(&app).await;
    let team = store
        .create_agent_team(
            org,
            "Recover",
            "",
            &json!({"steps":[{"agentId":app.agent_id}]}),
            Some(user.id),
        )
        .await
        .unwrap();
    let first = store
        .create_trigger(
            org,
            app.agent_id,
            "schedule",
            None,
            json!({"cron":"* * * * *"}),
            true,
        )
        .await
        .unwrap();
    let second = store
        .create_team_trigger(org, team.id, "schedule", json!({"cron":"* * * * *"}), true)
        .await
        .unwrap();
    let third = store
        .create_trigger(
            org,
            app.agent_id,
            "schedule",
            None,
            json!({"cron":"0 * * * *"}),
            true,
        )
        .await
        .unwrap();
    for (i, t) in [&first, &second, &third].iter().enumerate() {
        sqlx::query("UPDATE triggers SET next_run_at=now()-interval '10 minutes'+$2*interval '1 second' WHERE id=$1").bind(t.id).bind(i as i32).execute(store.pool()).await.unwrap();
    }
    store.claim_due_triggers(1000).await.unwrap();
    // Simulate exit after creation but before the scheduler acknowledges either run.
    for t in [&first, &second] {
        let current = store.get_trigger(org, t.id).await.unwrap();
        assert!(matches!(
            fire_trigger(&app.state, current).await.unwrap(),
            FireOutcome::Started(_)
        ));
    }
    let a = store.next_pending_fire(Some(org)).await.unwrap().unwrap();
    let b = store.next_pending_fire(Some(org)).await.unwrap().unwrap();
    assert_ne!(a.trigger_id, b.trigger_id);
    let (a, b) = tokio::join!(
        dispatch_pending(&app.state, a),
        dispatch_pending(&app.state, b)
    );
    assert!(matches!(a.unwrap(), FireOutcome::Started(_)));
    assert!(matches!(b.unwrap(), FireOutcome::Started(_)));
    let c = store.next_pending_fire(Some(org)).await.unwrap().unwrap();
    assert_eq!(
        dispatch_pending(&app.state, c).await.unwrap(),
        FireOutcome::Skipped("concurrency")
    );
    assert!(store.next_pending_fire(Some(org)).await.unwrap().is_none());
    assert_eq!(execution_count(store.pool(), app.agent_id).await, 2);
    assert_eq!(
        store
            .list_team_runs(org, None, Some(team.id), None, None, 10, None)
            .await
            .unwrap()
            .0
            .len(),
        1
    );
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT outcome FROM schedule_occurrences WHERE org_id=$1 ORDER BY scheduled_at",
    )
    .bind(org)
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(rows, ["started", "started", "skipped"]);
}

#[tokio::test]
async fn execution_limit_skips_scheduled_trigger_without_failing_it() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let trigger = app
        .store
        .create_trigger(
            app.org_id,
            app.agent_id,
            "schedule",
            None,
            json!({ "cron": "* * * * *" }),
            true,
        )
        .await
        .unwrap();

    // A zero limit blocks every new execution without disabling the trigger.
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": 0 })));
    orbit_api::background::fire_trigger(&app.state, trigger.clone())
        .await
        .expect("a skipped tick is not a trigger failure");

    let (executions, _, _) = app
        .store
        .list_executions(app.org_id, 50, None, None, Some(app.agent_id), None, None)
        .await
        .unwrap();
    assert!(executions.is_empty(), "no execution may be created");

    let current = app.store.get_trigger(app.org_id, trigger.id).await.unwrap();
    assert!(current.enabled, "the trigger must stay enabled");
    let failures: i32 =
        sqlx::query_scalar("SELECT consecutive_failures FROM triggers WHERE id = $1")
            .bind(trigger.id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(failures, 0, "a skipped tick must not count as a failure");

    let (logs, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("execution.license_skipped"))
        .await
        .unwrap();
    assert_eq!(logs.len(), 1, "the skip must be reported");
    assert_eq!(logs[0].target_type.as_deref(), Some("trigger"));
    assert_eq!(logs[0].target_id, Some(trigger.id));
}

#[tokio::test]
async fn execution_limit_skips_runtime_tick_without_stopping_it() {
    let Some(mut app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let user_id = app.state.dev_identity.as_ref().unwrap().user_id;
    let agent_id = create_demo_agent(&app.store, app.org_id, user_id).await;
    let runtime = app
        .store
        .create_agent_runtime(app.org_id, agent_id, "t", "mock", 60, Some(user_id))
        .await
        .unwrap();

    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": 0 })));
    orbit_api::background::runtime_tick(&app.state)
        .await
        .expect("runtime tick itself succeeds");

    let (executions, _, _) = app
        .store
        .list_executions(app.org_id, 50, None, None, Some(agent_id), None, None)
        .await
        .unwrap();
    assert!(executions.is_empty(), "no execution may be created");

    let row = runtime_row(&app, agent_id).await;
    assert_eq!(row.status, "running", "the runtime must stay enabled");
    assert_eq!(row.last_execution_id, None);
    assert!(row.last_error.as_deref().unwrap().contains("license limit"));
    let failures: i32 =
        sqlx::query_scalar("SELECT consecutive_failures FROM agent_runtimes WHERE id = $1")
            .bind(runtime.id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(failures, 0, "a skipped tick must not count as a failure");
    assert!(row.next_run_at > chrono::Utc::now());

    let (logs, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("execution.license_skipped"))
        .await
        .unwrap();
    assert_eq!(logs.len(), 1, "the skip must be reported");
    assert_eq!(logs[0].target_type.as_deref(), Some("agent_runtime"));
    assert_eq!(logs[0].target_id, Some(runtime.id));
}

#[tokio::test]
async fn opencode_import_respects_agent_limit() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let current = app.store.count_agents_installation().await.unwrap();
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "agents": current })));
    app.router = build_router(app.state.clone());

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/import/opencode",
            json!({
                "kind": "agent",
                "filename": "blocked.md",
                "content": "---\nname: Blocked Import\n---\nYou are a test agent.\n",
                "activate": true,
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    // Other tests share this database, so check the imported row rather than the global
    // count that they may have changed concurrently.
    let imported: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agents WHERE org_id = $1 AND name = 'Blocked Import'",
    )
    .bind(app.org_id)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    assert_eq!(imported, 0, "no agent may be created");
}

#[tokio::test]
async fn reactivating_archived_agent_respects_agent_limit() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let user_id = app.state.dev_identity.as_ref().unwrap().user_id;
    let archived = app.agent_id;
    create_demo_agent(&app.store, app.org_id, user_id).await;
    app.store
        .set_agent_status(app.org_id, archived, orbit_domain::AgentStatus::Archived)
        .await
        .unwrap();

    // The replacement fills the only available slot; restoring the archived agent would
    // exceed the installation-wide count.
    let current = app.store.count_agents_installation().await.unwrap();
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "agents": current })));
    app.router = build_router(app.state.clone());

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/agents/{archived}/activate"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    assert_eq!(
        app.store
            .get_agent(app.org_id, archived)
            .await
            .unwrap()
            .status,
        "archived"
    );
}

#[tokio::test]
async fn concurrent_agent_creates_cannot_race_past_the_limit() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(url) = orbit_store::test_database_url() else {
        return;
    };
    // Derive the limit from the current installation-wide count: one slot is available.
    // Five connections for six contenders is intentional: failed try-lock attempts must
    // release their transaction before sleeping, or the lock holder cannot finish.
    let store = Store::connect(&url, 5).await.unwrap();
    let current = store.count_agents_installation().await.unwrap();
    let Some(app) =
        test_app_with_license(true, Some(licensed(&[], json!({ "agents": current + 1 })))).await
    else {
        return;
    };

    let mut tasks = Vec::new();
    for index in 0..6 {
        let router = app.router.clone();
        let mut body = definition();
        body["metadata"]["name"] = json!(format!("Concurrent agent {index}"));
        tasks.push(tokio::spawn(async move {
            send(&router, post("/api/v1/agents", body)).await
        }));
    }
    let mut created = 0;
    let mut limited = 0;
    for task in tasks {
        let (status, body) = task.await.unwrap();
        if status == StatusCode::CREATED {
            created += 1;
        } else {
            assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
            assert_eq!(body["error"]["code"], "license_limit");
            limited += 1;
        }
    }
    assert!(
        created <= 1,
        "at most one create may pass the lock: {created}"
    );
    assert!(
        limited >= 1,
        "the remaining creates must be refused: {limited}"
    );
}

/// A launcher stub that reports each request on `seen` and answers after `delay`.
async fn slow_launcher(
    delay: std::time::Duration,
) -> (String, tokio::sync::mpsc::UnboundedReceiver<()>) {
    let (seen, received) = tokio::sync::mpsc::unbounded_channel();
    let mock = axum::Router::new().route(
        "/launches",
        axum::routing::post(move || {
            let seen = seen.clone();
            async move {
                let _ = seen.send(());
                tokio::time::sleep(delay).await;
                axum::Json(json!({ "status": "running", "runtimeId": "pod-1", "workerId": "w-1" }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    (format!("http://{addr}"), received)
}

/// Create and enable a worker profile through the API; returns its id.
async fn enabled_worker_profile(router: &axum::Router, prefix: &str) -> String {
    let (status, created) = send(
        router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("{prefix}-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "target": "kubernetes",
                "authSecretName": "orbit-pi-auth",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    let (status, body) = send(
        router,
        post(&format!("/api/v1/worker-profiles/{id}/enable"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    id
}

#[tokio::test]
async fn worker_limit_guard_is_inactive_without_a_limit() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // An unlimited license takes no advisory lock and counts nothing for launches (#396).
    assert!(app.state.worker_limit_guard().await.unwrap().is_none());
    assert!(app
        .state
        .license_limit_lock("workers")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn worker_launch_releases_the_license_lock_before_calling_the_launcher() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let current = app
        .store
        .count_active_worker_launches_installation()
        .await
        .unwrap();
    app.state.license =
        LicenseHandle::from_status(licensed(&[], json!({ "workers": current + 1000 })));
    let (url, mut received) = slow_launcher(std::time::Duration::from_secs(5)).await;
    app.state.launcher_url = Some(url);
    app.state.launcher_token = Some("launcher-token".into());
    let router = build_router(app.state.clone());
    let profile = enabled_worker_profile(&router, "slow-launch").await;

    let first = {
        let router = router.clone();
        tokio::spawn(async move {
            send(
                &router,
                post(
                    &format!("/api/v1/worker-profiles/{profile}/launch"),
                    json!({}),
                ),
            )
            .await
        })
    };
    // The first launch is now inside the launcher call...
    tokio::time::timeout(std::time::Duration::from_secs(10), received.recv())
        .await
        .expect("the launcher must be called")
        .unwrap();
    // ...and a second launch's limit check does not wait for it.
    let guard = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        app.state.worker_limit_guard(),
    )
    .await
    .expect("the worker limit lock must not be held across the launcher call")
    .unwrap();
    assert!(guard.is_some());
    drop(guard);

    let (status, body) = first.await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn concurrent_worker_launches_cannot_race_past_the_limit() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let (url, _received) = slow_launcher(std::time::Duration::from_millis(200)).await;
    app.state.launcher_url = Some(url);
    app.state.launcher_token = Some("launcher-token".into());
    let unlimited = build_router(app.state.clone());
    let first = enabled_worker_profile(&unlimited, "race-a").await;
    let second = enabled_worker_profile(&unlimited, "race-b").await;

    // One slot is available installation-wide.
    let current = app
        .store
        .count_active_worker_launches_installation()
        .await
        .unwrap();
    app.state.license =
        LicenseHandle::from_status(licensed(&[], json!({ "workers": current + 1 })));
    let router = build_router(app.state.clone());

    let mut tasks = Vec::new();
    for profile in [first, second] {
        let router = router.clone();
        tasks.push(tokio::spawn(async move {
            send(
                &router,
                post(
                    &format!("/api/v1/worker-profiles/{profile}/launch"),
                    json!({}),
                ),
            )
            .await
        }));
    }
    let mut created = 0;
    let mut limited = 0;
    for task in tasks {
        let (status, body) = task.await.unwrap();
        if status == StatusCode::CREATED {
            created += 1;
        } else {
            assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
            assert_eq!(body["error"]["code"], "license_limit");
            limited += 1;
        }
    }
    // Other tests share this database and may add launches concurrently, so the second
    // launch is always refused but the first may be too.
    assert!(
        created <= 1,
        "at most one launch may pass the lock: {created}"
    );
    assert!(limited >= 1, "the other launch must be refused: {limited}");
}

#[tokio::test]
async fn concurrent_idempotent_execution_at_the_limit_returns_the_first_execution() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let key = format!("limit-race-{}", Uuid::now_v7());
    let request = |key: &str| {
        Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .header("idempotency-key", key)
            .body(Body::from(
                json!({ "task": "idempotent at the limit" }).to_string(),
            ))
            .unwrap()
    };
    // A duplicate runs at a zero limit, so only the lookup under the lock can save it
    // from a 402 (#396). It takes the per-agent lock before the licence lock, so insert
    // the first row directly while the duplicate waits: sending the first request through
    // a second router would deadlock on that per-agent lock (#433).
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": 0 })));
    let limited = build_router(app.state.clone());

    let held = app
        .state
        .license_limit_lock("executions_per_day")
        .await
        .unwrap()
        .expect("a configured limit takes the lock");
    let duplicate = {
        let router = limited.clone();
        let request = request(&key);
        tokio::spawn(async move { send(&router, request).await })
    };
    // Let the duplicate miss both lookups and queue on the licence lock. It holds its
    // agent's lock from before the second lookup until it ends, and PostgreSQL shows
    // that lock, so wait for it instead of guessing how long a busy machine takes to
    // get there (#665). What is left after that is three short queries.
    let pool = raw_pool().await;
    let agent_lock = format!("agent-executions:{}", app.agent_id);
    let mut waited = 0;
    while !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND granted
           AND classid::bigint = (hashtext($1)::bigint & 4294967295))",
    )
    .bind(&agent_lock)
    .fetch_one(&pool)
    .await
    .unwrap()
    {
        waited += 1;
        assert!(waited < 1000, "the duplicate never took its agent's lock");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent)
        .await
        .unwrap();
    let first = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: app.agent_id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "idempotent at the limit" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: None,
            idempotency_key: Some(&key),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    drop(held);

    let (status, body) = duplicate.await.unwrap();
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["id"], first.id.to_string());
}

#[tokio::test]
async fn activating_an_agent_archived_concurrently_respects_agent_limit() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    // At a zero limit, restoring any archived agent is refused.
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "agents": 0 })));
    let router = build_router(app.state.clone());
    let agent_id = app.agent_id;

    let held = app
        .state
        .license_limit_lock("agents")
        .await
        .unwrap()
        .expect("a configured limit takes the lock");
    // The request reads the agent while it is still active...
    let activate = {
        let router = router.clone();
        tokio::spawn(async move {
            send(
                &router,
                post(&format!("/api/v1/agents/{agent_id}/activate"), json!({})),
            )
            .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    // ...and it is archived before the request gets the lock.
    app.store
        .set_agent_status(app.org_id, agent_id, orbit_domain::AgentStatus::Archived)
        .await
        .unwrap();
    drop(held);

    let (status, body) = activate.await.unwrap();
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    assert_eq!(
        app.store
            .get_agent(app.org_id, agent_id)
            .await
            .unwrap()
            .status,
        "archived"
    );
}

#[tokio::test]
async fn reserved_license_flags_are_not_advertised() {
    let flags = [
        "custom_roles",
        "teams",
        "resource_permissions",
        "shared_connections",
        "quotas",
        "marketplace",
    ];
    let Some(app) = test_app_with_license(true, Some(licensed(&flags, json!({})))).await else {
        return;
    };

    let (status, body) = send(&app.router, get("/api/v1/license")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["license"]["features"].as_array().unwrap().len(), 6);
    assert_eq!(
        body["license"]["availableFeatures"],
        json!(["custom_roles", "teams", "resource_permissions"])
    );
    assert!(body["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|warning| warning
            .as_str()
            .unwrap_or_default()
            .contains("not available")));

    // Airgapped startup: no activation call or vendor network client is involved; /meta
    // exposes the same checked status to the web app.
    let (status, meta) = send(&app.router, get("/api/v1/meta")).await;
    assert_eq!(status, StatusCode::OK, "{meta}");
    assert_eq!(
        meta["license"]["availableFeatures"],
        json!(["custom_roles", "teams", "resource_permissions"])
    );
    // #449: /meta is public; customer, licence id, limits and dates are not in it.
    let keys: Vec<&String> = meta["license"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["availableFeatures", "tier", "valid"], "{meta}");
}

#[tokio::test]
async fn premium_feature_returns_402_without_the_flag() {
    let Some(app) = test_app_with_license(true, Some(licensed(&["teams"], json!({})))).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/roles",
            json!({ "name": format!("lic-role-{}", Uuid::now_v7()), "permissions": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_required");
}

#[tokio::test]
async fn grace_allows_premium_writes_and_expiry_rejects_them() {
    let mut grace = licensed(&["custom_roles"], json!({}));
    grace.grace = true;
    grace.expires_at = Some(Utc::now() - Duration::days(1));
    grace.days_remaining = Some(-1);
    grace.grace_ends_at = Some(Utc::now() + Duration::days(5));
    let Some(grace_app) = test_app_with_license(true, Some(grace)).await else {
        return;
    };
    let (status, body) = send(&grace_app.router, get("/api/v1/license")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["license"]["grace"], true);
    assert!(body["license"]["graceEndsAt"].is_string());
    assert!(body["license"]["daysRemaining"].as_i64().unwrap() <= 0);
    let (status, body) = send(
        &grace_app.router,
        post(
            "/api/v1/roles",
            json!({ "name": format!("grace-role-{}", Uuid::now_v7()), "permissions": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let Some(expired_app) = test_app_with_license(true, Some(expired_license())).await else {
        return;
    };
    let (status, body) = send(&expired_app.router, get("/api/v1/license")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["license"]["valid"], false);
    assert_eq!(body["license"]["tier"], "community");
    assert_eq!(body["license"]["grace"], false);
    let (status, body) = send(
        &expired_app.router,
        post(
            "/api/v1/roles",
            json!({ "name": format!("expired-role-{}", Uuid::now_v7()), "permissions": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_required");
}

#[tokio::test]
async fn license_phase_transitions_are_audited() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for (from, to) in [("active", "grace"), ("grace", "expired")] {
        orbit_api::background::audit_license_transition(&app.state, from, to).await;
    }
    let (entries, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("license.phase_changed"))
        .await
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].metadata["from"], "grace");
    assert_eq!(entries[0].metadata["to"], "expired");
    assert_eq!(entries[1].metadata["from"], "active");
    assert_eq!(entries[1].metadata["to"], "grace");
}

// ------------------------------------------------------------------ Prometheus metrics

async fn scrape(router: &axum::Router, request: Request<Body>) -> (StatusCode, String, String) {
    let (status, headers, bytes) = send_raw(router, request).await;
    let content_type = headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    (status, content_type, String::from_utf8(bytes).unwrap())
}

/// Value of the first sample line that starts with `prefix`.
fn sample(text: &str, prefix: &str) -> Option<f64> {
    text.lines()
        .find(|line| line.starts_with(prefix))
        .and_then(|line| line.rsplit_once(' '))
        .and_then(|(_, value)| value.parse().ok())
}

#[tokio::test]
async fn metrics_label_requests_by_route_template_and_report_state() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let missing = Uuid::now_v7();
    let (status, _) = send(&app.router, get("/api/v1/agents")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app.router, get(&format!("/api/v1/agents/{missing}"))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(&app.router, get(&format!("/no/such/route/{missing}"))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, content_type, text) = scrape(&app.router, get("/metrics")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type, "text/plain; version=0.0.4");

    assert_eq!(
        sample(
            &text,
            "orbit_http_requests_total{method=\"GET\",route=\"/api/v1/agents\",status_class=\"2xx\"}"
        ),
        Some(1.0),
        "{text}"
    );
    assert_eq!(
        sample(
            &text,
            "orbit_http_requests_total{method=\"GET\",route=\"/api/v1/agents/{agent_id}\",status_class=\"4xx\"}"
        ),
        Some(1.0)
    );
    assert_eq!(
        sample(
            &text,
            "orbit_http_requests_total{method=\"GET\",route=\"unmatched\",status_class=\"4xx\"}"
        ),
        Some(1.0)
    );
    assert_eq!(sample(&text, "orbit_http_errors_total"), Some(2.0));
    assert_eq!(
        sample(
            &text,
            "orbit_http_request_duration_seconds_count{method=\"GET\",route=\"/api/v1/agents\"}"
        ),
        Some(1.0)
    );
    // The scrape itself is the one request still open.
    assert_eq!(sample(&text, "orbit_http_in_flight_requests"), Some(1.0));

    // Current-state gauges. The test database is shared, so counts are lower bounds.
    assert!(text.contains(&format!(
        "orbit_info{{version=\"{}\",environment=\"test\"}} 1\n",
        env!("CARGO_PKG_VERSION")
    )));
    assert_eq!(
        sample(&text, "orbit_license_phase{phase=\"community\"}"),
        Some(1.0)
    );
    assert_eq!(
        sample(&text, "orbit_license_phase{phase=\"active\"}"),
        Some(0.0)
    );
    assert!(!text.contains("orbit_license_limit{"));
    assert!(sample(&text, "orbit_license_usage{resource=\"agents\"}").unwrap() >= 1.0);
    assert!(sample(&text, "orbit_license_usage{resource=\"seats\"}").unwrap() >= 1.0);
    for status in ["queued", "dispatched", "running", "awaiting_approval"] {
        assert!(
            sample(
                &text,
                &format!("orbit_executions_in_flight{{status=\"{status}\"}}")
            )
            .is_some(),
            "{status}"
        );
    }
    assert!(sample(&text, "orbit_workers_online").is_some());
    assert!(sample(&text, "orbit_worker_launches{status=\"running\"}").is_some());
    assert!(sample(&text, "orbit_db_pool_connections{state=\"idle\"}").is_some());
    assert_eq!(
        sample(&text, "orbit_harness_available{kind=\"mock\"}"),
        Some(1.0)
    );
    assert_eq!(
        sample(&text, "orbit_metrics_collect_errors_total"),
        Some(0.0)
    );

    // No identifiers or names: not the request path, the org slug or the user.
    assert!(!text.contains(&missing.to_string()));
    assert!(!text.contains("api-test-"));
    assert!(!text.contains("api@test.local"));
}

#[tokio::test]
async fn metrics_report_license_limits_and_rate_limited_requests() {
    let Some(app) = test_app_with_license(
        true,
        Some(licensed(&["teams"], json!({ "agents": 25, "seats": 10 }))),
    )
    .await
    else {
        return;
    };
    let mut state = app.state.clone();
    state.rate_limiter = Arc::new(RateLimiter::new(1));
    let router = build_router(state);
    let from = |path: &str| {
        Request::builder()
            .uri(path)
            .extension(ConnectInfo(SocketAddr::from(([203, 0, 113, 77], 5000))))
            .body(Body::empty())
            .unwrap()
    };
    let (status, _) = send(&router, from("/healthz")).await;
    assert_eq!(status, StatusCode::OK);
    // `/metrics` on the public port shares the anonymous budget.
    let (status, _, _) = scrape(&router, from("/metrics")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    let (status, _, text) = scrape(&router, get("/metrics")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        sample(&text, "orbit_rate_limited_total"),
        Some(1.0),
        "{text}"
    );
    assert_eq!(
        sample(&text, "orbit_license_phase{phase=\"active\"}"),
        Some(1.0)
    );
    assert_eq!(
        sample(&text, "orbit_license_limit{resource=\"agents\"}"),
        Some(25.0)
    );
    assert_eq!(
        sample(&text, "orbit_license_limit{resource=\"seats\"}"),
        Some(10.0)
    );
    assert!(!text.contains("orbit_license_limit{resource=\"workers\"}"));
    // The customer name on the license is never exported.
    assert!(!text.contains("Test customer"));
}

#[tokio::test]
async fn metrics_token_is_required_when_configured() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut state = app.state.clone();
    state.metrics_access.token = Some("scrape-secret".into());
    let router = build_router(state);
    let with = |authorization: Option<&str>| {
        let mut request = Request::builder().uri("/metrics");
        if let Some(value) = authorization {
            request = request.header("authorization", value);
        }
        request.body(Body::empty()).unwrap()
    };

    let (status, headers, bytes) = send_raw(&router, with(None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers.get("www-authenticate").unwrap(), "Bearer");
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "unauthorized", "{body}");
    assert!(!String::from_utf8_lossy(&bytes).contains("orbit_"));

    for wrong in [
        "Bearer nope",
        "Bearer scrape-secret-and-more",
        "scrape-secret",
        "Basic scrape-secret",
    ] {
        let (status, _, _) = send_raw(&router, with(Some(wrong))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{wrong}");
    }

    let (status, _, text) = scrape(&router, with(Some("Bearer scrape-secret"))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("# TYPE orbit_http_requests_total counter"));
    assert!(!text.contains("scrape-secret"));
}

#[tokio::test]
async fn dedicated_metrics_listener_moves_metrics_off_the_public_port() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut state = app.state.clone();
    state.metrics_access.dedicated_listener = true;
    state.metrics_access.token = Some("scrape-secret".into());

    let public = build_router(state.clone());
    let (status, body) = send(&public, get("/metrics")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _) = send(&public, get("/healthz")).await;
    assert_eq!(status, StatusCode::OK);

    let dedicated = orbit_api::build_metrics_router(state);
    let (status, _, _) = scrape(&dedicated, get("/metrics")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let authorized = Request::builder()
        .uri("/metrics")
        .header("authorization", "Bearer scrape-secret")
        .body(Body::empty())
        .unwrap();
    let (status, _, text) = scrape(&dedicated, authorized).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("orbit_uptime_seconds"));
    let (status, _) = send(&dedicated, get("/healthz")).await;
    assert_eq!(status, StatusCode::OK);
    // Nothing else is reachable on the metrics port.
    for path in ["/api/v1/agents", "/api/v1/meta", "/docs", "/readyz"] {
        let (status, _) = send(&dedicated, get(path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn metrics_follow_an_execution_through_its_lifecycle() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // Wire the store to the metrics registry the way the API binary does.
    let metrics = Arc::new(orbit_api::metrics::Metrics::new());
    let store = app.store.clone().with_execution_observer(metrics.clone());
    let mut state = app.state.clone();
    state.store = store.clone();
    state.metrics = metrics;
    let router = build_router(state);

    let create = |key: String| {
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/agents/{}/executions", app.agent_id))
            .header("content-type", "application/json")
            .header("idempotency-key", key)
            .body(Body::from(json!({ "task": "measure" }).to_string()))
            .unwrap()
    };
    let key = Uuid::now_v7().to_string();
    let (status, body) = send(&router, create(key.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    // An idempotent replay returns the same execution and is not counted again.
    let (status, replay) = send(&router, create(key)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{replay}");
    assert_eq!(replay["id"], body["id"]);

    let (_, _, text) = scrape(&router, get("/metrics")).await;
    assert_eq!(
        sample(
            &text,
            "orbit_executions_created_total{harness=\"mock\",trigger_source=\"manual\"}"
        ),
        Some(1.0),
        "{text}"
    );
    assert!(!text.contains("orbit_executions_started_total{"));

    store.claim_execution(id, "metrics-worker").await.unwrap();
    assert!(store
        .mark_execution_running(id, None)
        .await
        .unwrap()
        .is_some());
    store
        .finish_execution(
            id,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({ "text": "done" })),
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .expect("finished");
    // A second report for a finished run changes nothing and is not counted.
    assert!(store
        .finish_execution(
            id,
            orbit_domain::ExecutionStatus::Failed,
            None,
            None,
            None,
            None
        )
        .await
        .unwrap()
        .is_none());

    // A run cancelled while still queued completes without ever starting.
    let (status, queued) = send(&router, create(Uuid::now_v7().to_string())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
    let queued_id = Uuid::parse_str(queued["id"].as_str().unwrap()).unwrap();
    store
        .request_execution_cancel(app.org_id, queued_id)
        .await
        .unwrap();

    let (_, _, text) = scrape(&router, get("/metrics")).await;
    assert_eq!(
        sample(
            &text,
            "orbit_executions_created_total{harness=\"mock\",trigger_source=\"manual\"}"
        ),
        Some(2.0),
        "{text}"
    );
    assert_eq!(
        sample(&text, "orbit_executions_started_total{harness=\"mock\"}"),
        Some(1.0)
    );
    assert_eq!(
        sample(
            &text,
            "orbit_executions_completed_total{status=\"succeeded\",harness=\"mock\"}"
        ),
        Some(1.0)
    );
    assert_eq!(
        sample(
            &text,
            "orbit_executions_completed_total{status=\"cancelled\",harness=\"mock\"}"
        ),
        Some(1.0)
    );
    assert!(!text.contains("orbit_executions_completed_total{status=\"failed\""));
    assert_eq!(
        sample(&text, "orbit_execution_queue_wait_seconds_count"),
        Some(1.0)
    );
    assert_eq!(
        sample(
            &text,
            "orbit_execution_duration_seconds_count{harness=\"mock\",status=\"succeeded\"}"
        ),
        Some(1.0)
    );
    assert!(!text
        .contains("orbit_execution_duration_seconds_count{harness=\"mock\",status=\"cancelled\"}"));
    assert_eq!(sample(&text, "orbit_execution_timeouts_total"), Some(0.0));
}

// ---------------------------------------------------------------- team workflows (#9)

fn workflow_node(id: &str, agent: Uuid, outcomes: &[&str]) -> Value {
    json!({ "id": id, "name": format!("Step {id}"), "agentId": agent, "outcomes": outcomes })
}

fn workflow_edge(from: &str, to: &str, when: &str, outcome: Option<&str>) -> Value {
    json!({
        "id": format!("{from}-{to}-{when}-{}", outcome.unwrap_or("")),
        "from": from,
        "to": to,
        "when": when,
        "outcome": outcome,
    })
}

async fn make_workflow_team(app: &TestApp, workflow: Value) -> (StatusCode, Value) {
    send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({
                "name": format!("Workflow {}", Uuid::now_v7()),
                "mode": "workflow",
                "instructions": "ship it",
                "workflow": workflow,
            }),
        ),
    )
    .await
}

/// End the running step of workflow step `node` with `status` and answer `text`, then
/// advance the run once.
async fn finish_workflow_step(
    app: &TestApp,
    run_id: Uuid,
    node: &str,
    status: orbit_domain::ExecutionStatus,
    text: &str,
) {
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    let step = steps
        .iter()
        .find(|step| step.node_id.as_deref() == Some(node) && step.status == "running")
        .unwrap_or_else(|| panic!("no running step for '{node}'"));
    let execution_id = step.execution_id.unwrap();
    app.store
        .claim_execution(execution_id, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(execution_id, None)
        .await
        .unwrap();
    let failed = status != orbit_domain::ExecutionStatus::Succeeded;
    app.store
        .finish_execution(
            execution_id,
            status,
            Some(&json!({ "text": text })),
            failed.then(|| json!({ "message": text })).as_ref(),
            None,
            None,
        )
        .await
        .unwrap();
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
}

async fn workflow_trace(app: &TestApp, run_id: Uuid) -> Vec<String> {
    app.store
        .list_team_steps(run_id)
        .await
        .unwrap()
        .iter()
        .map(|step| {
            format!(
                "{}#{}",
                step.node_id.clone().unwrap_or_default(),
                step.attempt
            )
        })
        .collect()
}

#[tokio::test]
async fn a_workflow_branches_on_an_outcome_and_loops_until_it_changes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                workflow_node("build", agent, &[]),
                workflow_node("test", agent, &["pass", "fail"]),
                workflow_node("fix", agent, &[]),
                workflow_node("deploy", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "build", "always", None),
                workflow_edge("build", "test", "success", None),
                workflow_edge("test", "deploy", "outcome", Some("pass")),
                workflow_edge("test", "fix", "outcome", Some("fail")),
                workflow_edge("fix", "test", "success", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    // The agent is used by four steps and listed once.
    assert_eq!(team["definition"]["steps"].as_array().unwrap().len(), 1);
    assert_eq!(
        team["definition"]["workflow"]["nodes"][1]["outcomes"],
        json!(["pass", "fail"])
    );
    let team_id: Uuid = team["id"].as_str().unwrap().parse().unwrap();
    let run_id = start_run(&app, team_id).await;
    assert_eq!(workflow_trace(&app, run_id).await, ["build#1"]);

    use orbit_domain::ExecutionStatus::Succeeded;
    finish_workflow_step(&app, run_id, "build", Succeeded, "built").await;
    // The test step is told how to report its outcome, as system context.
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    let execution = app
        .store
        .get_execution_by_id(steps[1].execution_id.unwrap())
        .await
        .unwrap();
    let goal = execution.input["team"]["goal"].as_str().unwrap();
    assert!(goal.starts_with("ship it"), "{goal}");
    assert!(goal.contains("OUTCOME: <pass | fail>"), "{goal}");
    assert_eq!(execution.input["task"], "go");
    assert_eq!(execution.input["payload"]["previous"]["text"], "built");

    finish_workflow_step(&app, run_id, "test", Succeeded, "2 failures\nOUTCOME: fail").await;
    // The fix step gets the test report without the line that was meant for the platform;
    // the step itself keeps its full answer.
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(
        steps[1].output.as_ref().unwrap()["text"],
        "2 failures\nOUTCOME: fail"
    );
    let fix = app
        .store
        .get_execution_by_id(steps[2].execution_id.unwrap())
        .await
        .unwrap();
    assert_eq!(fix.input["payload"]["previous"]["text"], "2 failures");
    finish_workflow_step(&app, run_id, "fix", Succeeded, "patched").await;
    finish_workflow_step(
        &app,
        run_id,
        "test",
        Succeeded,
        "green\n\n**OUTCOME: pass**",
    )
    .await;
    assert_eq!(
        workflow_trace(&app, run_id).await,
        ["build#1", "test#1", "fix#1", "test#2", "deploy#1"]
    );
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(steps[1].outcome.as_deref(), Some("fail"));
    assert_eq!(steps[3].outcome.as_deref(), Some("pass"));
    finish_workflow_step(&app, run_id, "deploy", Succeeded, "live").await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "succeeded");
    assert_eq!(run.output.unwrap()["text"], "live");

    // The run page reads the graph from the run and the new fields from its steps.
    let (status, detail) = send(&app.router, get(&format!("/api/v1/team-runs/{run_id}"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["steps"][3]["nodeId"], "test");
    assert_eq!(detail["steps"][3]["attempt"], 2);
    assert_eq!(detail["steps"][3]["outcome"], "pass");
    assert_eq!(
        detail["run"]["input"]["definition"]["workflow"]["edges"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}

#[tokio::test]
async fn a_workflow_runs_branches_in_parallel_and_joins_them() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                workflow_node("plan", agent, &[]),
                workflow_node("web", agent, &[]),
                workflow_node("api", agent, &[]),
                workflow_node("review", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "plan", "always", None),
                workflow_edge("plan", "web", "success", None),
                workflow_edge("plan", "api", "success", None),
                workflow_edge("web", "review", "success", None),
                workflow_edge("api", "review", "success", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
    use orbit_domain::ExecutionStatus::Succeeded;
    finish_workflow_step(&app, run_id, "plan", Succeeded, "the plan").await;
    assert_eq!(
        workflow_trace(&app, run_id).await,
        ["plan#1", "api#1", "web#1"]
    );

    // Advancing from several replicas at once starts each step once.
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    advance_concurrently(&app.state, &run, 4).await;
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 3);

    finish_workflow_step(&app, run_id, "web", Succeeded, "web done").await;
    // api is still working, so the join waits.
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 3);
    finish_workflow_step(&app, run_id, "api", Succeeded, "api done").await;
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(steps.len(), 4);
    let review = app
        .store
        .get_execution_by_id(steps[3].execution_id.unwrap())
        .await
        .unwrap();
    assert_eq!(
        review.input["payload"]["previous"]["Step web"]["text"],
        "web done"
    );
    assert_eq!(
        review.input["payload"]["previous"]["Step api"]["text"],
        "api done"
    );
    finish_workflow_step(&app, run_id, "review", Succeeded, "approved").await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "succeeded");
}

#[tokio::test]
async fn a_failed_workflow_step_fails_the_run_unless_a_line_handles_it() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let graph = |handled: bool| {
        let mut edges = vec![
            workflow_edge("start", "a", "always", None),
            workflow_edge("start", "b", "always", None),
            workflow_edge("a", "c", "success", None),
        ];
        if handled {
            edges.push(workflow_edge("a", "c", "failure", None));
        }
        json!({
            "nodes": [
                workflow_node("a", agent, &["yes", "no"]),
                workflow_node("b", agent, &[]),
                workflow_node("c", agent, &[]),
            ],
            "edges": edges,
        })
    };
    use orbit_domain::ExecutionStatus::{Failed, Succeeded};

    // Not handled: the run fails and the other branch is stopped.
    let (_, team) = make_workflow_team(&app, graph(false)).await;
    let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
    assert_eq!(workflow_trace(&app, run_id).await, ["a#1", "b#1"]);
    finish_workflow_step(&app, run_id, "a", Failed, "boom").await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "failed");
    assert_eq!(
        run.error.as_deref(),
        Some("step 'Step a' finished with boom")
    );
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    let sibling = app
        .store
        .get_execution_by_id(steps[1].execution_id.unwrap())
        .await
        .unwrap();
    assert_eq!(sibling.status, "cancelled");

    // Handled: a step that does not report its outcome counts as failed, and the
    // "failed" line carries on.
    let (_, team) = make_workflow_team(&app, graph(true)).await;
    let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
    finish_workflow_step(&app, run_id, "a", Succeeded, "no marker here").await;
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(steps[0].status, "failed");
    assert!(steps[0]
        .error
        .as_deref()
        .unwrap()
        .contains("without reporting an outcome"));
    // b is still working and cannot reach c, so c starts.
    assert_eq!(workflow_trace(&app, run_id).await, ["a#1", "b#1", "c#1"]);
    finish_workflow_step(&app, run_id, "b", Succeeded, "b").await;
    finish_workflow_step(&app, run_id, "c", Succeeded, "c").await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "succeeded");
    // Two steps ended the run, so the result names both.
    let output = run.output.unwrap();
    assert_eq!(output["Step b"]["text"], "b");
    assert_eq!(output["Step c"]["text"], "c");
}

#[tokio::test]
async fn a_workflow_is_checked_when_the_team_is_saved() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let (status, body) = make_workflow_team(
        &app,
        json!({
            "nodes": [workflow_node("a", agent, &[]), workflow_node("b", agent, &[])],
            "edges": [workflow_edge("start", "a", "always", None)],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("can never run"), "{body}");

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "No graph", "mode": "workflow" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // An agent the caller cannot see is refused like in a pipeline.
    let (status, body) = make_workflow_team(
        &app,
        json!({
            "nodes": [workflow_node("a", Uuid::now_v7(), &[])],
            "edges": [workflow_edge("start", "a", "always", None)],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("unknown agent"), "{body}");
}

/// A workflow run without steps is work for the background loop, so the loop and the
/// request that created the run can both try to start it. Whoever is second must find
/// the first one's steps instead of creating them again.
#[tokio::test]
async fn a_workflow_run_is_started_once_by_whoever_gets_there_first() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let (_, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [workflow_node("a", agent, &[]), workflow_node("b", agent, &[])],
            "edges": [
                workflow_edge("start", "a", "always", None),
                workflow_edge("start", "b", "always", None),
            ],
        }),
    )
    .await;
    let team_id: Uuid = team["id"].as_str().unwrap().parse().unwrap();
    // A run row as `create_run` leaves it just before it starts the first steps.
    let stored = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    let run = app
        .store
        .create_team_run(
            app.org_id,
            team_id,
            &json!({ "task": "go", "instructions": "", "payload": {}, "definition": stored.definition }),
            None,
        )
        .await
        .unwrap();
    let results = advance_concurrently(&app.state, &run, 4).await;
    assert!(results.iter().all(|result| result.is_ok()), "{results:?}");
    assert_eq!(workflow_trace(&app, run.id).await, ["a#1", "b#1"]);
    // Planning again changes nothing while both steps work.
    orbit_api::team_runs::advance(&app.state, run.clone())
        .await
        .unwrap();
    assert_eq!(app.store.list_team_steps(run.id).await.unwrap().len(), 2);
    let executions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM executions WHERE team_run_id = $1")
            .bind(run.id)
            .fetch_one(&raw_pool().await)
            .await
            .unwrap();
    assert_eq!(executions, 2);
}

// ---------------------------------------------------------------------------
// #441: audit log paging and area filter; decided approvals listed on their own
// ---------------------------------------------------------------------------

#[tokio::test]
async fn audit_log_pages_and_filters_by_area() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for index in 0..4 {
        for action in ["agent.updated", "agent_x.updated", "team_run.started"] {
            app.store
                .append_audit_log(
                    app.org_id,
                    "user",
                    None,
                    Some("audit@test.local"),
                    action,
                    Some("agent"),
                    Some(Uuid::new_v4()),
                    json!({ "name": format!("item {index}") }),
                    Some("req-441"),
                    None,
                )
                .await
                .unwrap();
        }
    }

    // Area matches the family before the first dot only: not `agent_x`, not `team_run`.
    let (status, body) = send(&app.router, get("/api/v1/audit-logs?area=agent&limit=3")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let first = body["items"].as_array().unwrap();
    assert_eq!(first.len(), 3);
    assert!(first.iter().all(|item| item["action"] == "agent.updated"));
    let cursor = body["nextCursor"]
        .as_str()
        .expect("a next page")
        .to_string();

    let (status, body) = send(
        &app.router,
        get(&format!(
            "/api/v1/audit-logs?area=agent&limit=3&before_id={cursor}"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second = body["items"].as_array().unwrap();
    assert_eq!(second.len(), 1, "{body}");
    assert_eq!(second[0]["action"], "agent.updated");
    assert!(body["nextCursor"].is_null(), "{body}");
    assert!(second[0]["id"].as_i64().unwrap() < cursor.parse::<i64>().unwrap());

    let (status, body) = send(&app.router, get("/api/v1/audit-logs?area=team_run")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 4);

    let (status, body) = send(&app.router, get("/api/v1/audit-logs?area=agent.%25")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

fn delete_req(path: &str) -> Request<Body> {
    Request::builder()
        .method("DELETE")
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

fn used_by(body: &Value) -> Vec<String> {
    body["error"]["details"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|detail| detail["path"] == "usedBy")
        .filter_map(|detail| detail["message"].as_str().map(str::to_owned))
        .collect()
}

fn post_with_headers(path: &str, body: Value, headers: &[(&str, &str)]) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

/// #425: a team-run start with an idempotency key is safe to retry. The repeat returns
/// the first run (200), a key used for another team is a 409, and the body field works
/// like the header.
#[tokio::test]
async fn team_run_start_is_idempotent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let other_team = make_team(&app, vec![app.agent_id], json!({})).await;
    let path = format!("/api/v1/agent-teams/{team_id}/runs");

    let (status, first) = send(
        &app.router,
        post_with_headers(
            &path,
            json!({ "task": "once" }),
            &[("idempotency-key", "mcp-k1")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(first["run"]["idempotencyKey"], "mcp-k1");

    let (status, again) = send(
        &app.router,
        post_with_headers(
            &path,
            json!({ "task": "once" }),
            &[("idempotency-key", "mcp-k1")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["run"]["id"], first["run"]["id"]);
    assert!(!again["steps"].as_array().unwrap().is_empty());

    let (rows, _, _) = app
        .store
        .list_team_runs(app.org_id, None, Some(team_id), None, None, 50, None)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "the retry must not start a second run");

    let (status, body) = send(
        &app.router,
        post_with_headers(
            &format!("/api/v1/agent-teams/{other_team}/runs"),
            json!({ "task": "once" }),
            &[("idempotency-key", "mcp-k1")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let (status, by_body) = send(
        &app.router,
        post(&path, json!({ "task": "two", "idempotencyKey": "mcp-k2" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{by_body}");
    let (status, replay) = send(
        &app.router,
        post(&path, json!({ "task": "two", "idempotencyKey": "mcp-k2" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["run"]["id"], by_body["run"]["id"]);

    // Without a key every start is a new run, as before.
    let (status, plain) = send(&app.router, post(&path, json!({ "task": "three" }))).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(plain["run"].get("idempotencyKey").is_none());
}

/// The Agents list filters on the server (search terms, team, visibility, attention),
/// counts per status under the other filters, and reports what each agent is doing.
#[tokio::test]
async fn agent_list_filters_counts_and_activity() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app
        .store
        .list_users(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == "owner")
        .unwrap();
    let failing = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let waiting = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let quiet = create_demo_agent(&app.store, app.org_id, owner.id).await;
    for (id, name, description) in [
        (failing, "Failing nightly", "Ships 100% of builds"),
        (waiting, "Waiting deployer", "Needs a person"),
        (quiet, "Quiet reporter", "Writes the weekly report"),
    ] {
        app.store
            .update_agent_metadata(app.org_id, id, Some(name), Some(description), None)
            .await
            .unwrap();
    }
    let set_status = |id: Uuid, status: &'static str| {
        let pool = app.store.pool().clone();
        async move {
            sqlx::query(
                "UPDATE executions SET status = $2, finished_at = CASE WHEN $2 IN ('failed', 'succeeded') THEN now() END WHERE id = $1",
            )
            .bind(id)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let run = new_execution(&app, failing).await;
    set_status(run, "failed").await;
    let run = new_execution(&app, waiting).await;
    set_status(run, "awaiting_approval").await;
    // The quiet agent's latest run failed, but it was archived: the run before it counts.
    let run = new_execution(&app, quiet).await;
    set_status(run, "succeeded").await;
    let run = new_execution(&app, quiet).await;
    set_status(run, "failed").await;
    sqlx::query("UPDATE executions SET archived_at = now() WHERE id = $1")
        .bind(run)
        .execute(app.store.pool())
        .await
        .unwrap();

    let ids = |body: &Value| -> Vec<Uuid> {
        let mut ids: Vec<Uuid> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().parse().unwrap())
            .collect();
        ids.sort();
        ids
    };
    let sorted = |mut ids: Vec<Uuid>| {
        ids.sort();
        ids
    };

    let (status, body) = send(&app.router, get("/api/v1/agents?attention=true")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), sorted(vec![failing, waiting]));

    let (status, body) = send(&app.router, get("/api/v1/agents?limit=100")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let item = |id: Uuid| {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == json!(id.to_string()))
            .unwrap()
            .clone()
    };
    let failing_item = item(failing);
    assert_eq!(failing_item["activity"]["lastRun"]["status"], "failed");
    assert_eq!(failing_item["activity"]["needsAttention"], true);
    // Active with an enabled schedule.
    assert!(failing_item["activity"]["nextTriggerAt"].is_string());
    let waiting_item = item(waiting);
    assert_eq!(waiting_item["activity"]["awaitingApproval"], 1);
    assert_eq!(waiting_item["activity"]["needsAttention"], true);
    let quiet_item = item(quiet);
    assert_eq!(quiet_item["activity"]["lastRun"]["status"], "succeeded");
    assert_eq!(quiet_item["activity"]["needsAttention"], false);

    let (status, counts) = send(&app.router, get("/api/v1/agents/counts")).await;
    assert_eq!(status, StatusCode::OK, "{counts}");
    assert_eq!(counts["attention"], 2);
    assert!(counts["active"].as_i64().unwrap() >= 3);
    let (_, narrowed) = send(&app.router, get("/api/v1/agents/counts?q=nightly")).await;
    assert_eq!(narrowed["active"], 1);
    assert_eq!(narrowed["attention"], 1);

    // Every word must match the name, description, slug or harness; `%` is literal.
    let (_, body) = send(&app.router, get("/api/v1/agents?q=nightly%20mock")).await;
    assert_eq!(ids(&body), vec![failing]);
    let (_, body) = send(&app.router, get("/api/v1/agents?q=%25")).await;
    assert_eq!(ids(&body), vec![failing]);
    // New agents get the organization's default team; clear it on one.
    let team: Uuid = sqlx::query_scalar("SELECT owner_team_id FROM agents WHERE id = $1")
        .bind(failing)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET owner_team_id = NULL WHERE id = $1")
        .bind(quiet)
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, body) = send(&app.router, get("/api/v1/agents?team=none")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![quiet]);
    let (_, body) = send(
        &app.router,
        get(&format!("/api/v1/agents?team={team}&q=nightly")),
    )
    .await;
    assert_eq!(ids(&body), vec![failing]);
    let (_, body) = send(
        &app.router,
        get("/api/v1/agents?visibility=private&q=nightly"),
    )
    .await;
    assert!(ids(&body).is_empty());

    // A paused agent's schedules are skipped, so it has no next trigger.
    app.store
        .set_agent_status(app.org_id, quiet, orbit_domain::AgentStatus::Paused)
        .await
        .unwrap();
    let (_, body) = send(&app.router, get("/api/v1/agents?status=paused")).await;
    assert_eq!(ids(&body), vec![quiet]);
    assert!(body["items"][0]["activity"]["nextTriggerAt"].is_null());

    for path in [
        "/api/v1/agents?team=someone",
        "/api/v1/agents?visibility=public",
        "/api/v1/agents/counts?team=someone",
    ] {
        let (status, body) = send(&app.router, get(path)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(body["error"]["code"], "bad_request", "{body}");
    }
}

/// E14: the team request refuses unknown fields. Posting the GET shape (fields nested
/// under `spec`) names the stray field instead of "at least one step is required"; a
/// PATCH with an unknown field is refused too.
#[tokio::test]
async fn team_requests_refuse_unknown_fields() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "GET shape", "spec": { "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }] } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let message = body["error"]["details"][0]["message"].as_str().unwrap();
    assert!(message.contains("unknown field `spec`"), "{body}");

    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Known fields", "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team_id = team["id"].as_str().unwrap();
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team_id}"),
            json!({ "stepz": [] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team_id}"),
            json!({ "description": "still patchable" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["description"], "still patchable");
}

/// E16 + S-D29: a team's runs are listed under the team, steps carry the agent name, and
/// a run accepts `harness` like an agent execution (`harnessOverride` stays an alias).
#[tokio::test]
async fn team_runs_are_listed_per_team_and_accept_harness() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (_, agent) = send(
        &app.router,
        get(&format!("/api/v1/agents/{}", app.agent_id)),
    )
    .await;
    let agent_name = agent["name"].as_str().unwrap().to_string();
    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Listed runs", "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team_id = team["id"].as_str().unwrap();

    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "bad harness", "harness": "nope" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "harness");

    let (status, detail) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "listed", "harness": "mock" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{detail}");
    assert_eq!(detail["steps"][0]["agentName"], agent_name.as_str());
    let run_id = detail["run"]["id"].as_str().unwrap();

    let (status, page) = send(
        &app.router,
        get(&format!("/api/v1/agent-teams/{team_id}/runs")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let ids: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&run_id), "{page}");
    assert!(page["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|run| run["teamId"] == team_id));
    let (_, same) = send(
        &app.router,
        get(&format!("/api/v1/team-runs?teamId={team_id}")),
    )
    .await;
    assert_eq!(same["total"], page["total"]);

    let (status, _) = send(
        &app.router,
        get(&format!("/api/v1/agent-teams/{}/runs", Uuid::now_v7())),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, run) = send(&app.router, get(&format!("/api/v1/team-runs/{run_id}"))).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["steps"][0]["agentName"], agent_name.as_str());
}

/// S-D31: the default harness and trigger harnesses must be available and enabled (the
/// rule the execution preflight applies).
#[tokio::test]
async fn default_and_trigger_harnesses_must_be_runnable() {
    let Some(app) = test_app(true).await else {
        return;
    };
    app.store
        .upsert_harness_descriptor(
            &HarnessRegistry::builtin()
                .descriptors()
                .into_iter()
                .find(|d| d.kind == orbit_domain::HarnessKind::Generic)
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        put(
            "/api/v1/settings/harness",
            json!({ "defaultHarness": "generic" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "defaultHarness");
    let (status, body) = send(
        &app.router,
        put(
            "/api/v1/settings/harness",
            json!({ "defaultHarness": "nope" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"][0]["message"]
        .as_str()
        .unwrap()
        .contains("unknown harness 'nope'"));

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/triggers",
            json!({ "agentId": app.agent_id, "kind": "manual", "harness": "generic",
                    "config": {} }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "harness");
}

/// U48: harness health comes from live worker heartbeats.
#[tokio::test]
async fn harness_health_follows_live_workers() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let health = |body: &Value, kind: &str| {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|harness| harness["kind"] == kind)
            .map(|harness| harness["health"].clone())
            .expect("harness listed")
    };
    let (status, body) = send(&app.router, get("/api/v1/harnesses")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(health(&body, "mock")["status"], "no_workers", "{body}");
    assert!(!body.to_string().contains("Phase 1"));

    let token = worker_token(&app.store, app.org_id, "health").await;
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/heartbeat",
            &token,
            Some(json!({ "workerId": format!("health-{}", Uuid::now_v7()),
                         "harnesses": ["mock"], "target": "docker" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = send(&app.router, get("/api/v1/harnesses")).await;
    let mock = health(&body, "mock");
    assert_eq!(mock["status"], "healthy", "{body}");
    assert!(mock["reportedAt"].is_string());
}

/// Agents no longer carry a harness, so a native team is judged by its own harness.
#[tokio::test]
async fn native_teams_are_judged_by_the_team_harness() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Native on Pi", "mode": "native", "harness": "pi",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "harness", "{body}");

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Native on OpenCode", "mode": "native", "harness": "opencode",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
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

async fn interrupted_source_claims(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = fixture.team(&app, connection, false).await;
    let team = store.get_agent_team(org, team_id).await.unwrap();

    // Window A: the process stops after the item is stored and before the label write.
    fixture.issue(1, &["ready", "keep"]);
    fixture.interrupt_claim(&app, &team, connection, 1).await;
    let item = store.list_team_queue(org, team_id, 10, None).await.unwrap();
    assert_eq!(item.len(), 1, "the stored item survives the interruption");
    assert!(
        store
            .claim_team_queue_item(org, item[0].id)
            .await
            .unwrap()
            .is_none(),
        "window A: an item whose source claim never happened must not start"
    );

    // Window B: GitHub applies the label write and the answer is lost.
    fixture.issue(2, &["ready", "keep"]);
    fixture.lose_answer_for(2);
    orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone())
        .await
        .unwrap();
    assert_eq!(fixture.labels(2), ["agent-in-progress", "keep"]);
    let items = store.list_team_queue(org, team_id, 10, None).await.unwrap();
    let keys: Vec<&str> = items
        .iter()
        .map(|item| item.external_key.as_str())
        .collect();
    assert_eq!(
        keys,
        ["acme/app#1", "acme/app#2"],
        "window B: the issue was claimed at the source, so its item must not be discarded"
    );
    // That same poll settled window A first: the issue still had its source label, so
    // the claim was written, from the labels read at that moment.
    assert_eq!(fixture.labels(1), ["agent-in-progress", "keep"]);
    assert_eq!(fixture.writes(), [1, 2]);
    // Each claim is one request to the issue itself. GitLab changes labels by name, so
    // no other label on the issue can be overwritten.
    let claim_writes = fixture.write_requests();
    if provider == "github" {
        // The claim label is added, then the ready label removed: two requests that
        // name one label each, never the list.
        let seen: Vec<(String, String, Value)> = claim_writes.clone();
        let expected: Vec<(String, String, Value)> = [1, 2]
            .into_iter()
            .flat_map(|number| {
                let labels = format!("/repos/acme/app/issues/{number}/labels");
                [
                    (
                        "POST".to_string(),
                        labels.clone(),
                        json!({"labels": ["agent-in-progress"]}),
                    ),
                    ("DELETE".to_string(), format!("{labels}/ready"), Value::Null),
                ]
            })
            .collect();
        assert_eq!(seen, expected);
    } else {
        assert_eq!(claim_writes.len(), 2);
    }
    if provider == "gitlab" {
        for (number, (method, path, body)) in [1, 2].into_iter().zip(&claim_writes) {
            assert_eq!(
                (method.as_str(), path.as_str()),
                (
                    "PUT",
                    format!("/projects/acme%2Fapp/issues/{number}").as_str()
                )
            );
            assert_eq!(
                body,
                &json!({"add_labels": "agent-in-progress", "remove_labels": "ready"})
            );
        }
    }
    assert_eq!(items[0].claim_state.as_deref(), Some("claimed"));
    // Window B's item waits: not startable by hand or by auto-run, and the operator
    // sees why.
    let lost = &items[1];
    assert_eq!(
        (
            lost.claim_state.as_deref(),
            lost.claim_attempts,
            lost.status.as_str()
        ),
        (Some("claiming"), 1, "pending")
    );
    assert!(lost.claim_error.as_deref().unwrap().contains("502"));
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/queue/{}/run", lost.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("claim at the work source is not confirmed"));
    let startable: Vec<String> = store
        .list_pending_team_queue(org, team_id, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.external_key)
        .collect();
    assert_eq!(startable, ["acme/app#1"]);
    let poll_error = store
        .get_agent_team(org, team_id)
        .await
        .unwrap()
        .last_poll_error
        .unwrap();
    assert!(
        poll_error.contains("acme/app#2 is not confirmed"),
        "{poll_error}"
    );

    // Not due yet: a poll reads the listing and nothing else.
    let reads = fixture.reads();
    orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone())
        .await
        .unwrap();
    assert_eq!(fixture.reads(), reads + 1);
    // Once due, one read of the issue confirms the claim. No second label write.
    fixture.make_claims_due(team_id).await;
    orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone())
        .await
        .unwrap();
    assert_eq!(fixture.reads(), reads + 3);
    assert_eq!(fixture.writes(), [1, 2]);
    let items = store.list_team_queue(org, team_id, 10, None).await.unwrap();
    assert_eq!(items.len(), 2);
    for item in &items {
        assert_eq!(item.claim_state.as_deref(), Some("claimed"));
        assert!(store
            .claim_team_queue_item(org, item.id)
            .await
            .unwrap()
            .is_some());
    }
    // Ordinary manual work has no source claim and starts as before.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/queue"),
            json!({ "items": [{ "externalKey": "manual-1", "payload": { "task": "by hand" } }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body[0]["claimState"].is_null(), "{body}");
    let manual = Uuid::parse_str(body[0]["id"].as_str().unwrap()).unwrap();
    assert!(store
        .claim_team_queue_item(org, manual)
        .await
        .unwrap()
        .is_some());
}

async fn unconfirmed_source_claims(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = fixture.team(&app, connection, false).await;
    let team = store.get_agent_team(org, team_id).await.unwrap();
    let poll = || orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone());
    let item = |number: u64| {
        let store = store.clone();
        async move {
            store
                .list_team_queue(org, team_id, 50, None)
                .await
                .unwrap()
                .into_iter()
                .find(|item| item.external_key == format!("acme/app#{number}"))
        }
    };
    let decide = |id: Uuid, action: &'static str| {
        send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{team_id}/queue/{id}/claim"),
                json!({ "action": action }),
            ),
        )
    };

    // The ready label disappeared and no claim label is there: nobody can tell from
    // the source whose issue it is. The item is kept, blocked and shown.
    fixture.issue(3, &["keep"]);
    fixture.interrupt_claim(&app, &team, connection, 3).await;
    // Closed in the meantime.
    fixture.issue(4, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 4).await;
    fixture.close(4);
    poll().await.unwrap();
    let (three, four) = (item(3).await.unwrap(), item(4).await.unwrap());
    assert_eq!(three.claim_state.as_deref(), Some("ambiguous"));
    assert!(three
        .claim_error
        .as_deref()
        .unwrap()
        .contains("neither the source labels"));
    assert_eq!(four.claim_state.as_deref(), Some("ambiguous"));
    assert!(four.claim_error.as_deref().unwrap().contains("closed"));
    assert_eq!(
        fixture.writes(),
        Vec::<u64>::new(),
        "nothing is written on a guess"
    );
    let note = store
        .get_agent_team(org, team_id)
        .await
        .unwrap()
        .last_poll_error
        .unwrap();
    assert!(
        note.contains("2 queue item(s)") && note.contains("Recheck, confirm or cancel"),
        "{note}"
    );
    assert!(store
        .claim_team_queue_item(org, three.id)
        .await
        .unwrap()
        .is_none());
    // The operator confirms one and cancels the other. Neither is discarded silently.
    let (status, body) = decide(three.id, "confirm").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["claimState"], "claimed");
    assert_eq!(decide(three.id, "confirm").await.0, StatusCode::CONFLICT);
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/queue/{}/cancel", four.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(decide(four.id, "recheck").await.0, StatusCode::CONFLICT);
    assert!(store
        .claim_team_queue_item(org, three.id)
        .await
        .unwrap()
        .is_some());

    // Provider errors: one read per due check, with a growing wait, then the operator.
    fixture.issue(5, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 5).await;
    fixture.fail_reads(Some(503));
    let mut waits = Vec::new();
    for attempt in 1..=4 {
        let reads = fixture.reads();
        // The listing fails as well, so the poll reports an error; the claim check ran.
        let _ = poll().await;
        assert_eq!(
            fixture.reads(),
            reads + 2,
            "one issue read and one listing read"
        );
        let five = item(5).await.unwrap();
        assert_eq!(
            (five.claim_state.as_deref(), five.claim_attempts),
            (Some("claiming"), attempt)
        );
        waits.push((five.claim_next_at.unwrap() - chrono::Utc::now()).num_seconds() as f64 / 60.0);
        // Not due: the next poll does not read the issue.
        let _ = poll().await;
        assert_eq!(fixture.reads(), reads + 3);
        fixture.make_claims_due(team_id).await;
    }
    for (wait, expected) in waits.iter().zip([1.0, 5.0, 30.0, 120.0]) {
        assert!((wait - expected).abs() < 0.2, "{waits:?}");
    }
    let _ = poll().await;
    let five = item(5).await.unwrap();
    assert_eq!(
        (five.claim_state.as_deref(), five.claim_attempts),
        (Some("ambiguous"), 5)
    );
    assert!(five
        .claim_error
        .as_deref()
        .unwrap()
        .contains("could not read the issue"));
    // Ambiguous items are not checked again on their own.
    let reads = fixture.reads();
    let _ = poll().await;
    assert_eq!(fixture.reads(), reads + 1);
    // The operator asks for a recheck once the provider is back: the claim is written.
    fixture.fail_reads(None);
    let (status, body) = decide(five.id, "recheck").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["claimState"].as_str(), body["claimAttempts"].as_i64()),
        (Some("claiming"), Some(0))
    );
    poll().await.unwrap();
    assert_eq!(
        item(5).await.unwrap().claim_state.as_deref(),
        Some("claimed")
    );
    assert_eq!(fixture.labels(5), ["agent-in-progress"]);

    // A refusal proves nothing changed at the source: the item is withdrawn, the poll
    // does not try again, and the next poll starts over.
    fixture.issue(6, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 6).await;
    fixture.refuse_writes(Some(403));
    let writes = fixture.writes().len();
    poll().await.unwrap();
    assert!(item(6).await.is_none());
    assert_eq!(
        fixture.writes().len(),
        writes + 1,
        "one refused write in this poll"
    );
    assert_eq!(fixture.labels(6), ["ready"], "the issue is still offered");
    fixture.refuse_writes(None);
    poll().await.unwrap();
    assert_eq!(
        item(6).await.unwrap().claim_state.as_deref(),
        Some("claimed")
    );

    // Source switched off, or its connection gone: nothing is read or written, the
    // open claim stays blocked and visible, and it settles after the source is back.
    fixture.issue(7, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 7).await;
    let seven = item(7).await.unwrap();
    let definition = store.get_agent_team(org, team_id).await.unwrap().definition;
    let (reads, writes) = (fixture.reads(), fixture.writes().len());
    for (path, value) in [
        ("{workSource,enabled}", json!(false)),
        ("{workSource,connectionId}", json!(Uuid::now_v7())),
    ] {
        sqlx::query(
            "UPDATE agent_teams SET definition = jsonb_set($2, $3::text[], $4) WHERE id = $1",
        )
        .bind(team_id)
        .bind(&definition)
        .bind(path)
        .bind(&value)
        .execute(&pool)
        .await
        .unwrap();
        let changed = store.get_agent_team(org, team_id).await.unwrap();
        let _ = orbit_api::dispatcher::dispatch_team_now(&app.state, changed).await;
        assert_eq!((fixture.reads(), fixture.writes().len()), (reads, writes));
        assert_eq!(
            item(7).await.unwrap().claim_state.as_deref(),
            Some("claiming")
        );
        assert!(store
            .claim_team_queue_item(org, seven.id)
            .await
            .unwrap()
            .is_none());
    }
    sqlx::query("UPDATE agent_teams SET definition = $2 WHERE id = $1")
        .bind(team_id)
        .bind(&definition)
        .execute(&pool)
        .await
        .unwrap();
    // The source is repointed to another working connection: a claim made with the
    // first one is not settled with the second credential.
    let elsewhere = fixture.connection(&app).await;
    sqlx::query("UPDATE agent_teams SET definition = jsonb_set($2, '{workSource,connectionId}', $3) WHERE id = $1")
        .bind(team_id)
        .bind(&definition)
        .bind(json!(elsewhere))
        .execute(&pool)
        .await
        .unwrap();
    let repointed = store.get_agent_team(org, team_id).await.unwrap();
    orbit_api::dispatcher::dispatch_team_now(&app.state, repointed)
        .await
        .unwrap();
    let seven = item(7).await.unwrap();
    assert_eq!(seven.claim_state.as_deref(), Some("ambiguous"));
    assert!(seven
        .claim_error
        .as_deref()
        .unwrap()
        .contains("another connection"));
    assert_eq!(
        fixture.labels(7),
        ["ready"],
        "nothing was written with the other credential"
    );
    sqlx::query("UPDATE agent_teams SET definition = $2 WHERE id = $1")
        .bind(team_id)
        .bind(&definition)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(decide(seven.id, "recheck").await.0, StatusCode::OK);
    // A fresh state from the database alone, as after a restart: no event is needed.
    let restarted = app.state.clone();
    orbit_api::dispatcher::dispatch_team_now(&restarted, team.clone())
        .await
        .unwrap();
    assert_eq!(
        item(7).await.unwrap().claim_state.as_deref(),
        Some("claimed")
    );
}

async fn competing_pollers(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let first = fixture.team(&app, connection, false).await;
    let second = fixture.team(&app, connection, false).await;
    for number in 10..=13 {
        fixture.issue(number, &["ready"]);
    }
    let team = |id: Uuid| {
        let store = store.clone();
        async move { store.get_agent_team(org, id).await.unwrap() }
    };
    let poll = |team: orbit_store::models::AgentTeam| {
        orbit_api::dispatcher::dispatch_team_now(&app.state, team)
    };
    // Two replicas poll the first team while a third polls the second team.
    let (a, b, c) = tokio::join!(
        poll(team(first).await),
        poll(team(first).await),
        poll(team(second).await)
    );
    for result in [a, b, c] {
        result.unwrap();
    }
    let keys = |id: Uuid| {
        let store = store.clone();
        async move {
            store
                .list_team_queue(org, id, 50, None)
                .await
                .unwrap()
                .into_iter()
                .map(|item| {
                    assert_eq!(item.claim_state.as_deref(), Some("claimed"));
                    item.external_key
                })
                .collect::<Vec<_>>()
        }
    };
    let (mine, theirs) = (keys(first).await, keys(second).await);
    let mut all: Vec<String> = mine.iter().chain(&theirs).cloned().collect();
    all.sort();
    assert_eq!(
        all,
        ["acme/app#10", "acme/app#11", "acme/app#12", "acme/app#13"],
        "every issue has exactly one owner: {mine:?} {theirs:?}"
    );
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [10, 11, 12, 13], "one label write per issue");

    // Someone puts the ready label back on an issue a team still holds. The other
    // team does not take it over, and writes nothing.
    let (owner, other, held) = if mine.is_empty() {
        (second, first, theirs[0].clone())
    } else {
        (first, second, mine[0].clone())
    };
    let number: u64 = held.rsplit('#').next().unwrap().parse().unwrap();
    fixture.issue(number, &["ready", "agent-in-progress"]);
    poll(team(other).await).await.unwrap();
    assert!(!keys(other).await.contains(&held));
    assert_eq!(fixture.writes().len(), 4);
    // Once the owner gives the item up, the issue is free for the other team.
    let item = store
        .list_team_queue(org, owner, 50, None)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.external_key == held)
        .unwrap();
    // Cancelling gives the claim up at the source: the claim label goes, by name, and
    // nothing else on the issue changes (#700).
    let (status, cancelled) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{owner}/queue/{}/cancel", item.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    assert_eq!(fixture.labels(number), ["ready"]);
    assert_eq!(
        fixture.state.lock().unwrap().removals.last().cloned(),
        Some((number, "agent-in-progress".to_string()))
    );
    assert_eq!(fixture.writes().len(), 4);
    poll(team(other).await).await.unwrap();
    assert!(keys(other).await.contains(&held));
    assert_eq!(fixture.writes().len(), 5);
    // The former owner cannot revive its item while the other team holds the issue.
    for action in ["requeue", "retry"] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{owner}/queue/{}/{action}", item.id),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("another team now holds this issue"));
    }
    let item = store.get_team_queue_item(org, item.id).await.unwrap();
    assert_eq!(item.status, "cancelled");
}

/// A code host fixture for claim tests that speaks the GitHub or the GitLab issue API:
/// issues with labels, a counted label write that can lose its answer or refuse, and a
/// counted issue read. Every request is recorded, so a scenario can state its bounds.
#[derive(Clone)]
struct ClaimFixture {
    provider: &'static str,
    state: Arc<std::sync::Mutex<ClaimFixtureState>>,
    addr: Arc<std::sync::OnceLock<std::net::SocketAddr>>,
}

#[derive(Default)]
struct ClaimFixtureState {
    issues: std::collections::BTreeMap<u64, (Vec<String>, bool)>,
    /// Apply the next label write to this issue, then answer 502.
    lose_answer: Option<u64>,
    /// Answer label writes with this status without applying them.
    refuse_writes: Option<u16>,
    /// Answer every read (list and issue) with this status.
    fail_reads: Option<u16>,
    /// Hold every listing answer back this long.
    listing_delay: Option<std::time::Duration>,
    /// One entry per claim or outcome write that adds labels: GitLab's `PUT`, and on
    /// GitHub the `POST` to the issue's labels. Removals on GitHub are in `removals`.
    writes: Vec<u64>,
    /// Issue and label of every request that only removes: GitHub's `DELETE` of a
    /// label, and a GitLab `PUT` without `add_labels`.
    removals: Vec<(u64, String)>,
    /// GitHub only: apply the next `POST` of labels to this issue, then answer 502.
    lose_add_answer: Option<u64>,
    /// GitHub only: answer the removal of a label with this status without applying it.
    refuse_removals: Option<u16>,
    /// Somebody else's edit: this label is added to the issue just before the next
    /// write to it is applied (#700).
    edit_before_write: Option<(u64, String)>,
    /// The stable id of the repository or project. 4242 unless a test changes it.
    repository_id: Option<u64>,
    /// GitLab only: issues are returned without the address the instance knows them
    /// under (#700).
    hide_web_url: bool,
    /// GitHub only: answer the read of the repository with this status.
    fail_repository: Option<u16>,
    repository_reads: usize,
    /// Issue and credential of every label write, in order.
    write_tokens: Vec<(u64, String)>,
    reads: usize,
    /// Method, raw path, query and body of every request, in order.
    requests: Vec<(String, String, String, String)>,
}

impl ClaimFixture {
    /// The one repository (GitHub) or project (GitLab) the fixture serves.
    const TARGET: &'static str = "acme/app";

    fn listing_path(provider: &str) -> &'static str {
        match provider {
            "gitlab" => "/projects/acme%2Fapp/issues",
            _ => "/repos/acme/app/issues",
        }
    }

    async fn start(provider: &'static str) -> Self {
        let fixture = Self {
            provider,
            state: Arc::default(),
            addr: Arc::default(),
        };
        let shared = fixture.state.clone();
        let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let shared = shared.clone();
            async move {
                let gitlab = provider == "gitlab";
                let method = request.method().clone();
                let path = request.uri().path().to_string();
                let query = request.uri().query().unwrap_or_default().to_string();
                let credential = request
                    .headers()
                    .get(if gitlab { "private-token" } else { "authorization" })
                    .and_then(|value| value.to_str().ok())
                    .map(|value| value.trim_start_matches("Bearer ").to_string())
                    .unwrap_or_default();
                let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                    .await
                    .unwrap_or_default();
                let listing = Self::listing_path(provider);
                let delay = {
                    let mut state = shared.lock().unwrap();
                    state.requests.push((
                        method.to_string(),
                        path.clone(),
                        query.clone(),
                        String::from_utf8_lossy(&body).into_owned(),
                    ));
                    state.listing_delay.filter(|_| path == listing)
                };
                if let Some(delay) = delay {
                    tokio::time::sleep(delay).await;
                }
                let mut state = shared.lock().unwrap();
                let repository_id = state.repository_id.unwrap_or(4242);
                let hide_web_url = state.hide_web_url;
                // GitHub: the repository itself, read once per poll that claims (#700).
                if !gitlab && method == axum::http::Method::GET && path == "/repos/acme/app" {
                    state.repository_reads += 1;
                    if let Some(status) = state.fail_repository {
                        return (
                            StatusCode::from_u16(status).unwrap(),
                            axum::Json(json!({"message": "unavailable"})),
                        );
                    }
                    return (
                        StatusCode::OK,
                        axum::Json(json!({"id": repository_id, "full_name": Self::TARGET})),
                    );
                }
                let record = |number: u64, labels: &[String], closed: bool| {
                    if gitlab {
                        json!({"iid": number, "id": 9000 + number, "title": format!("t{number}"),
                            "project_id": repository_id,
                            "state": if closed { "closed" } else { "opened" },
                            "web_url": if hide_web_url { Value::Null } else { json!(format!("https://example.test/{number}")) },
                            "references": {"full": format!("{}#{number}", Self::TARGET)},
                            "labels": labels})
                    } else {
                        json!({"number": number, "title": format!("t{number}"),
                            "state": if closed { "closed" } else { "open" },
                            "html_url": format!("https://example.test/{number}"),
                            "labels": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()})
                    }
                };
                // Anything but the listing and one issue is a request the dispatcher
                // must not make.
                let number = path
                    .strip_prefix(listing)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .and_then(|number| number.parse::<u64>().ok());
                if method == axum::http::Method::GET {
                    state.reads += 1;
                    if let Some(status) = state.fail_reads {
                        return (
                            StatusCode::from_u16(status).unwrap(),
                            axum::Json(json!({"message": "unavailable"})),
                        );
                    }
                    if path == listing {
                        if gitlab {
                            for expected in [
                                "state=opened",
                                "order_by=created_at",
                                "sort=asc",
                                "per_page=50",
                                "labels=ready",
                            ] {
                                assert!(query.split('&').any(|pair| pair == expected), "{query}");
                            }
                        }
                        let listed: Vec<Value> = state
                            .issues
                            .iter()
                            .filter(|(_, (labels, closed))| {
                                !closed && labels.iter().any(|l| l == "ready")
                            })
                            .map(|(number, (labels, closed))| record(*number, labels, *closed))
                            .collect();
                        return (StatusCode::OK, axum::Json(json!(listed)));
                    }
                    let Some(number) = number else {
                        return (
                            StatusCode::NOT_FOUND,
                            axum::Json(json!({"message": format!("the fixture has no {path}")})),
                        );
                    };
                    let (labels, closed) = state.issues[&number].clone();
                    return (StatusCode::OK, axum::Json(record(number, &labels, closed)));
                }
                // Label writes. GitLab: one `PUT` with names to add and to remove.
                // GitHub: `POST …/labels` adds, `DELETE …/labels/{name}` removes one;
                // the whole list is never written (`PATCH` is not served).
                let rest = path
                    .strip_prefix(listing)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .unwrap_or_default()
                    .to_string();
                let mut parts = rest.splitn(3, '/');
                let number = parts.next().and_then(|n| n.parse::<u64>().ok());
                let (labels_path, label) = (parts.next() == Some("labels"), parts.next());
                let kind = match (gitlab, method.as_str(), labels_path, label) {
                    (true, "PUT", false, None) => Some("put"),
                    (false, "POST", true, None) => Some("add"),
                    (false, "DELETE", true, Some(_)) => Some("remove"),
                    _ => None,
                };
                let (Some(number), Some(kind)) = (number, kind) else {
                    return (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({"message": format!("the fixture has no {method} {path}")})),
                    );
                };
                let label = label.map(|l| l.replace("%20", " ").replace("%3A", ":"));
                state.write_tokens.push((number, credential));
                let only_removes = kind == "put"
                    && serde_json::from_slice::<Value>(&body)
                        .is_ok_and(|body| body.get("add_labels").is_none());
                if kind == "remove" {
                    state.removals.push((number, label.clone().unwrap()));
                } else if only_removes {
                    let body = serde_json::from_slice::<Value>(&body).unwrap();
                    let labels = body["remove_labels"].as_str().unwrap_or_default();
                    state.removals.push((number, labels.to_string()));
                } else {
                    state.writes.push(number);
                }
                let refused = match kind {
                    "remove" => state.refuse_removals.or(state.refuse_writes),
                    _ => state.refuse_writes,
                };
                if let Some(status) = refused {
                    return (
                        StatusCode::from_u16(status).unwrap(),
                        axum::Json(json!({"message": "refused"})),
                    );
                }
                if let Some((_, extra)) = state
                    .edit_before_write
                    .take_if(|(issue, _)| *issue == number)
                {
                    state.issues.get_mut(&number).unwrap().0.push(extra);
                }
                let body = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                let current = state.issues[&number].0.clone();
                let labels: Vec<String> = match kind {
                    "put" => {
                        // GitLab changes labels by name; the others stay as they are.
                        let list = |field: &str| -> Vec<String> {
                            body[field]
                                .as_str()
                                .unwrap_or_default()
                                .split(',')
                                .filter(|label| !label.is_empty())
                                .map(str::to_string)
                                .collect()
                        };
                        let (add, remove) = (list("add_labels"), list("remove_labels"));
                        let mut labels: Vec<String> = current
                            .iter()
                            .filter(|label| !remove.contains(label) && !add.contains(label))
                            .cloned()
                            .collect();
                        labels.extend(add);
                        labels
                    }
                    "add" => {
                        let mut labels = current;
                        for label in body["labels"].as_array().unwrap() {
                            let label = label.as_str().unwrap().to_string();
                            if !labels.contains(&label) {
                                labels.push(label);
                            }
                        }
                        labels
                    }
                    _ => {
                        let label = label.unwrap();
                        if !current.iter().any(|l| l.eq_ignore_ascii_case(&label)) {
                            return (
                                StatusCode::NOT_FOUND,
                                axum::Json(json!({"message": "Label does not exist"})),
                            );
                        }
                        current
                            .into_iter()
                            .filter(|l| !l.eq_ignore_ascii_case(&label))
                            .collect()
                    }
                };
                state.issues.get_mut(&number).unwrap().0 = labels;
                // The answer that is lost is the last one of a claim: GitLab's `PUT`,
                // and on GitHub the removal that follows the `POST`.
                let lost = match kind {
                    "add" => state.lose_add_answer.take_if(|n| *n == number).is_some(),
                    _ => state.lose_answer.take_if(|n| *n == number).is_some(),
                };
                if lost {
                    return (
                        StatusCode::BAD_GATEWAY,
                        axum::Json(json!({"message": "bad gateway"})),
                    );
                }
                let id = if gitlab { "iid" } else { "number" };
                (StatusCode::OK, axum::Json(json!({ id: number })))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fixture.addr.set(listener.local_addr().unwrap()).unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        fixture
    }

    async fn connection(&self, app: &TestApp) -> Uuid {
        self.connection_for(app, app.org_id, None).await
    }

    /// A connection of `org` to the fixture, with its own credential when one is named.
    async fn connection_for(&self, app: &TestApp, org: Uuid, token: Option<&str>) -> Uuid {
        self.connection_at(app, org, token, "127.0.0.1").await
    }

    /// A connection that reaches this stand-in under another name of the same machine.
    async fn connection_at(
        &self,
        app: &TestApp,
        org: Uuid,
        token: Option<&str>,
        host: &str,
    ) -> Uuid {
        let connector = app
            .store
            .get_connector_by_slug(org, self.provider)
            .await
            .unwrap()
            .unwrap();
        let credential = match token {
            Some(token) => {
                let reference = format!("secret://connection/{}", Uuid::now_v7());
                app.store
                    .put_secret(
                        Some(org),
                        &reference,
                        &orbit_security::SecretValue::new(token),
                        "claims",
                    )
                    .await
                    .unwrap();
                Some(reference)
            }
            None => None,
        };
        app.store
            .create_connection(
                org,
                connector.id,
                &format!("claims-{}", Uuid::now_v7()),
                &json!({ "baseUrl": format!("http://{host}:{}", self.addr.get().unwrap().port()) }),
                &[],
                credential.as_deref(),
                None,
            )
            .await
            .unwrap()
            .id
    }

    /// A team on the fixture's repository that only this test polls: created disabled
    /// and marked as just polled, so another test's global tick leaves it alone.
    async fn team(&self, app: &TestApp, connection: Uuid, auto_run: bool) -> Uuid {
        self.team_in(app, app.org_id, connection, auto_run).await
    }

    async fn team_for(&self, app: &TestApp, org: Uuid, connection: Uuid) -> Uuid {
        self.team_in(app, org, connection, false).await
    }

    async fn team_in(&self, app: &TestApp, org: Uuid, connection: Uuid, auto_run: bool) -> Uuid {
        let target = if self.provider == "gitlab" {
            "project"
        } else {
            "repository"
        };
        let team = app
            .store
            .create_agent_team(
                org,
                "T",
                "",
                &json!({
                    "mode": "pipeline",
                    "instructions": "do the work",
                    "steps": [{ "agentId": app.agent_id }],
                    "workSource": {
                        "provider": self.provider, "enabled": false, "connectionId": connection,
                        target: Self::TARGET, "labels": ["ready"], "maxItems": 5,
                        "pollSeconds": 86400, "autoRun": auto_run
                    }
                }),
                None,
            )
            .await
            .unwrap()
            .id;
        sqlx::query(
            "UPDATE agent_teams SET last_poll_at = now(),
             definition = jsonb_set(definition, '{workSource,enabled}', 'true') WHERE id = $1",
        )
        .bind(team)
        .execute(&raw_pool().await)
        .await
        .unwrap();
        team
    }

    /// The queue key of an issue: the same shape for both code hosts.
    fn key(&self, number: u64) -> String {
        format!("{}#{number}", Self::TARGET)
    }

    fn issue(&self, number: u64, labels: &[&str]) {
        self.state.lock().unwrap().issues.insert(
            number,
            (labels.iter().map(|l| l.to_string()).collect(), false),
        );
    }

    /// The issue's labels, sorted. Both code hosts edit them by name.
    fn labels(&self, number: u64) -> Vec<String> {
        let mut labels = self.state.lock().unwrap().issues[&number].0.clone();
        labels.sort();
        labels
    }

    /// Somebody else adds a label, now.
    fn add_label(&self, number: u64, label: &str) {
        let mut state = self.state.lock().unwrap();
        state.issues.get_mut(&number).unwrap().0.push(label.into());
    }

    /// Somebody else adds a label just before the next write to the issue is applied.
    fn edit_before_write(&self, number: u64, label: &str) {
        self.state.lock().unwrap().edit_before_write = Some((number, label.into()));
    }

    /// The id the source names for the repository (4242 when `None`), and the status
    /// GitHub answers a read of the repository with.
    fn repository(&self, id: Option<u64>, fail: Option<u16>) {
        let mut state = self.state.lock().unwrap();
        state.repository_id = id;
        state.fail_repository = fail;
    }

    fn removals(&self) -> Vec<(u64, String)> {
        self.state.lock().unwrap().removals.clone()
    }

    fn lose_answer_for(&self, number: u64) {
        self.state.lock().unwrap().lose_answer = Some(number);
    }

    fn writes(&self) -> Vec<u64> {
        self.state.lock().unwrap().writes.clone()
    }

    fn reads(&self) -> usize {
        self.state.lock().unwrap().reads
    }

    /// Method, path and body of every request that was not a read.
    fn write_requests(&self) -> Vec<(String, String, Value)> {
        self.state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|(method, ..)| method != "GET")
            .map(|(method, path, _, body)| {
                (
                    method.clone(),
                    path.clone(),
                    serde_json::from_str(body).unwrap_or(Value::Null),
                )
            })
            .collect()
    }

    fn close(&self, number: u64) {
        self.state
            .lock()
            .unwrap()
            .issues
            .get_mut(&number)
            .unwrap()
            .1 = true;
    }

    fn fail_reads(&self, status: Option<u16>) {
        self.state.lock().unwrap().fail_reads = status;
    }

    fn refuse_writes(&self, status: Option<u16>) {
        self.state.lock().unwrap().refuse_writes = status;
    }

    fn delay_listing(&self, delay: Option<std::time::Duration>) {
        self.state.lock().unwrap().listing_delay = delay;
    }

    /// Window A: store the item as the dispatcher does, then stop before the label
    /// write, as a crash or a cancelled task would.
    async fn interrupt_claim(
        &self,
        app: &TestApp,
        team: &orbit_store::models::AgentTeam,
        connection: Uuid,
        number: u64,
    ) {
        interrupt_source_claim(
            &app.store,
            team,
            connection,
            &self.key(number),
            Self::TARGET,
            number,
        )
        .await;
    }

    async fn make_claims_due(&self, team: Uuid) {
        sqlx::query(
            "UPDATE team_queue_items SET claim_next_at = now() WHERE team_id = $1 AND claim_next_at IS NOT NULL",
        )
        .bind(team)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    }
}

/// Store a source item and stop exactly before its claim is written, as a process
/// that dies there would. The claim step reports that it was reached and then never
/// finishes; a wall-clock timeout in its place raced the insert on a slow database.
async fn interrupt_source_claim(
    store: &orbit_store::Store,
    team: &orbit_store::models::AgentTeam,
    connection: Uuid,
    key: &str,
    target: &str,
    number: u64,
) {
    let (reached, at_claim) = tokio::sync::oneshot::channel::<()>();
    let payload = json!({ "task": format!("t{number}"), "number": number });
    let owner = format!("owner:{}:{key}", team.org_id);
    let claim = orbit_api::dispatcher::enqueue_then_claim(
        store,
        team,
        connection,
        key,
        &owner,
        Some(target),
        &payload,
        1,
        move || async move {
            let _ = reached.send(());
            std::future::pending::<anyhow::Result<()>>().await
        },
    );
    tokio::pin!(claim);
    tokio::select! {
        _ = &mut claim => panic!("the claim finished; it was to be interrupted"),
        stored = at_claim => stored.expect("the item was stored and its claim begun"),
    }
}

/// Polls one claim fixture team and returns the error the poll stored, if any.
async fn poll_source(app: &TestApp, org: Uuid, team: Uuid) -> Option<String> {
    let record = app.store.get_agent_team(org, team).await.unwrap();
    let _ = orbit_api::dispatcher::dispatch_team_now(&app.state, record).await;
    app.store
        .get_agent_team(org, team)
        .await
        .unwrap()
        .last_poll_error
}

async fn source_item(
    app: &TestApp,
    org: Uuid,
    team: Uuid,
    key: &str,
) -> Option<orbit_store::team_queue::TeamQueueItem> {
    app.store
        .list_team_queue(org, team, 100, None)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.external_key == key)
}

async fn cancel_source_item(app: &TestApp, team: Uuid, item: Uuid) -> Value {
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "cancelled", "{body}");
    body
}

/// Makes every waiting claim and release of a team due, as time passing would.
async fn make_claims_due(team: Uuid) {
    sqlx::query(
        "UPDATE team_queue_items SET
           claim_next_at = CASE WHEN claim_next_at IS NULL THEN NULL ELSE now() END,
           release_next_at = CASE WHEN release_next_at IS NULL THEN NULL ELSE now() END
         WHERE team_id = $1",
    )
    .bind(team)
    .execute(&raw_pool().await)
    .await
    .unwrap();
}

async fn one_owner_across_connections(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let a = fixture
        .connection_for(&app, org, Some("credential-a"))
        .await;
    let b = fixture
        .connection_for(&app, org, Some("credential-b"))
        .await;
    // Both teams start their work on their own, so a second owner would show as a
    // second run.
    let first = auto_start_team(&app, &fixture, a).await;
    let second = auto_start_team(&app, &fixture, b).await;
    for number in 20..=23 {
        fixture.issue(number, &["ready", "keep"]);
    }
    // Two replicas per team, all at the same time.
    tokio::join!(
        poll_source(&app, org, first),
        poll_source(&app, org, second),
        poll_source(&app, org, first),
        poll_source(&app, org, second)
    );
    // Database: four items for four issues, each claimed, each under a key that names
    // the organization, the instance and the repository's id, never a path or a
    // connection.
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT team_id, external_key, owner_key, claim_state FROM team_queue_items
         WHERE team_id = ANY($1) ORDER BY external_key",
    )
    .bind(vec![first, second])
    .fetch_all(&raw_pool().await)
    .await
    .unwrap();
    assert_eq!(rows.len(), 4, "{rows:?}");
    let tokens = fixture.state.lock().unwrap().write_tokens.clone();
    for (number, (team, key, owner, claim)) in (20..).zip(&rows) {
        assert_eq!((key, claim.as_str()), (&fixture.key(number), "claimed"));
        assert!(
            owner.starts_with(&format!("{org}:{provider}:http://127.0.0.1")),
            "{owner}"
        );
        assert!(owner.ends_with(&format!(":4242#{number}")), "{owner}");
        assert!(!owner.contains("acme"), "{owner}");
        assert_eq!(fixture.labels(number), ["agent-in-progress", "keep"]);
        // Every write to the issue used the credential of the team that owns it.
        let expected = if *team == first {
            "credential-a"
        } else {
            "credential-b"
        };
        let used: Vec<&str> = tokens
            .iter()
            .filter(|(issue, _)| *issue == number)
            .map(|(_, token)| token.as_str())
            .collect();
        assert!(
            !used.is_empty() && used.iter().all(|token| *token == expected),
            "{used:?}"
        );
    }
    // Stand-in: one claim per issue and nothing else. GitHub takes two requests that
    // name one label each; GitLab one request that names both.
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [20, 21, 22, 23]);
    let mut removals = fixture.removals();
    removals.sort();
    if provider == "github" {
        let ready = |number| (number, "ready".to_string());
        assert_eq!(removals, [ready(20), ready(21), ready(22), ready(23)]);
        // The repository is read at most once per poll, and only to claim.
        let reads = fixture.state.lock().unwrap().repository_reads;
        assert!((1..=4).contains(&reads), "{reads}");
    } else {
        assert!(removals.is_empty(), "{removals:?}");
        assert_eq!(fixture.state.lock().unwrap().repository_reads, 0);
    }
    // One start per issue: four runs, each attached to the one item of its issue.
    assert_eq!(started_runs(first).await + started_runs(second).await, 4);
    let started: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT owner_key) FROM team_queue_items
         WHERE team_id = ANY($1) AND status = 'running' AND team_run_id IS NOT NULL",
    )
    .bind(vec![first, second])
    .fetch_one(&raw_pool().await)
    .await
    .unwrap();
    assert_eq!(started, 4);
}

/// #700: one GitLab instance behind two addresses. The owner key names the address
/// of the connection, so it differs; the instance reports one address of its own, and
/// that is what makes the two the same.
#[tokio::test]
async fn one_gitlab_instance_behind_two_addresses_has_one_owner_per_issue() {
    let Some(mut app) = test_app_allowing_loopback().await else {
        return;
    };
    app.state.outbound = orbit_security::OutboundPolicy::new(true, "127.0.0.1,localhost");
    let org = app.org_id;
    let fixture = ClaimFixture::start("gitlab").await;
    let a = fixture
        .connection_at(&app, org, Some("credential-a"), "127.0.0.1")
        .await;
    let b = fixture
        .connection_at(&app, org, Some("credential-b"), "localhost")
        .await;
    let first = auto_start_team(&app, &fixture, a).await;
    let second = auto_start_team(&app, &fixture, b).await;
    // Both addresses reach the stand-in: an empty poll through each reports nothing.
    assert_eq!(poll_source(&app, org, first).await, None);
    assert_eq!(poll_source(&app, org, second).await, None);
    assert!(fixture.reads() >= 2);
    for number in 40..=43 {
        fixture.issue(number, &["ready", "keep"]);
    }
    // Two replicas per team, all at once, as in the test with one address.
    tokio::join!(
        poll_source(&app, org, first),
        poll_source(&app, org, second),
        poll_source(&app, org, first),
        poll_source(&app, org, second)
    );
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT team_id, external_key, owner_key, declared_key FROM team_queue_items
         WHERE team_id = ANY($1) ORDER BY external_key",
    )
    .bind(vec![first, second])
    .fetch_all(&raw_pool().await)
    .await
    .unwrap();
    // Four items for four issues, not eight.
    assert_eq!(rows.len(), 4, "{rows:?}");
    for (number, (_, key, owner, declared)) in (40..).zip(&rows) {
        assert_eq!(key, &fixture.key(number));
        // The owner key names the address the team used ...
        assert!(
            owner.contains("http://127.0.0.1:") || owner.contains("http://localhost:"),
            "{owner}"
        );
        // ... and the declared key the address the instance reports.
        assert_eq!(
            declared,
            &format!("{org}:gitlab:declared:example.test:4242#{number}")
        );
    }
    // The stand-in saw one claim per issue.
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [40, 41, 42, 43]);
    assert_eq!(started_runs(first).await + started_runs(second).await, 4);

    // An issue that the first address holds is refused through the second, with the
    // reason, and nothing is written. The ready label is put back to make it listed.
    let (owner_team, held) = (rows[0].0, 40);
    let other = if owner_team == first { second } else { first };
    fixture.add_label(held, "ready");
    // The claim label is still on it, as on every claimed issue: the reason names
    // the other address, not a label that nobody owns.
    assert!(fixture
        .labels(held)
        .contains(&"agent-in-progress".to_string()));
    let before = fixture.writes().len();
    let reason = poll_source(&app, org, other).await.unwrap_or_default();
    assert!(
        reason.contains("is not claimed: the GitLab instance reports the same address")
            && reason.contains("Use one address for one instance"),
        "{reason}"
    );
    assert_eq!(fixture.writes().len(), before, "the refused claim wrote");
    assert!(source_item(&app, org, other, &fixture.key(held))
        .await
        .is_none());

    // The same refusal when the label is gone (somebody took it off, thinking the
    // issue was free): the store refuses the item itself.
    fixture
        .state
        .lock()
        .unwrap()
        .issues
        .get_mut(&held)
        .unwrap()
        .0
        .retain(|l| l != "agent-in-progress");
    let reason = poll_source(&app, org, other).await.unwrap_or_default();
    assert!(
        reason.contains("is not claimed: the GitLab instance reports the same address"),
        "{reason}"
    );
    assert_eq!(fixture.writes().len(), before, "the refused claim wrote");
    assert!(source_item(&app, org, other, &fixture.key(held))
        .await
        .is_none());

    // An instance that does not say which address it knows an issue under is not
    // identified: its work is not claimed through any address, and the reason says so.
    fixture.state.lock().unwrap().hide_web_url = true;
    fixture.issue(44, &["ready"]);
    for team in [first, second] {
        let reason = poll_source(&app, org, team).await.unwrap_or_default();
        assert!(
            reason.contains("GitLab did not report the address it knows this issue under"),
            "{reason}"
        );
        assert!(source_item(&app, org, team, &fixture.key(44))
            .await
            .is_none());
    }
    assert_eq!(fixture.labels(44), ["ready"]);
}

async fn claims_and_releases_keep_other_labels(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let a = fixture
        .connection_for(&app, org, Some("credential-a"))
        .await;
    let b = fixture
        .connection_for(&app, org, Some("credential-b"))
        .await;
    let first = fixture.team_for(&app, org, a).await;
    let second = fixture.team_for(&app, org, b).await;
    let key = fixture.key(30);
    fixture.issue(30, &["ready", "keep"]);
    // Somebody labels the issue while the claim is on its way.
    fixture.edit_before_write(30, "urgent");
    assert_eq!(poll_source(&app, org, first).await, None);
    assert_eq!(fixture.labels(30), ["agent-in-progress", "keep", "urgent"]);

    // The ready label comes back while the first team holds the issue. The second
    // team reaches it through another connection, leaves it alone and writes nothing.
    fixture.add_label(30, "ready");
    let before = (fixture.writes().len(), fixture.removals().len());
    assert_eq!(poll_source(&app, org, second).await, None);
    assert!(source_item(&app, org, second, &key).await.is_none());
    assert_eq!((fixture.writes().len(), fixture.removals().len()), before);

    // The owner cancels while somebody else edits the issue again. The release takes
    // the claim label off and nothing else: one request that names that label.
    fixture.edit_before_write(30, "triage");
    let item = source_item(&app, org, first, &key).await.unwrap();
    let cancelled = cancel_source_item(&app, first, item.id).await;
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    assert!(cancelled.get("releaseError").is_none(), "{cancelled}");
    assert_eq!(fixture.labels(30), ["keep", "ready", "triage", "urgent"]);
    let release = fixture.write_requests().last().cloned().unwrap();
    if provider == "github" {
        let path = "/repos/acme/app/issues/30/labels/agent-in-progress";
        assert_eq!(release, ("DELETE".into(), path.into(), Value::Null));
    } else {
        let body = json!({"remove_labels": "agent-in-progress"});
        assert_eq!(
            release,
            ("PUT".into(), "/projects/acme%2Fapp/issues/30".into(), body)
        );
    }
    assert_eq!(fixture.removals().last().unwrap().0, 30);
    assert_eq!(fixture.writes().len(), before.0, "a release adds nothing");

    // The issue is free: the second team claims it with its own credential.
    assert_eq!(poll_source(&app, org, second).await, None);
    let taken = source_item(&app, org, second, &key).await.unwrap();
    assert_eq!(taken.claim_state.as_deref(), Some("claimed"));
    assert_eq!(
        fixture.labels(30),
        ["agent-in-progress", "keep", "triage", "urgent"]
    );
    let last = fixture.state.lock().unwrap().write_tokens.last().cloned();
    assert_eq!(last, Some((30, "credential-b".to_string())));
    // The former owner cannot take it back, and is told no more than that.
    for action in ["requeue", "retry"] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{first}/queue/{}/{action}", item.id),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert_eq!(
            body["error"]["message"],
            "another team now holds this issue"
        );
    }
    // Cancelling the new owner's item while the label is the only thing left of the
    // old claim: its release removes the label once, the old item's never again.
    let before = fixture.removals().len();
    let cancelled = cancel_source_item(&app, second, taken.id).await;
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    assert_eq!(fixture.removals().len(), before + 1);
    assert_eq!(fixture.labels(30), ["keep", "triage", "urgent"]);

    // A release that is still waiting when another team takes the issue: the label on
    // the issue is then the new owner's, and the old item's release leaves it alone.
    fixture.issue(31, &["ready"]);
    assert_eq!(poll_source(&app, org, first).await, None);
    let key = fixture.key(31);
    let old = source_item(&app, org, first, &key).await.unwrap();
    fixture.fail_reads(Some(503));
    let cancelled = cancel_source_item(&app, first, old.id).await;
    assert_eq!(cancelled["releaseState"], "pending", "{cancelled}");
    fixture.fail_reads(None);
    let owner: String = sqlx::query_scalar("SELECT owner_key FROM team_queue_items WHERE id = $1")
        .bind(old.id)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    let orbit_store::team_queue::SourceEnqueue::Stored(new) = app
        .store
        .enqueue_source_item(org, second, b, &key, &owner, None, &json!({}), 1)
        .await
        .unwrap()
    else {
        panic!("the issue is free once its owner is cancelled");
    };
    assert!(app.store.confirm_source_claim(new.id).await.unwrap());
    let before = fixture.write_requests().len();
    make_claims_due(first).await;
    poll_source(&app, org, first).await;
    let old = source_item(&app, org, first, &key).await.unwrap();
    assert_eq!(old.release_state.as_deref(), Some("released"));
    assert_eq!(fixture.write_requests().len(), before, "nothing is removed");
    assert_eq!(fixture.labels(31), ["agent-in-progress"]);
    assert_eq!(started_runs(first).await + started_runs(second).await, 0);
}

async fn cancelled_claims(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let org = app.org_id;
    let store = &app.store;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture
        .connection_for(&app, org, Some("credential-a"))
        .await;
    let team = fixture.team_for(&app, org, connection).await;
    let record = store.get_agent_team(org, team).await.unwrap();
    let shared = &app;
    let item = |number: u64| {
        let key = fixture.key(number);
        async move { source_item(shared, org, team, &key).await.unwrap() }
    };
    let claim_removals = || {
        let mut issues: Vec<u64> = fixture
            .removals()
            .into_iter()
            .filter(|(_, label)| label == "agent-in-progress")
            .map(|(issue, _)| issue)
            .collect();
        issues.sort();
        issues
    };

    // 40: cancelled while the claim is being written. Nothing is on the issue yet, so
    // there is nothing to give up: one read, no write.
    fixture.issue(40, &["ready"]);
    interrupt_source_claim(
        store,
        &record,
        connection,
        &fixture.key(40),
        ClaimFixture::TARGET,
        40,
    )
    .await;
    let reads = fixture.reads();
    let cancelled = cancel_source_item(&app, team, item(40).await.id).await;
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    assert_eq!(fixture.reads(), reads + 1);
    assert!(fixture.write_requests().is_empty());
    // The write lands after all and is confirmed late. The label it left is taken off
    // at the next poll.
    fixture.issue(40, &["agent-in-progress", "keep"]);
    assert!(store.confirm_source_claim(item(40).await.id).await.unwrap());
    assert_eq!(item(40).await.release_state.as_deref(), Some("pending"));
    poll_source(&app, org, team).await;
    assert_eq!(item(40).await.release_state.as_deref(), Some("released"));
    assert_eq!(fixture.labels(40), ["keep"]);
    assert_eq!(claim_removals(), [40]);

    // 41: the claim was written but its answer was lost, so it is not confirmed. The
    // label may be somebody else's: it stays, and the operator is told why.
    fixture.issue(41, &["ready"]);
    fixture.lose_answer_for(41);
    poll_source(&app, org, team).await;
    assert_eq!(item(41).await.claim_state.as_deref(), Some("claiming"));
    assert_eq!(fixture.labels(41), ["agent-in-progress"]);
    let cancelled = cancel_source_item(&app, team, item(41).await.id).await;
    assert_eq!(cancelled["releaseState"], "kept", "{cancelled}");
    assert!(
        cancelled["releaseError"]
            .as_str()
            .unwrap()
            .contains("never confirmed"),
        "{cancelled}"
    );
    assert_eq!(fixture.labels(41), ["agent-in-progress"]);
    assert_eq!(claim_removals(), [40]);

    // 42 to 45 are claimed and confirmed.
    for number in 42..=45 {
        fixture.issue(number, &["ready", "keep"]);
    }
    poll_source(&app, org, team).await;
    for number in 42..=45 {
        assert_eq!(item(number).await.claim_state.as_deref(), Some("claimed"));
    }

    // 42: the source is down when the item is cancelled. The cancellation stands, the
    // release waits, and a later poll (a restart changes nothing: the state is in the
    // database) finishes it.
    fixture.fail_reads(Some(503));
    let cancelled = cancel_source_item(&app, team, item(42).await.id).await;
    assert_eq!(cancelled["releaseState"], "pending", "{cancelled}");
    assert!(
        cancelled["releaseError"].as_str().unwrap().contains("503"),
        "{cancelled}"
    );
    assert_eq!(fixture.labels(42), ["agent-in-progress", "keep"]);
    // Not before its wait is over.
    fixture.fail_reads(None);
    poll_source(&app, org, team).await;
    assert_eq!(item(42).await.release_state.as_deref(), Some("pending"));
    make_claims_due(team).await;
    poll_source(&app, org, team).await;
    let released = item(42).await;
    assert_eq!(
        (released.release_state.as_deref(), released.release_error),
        (Some("released"), None)
    );
    assert_eq!(fixture.labels(42), ["keep"]);
    assert_eq!(claim_removals(), [40, 42]);
    // The item is requeued, and somebody else puts a claim label on the issue. That
    // label was never this item's: cancelling again reads and removes nothing.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{}/requeue", released.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["status"].as_str(), body["claimState"].as_str()),
        (Some("pending"), Some("claimed"))
    );
    fixture.issue(42, &["agent-in-progress", "keep"]);
    let requests = fixture.state.lock().unwrap().requests.len();
    let cancelled = cancel_source_item(&app, team, released.id).await;
    assert!(cancelled.get("releaseState").is_none(), "{cancelled}");
    assert_eq!(fixture.state.lock().unwrap().requests.len(), requests);
    assert_eq!(fixture.labels(42), ["agent-in-progress", "keep"]);

    // 43: the source refuses the removal. Asking again would not change that.
    if provider == "github" {
        fixture.state.lock().unwrap().refuse_removals = Some(403);
    } else {
        fixture.refuse_writes(Some(403));
    }
    let cancelled = cancel_source_item(&app, team, item(43).await.id).await;
    assert_eq!(cancelled["releaseState"], "kept", "{cancelled}");
    assert!(
        cancelled["releaseError"]
            .as_str()
            .unwrap()
            .starts_with("the source refused to remove the label"),
        "{cancelled}"
    );
    assert_eq!(fixture.labels(43), ["agent-in-progress", "keep"]);
    fixture.state.lock().unwrap().refuse_removals = None;
    fixture.refuse_writes(None);

    // 44: the source stays down. The release is tried a bounded number of times, then
    // the label is kept for the operator.
    fixture.fail_reads(Some(503));
    cancel_source_item(&app, team, item(44).await.id).await;
    let tries = orbit_store::team_queue::RELEASE_BACKOFF_MINUTES.len();
    for attempt in 0..tries {
        assert_eq!(
            item(44).await.release_state.as_deref(),
            Some("pending"),
            "{attempt}"
        );
        make_claims_due(team).await;
        poll_source(&app, org, team).await;
    }
    let kept = item(44).await;
    assert_eq!(kept.release_state.as_deref(), Some("kept"));
    assert!(kept.release_error.unwrap().contains("503"));
    let reads = fixture.reads();
    make_claims_due(team).await;
    poll_source(&app, org, team).await;
    fixture.fail_reads(None);
    // Decided: no further read of that issue (the poll's listing is the one read).
    assert_eq!(fixture.reads(), reads + 1);
    assert_eq!(fixture.labels(44), ["agent-in-progress", "keep"]);

    // 45: somebody already took the claim label off. Nothing to write.
    fixture.issue(45, &["keep"]);
    let cancelled = cancel_source_item(&app, team, item(45).await.id).await;
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    // Over the whole scenario the claim label was asked off three issues: 40 and 42
    // (released) and 43 (refused).
    assert_eq!(claim_removals(), [40, 42, 43]);

    // An item that never had a claim has no release, and none of this started a run.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue"),
            json!({ "items": [{ "externalKey": "manual-1", "payload": { "task": "by hand" } }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let manual = source_item(&app, org, team, "manual-1").await.unwrap();
    let cancelled = cancel_source_item(&app, team, manual.id).await;
    assert!(cancelled.get("releaseState").is_none(), "{cancelled}");
    assert_eq!(started_runs(team).await, 0);
}

/// Team runs started for a team: the attempts that actually began.
async fn started_runs(team: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id = $1")
        .bind(team)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap()
}

/// Key, status, claim state and whether a run is attached, for every item of a team.
async fn queue_states(app: &TestApp, team: Uuid) -> Vec<(String, String, Option<String>, bool)> {
    let mut items: Vec<_> = app
        .store
        .list_team_queue(app.org_id, team, 100, None)
        .await
        .unwrap()
        .into_iter()
        .map(|item| {
            (
                item.external_key,
                item.status,
                item.claim_state,
                item.team_run_id.is_some(),
            )
        })
        .collect();
    items.sort();
    items
}

/// A claim fixture team that starts work on its own, as its owner.
async fn auto_start_team(app: &TestApp, fixture: &ClaimFixture, connection: Uuid) -> Uuid {
    let team = fixture.team(app, connection, true).await;
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autostart-{}@test.local", Uuid::now_v7()),
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team, owner.id)
        .await
        .unwrap();
    team
}

async fn automatic_start(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = auto_start_team(&app, &fixture, connection).await;
    let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    let poll = || orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone());
    let state = |key: u64, status: &str, claim: &str, run: bool| {
        (
            fixture.key(key),
            status.to_string(),
            Some(claim.to_string()),
            run,
        )
    };

    // One clean claim, and one whose answer is lost after the source applied it.
    fixture.issue(30, &["ready"]);
    fixture.issue(31, &["ready"]);
    fixture.lose_answer_for(31);
    poll().await.unwrap();
    assert_eq!(
        queue_states(&app, team_id).await,
        [
            state(30, "running", "claimed", true),
            state(31, "pending", "claiming", false)
        ]
    );
    assert_eq!(started_runs(team_id).await, 1);
    // Polling again before the check is due starts nothing.
    poll().await.unwrap();
    assert_eq!(started_runs(team_id).await, 1);

    // A claim interrupted before its label write is settled first and then started;
    // the lost answer is still waiting.
    fixture.issue(32, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 32).await;
    assert_eq!(started_runs(team_id).await, 1);
    poll().await.unwrap();
    assert_eq!(
        queue_states(&app, team_id).await,
        [
            state(30, "running", "claimed", true),
            state(31, "pending", "claiming", false),
            state(32, "running", "claimed", true)
        ]
    );
    assert_eq!(started_runs(team_id).await, 2);

    // Once due, one read confirms the lost claim and the same poll starts it.
    fixture.make_claims_due(team_id).await;
    poll().await.unwrap();
    assert_eq!(
        queue_states(&app, team_id).await,
        [
            state(30, "running", "claimed", true),
            state(31, "running", "claimed", true),
            state(32, "running", "claimed", true)
        ]
    );
    assert_eq!(started_runs(team_id).await, 3);
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [30, 31, 32], "one label write per issue");
    for number in [30, 31, 32] {
        assert_eq!(fixture.labels(number), ["agent-in-progress"]);
    }
    // Nothing further happens on later polls.
    poll().await.unwrap();
    assert_eq!(started_runs(team_id).await, 3);
    assert_eq!(fixture.writes().len(), 3);
}

async fn scan_time_budget(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = fixture.team(&app, connection, false).await;
    let team = store.get_agent_team(org, team_id).await.unwrap();
    let within = |budget: u64| {
        orbit_api::dispatcher::dispatch_team_within(
            &app.state,
            team.clone(),
            std::time::Duration::from_millis(budget),
        )
    };
    let after = || async {
        let team = store.get_agent_team(org, team_id).await.unwrap();
        (
            team.last_poll_error.unwrap_or_default(),
            team.work_source_page,
        )
    };

    // The listing answers after the budget has passed: the page was read, and the
    // claim that would follow is not started.
    fixture.issue(40, &["ready"]);
    fixture.delay_listing(Some(std::time::Duration::from_millis(400)));
    within(100).await.unwrap();
    assert_eq!((fixture.reads(), fixture.writes().len()), (1, 0));
    assert!(queue_states(&app, team_id).await.is_empty());
    let (note, cursor) = after().await;
    assert!(
        note.contains("ran out of time on page 1 after 1 records") && note.contains("next poll"),
        "{note}"
    );
    assert_eq!(cursor, 1);

    // No time at all: nothing is requested, and a claim that is due is not checked.
    fixture.delay_listing(None);
    fixture.issue(41, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 41).await;
    within(0).await.unwrap();
    assert_eq!((fixture.reads(), fixture.writes().len()), (1, 0));
    let (note, cursor) = after().await;
    assert!(note.contains("Inspected 0 records on 0 pages"), "{note}");
    assert_eq!(cursor, 1);
    assert_eq!(
        queue_states(&app, team_id).await,
        [(
            fixture.key(41),
            "pending".to_string(),
            Some("claiming".to_string()),
            false
        )]
    );

    // The next poll with the normal budget does the work that was left.
    orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone())
        .await
        .unwrap();
    let states = queue_states(&app, team_id).await;
    assert_eq!(
        states
            .iter()
            .map(|(key, _, claim, _)| (key.clone(), claim.clone()))
            .collect::<Vec<_>>(),
        [
            (fixture.key(40), Some("claimed".to_string())),
            (fixture.key(41), Some("claimed".to_string()))
        ]
    );
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [40, 41]);
    assert_eq!(after().await, (String::new(), 1));
}

async fn lost_access(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = auto_start_team(&app, &fixture, connection).await;
    let team = store.get_agent_team(org, team_id).await.unwrap();
    let poll = || orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone());
    let note = || async {
        store
            .get_agent_team(org, team_id)
            .await
            .unwrap()
            .last_poll_error
            .unwrap_or_default()
    };

    // The credential may still list issues but no longer change them.
    fixture.issue(50, &["ready"]);
    fixture.refuse_writes(Some(403));
    poll().await.unwrap();
    assert!(
        queue_states(&app, team_id).await.is_empty(),
        "a refused claim leaves no item behind"
    );
    assert_eq!(fixture.labels(50), ["ready"]);
    assert!(note().await.contains("403"), "{}", note().await);
    assert_eq!(started_runs(team_id).await, 0);

    // The project is hidden from the credential altogether: reads and writes answer
    // 404. An open claim stays blocked, with a bounded number of requests.
    fixture.issue(51, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 51).await;
    fixture.refuse_writes(Some(404));
    fixture.fail_reads(Some(404));
    let (reads, writes) = (fixture.reads(), fixture.writes().len());
    let polled = poll().await;
    assert_eq!(
        (fixture.reads(), fixture.writes().len()),
        (reads + 2, writes),
        "one issue read and one listing read, no write: {polled:?} {}",
        note().await
    );
    let items = store.list_team_queue(org, team_id, 10, None).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0].claim_state.as_deref(), items[0].claim_attempts),
        (Some("claiming"), 1)
    );
    assert!(items[0]
        .claim_error
        .as_deref()
        .unwrap()
        .contains("could not read the issue"));
    assert!(store
        .claim_team_queue_item(org, items[0].id)
        .await
        .unwrap()
        .is_none());
    assert_eq!(started_runs(team_id).await, 0);

    // Access is restored: both issues are claimed, confirmed and only then started.
    fixture.refuse_writes(None);
    fixture.fail_reads(None);
    fixture.make_claims_due(team_id).await;
    poll().await.unwrap();
    let states = queue_states(&app, team_id).await;
    assert_eq!(
        states,
        [50, 51].map(|number| (
            fixture.key(number),
            "running".to_string(),
            Some("claimed".to_string()),
            true
        ))
    );
    assert_eq!(started_runs(team_id).await, 2);
}

/// #699: a counting GitLab stand-in with several projects, served under `/api/v4` as
/// the real API is. It records every listing (scope and page) and every label write
/// (project and IID), and refuses a path whose project or group is not one encoded
/// segment.
#[derive(Clone, Default)]
struct GitlabSource {
    state: Arc<std::sync::Mutex<GitlabSourceState>>,
    addr: Arc<std::sync::OnceLock<std::net::SocketAddr>>,
}

#[derive(Default)]
struct GitlabSourceState {
    /// In creation order: project path, IID, labels, and whether the record carries
    /// its project reference.
    records: Vec<(String, u64, Vec<String>, bool)>,
    /// Numeric project ids GitLab accepts in place of a path.
    project_ids: std::collections::BTreeMap<String, String>,
    /// Scope (`groups/<path>` or `projects/<path or id>`) and page of every listing.
    listings: Vec<(String, u32)>,
    /// Project as addressed, IID, added and removed labels of every label write.
    writes: Vec<(String, u64, String, String)>,
    /// Project as addressed and IID of every single-issue read.
    reads: Vec<(String, u64)>,
    /// Answer listings with this status and these headers.
    throttle: Option<(u16, Vec<(&'static str, &'static str)>)>,
    ignore_page: bool,
    requests: usize,
}

/// A stable id per project path, as GitLab's issue records carry it (`project_id`).
fn project_id(path: &str) -> u64 {
    1 + path.bytes().fold(0u64, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as u64)
    }) % 1_000_000
}

impl GitlabSource {
    async fn start() -> Self {
        let fixture = Self::default();
        let shared = fixture.state.clone();
        let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let shared = shared.clone();
            async move {
                use axum::response::IntoResponse;
                let method = request.method().clone();
                let path = request.uri().path().to_string();
                let query = request.uri().query().unwrap_or_default().to_string();
                let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                    .await
                    .unwrap_or_default();
                let mut state = shared.lock().unwrap();
                state.requests += 1;
                let decode = |value: &str| value.replace("%2F", "/").replace("%2C", ",");
                let missing = || {
                    (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({"message": format!("404 no {method} {path}")})),
                    )
                        .into_response()
                };
                let Some(rest) = path.strip_prefix("/api/v4/") else {
                    return missing();
                };
                // `<kind>/<one encoded segment>/issues[/<iid>]`: a nested path that is
                // not encoded has more segments and is refused, as GitLab would.
                let segments: Vec<&str> = rest.split('/').collect();
                let (kind, scope, iid) = match segments.as_slice() {
                    [kind @ ("groups" | "projects"), scope, "issues"] => (*kind, decode(scope), None),
                    ["projects", scope, "issues", iid] => {
                        ("projects", decode(scope), iid.parse::<u64>().ok())
                    }
                    _ => return missing(),
                };
                let project = state
                    .project_ids
                    .get(&scope)
                    .cloned()
                    .unwrap_or_else(|| scope.clone());
                if let Some(iid) = iid {
                    let Some(at) = state
                        .records
                        .iter()
                        .position(|record| record.0 == project && record.1 == iid)
                    else {
                        return missing();
                    };
                    if method == axum::http::Method::PUT {
                        let body = serde_json::from_slice::<Value>(&body).unwrap();
                        let field = |name: &str| body[name].as_str().unwrap_or_default().to_string();
                        let (add, remove) = (field("add_labels"), field("remove_labels"));
                        let labels = &mut state.records[at].2;
                        labels.retain(|label| !remove.split(',').any(|removed| removed == label));
                        for label in add.split(',').filter(|label| !label.is_empty()) {
                            if !labels.iter().any(|existing| existing == label) {
                                labels.push(label.to_string());
                            }
                        }
                        state.writes.push((scope, iid, add, remove));
                        return axum::Json(json!({"iid": iid})).into_response();
                    }
                    state.reads.push((scope, iid));
                    let record = &state.records[at];
                    return axum::Json(json!({"iid": iid, "state": "opened", "title": "t",
                        "project_id": project_id(&record.0),
                        "labels": record.2, "references": {"full": format!("{}#{iid}", record.0)}}))
                    .into_response();
                }
                let value = |name: &str| {
                    query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
                        .map(decode)
                        .unwrap_or_default()
                };
                assert_eq!(
                    (value("state"), value("order_by"), value("sort"), value("per_page")),
                    ("opened".into(), "created_at".into(), "asc".into(), "50".into()),
                    "{query}"
                );
                let page: u32 = value("page").parse().unwrap();
                state.listings.push((format!("{kind}/{scope}"), page));
                if let Some((status, headers)) = state.throttle.clone() {
                    let mut response = (
                        StatusCode::from_u16(status).unwrap(),
                        axum::Json(json!({"message": "Retry later"})),
                    )
                        .into_response();
                    for (name, value) in headers {
                        response
                            .headers_mut()
                            .insert(name, axum::http::HeaderValue::from_static(value));
                    }
                    return response;
                }
                let wanted: Vec<String> = value("labels")
                    .split(',')
                    .filter(|label| !label.is_empty())
                    .map(str::to_string)
                    .collect();
                let page = if state.ignore_page { 1 } else { page } as usize;
                let listed: Vec<Value> = state
                    .records
                    .iter()
                    .enumerate()
                    .filter(|(_, (path, _, labels, _))| {
                        let in_scope = if kind == "groups" {
                            path.starts_with(&format!("{scope}/"))
                        } else {
                            *path == project
                        };
                        in_scope && wanted.iter().all(|label| labels.contains(label))
                    })
                    .skip((page - 1) * 50)
                    .take(50)
                    .map(|(at, (path, iid, labels, named))| {
                        let mut record = json!({"id": 1000 + at, "iid": iid, "state": "opened",
                            "project_id": project_id(path),
                            "title": format!("{path} {iid}"), "labels": labels,
                            "web_url": format!("https://gitlab.example.test/{path}/-/issues/{iid}")});
                        if *named {
                            record["references"] = json!({"full": format!("{path}#{iid}")});
                        }
                        record
                    })
                    .collect();
                axum::Json(json!(listed)).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fixture.addr.set(listener.local_addr().unwrap()).unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        fixture
    }

    async fn connection(&self, app: &TestApp, allowed_projects: &[&str]) -> Uuid {
        let gitlab = app
            .store
            .get_connector_by_slug(app.org_id, "gitlab")
            .await
            .unwrap()
            .unwrap();
        let mut config =
            json!({ "baseUrl": format!("http://{}/api/v4", self.addr.get().unwrap()) });
        if !allowed_projects.is_empty() {
            config["allowedProjects"] = json!(allowed_projects);
        }
        app.store
            .create_connection(
                app.org_id,
                gitlab.id,
                &format!("gitlab-{}", Uuid::now_v7()),
                &config,
                &[],
                None,
                None,
            )
            .await
            .unwrap()
            .id
    }

    /// A team that only this test polls (see `ClaimFixture::team`). `target` is the
    /// `project` or `groupId` part of the work source.
    async fn team(&self, app: &TestApp, connection: Uuid, target: Value, max_items: i64) -> Uuid {
        let mut source = json!({
            "provider": "gitlab", "enabled": false, "connectionId": connection,
            "labels": ["ready"], "maxItems": max_items, "pollSeconds": 86400
        });
        for (key, value) in target.as_object().unwrap() {
            source[key] = value.clone();
        }
        let team = make_team(app, vec![app.agent_id], json!({ "workSource": source })).await;
        sqlx::query(
            "UPDATE agent_teams SET last_poll_at = now(),
             definition = jsonb_set(definition, '{workSource,enabled}', 'true') WHERE id = $1",
        )
        .bind(team)
        .execute(&raw_pool().await)
        .await
        .unwrap();
        team
    }

    fn set(&self, records: Vec<(String, u64, Vec<String>, bool)>) {
        let mut state = self.state.lock().unwrap();
        state.records = records;
        state.writes.clear();
        state.reads.clear();
    }

    fn labels(&self, project: &str, iid: u64) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .records
            .iter()
            .find(|record| record.0 == project && record.1 == iid)
            .unwrap()
            .2
            .clone()
    }

    fn writes(&self) -> Vec<(String, u64, String, String)> {
        self.state.lock().unwrap().writes.clone()
    }

    /// One poll: the listings it requested, and the team's note and cursor afterwards.
    async fn poll(&self, app: &TestApp, team: Uuid) -> (Vec<(String, u32)>, Option<String>, i32) {
        self.state.lock().unwrap().listings.clear();
        let record = app.store.get_agent_team(app.org_id, team).await.unwrap();
        orbit_api::dispatcher::dispatch_team_now(&app.state.clone(), record)
            .await
            .unwrap();
        let after = app.store.get_agent_team(app.org_id, team).await.unwrap();
        let listings = self.state.lock().unwrap().listings.clone();
        (listings, after.last_poll_error, after.work_source_page)
    }
}

async fn queue_keys(app: &TestApp, team: Uuid) -> Vec<String> {
    queue_states(app, team)
        .await
        .into_iter()
        .map(|(key, ..)| key)
        .collect()
}

/// The confirmation a reviewer gives for a version 2 proposal.
trait ReviewCommentForTest {
    fn review_comment_for_test(&self) -> String;
}

impl ReviewCommentForTest for orbit_contracts::proposal::BoundProposal {
    fn review_comment_for_test(&self) -> String {
        orbit_contracts::proposal::Proposal::V2(self.clone()).review_comment()
    }
}

/// #701: a code host that keeps each issue's labels and comments and counts every
/// request. It speaks GitHub's or GitLab's REST shapes; the scenarios are the same.
#[derive(Clone)]
struct HostComment {
    id: u64,
    author: u64,
    body: String,
    /// GitLab's note about an event, such as a label change.
    system: bool,
    /// Written long before any plan.
    old: bool,
}

#[derive(Default)]
struct IssueHostState {
    gitlab: bool,
    labels: std::collections::BTreeMap<u64, Vec<String>>,
    comments: std::collections::BTreeMap<u64, Vec<HostComment>>,
    next_id: u64,
    /// Token to account, and whether the host says so when asked.
    accounts: std::collections::HashMap<String, (u64, bool)>,
    /// `comment-lost` and `labels-lost` apply one write and lose its answer.
    /// `labels-race` lets a person add `urgent` just before one label write. The
    /// others stay until removed: `comment-refused` and `labels-refused` answer 403,
    /// `remove-down` answers 500 to a GitHub label removal, `no-access` answers 404
    /// to everything about an issue.
    faults: Vec<&'static str>,
    /// Comment write requests received, per issue, whatever became of them.
    posts: std::collections::BTreeMap<u64, usize>,
    /// Label write requests received: GitLab's body, or what GitHub's request named.
    label_writes: Vec<(u64, Value)>,
    /// Queries of the comment list, per issue.
    listings: Vec<(u64, String)>,
    /// Requests per issue, of any kind.
    touched: std::collections::BTreeMap<u64, usize>,
    /// Times the host was asked which account a token belongs to.
    account_reads: usize,
    /// GitLab issue requests that named the project by its path, not its id.
    by_path: usize,
    unexpected: Vec<String>,
}

#[derive(Clone)]
struct IssueHost {
    state: Arc<std::sync::Mutex<IssueHostState>>,
    addr: std::net::SocketAddr,
}

impl IssueHost {
    const WRITER: u64 = 41;
    const ROTATED: u64 = 42;
    const HIDDEN: u64 = 43;
    const STRANGER: u64 = 77;
    /// The GitLab project's id. A recorded operation names the project by it.
    const PROJECT_ID: u64 = 4712;

    async fn start(gitlab: bool) -> Self {
        let state: Arc<std::sync::Mutex<IssueHostState>> = Arc::default();
        {
            let mut state = state.lock().unwrap();
            state.gitlab = gitlab;
            state.next_id = 1000;
            for (token, account) in [
                ("token-a", (Self::WRITER, true)),
                ("token-b", (Self::ROTATED, true)),
                ("token-hidden", (Self::HIDDEN, false)),
            ] {
                state.accounts.insert(token.into(), account);
            }
        }
        let shared = state.clone();
        let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let shared = shared.clone();
            async move {
                let method = request.method().to_string();
                let path = request.uri().path().to_string();
                let query = request.uri().query().unwrap_or_default().to_string();
                // Read before the body: a borrow of the request must not outlive this.
                let token = {
                    let header = |name: &str| {
                        request
                            .headers()
                            .get(name)
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned)
                    };
                    header("private-token").or_else(|| {
                        header("authorization")
                            .and_then(|v| v.strip_prefix("Bearer ").map(str::to_owned))
                    })
                };
                let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                    .await
                    .unwrap_or_default();
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let mut guard = shared.lock().unwrap();
                let state = &mut *guard;
                let gitlab = state.gitlab;
                let answer = |status: u16, body: Value| {
                    (StatusCode::from_u16(status).unwrap(), axum::Json(body))
                };
                let account = token.as_deref().and_then(|t| state.accounts.get(t)).copied();
                let path = path.strip_prefix("/api/v4").unwrap_or(&path).to_string();
                if path == "/user" {
                    state.account_reads += 1;
                    return match account {
                        Some((id, true)) => answer(200, json!({"id": id})),
                        _ => answer(403, json!({"message": "fixture"})),
                    };
                }
                let parts: Vec<&str> = path.split('/').collect();
                let at = parts.iter().position(|part| *part == "issues");
                let expected = if gitlab {
                    let by_path = path.starts_with("/projects/acme%2Fplatform%2Fapi/issues/");
                    state.by_path += usize::from(by_path);
                    by_path || path.starts_with("/projects/4712/issues/")
                } else {
                    path.starts_with("/repos/acme/app/issues/")
                };
                let number = at
                    .and_then(|at| parts.get(at + 1))
                    .and_then(|n| n.parse::<u64>().ok());
                let (Some(at), Some(issue), true) = (at, number, expected) else {
                    state.unexpected.push(format!("{method} {path}"));
                    return answer(404, json!({"message": "fixture"}));
                };
                *state.touched.entry(issue).or_default() += 1;
                let tail = &parts[at + 2..];
                let fault = |state: &IssueHostState, name: &str| state.faults.contains(&name);
                let once = |state: &mut IssueHostState, name: &str| {
                    let had = state.faults.contains(&name);
                    state.faults.retain(|f| *f != name);
                    had
                };
                if fault(state, "no-access") {
                    return answer(404, json!({"message": "404 Not Found"}));
                }
                state
                    .labels
                    .entry(issue)
                    .or_insert_with(|| vec!["agent-in-progress".into(), "keep".into()]);
                let shown = |state: &IssueHostState| {
                    let labels = state.labels[&issue].clone();
                    if gitlab {
                        json!({"iid": issue, "labels": labels})
                    } else {
                        json!({"number": issue, "labels": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()})
                    }
                };
                let written = |comment: &HostComment| {
                    let at = if comment.old {
                        "2020-01-01T00:00:00Z".to_string()
                    } else {
                        chrono::Utc::now().to_rfc3339()
                    };
                    if gitlab {
                        json!({"id": comment.id, "body": comment.body, "system": comment.system,
                            "author": {"id": comment.author}, "created_at": at})
                    } else {
                        json!({"id": comment.id, "body": comment.body, "user": {"id": comment.author},
                            "created_at": at})
                    }
                };
                let comments = if gitlab { "notes" } else { "comments" };
                match (method.as_str(), tail) {
                    ("GET", []) => answer(200, shown(state)),
                    ("GET", [list]) if *list == comments => {
                        state.listings.push((issue, query.clone()));
                        let param = |name: &str| {
                            query
                                .split('&')
                                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                                .and_then(|value| value.parse::<usize>().ok())
                        };
                        let size = param("per_page").unwrap_or(if gitlab { 20 } else { 30 });
                        let page = param("page").unwrap_or(1);
                        let mut all = state.comments.get(&issue).cloned().unwrap_or_default();
                        if gitlab {
                            // Newest first; what was written before the plan comes last.
                            all.sort_by_key(|c| (c.old, std::cmp::Reverse(c.id)));
                        } else {
                            all.retain(|c| !c.old);
                        }
                        let listed: Vec<Value> = all
                            .iter()
                            .skip((page - 1) * size)
                            .take(size)
                            .map(written)
                            .collect();
                        answer(200, json!(listed))
                    }
                    ("POST", [list]) if *list == comments => {
                        *state.posts.entry(issue).or_default() += 1;
                        if fault(state, "comment-refused") {
                            return answer(403, json!({"message": "fixture"}));
                        }
                        state.next_id += 1;
                        let comment = HostComment {
                            id: state.next_id,
                            author: account.map(|(id, _)| id).unwrap_or(0),
                            body: body["body"].as_str().unwrap_or_default().to_owned(),
                            system: false,
                            old: false,
                        };
                        let created = written(&comment);
                        state.comments.entry(issue).or_default().push(comment);
                        if once(state, "comment-lost") {
                            return answer(502, Value::Null);
                        }
                        answer(201, created)
                    }
                    // GitLab: one request names the labels to add and to remove.
                    ("PUT", []) if gitlab => {
                        state.label_writes.push((issue, body.clone()));
                        if fault(state, "labels-refused") {
                            return answer(403, json!({"message": "fixture"}));
                        }
                        let list = |name: &str| -> Vec<String> {
                            body[name]
                                .as_str()
                                .unwrap_or_default()
                                .split(',')
                                .filter(|label| !label.is_empty())
                                .map(str::to_string)
                                .collect()
                        };
                        let (add, remove) = (list("add_labels"), list("remove_labels"));
                        let raced = once(state, "labels-race");
                        let labels = state.labels.get_mut(&issue).unwrap();
                        if raced {
                            labels.push("urgent".into());
                        }
                        labels.retain(|label| !remove.contains(label));
                        for label in add {
                            if !labels.contains(&label) {
                                labels.push(label);
                            }
                        }
                        if once(state, "labels-lost") {
                            return answer(502, Value::Null);
                        }
                        answer(200, shown(state))
                    }
                    ("POST", [labels]) if !gitlab && *labels == "labels" => {
                        state
                            .label_writes
                            .push((issue, json!({"add": body["labels"]})));
                        if fault(state, "labels-refused") {
                            return answer(403, json!({"message": "fixture"}));
                        }
                        let raced = once(state, "labels-race");
                        let labels = state.labels.get_mut(&issue).unwrap();
                        if raced {
                            labels.push("urgent".into());
                        }
                        for label in body["labels"].as_array().unwrap() {
                            let label = label.as_str().unwrap().to_owned();
                            if !labels.contains(&label) {
                                labels.push(label);
                            }
                        }
                        if once(state, "labels-lost") {
                            return answer(502, Value::Null);
                        }
                        answer(200, json!([]))
                    }
                    ("DELETE", [labels, name]) if !gitlab && *labels == "labels" => {
                        state.label_writes.push((issue, json!({"remove": name})));
                        if fault(state, "labels-refused") {
                            return answer(403, json!({"message": "fixture"}));
                        }
                        if fault(state, "remove-down") {
                            return answer(500, Value::Null);
                        }
                        state
                            .labels
                            .get_mut(&issue)
                            .unwrap()
                            .retain(|label| label != name);
                        answer(200, json!([]))
                    }
                    _ => {
                        state.unexpected.push(format!("{method} {path}"));
                        answer(404, json!({"message": "fixture"}))
                    }
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        Self { state, addr }
    }

    fn gitlab(&self) -> bool {
        self.state.lock().unwrap().gitlab
    }

    fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn repository(&self) -> &'static str {
        if self.gitlab() {
            "acme/platform/api"
        } else {
            "acme/app"
        }
    }

    /// A team whose work source is this host, without a completion policy, that
    /// polls nothing during the test. Returns the team and the credential reference.
    async fn team(&self, app: &TestApp, token: &str) -> (Uuid, String) {
        let gitlab = self.gitlab();
        let slug = if gitlab { "gitlab" } else { "github" };
        let connector = app
            .store
            .get_connector_by_slug(app.org_id, slug)
            .await
            .unwrap()
            .unwrap();
        let reference = orbit_security::new_secret_ref("connection");
        self.use_token(app, &reference, token).await;
        let base = if gitlab {
            format!("{}/api/v4", self.origin())
        } else {
            self.origin()
        };
        let connection = app
            .store
            .create_connection(
                app.org_id,
                connector.id,
                &format!("issue-host-{}", Uuid::now_v7()),
                &json!({ "baseUrl": base }),
                &[],
                Some(&reference),
                None,
            )
            .await
            .unwrap()
            .id;
        let mut source = json!({
            "provider": slug, "enabled": true, "connectionId": connection,
            "labels": ["ready"], "pollSeconds": 86400
        });
        source[if gitlab { "project" } else { "repository" }] = json!(self.repository());
        let team = make_team(app, vec![app.agent_id], json!({ "workSource": source })).await;
        sqlx::query("UPDATE agent_teams SET last_poll_at = now() WHERE id = $1")
            .bind(team)
            .execute(&raw_pool().await)
            .await
            .unwrap();
        (team, reference)
    }

    /// Rotate the connection's credential.
    async fn use_token(&self, app: &TestApp, reference: &str, token: &str) {
        app.store
            .put_secret(
                Some(app.org_id),
                reference,
                &orbit_security::SecretValue::new(token),
                "test",
            )
            .await
            .unwrap();
    }

    fn fault(&self, name: &'static str) {
        self.state.lock().unwrap().faults.push(name);
    }

    fn clear_faults(&self) {
        self.state.lock().unwrap().faults.clear();
    }

    fn labels(&self, issue: u64) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .labels
            .get(&issue)
            .cloned()
            .unwrap_or_default()
    }

    fn add_label(&self, issue: u64, label: &str) {
        self.state
            .lock()
            .unwrap()
            .labels
            .entry(issue)
            .or_insert_with(|| vec!["agent-in-progress".into(), "keep".into()])
            .push(label.into());
    }

    fn comments(&self, issue: u64) -> Vec<HostComment> {
        self.state
            .lock()
            .unwrap()
            .comments
            .get(&issue)
            .cloned()
            .unwrap_or_default()
    }

    /// A comment somebody else writes, or one from before the plan.
    fn write(&self, issue: u64, author: u64, body: &str, system: bool, old: bool) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.next_id += 1;
        let id = state.next_id;
        state.comments.entry(issue).or_default().push(HostComment {
            id,
            author,
            body: body.into(),
            system,
            old,
        });
        id
    }

    fn remove_comment(&self, issue: u64, id: u64) {
        self.state
            .lock()
            .unwrap()
            .comments
            .entry(issue)
            .or_default()
            .retain(|comment| comment.id != id);
    }

    fn posts(&self, issue: u64) -> usize {
        self.state
            .lock()
            .unwrap()
            .posts
            .get(&issue)
            .copied()
            .unwrap_or_default()
    }

    fn label_writes(&self, issue: u64) -> Vec<Value> {
        self.state
            .lock()
            .unwrap()
            .label_writes
            .iter()
            .filter(|(at, _)| *at == issue)
            .map(|(_, body)| body.clone())
            .collect()
    }

    fn listings(&self, issue: u64) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .listings
            .iter()
            .filter(|(at, _)| *at == issue)
            .map(|(_, query)| query.clone())
            .collect()
    }

    fn touched(&self, issue: u64) -> usize {
        self.state
            .lock()
            .unwrap()
            .touched
            .get(&issue)
            .copied()
            .unwrap_or_default()
    }
}

/// What a planned issue synchronization is for.
struct PlannedSync {
    run: Uuid,
    marker: Uuid,
    body: String,
}

/// Record the operations of a finished run for `issue`, as the outcome code does
/// when a delivery result is decided. The run is a direct one: nothing here depends
/// on how the run ended.
async fn plan_sync(
    app: &TestApp,
    host: &IssueHost,
    team: Uuid,
    issue: u64,
    comment: bool,
    pinned: Option<(&str, Option<&str>)>,
) -> PlannedSync {
    use orbit_contracts::issue_sync::{comment_marker, label_plan, SyncOperation};
    use orbit_store::issue_sync::{IssueSyncTarget, NewIssueSync};
    let run = start_run(app, team).await;
    let marker = Uuid::new_v4();
    let body = format!(
        "ORBIT agent team completed this issue.\n\n{}",
        comment_marker(marker)
    );
    let (add, remove) = label_plan(
        "done",
        "agent-in-progress",
        "agent-done",
        "agent-failed",
        &["ready".to_string()],
    );
    let mut operations = vec![];
    if comment {
        operations.push(NewIssueSync {
            operation: SyncOperation::Comment,
            outcome: "done",
            marker,
            body: Some(&body),
            add_labels: &[],
            remove_labels: &[],
        });
    }
    operations.push(NewIssueSync {
        operation: SyncOperation::Labels,
        outcome: "done",
        marker,
        body: None,
        add_labels: &add,
        remove_labels: &remove,
    });
    let own = if host.gitlab() { "gitlab" } else { "github" };
    let (provider, instance) = pinned.unwrap_or((own, None));
    app.store
        .plan_issue_sync(
            &IssueSyncTarget {
                org_id: app.org_id,
                team_id: team,
                team_run_id: run,
                queue_item_id: Uuid::now_v7(),
                provider,
                instance,
                // As the product plans it: a GitLab run is bound to the project's id.
                repository_id: host.gitlab().then_some(IssueHost::PROJECT_ID),
                repository: host.repository(),
                issue,
                replace: false,
            },
            &operations,
        )
        .await
        .unwrap();
    PlannedSync { run, marker, body }
}

/// The operator's "Update issue": attempts what is outstanding now. Returns the
/// status and, by operation name, each operation as the API shows it afterwards.
async fn update_issue(app: &TestApp, run: Uuid) -> (StatusCode, Value, Value) {
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run}/issue-sync/retry"),
            json!({}),
        ),
    )
    .await;
    let (_, listed) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{run}/issue-sync")),
    )
    .await;
    let of = |name: &str| {
        listed
            .as_array()
            .unwrap()
            .iter()
            .find(|operation| operation["operation"] == name)
            .cloned()
            .unwrap_or(Value::Null)
    };
    (status, of("comment"), of("labels"))
}

/// #701: the completion comment and the labels are separate durable operations on
/// both code hosts, a marked comment counts only from an account ORBIT wrote as, and
/// no retry posts a second comment or sends a label it does not own.
async fn issue_sync_is_reconciled_per_operation(gitlab: bool) {
    use orbit_contracts::issue_sync::MarkerHold;
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let pool = raw_pool().await;
    let host = IssueHost::start(gitlab).await;
    let (team, reference) = host.team(&app, "token-a").await;
    let name = if gitlab { "GitLab" } else { "GitHub" };
    let done = ["keep", "agent-done"];
    let mut runs = vec![];
    let mut next = 0u64;
    let mut plan = |comment: bool| {
        next += 1;
        (next, comment)
    };
    let writers = |run: Uuid| {
        let pool = &pool;
        async move {
            sqlx::query_as::<_, (Vec<i64>, bool, Option<String>, String)>(
                "SELECT writer_ids, writer_unknown, instance, provider FROM team_issue_sync
                 WHERE team_run_id = $1 AND operation = 'comment'",
            )
            .bind(run)
            .fetch_one(pool)
            .await
            .unwrap()
        }
    };
    let marked = |issue: u64, marker: Uuid| {
        host.comments(issue)
            .into_iter()
            .filter(|c| c.body.contains(&marker.to_string()))
            .collect::<Vec<_>>()
    };

    // One comment and the labels, each on its own. The label the source does not
    // own stays, and the request names only what has to change.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    let (status, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(labels["state"], "synchronized", "{labels}");
    let on_issue = marked(issue, planned.marker);
    assert_eq!(on_issue.len(), 1);
    assert_eq!(
        (on_issue[0].author, on_issue[0].body.as_str()),
        (IssueHost::WRITER, planned.body.as_str())
    );
    assert_eq!(comment["remoteId"], json!(on_issue[0].id));
    assert_eq!(host.labels(issue), done);
    let expected_writes = if gitlab {
        vec![json!({"add_labels": "agent-done", "remove_labels": "agent-in-progress"})]
    } else {
        vec![
            json!({"add": ["agent-done"]}),
            json!({"remove": "agent-in-progress"}),
        ]
    };
    assert_eq!(host.label_writes(issue), expected_writes);
    // The account and the instance the comment went out to are on record.
    let (ids, unknown, instance, provider) = writers(planned.run).await;
    assert_eq!((ids, unknown), (vec![IssueHost::WRITER as i64], false));
    assert_eq!(instance.as_deref(), Some(host.origin().as_str()));
    assert_eq!(provider, if gitlab { "gitlab" } else { "github" });
    // Nothing is outstanding: a repair has nothing to do and writes nothing.
    let (status, ..) = update_issue(&app, planned.run).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(host.posts(issue), 1);
    assert_eq!(host.label_writes(issue).len(), expected_writes.len());

    // A lost answer: the comment is on the issue, ORBIT does not know. The labels
    // are not held back by it. The retry finds its own comment and posts nothing.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "pending", "{comment}");
    assert_eq!(
        comment["reason"],
        json!(format!("{name} answered 502 to the comment."))
    );
    assert_eq!(labels["state"], "synchronized");
    assert_eq!(host.labels(issue), done);
    let (status, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(
        comment["remoteId"],
        json!(marked(issue, planned.marker)[0].id)
    );
    assert_eq!(
        (host.posts(issue), marked(issue, planned.marker).len()),
        (1, 1)
    );

    // The credential is rotated to another account between the lost answer and the
    // retry. The comment is recognised by the account it was sent as.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "pending");
    host.use_token(&app, &reference, "token-b").await;
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(
        (host.posts(issue), marked(issue, planned.marker).len()),
        (1, 1)
    );
    assert_eq!(
        writers(planned.run).await.0,
        vec![IssueHost::WRITER as i64],
        "no write went out as the new account"
    );
    host.use_token(&app, &reference, "token-a").await;

    // A copied marker. Someone repeats the marker in a comment of their own and the
    // original is gone: that is not ORBIT's comment. It is held, not accepted and
    // not answered with a second comment, however often the repair is asked for.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    let original = marked(issue, planned.marker)[0].id;
    host.remove_comment(issue, original);
    let copy = host.write(issue, IssueHost::STRANGER, &planned.body, false, false);
    for _ in 0..2 {
        let (status, comment, _) = update_issue(&app, planned.run).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(comment["state"], "needs_review", "{comment}");
        assert_eq!(comment["reason"], json!(MarkerHold::ForeignAuthor.reason()));
        assert_eq!(comment["hold"], "foreign_marker");
        assert!(comment.get("nextAttemptAt").is_none(), "{comment}");
        assert!(comment.get("remoteId").is_none(), "{comment}");
    }
    assert_eq!(host.posts(issue), 1);
    // The person removes the copy and asks again: now nothing carries the marker,
    // and the one comment is posted.
    host.remove_comment(issue, copy);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert!(comment.get("hold").is_none(), "{comment}");
    let on_issue = marked(issue, planned.marker);
    assert_eq!((host.posts(issue), on_issue.len()), (2, 1));
    assert_eq!(on_issue[0].author, IssueHost::WRITER);

    // A copy next to the original changes nothing: ORBIT's own comment is the one
    // recorded, and the copy is mentioned.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    let original = marked(issue, planned.marker)[0].id;
    host.write(issue, IssueHost::STRANGER, &planned.body, false, false);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(comment["remoteId"], json!(original));
    assert_eq!(
        comment["reason"],
        "Another comment on the issue repeats this run's marker."
    );
    assert_eq!(host.posts(issue), 1);

    // The comment is there twice from ORBIT's own account: held until one is gone.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    let extra = host.write(issue, IssueHost::WRITER, &planned.body, false, false);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "needs_review");
    assert_eq!(comment["reason"], json!(MarkerHold::Duplicate.reason()));
    assert_eq!(comment["hold"], "duplicate_comment");
    host.remove_comment(issue, extra);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized");
    assert_eq!(host.posts(issue), 1);

    // The marker is on the issue before ORBIT sent anything: nobody could have it
    // from ORBIT's comment, so it is held whoever wrote it.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.write(issue, IssueHost::WRITER, &planned.body, false, false);
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "needs_review", "{comment}");
    assert_eq!(comment["reason"], json!(MarkerHold::ForeignAuthor.reason()));
    assert_eq!(labels["state"], "synchronized");
    assert_eq!(host.posts(issue), 0);

    // A credential whose account the code host does not reveal. An answered write
    // needs no author. After a lost answer the marked comment cannot be attributed,
    // so it is held; it is never posted again.
    host.use_token(&app, &reference, "token-hidden").await;
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    let (ids, unknown, ..) = writers(planned.run).await;
    assert_eq!((ids, unknown), (vec![], true));
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    for _ in 0..2 {
        let (_, comment, _) = update_issue(&app, planned.run).await;
        assert_eq!(comment["state"], "needs_review", "{comment}");
        assert_eq!(comment["reason"], json!(MarkerHold::UnknownWriter.reason()));
        assert_eq!(comment["hold"], "unknown_writer");
    }
    assert_eq!(host.posts(issue), 1);
    host.use_token(&app, &reference, "token-a").await;

    // An operation whose write went out before accounts were recorded keeps the
    // earlier rule: the marker decides.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    sqlx::query(
        "UPDATE team_issue_sync SET write_sent_at = now() WHERE team_run_id = $1 AND operation = 'comment'",
    )
    .bind(planned.run)
    .execute(&pool)
    .await
    .unwrap();
    let earlier = host.write(issue, IssueHost::ROTATED, &planned.body, false, false);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(comment["remoteId"], json!(earlier));
    assert_eq!(host.posts(issue), 0);

    // Pagination. The lost comment sits between 250 others, with a system note that
    // repeats the marker and, on GitLab, hundreds of notes from before the plan. It
    // is found in pages of 100, and the old notes are not read.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    for at in 0..400 {
        host.write(
            issue,
            IssueHost::STRANGER,
            &format!("old {at}"),
            false,
            true,
        );
    }
    for at in 0..120 {
        host.write(
            issue,
            IssueHost::STRANGER,
            &format!("before {at}"),
            false,
            false,
        );
    }
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    let own = marked(issue, planned.marker)[0].id;
    for at in 0..130 {
        host.write(
            issue,
            IssueHost::STRANGER,
            &format!("after {at}"),
            false,
            false,
        );
    }
    if gitlab {
        host.write(issue, IssueHost::STRANGER, &planned.body, true, false);
    }
    let before = host.listings(issue).len();
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(comment["remoteId"], json!(own));
    assert_eq!(host.posts(issue), 1);
    let pages = host.listings(issue)[before..].to_vec();
    // 251 comments (252 with the system note): three pages, and the fourth is
    // never asked for because the third is short or ends in an old note.
    assert_eq!(pages.len(), 3, "{pages:?}");
    for (at, query) in pages.iter().enumerate() {
        assert!(query.contains("per_page=100"), "{query}");
        assert!(query.contains(&format!("page={}", at + 1)), "{query}");
        if gitlab {
            assert!(
                query.contains("sort=desc")
                    && query.contains("order_by=created_at")
                    && query.contains("activity_filter=only_comments"),
                "{query}"
            );
        } else {
            assert!(query.contains("since="), "{query}");
        }
    }

    // More comments than ORBIT reads, and a write that was never confirmed: it
    // cannot tell, says so, and posts nothing.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    host.remove_comment(issue, marked(issue, planned.marker)[0].id);
    for at in 0..1000 {
        host.write(
            issue,
            IssueHost::STRANGER,
            &format!("noise {at}"),
            false,
            false,
        );
    }
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "needs_review", "{comment}");
    assert_eq!(
        comment["reason"],
        "The issue has too many comments to tell whether the completion comment was posted."
    );
    assert!(
        comment.get("hold").is_none(),
        "an unconfirmed write, not a hold"
    );
    assert_eq!(host.posts(issue), 1);

    // Missing permissions. A refusal changed nothing: each operation says what was
    // refused, is retried on the schedule and ends as failed, not as uncertain.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-refused");
    host.fault("labels-refused");
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(
        (&comment["state"], &comment["reason"]),
        (
            &json!("pending"),
            &json!(format!("{name} answered 403 to the comment."))
        )
    );
    assert_eq!(
        (&labels["state"], &labels["reason"]),
        (
            &json!("pending"),
            &json!(format!("{name} answered 403 to the label update."))
        )
    );
    for _ in 0..orbit_contracts::issue_sync::SYNC_BACKOFF_MINUTES.len() {
        sqlx::query(
            "UPDATE team_issue_sync SET next_attempt_at = now() WHERE team_run_id = $1 AND state = 'pending'",
        )
        .bind(planned.run)
        .execute(&pool)
        .await
        .unwrap();
        orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
            .await
            .unwrap();
    }
    let (_, listed) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{}/issue-sync", planned.run)),
    )
    .await;
    for operation in listed.as_array().unwrap() {
        assert_eq!(operation["state"], "failed", "{operation}");
        assert!(operation.get("nextAttemptAt").is_none());
    }
    assert!(marked(issue, planned.marker).is_empty());
    assert_eq!(host.labels(issue), ["agent-in-progress", "keep"]);
    // Access is granted: the repair writes each once.
    host.clear_faults();
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("synchronized"), &json!("synchronized"))
    );
    assert_eq!(marked(issue, planned.marker).len(), 1);
    assert_eq!(host.labels(issue), done);

    // No access at all answers 404, as GitLab does for a project the token cannot
    // see: a refusal like any other, named by what was asked.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("no-access");
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(
        comment["reason"],
        json!(format!("{name} answered 404 to the comment list."))
    );
    assert_eq!(
        labels["reason"],
        json!(format!("{name} answered 404 to the issue read."))
    );
    assert_eq!(host.posts(issue), 0);
    host.clear_faults();
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("synchronized"), &json!("synchronized"))
    );

    // Partial success of a label update, and a person's label added meanwhile.
    let (issue, with) = plan(false);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    if gitlab {
        // The one request arrived and its answer was lost: the next attempt reads
        // the issue, finds nothing left to do and sends nothing.
        host.fault("labels-lost");
        let (_, _, labels) = update_issue(&app, planned.run).await;
        assert_eq!(
            (&labels["state"], &labels["reason"]),
            (
                &json!("pending"),
                &json!("GitLab answered 502 to the label update.")
            )
        );
        host.add_label(issue, "urgent");
        let (_, _, labels) = update_issue(&app, planned.run).await;
        assert_eq!(labels["state"], "synchronized", "{labels}");
        assert_eq!(host.label_writes(issue).len(), 1);
    } else {
        // The label was added and the removal failed: the next attempt sends only
        // the removal.
        host.fault("remove-down");
        let (_, _, labels) = update_issue(&app, planned.run).await;
        assert_eq!(
            (&labels["state"], &labels["reason"]),
            (
                &json!("pending"),
                &json!("GitHub answered 500 to the label update.")
            )
        );
        assert_eq!(
            host.labels(issue),
            ["agent-in-progress", "keep", "agent-done"]
        );
        host.clear_faults();
        host.add_label(issue, "urgent");
        let (_, _, labels) = update_issue(&app, planned.run).await;
        assert_eq!(labels["state"], "synchronized", "{labels}");
        assert_eq!(
            host.label_writes(issue)[2..],
            [json!({"remove": "agent-in-progress"})]
        );
    }
    assert_eq!(host.labels(issue), ["keep", "agent-done", "urgent"]);
    // A label added between ORBIT's read and its write stays: the write names its
    // own labels only.
    let (issue, with) = plan(false);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("labels-race");
    let (_, _, labels) = update_issue(&app, planned.run).await;
    assert_eq!(labels["state"], "synchronized", "{labels}");
    assert_eq!(host.labels(issue), ["keep", "urgent", "agent-done"]);

    // Concurrent repairs and a scheduled pass: one comment, one label update.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    let (first, second, third, pass) = tokio::join!(
        update_issue(&app, planned.run),
        update_issue(&app, planned.run),
        update_issue(&app, planned.run),
        orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id)),
    );
    pass.unwrap();
    assert!(
        [first.0, second.0, third.0].contains(&StatusCode::OK),
        "one of them did the work"
    );
    let (_, listed) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{}/issue-sync", planned.run)),
    )
    .await;
    for operation in listed.as_array().unwrap() {
        assert_eq!(operation["state"], "synchronized", "{operation}");
    }
    assert_eq!(
        (host.posts(issue), marked(issue, planned.marker).len()),
        (1, 1)
    );
    assert_eq!(host.label_writes(issue), expected_writes);
    assert_eq!(host.labels(issue), done);

    // An operation belongs to the code host and the instance it was planned for.
    // A team pointed elsewhere since then sends nothing anywhere.
    let other = if gitlab { "github" } else { "gitlab" };
    for (pinned, reason) in [
        (
            (
                if gitlab { "gitlab" } else { "github" },
                Some("https://elsewhere.example.test"),
            ),
            "The work source connection now points at another instance.",
        ),
        (
            (other, None),
            "The team's work source now points at another code host.",
        ),
    ] {
        let (issue, with) = plan(true);
        let planned = plan_sync(&app, &host, team, issue, with, Some(pinned)).await;
        runs.push(planned.run);
        let (_, comment, labels) = update_issue(&app, planned.run).await;
        for operation in [&comment, &labels] {
            assert_eq!(
                (&operation["state"], &operation["reason"]),
                (&json!("failed"), &json!(reason)),
                "{operation}"
            );
        }
        assert_eq!(host.touched(issue), 0);
    }

    // Every request was about one of these issues, and no run was started, stepped
    // or repeated by any of the repairs: each still has the one execution it began
    // with.
    assert_eq!(host.state.lock().unwrap().unexpected, Vec::<String>::new());
    // Every recorded GitLab operation named the project by its id.
    assert_eq!(host.state.lock().unwrap().by_path, 0);
    for run in runs {
        assert_eq!(
            app.store
                .team_run_execution_statuses(run)
                .await
                .unwrap()
                .len(),
            1
        );
    }
}

/// #701, the path that did not change: a team without a completion policy has no
/// stored decision, so its issue is updated in one pass when the run ends, on both
/// code hosts. No operations are recorded and there is nothing to repair on its own.
/// Its known limit is shown here as it is: the comment goes first, so a pass whose
/// label update fails is repeated with its comment.
async fn runs_without_a_policy_keep_the_single_pass(gitlab: bool) {
    // This test counts comments while its run is pending; no global pass may replay it.
    let _alone = OUTCOME_PASS.read().await;
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let host = IssueHost::start(gitlab).await;
    let (team, _) = host.team(&app, "token-a").await;
    let replay = |run: Uuid| {
        let app = &app;
        async move {
            let run = app.store.get_team_run(app.org_id, run).await.unwrap();
            orbit_api::team_runs::replay_outcome(&app.state, &run).await
        }
    };
    let start = |issue: u64| {
        let (app, key) = (&app, format!("{}#{issue}", host.repository()));
        async move {
            let (status, body, item) =
                run_queue_item(app, team, &key, json!({"task": "do it"})).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
            app.store
                .finish_team_run(run, "succeeded", Some(&json!({"summary": "done"})), None)
                .await
                .unwrap()
                .unwrap();
            (run, item)
        }
    };

    // One pass: the comment, then the labels by name. The label the source does not
    // own stays.
    let (run, item) = start(1).await;
    replay(run).await.unwrap();
    let closed = store.get_team_queue_item(app.org_id, item).await.unwrap();
    assert_eq!(
        (closed.status.as_str(), closed.delivery.as_deref()),
        ("succeeded", None)
    );
    let comments = host.comments(1);
    assert_eq!(comments.len(), 1);
    // Plain text without a marker: nothing looks for this comment again.
    assert_eq!(comments[0].body, "ORBIT agent team completed this issue.");
    assert_eq!(host.labels(1), ["keep", "agent-done"]);
    // No recorded operations, so the run page shows no issue state and a repair has
    // nothing to act on. The pass never asks which account it writes as.
    let (_, listed) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{run}/issue-sync")),
    )
    .await;
    assert_eq!(listed, json!([]));
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run}/issue-sync/retry"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(host.state.lock().unwrap().account_reads, 0);
    // The done label means the pass was applied: a replay writes nothing.
    replay(run).await.unwrap();
    assert_eq!(host.posts(1), 1);

    // The known limit. The label update is refused, so the pass fails as a whole and
    // the item stays open; each repetition posts the comment again until the labels
    // can be written.
    let (run, item) = start(2).await;
    host.fault("labels-refused");
    assert!(replay(run).await.is_err());
    assert_eq!(
        store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap()
            .status,
        "running"
    );
    assert_eq!(host.posts(2), 1);
    assert!(replay(run).await.is_err());
    assert_eq!(host.posts(2), 2, "the comment is repeated with the pass");
    host.clear_faults();
    replay(run).await.unwrap();
    assert_eq!((host.posts(2), host.comments(2).len()), (3, 3));
    assert_eq!(host.labels(2), ["keep", "agent-done"]);
    assert_eq!(
        store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap()
            .status,
        "succeeded"
    );
    replay(run).await.unwrap();
    assert_eq!(host.posts(2), 3);
    assert_eq!(host.state.lock().unwrap().unexpected, Vec::<String>::new());
}

// --- #703: broker-only access and provider readiness -------------------------------

/// A claim as a worker sends it, with the declaration given (or none).
fn claim_declaring(token: &str, worker: &str, guarantees: Option<Value>) -> Request<Body> {
    let mut body = json!({"workerId": worker, "harnesses": ["mock"], "target": "local"});
    if let Some(guarantees) = guarantees {
        body["guarantees"] = guarantees;
    }
    worker_request("POST", "/api/v1/worker/claim", token, Some(body))
}

/// The context of an execution as a worker started for it fetches it, declaring
/// `guarantees` in the header, or nothing.
fn context_declaring(token: &str, execution: Uuid, guarantees: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/worker/executions/{execution}/context"))
        .header("authorization", format!("Bearer {token}"));
    if let Some(guarantees) = guarantees {
        builder = builder.header(
            orbit_contracts::WORKER_GUARANTEES_HEADER,
            guarantees.to_string(),
        );
    }
    builder.body(Body::empty()).unwrap()
}

/// A worker token of a profile, and the token's id.
async fn profile_worker_token(app: &TestApp, profile: Option<Uuid>, name: &str) -> (String, Uuid) {
    let issued = orbit_security::issue_worker_token();
    let record = app
        .store
        .create_worker_token(
            app.org_id,
            profile,
            name,
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    (issued.token, record.id)
}

/// A mock worker profile that gives `gh` and/or `glab` a token, with inline
/// environment mappings.
async fn cli_profile(app: &TestApp, name: &str, glab: bool, gh: bool, mappings: Value) -> Uuid {
    app.store
        .create_worker_profile(
            app.org_id,
            name,
            "mock",
            "local",
            "process",
            "orbit-worker",
            "test",
            "all",
            &[],
            &[],
            None,
            None,
            None,
            &json!({}),
            &mappings,
            &json!({}),
            false,
            false,
            glab,
            gh,
            &json!({}),
        )
        .await
        .unwrap()
        .id
}

/// Give a connection a credential.
async fn give_credential(app: &TestApp, connection: Uuid, value: &str) {
    let reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new(value),
            "test",
        )
        .await
        .unwrap();
    sqlx::query("UPDATE connections SET credential_ref = $1 WHERE id = $2")
        .bind(&reference)
        .bind(connection)
        .execute(&raw_pool().await)
        .await
        .unwrap();
}

const GITHUB_CHANGE: &str = r#"{"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main","headPrefix":"orbit/","requiredChecks":["node-test-v1"]}}"#;

/// A GitHub team with a tested-change policy and one queued item started: the team,
/// its run and the run's one execution.
async fn github_policy_run(app: &TestApp, key: &str) -> (Uuid, Uuid, Uuid) {
    let (team, _) = github_outcome_fixture(app).await;
    let mut source = app
        .store
        .get_agent_team(app.org_id, team)
        .await
        .unwrap()
        .definition["workSource"]
        .clone();
    source["completionPolicy"] = serde_json::from_str(GITHUB_CHANGE).unwrap();
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team}"),
            json!({"workSource": source}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (run, execution) = start_policy_item(app, team, key).await;
    (team, run, execution)
}

async fn start_policy_item(app: &TestApp, team: Uuid, key: &str) -> (Uuid, Uuid) {
    let (status, body, _) = run_queue_item(app, team, key, json!({})).await;
    assert!(status.is_success(), "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let execution: Uuid = sqlx::query_scalar(
        "SELECT id FROM executions WHERE team_run_id = $1 AND status = 'queued'",
    )
    .bind(run)
    .fetch_one(&raw_pool().await)
    .await
    .unwrap();
    (run, execution)
}

/// One heartbeat of a worker, with what it declares and found.
async fn heartbeat_declaring(
    app: &TestApp,
    token: &str,
    worker: &str,
    tools: &[&str],
    guarantees: Option<Value>,
    isolation: Value,
) {
    let mut body = json!({
        "workerId": worker, "harnesses": ["mock"], "target": "local", "version": "9.9.9",
        "tools": tools.iter().map(|slug| json!({"slug": slug})).collect::<Vec<_>>(),
        "isolation": isolation,
    });
    if let Some(guarantees) = guarantees {
        body["guarantees"] = guarantees;
    }
    let (status, body) = send(
        &app.router,
        worker_request("POST", "/api/v1/worker/heartbeat", token, Some(body)),
    )
    .await;
    assert!(status.is_success(), "{body}");
}

fn problem_codes(readiness: &Value) -> Vec<(String, bool)> {
    readiness["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| {
            (
                problem["code"].as_str().unwrap().to_owned(),
                problem["blocking"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// #670: a price list is the operator's own and is never rewritten, a verdict is a
/// reviewer's decision, and the measures of a window come back with what is unknown
/// left unknown.
#[tokio::test]
async fn task_measures_prices_and_verdicts_over_the_api() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let pool = raw_pool().await;

    // A price list is checked as a whole.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/model-prices",
            json!({
                "version": " ", "currency": "eur", "effectiveFrom": "2026-11-01T00:00:00Z",
                "prices": [
                    {"model": "sonnet", "basis": "metered", "inputMicrosPerMillion": 1},
                    {"model": "acme/flat", "basis": "subscription", "inputMicrosPerMillion": 5},
                    {"model": "acme/flat", "basis": "estimated", "outputMicrosPerMillion": -1}
                ]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let paths: Vec<&str> = body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "version",
            "currency",
            "prices[0].model",
            "prices[1].basis",
            "prices[2].model",
            "prices[2].inputMicrosPerMillion"
        ]
    );
    let list = json!({
        "version": "2026-11", "currency": "EUR", "effectiveFrom": "2026-11-01T00:00:00Z",
        "prices": [
            {"model": "anthropic/sonnet", "basis": "metered",
             "inputMicrosPerMillion": 3_000_000, "outputMicrosPerMillion": 15_000_000},
            {"model": "acme/flat", "basis": "subscription"}
        ]
    });
    let (status, body) = send(&app.router, post("/api/v1/model-prices", list.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["prices"].as_array().unwrap().len(), 2);
    // The same version again: refused, and nothing is replaced.
    let (status, body) = send(&app.router, post("/api/v1/model-prices", list)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = send(&app.router, get("/api/v1/model-prices")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["prices"].as_array().unwrap().len(), 2);
    assert_eq!(body["prices"][0]["basis"], "subscription", "{body}");

    // One task: an item with one attempt, an execution with tokens and a known model.
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            "measures-owner@test.local",
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();
    sqlx::query("UPDATE agent_versions SET spec = jsonb_set(spec, '{model}', $2) WHERE id = $1")
        .bind(version.id)
        .bind(json!({"management": "platform", "provider": "anthropic", "model": "sonnet"}))
        .execute(&pool)
        .await
        .unwrap();
    let team = make_team(&app, vec![agent.id], json!({})).await;
    let item = app
        .store
        .try_enqueue_team_item(
            app.org_id,
            team,
            "acme/app#7",
            Some("acme/app"),
            &json!({}),
            1,
        )
        .await
        .unwrap()
        .unwrap();
    let run = app
        .store
        .create_team_run(
            app.org_id,
            team,
            &json!({"queueItemId": item.id, "startedBy": "automatic"}),
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE team_runs SET created_at = now() - interval '2 hours',
                finished_at = now() - interval '1 hour', status = 'succeeded',
                delivery = '{\"result\":\"completed\"}' WHERE id = $1",
    )
    .bind(run.id)
    .execute(&pool)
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
            input: json!({ "task": "x" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(owner.id),
            idempotency_key: None,
            team_run_id: Some(run.id),
            team_step_index: Some(0),
        })
        .await
        .unwrap();
    sqlx::query(
        "UPDATE executions SET created_at = now() - interval '2 hours', status = 'succeeded',
                finished_at = now() - interval '1 hour',
                usage = '{\"inputTokens\":100000,\"outputTokens\":10000}' WHERE id = $1",
    )
    .bind(execution.id)
    .execute(&pool)
    .await
    .unwrap();

    // Before a verdict: delivered, and nobody has said it is accepted.
    let (status, body) = send(&app.router, get("/api/v1/task-measures")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"]["tasks"], 1, "{body}");
    assert_eq!(body["total"]["byDisposition"]["unresolved"], 1);
    assert_eq!(body["total"]["acceptedChanges"], 0);
    assert_eq!(
        body["total"]["costPerAcceptedChange"]["noValue"],
        "no_accepted_change"
    );
    assert_eq!(body["tasks"][0]["disposition"], "unresolved");

    // A verdict is one of three words, on an item of that team.
    let verdict = format!("/api/v1/agent-teams/{team}/queue/{}/verdict", item.id);
    let (status, _) = send(&app.router, post(&verdict, json!({"verdict": "merged"}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let other_team = make_team(&app, vec![agent.id], json!({})).await;
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{other_team}/queue/{}/verdict", item.id),
            json!({"verdict": "accepted"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Someone who may read and not decide can see the measures and not set a verdict
    // or a price.
    let viewer = app
        .store
        .ensure_user(
            app.org_id,
            "measures-viewer@test.local",
            "Viewer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, viewer.id, "measures-viewer").await;
    let (status, _) = send(
        &app.router,
        auth_post(&verdict, &token, json!({"verdict": "accepted"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/model-prices",
            &token,
            json!({
                "version": "2027-01", "currency": "EUR", "effectiveFrom": "2027-01-01T00:00:00Z",
                "prices": [{"model": "acme/other", "basis": "subscription"}]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = send(&app.router, auth_get("/api/v1/task-measures", &token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"]["tasks"], 1);

    let (status, body) = send(&app.router, post(&verdict, json!({"verdict": "accepted"}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["verdict"], "accepted");

    let (status, body) = send(&app.router, get("/api/v1/task-measures")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let total = &body["total"];
    assert_eq!(total["byDisposition"]["accepted_by_human"], 1, "{body}");
    assert_eq!(total["byDisposition"]["unresolved"], 0);
    assert_eq!(
        (&total["acceptedChanges"], &total["mergedChanges"]),
        (&json!(1), &json!(0))
    );
    // 0.30 + 0.15, metered, for one accepted change.
    assert_eq!(total["cost"]["byCurrency"]["EUR"]["meteredMicros"], 450_000);
    assert_eq!(total["costPerAcceptedChange"]["byCurrency"]["EUR"], 450_000);
    assert_eq!(total["costPerAcceptedChange"]["lowerBound"], false);
    assert_eq!(total["costPerAcceptedChange"]["noValue"], Value::Null);
    let task = &body["tasks"][0];
    assert_eq!(task["key"], format!("item:{}", item.id));
    assert_eq!(task["stableKey"], false);
    assert_eq!(task["deliverySeconds"], 3600);
    // Not observed is not zero.
    assert_eq!(task["activeHumanSeconds"], Value::Null);
    assert_eq!(task["correctiveEdits"], Value::Null);
    assert_eq!(task["firstResultSeconds"], Value::Null);
    assert_eq!(body["tasksOmitted"], 0);
    assert_eq!(body["segments"].as_array().unwrap().len(), 1);
    assert_eq!(task["interventions"], 0);

    // A person cancels the item and retries it: two interventions, read from what the
    // queue's own handlers record.
    for action in ["cancel", "retry"] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{team}/queue/{}/{action}", item.id),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{action}: {body}");
    }
    let (_, body) = send(&app.router, get("/api/v1/task-measures")).await;
    assert_eq!(body["tasks"][0]["interventions"], 2, "{body}");
    assert_eq!(body["total"]["interventions"], 2);

    // The window: a filter on another team, an end before the task, and limits.
    let (_, body) = send(
        &app.router,
        get(&format!("/api/v1/task-measures?teamId={other_team}")),
    )
    .await;
    assert_eq!(body["total"]["tasks"], 0, "{body}");
    assert_eq!(
        body["total"]["costPerAcceptedChange"]["noValue"],
        "no_accepted_change"
    );
    let (status, body) = send(
        &app.router,
        get("/api/v1/task-measures?from=2020-01-01T00:00:00Z&until=2020-06-01T00:00:00Z"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"]["tasks"], 0);
    for query in [
        "from=2020-06-01T00:00:00Z&until=2020-01-01T00:00:00Z",
        "from=2020-01-01T00:00:00Z&until=2021-06-01T00:00:00Z",
        "from=2999-01-01T00:00:00Z",
    ] {
        let (status, body) =
            send(&app.router, get(&format!("/api/v1/task-measures?{query}"))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}: {body}");
        assert_eq!(body["error"]["code"], "validation_error");
    }
    // An end in the future is the present: the window is closed when it is read.
    let (status, body) = send(
        &app.router,
        get("/api/v1/task-measures?until=2999-01-01T00:00:00Z"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let until: chrono::DateTime<chrono::Utc> = body["until"].as_str().unwrap().parse().unwrap();
    assert!(until <= chrono::Utc::now());
    assert_eq!(body["total"]["tasks"], 1);
}
