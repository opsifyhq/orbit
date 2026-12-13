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

#[tokio::test]
async fn approvals_can_be_listed_and_decided() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = APPROVAL_SETTINGS_LOCK.lock().await;
    reset_approval_policy(&app).await;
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

/// Every provider kind the contract defines can be stored. The database check on
/// `providers.kind` once lagged behind the enum, which turned a valid request into a 500.
#[tokio::test]
async fn every_provider_kind_can_be_saved() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let cases = [
        (
            "openai_compatible",
            json!({ "baseUrl": "http://localhost:9999/v1", "model": "qwen" }),
        ),
        (
            "anthropic",
            json!({ "baseUrl": "http://localhost:9998/v1", "model": "claude-sonnet-5-5" }),
        ),
        ("harness_managed", json!({ "harness": "opencode" })),
    ];
    for (kind, config) in cases {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/providers",
                json!({ "name": format!("Kind {kind}"), "kind": kind, "config": config }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{kind}: {body}");
        assert_eq!(body["kind"], kind, "{body}");
    }

    let (status, body) = send(&app.router, get("/api/v1/providers")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let kinds: Vec<&str> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|provider| provider["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"anthropic"), "{kinds:?}");
}

#[tokio::test]
async fn provider_can_be_created_disabled() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({
                "name": format!("Off {}", Uuid::now_v7()),
                "kind": "harness_managed",
                "config": { "harness": "opencode" },
                "enabled": false
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["enabled"], false, "{body}");
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({ "name": format!("On {}", Uuid::now_v7()), "kind": "harness_managed", "config": { "harness": "opencode" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["enabled"], true, "enabled is the default");
}

#[tokio::test]
async fn tested_endpoint_provider_can_still_be_edited() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({
                "name": format!("Tested {}", Uuid::now_v7()),
                "kind": "openai_compatible",
                "config": { "baseUrl": "http://10.1.2.3:9999/v1", "model": "qwen" }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    // What a successful Test stores: the discovered catalog under `settings.models`.
    let tested = json!({
        "baseUrl": "http://10.1.2.3:9999/v1",
        "model": "qwen",
        "settings": { "models": ["qwen", "llama"] }
    });
    app.store
        .update_provider(app.org_id, id, None, Some(&tested), None, None)
        .await
        .unwrap();

    // The form sends the stored config back with one field changed.
    let mut edited = tested.clone();
    edited["model"] = json!("llama");
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/providers/{id}"),
            json!({ "config": edited }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["config"]["model"], "llama");
    assert_eq!(
        body["config"]["settings"]["models"],
        json!(["qwen", "llama"])
    );
}

#[tokio::test]
async fn provider_credentials_are_write_only() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let body = json!({
        "name": "Test Gateway",
        "kind": "openai_compatible",
        "config": { "baseUrl": "http://localhost:9999/v1", "model": "qwen" },
        "credential": "sk-test-should-never-leak"
    });
    let (status, body) = send(&app.router, post("/api/v1/providers", body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["hasCredential"], true);
    assert!(!body.to_string().contains("sk-test-should-never-leak"));
    let provider_id = body["id"].as_str().unwrap();

    let (status, body) = send(&app.router, get("/api/v1/providers")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.to_string().contains("sk-test-should-never-leak"));
    assert_eq!(body["items"][0]["hasCredential"], true);

    // Secrets are stored encrypted.
    let ciphertext: String =
        sqlx::query_scalar("SELECT ciphertext FROM secrets WHERE reference LIKE 'provider/%'")
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert!(!ciphertext.contains("sk-test-should-never-leak"));

    // Invalid provider config is rejected before persistence.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({ "name": "Bad", "kind": "openai_compatible", "config": { "baseUrl": "ftp://x", "model": "m" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "validation_error");

    // Reading one provider returns the same view as the list: no credential, no reference.
    let (status, body) = send(
        &app.router,
        get(&format!("/api/v1/providers/{provider_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["hasCredential"], true);
    assert!(body.get("secretRef").is_none());
    assert!(body.get("credential").is_none());
    assert!(!body.to_string().contains("sk-"), "{body}");
}

#[tokio::test]
async fn connections_are_org_scoped_and_credentials_hidden() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let body = json!({
        "connectorSlug": "telegram",
        "name": "Telegram Bot",
        "credential": "123456:bot-secret",
        "scopes": ["messages.list"]
    });
    let (status, body) = send(&app.router, post("/api/v1/connections", body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["hasCredential"], true);
    assert_eq!(body["connectorSlug"], "telegram");
    assert!(!body.to_string().contains("bot-secret"));
    let connection_id = body["id"].as_str().unwrap().to_string();

    let (status, body) = send(&app.router, get("/api/v1/connections")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);

    // Unknown connector → 404
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({ "connectorSlug": "nope", "name": "x" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");

    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/connections/{connection_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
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

/// #438: a token lifetime outside 1..=3650 days is refused, not turned into a token that
/// never expires.
#[tokio::test]
async fn api_token_lifetime_must_be_positive_and_bounded() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for days in [-1, 0, 3651] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/api-tokens",
                json!({ "name": "ci", "scopes": ["agents:read"], "expiresInDays": days }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{days}: {body}");
        assert_eq!(body["error"]["details"][0]["path"], "expiresInDays");
    }
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/api-tokens",
            json!({ "name": "ci", "scopes": ["agents:read"], "expiresInDays": 30 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["expiresAt"].is_string(), "{body}");
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/api-tokens",
            json!({ "name": "forever", "scopes": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["expiresAt"].is_null(), "{body}");
}

#[tokio::test]
async fn private_agents_are_hidden_from_other_users() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(app.org_id, "alice@test.local", "Alice", UserRole::Operator)
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(app.org_id, "bob@test.local", "Bob", UserRole::Operator)
        .await
        .unwrap();
    let alice_agent = create_demo_agent(&app.store, app.org_id, alice.id).await;
    let bob_agent = create_demo_agent(&app.store, app.org_id, bob.id).await;
    make_private(&app.store, app.org_id, "agents", alice_agent, alice.id).await;
    make_private(&app.store, app.org_id, "agents", bob_agent, bob.id).await;
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;

    let (status, body) = send(&app.router, auth_get("/api/v1/agents", &alice_token)).await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    assert!(items.iter().all(|item| item["id"] != bob_agent.to_string()));
    assert!(items
        .iter()
        .any(|item| item["id"] == alice_agent.to_string()));

    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/agents/{bob_agent}"), &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/agents/{alice_agent}"), &bob_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/agents/{alice_agent}"), &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = send(
        &app.router,
        auth_delete(&format!("/api/v1/agents/{alice_agent}"), &bob_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/agents/{alice_agent}"),
            &bob_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/agents/{alice_agent}/export"), &bob_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{alice_agent}/executions"),
            &bob_token,
            json!({ "task": "cross-team execution" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Sharing to org visibility makes the same resource visible again.
    app.store
        .set_resource_visibility(app.org_id, "agents", bob_agent, "org", None)
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/agents/{bob_agent}"), &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Back to private: hidden again.
    app.store
        .set_resource_visibility(app.org_id, "agents", bob_agent, "private", None)
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/agents/{bob_agent}"), &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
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

#[tokio::test]
async fn private_skills_are_hidden_from_other_users() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "skills-alice@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            "skills-bob@test.local",
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;

    let (status, alice_skill) = send(
        &app.router,
        auth_post(
            "/api/v1/skills",
            &alice_token,
            json!({
                "name": "Alice skill",
                "slug": "alice-skill",
                "content": "alice",
                "files": {}
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, bob_skill) = send(
        &app.router,
        auth_post(
            "/api/v1/skills",
            &bob_token,
            json!({
                "name": "Bob skill",
                "slug": "bob-skill",
                "content": "bob",
                "files": {}
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let alice_id = alice_skill["id"].as_str().unwrap();
    let bob_id = bob_skill["id"].as_str().unwrap();
    for id in [alice_id, bob_id] {
        app.store
            .set_resource_visibility(
                app.org_id,
                "skills",
                Uuid::parse_str(id).unwrap(),
                "private",
                None,
            )
            .await
            .unwrap();
    }

    let (status, body) = send(&app.router, auth_get("/api/v1/skills", &alice_token)).await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    assert!(items.iter().any(|item| item["id"] == alice_id));
    assert!(items.iter().all(|item| item["id"] != bob_id));

    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/skills/{bob_id}"), &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send(
        &app.router,
        auth_delete(&format!("/api/v1/skills/{bob_id}"), &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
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
async fn private_resources_are_hidden_from_other_users() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "res-alice@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(app.org_id, "res-bob@test.local", "Bob", UserRole::Operator)
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let alice_agent = create_demo_agent(&app.store, app.org_id, alice.id).await;
    let bob_agent = create_demo_agent(&app.store, app.org_id, bob.id).await;
    let connector = app
        .store
        .get_connector_by_slug(app.org_id, "webhook")
        .await
        .unwrap()
        .expect("webhook connector");

    let alice_provider = app
        .store
        .create_provider(
            app.org_id,
            "Alice provider",
            "openai_compatible",
            &json!({ "baseUrl": "http://127.0.0.1:9/v1" }),
            None,
            true,
        )
        .await
        .unwrap();
    let bob_provider = app
        .store
        .create_provider(
            app.org_id,
            "Bob provider",
            "openai_compatible",
            &json!({ "baseUrl": "http://127.0.0.1:9/v1" }),
            None,
            true,
        )
        .await
        .unwrap();
    let alice_connection = app
        .store
        .create_connection(
            app.org_id,
            connector.id,
            "Alice webhook",
            &json!({ "url": "http://127.0.0.1:9/alice" }),
            &[],
            None,
            Some(alice.id),
        )
        .await
        .unwrap();
    let bob_connection = app
        .store
        .create_connection(
            app.org_id,
            connector.id,
            "Bob webhook",
            &json!({ "url": "http://127.0.0.1:9/bob" }),
            &[],
            None,
            Some(bob.id),
        )
        .await
        .unwrap();
    let alice_worker = app
        .store
        .create_worker_profile(
            app.org_id,
            "Alice worker",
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
        .unwrap();
    let bob_worker = app
        .store
        .create_worker_profile(
            app.org_id,
            "Bob worker",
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
        .unwrap();
    let alice_trigger = app
        .store
        .create_trigger(app.org_id, alice_agent, "manual", None, json!({}), true)
        .await
        .unwrap();
    let bob_trigger = app
        .store
        .create_trigger(app.org_id, bob_agent, "manual", None, json!({}), true)
        .await
        .unwrap();
    let alice_policy = app
        .store
        .create_tool_policy(
            app.org_id,
            None,
            "Alice policy",
            100,
            true,
            "allow",
            &json!({}),
            None,
            None,
        )
        .await
        .unwrap();
    let bob_policy = app
        .store
        .create_tool_policy(
            app.org_id,
            None,
            "Bob policy",
            100,
            true,
            "allow",
            &json!({}),
            None,
            None,
        )
        .await
        .unwrap();

    for (table, alice_id, bob_id) in [
        ("providers", alice_provider.id, bob_provider.id),
        ("connections", alice_connection.id, bob_connection.id),
        ("worker_profiles", alice_worker.id, bob_worker.id),
        ("triggers", alice_trigger.id, bob_trigger.id),
        ("tool_policies", alice_policy.id, bob_policy.id),
    ] {
        make_private(&app.store, app.org_id, table, alice_id, alice.id).await;
        make_private(&app.store, app.org_id, table, bob_id, bob.id).await;
    }

    for (path, bob_id, has_get) in [
        ("/api/v1/providers", bob_provider.id, false),
        ("/api/v1/connections", bob_connection.id, false),
        ("/api/v1/worker-profiles", bob_worker.id, true),
        ("/api/v1/triggers", bob_trigger.id, false),
        ("/api/v1/tool-policies", bob_policy.id, false),
    ] {
        let (status, body) = send(&app.router, auth_get(path, &alice_token)).await;
        assert_eq!(status, StatusCode::OK, "{path} list");
        let items = body["items"]
            .as_array()
            .unwrap_or_else(|| panic!("{path} list is not an array"));
        assert!(
            items.iter().all(|item| item["id"] != bob_id.to_string()),
            "{path} leaked another user's resource"
        );

        if has_get {
            let (status, _) = send(
                &app.router,
                auth_get(&format!("{path}/{bob_id}"), &alice_token),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}/{{id}} get");
        }

        let (status, _) = send(
            &app.router,
            auth_delete(&format!("{path}/{bob_id}"), &alice_token),
        )
        .await;
        // Operators lack write permission for some resources; both 403 (RBAC) and
        // 404 (hidden by visibility) are acceptable and must never be 2xx.
        assert!(
            matches!(status, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN),
            "{path}/{{id}} delete returned {status}"
        );
    }

    // The owner still sees their own resource.
    let (status, body) = send(&app.router, auth_get("/api/v1/providers", &bob_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == bob_provider.id.to_string()));
}

#[tokio::test]
async fn private_agent_teams_and_runs_are_hidden_from_other_users() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "team-alice@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(app.org_id, "team-bob@test.local", "Bob", UserRole::Operator)
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let alice_team = app
        .store
        .create_agent_team(
            app.org_id,
            "Alice team",
            "",
            &json!({ "steps": [] }),
            Some(alice.id),
        )
        .await
        .unwrap();
    let bob_team = app
        .store
        .create_agent_team(
            app.org_id,
            "Bob team",
            "",
            &json!({ "steps": [] }),
            Some(bob.id),
        )
        .await
        .unwrap();
    make_private(
        &app.store,
        app.org_id,
        "agent_teams",
        alice_team.id,
        alice.id,
    )
    .await;
    make_private(&app.store, app.org_id, "agent_teams", bob_team.id, bob.id).await;
    let bob_run = app
        .store
        .create_team_run(app.org_id, bob_team.id, &json!({}), Some(bob.id))
        .await
        .unwrap();

    let (status, body) = send(&app.router, auth_get("/api/v1/agent-teams", &alice_token)).await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    assert!(items
        .iter()
        .any(|item| item["id"] == alice_team.id.to_string()));
    assert!(items
        .iter()
        .all(|item| item["id"] != bob_team.id.to_string()));

    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/agent-teams/{}", bob_team.id),
            &alice_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = send(&app.router, auth_get("/api/v1/team-runs", &alice_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["id"] != bob_run.id.to_string()));

    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/team-runs/{}", bob_run.id), &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/runs", bob_team.id),
            &alice_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Bob still sees his own run.
    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/team-runs/{}", bob_run.id), &bob_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn private_execution_events_and_approvals_are_hidden() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "exec-alice@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(app.org_id, "exec-bob@test.local", "Bob", UserRole::Operator)
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let bob_agent = create_demo_agent(&app.store, app.org_id, bob.id).await;
    make_private(&app.store, app.org_id, "agents", bob_agent, bob.id).await;

    let (status, execution) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{bob_agent}/executions"),
            &bob_token,
            json!({ "task": "private execution" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let execution_id = execution["id"].as_str().unwrap();

    for path in [
        format!("/api/v1/executions/{execution_id}"),
        format!("/api/v1/executions/{execution_id}/events"),
        format!("/api/v1/executions/{execution_id}/events/stream"),
    ] {
        let (status, _) = send(&app.router, auth_get(&path, &alice_token)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }

    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/executions/{execution_id}/cancel"),
            &alice_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let approval = app
        .store
        .create_approval(
            app.org_id,
            Uuid::parse_str(execution_id).unwrap(),
            json!({ "action": "deploy" }),
            None,
        )
        .await
        .unwrap();

    let (status, body) = send(&app.router, auth_get("/api/v1/approvals", &alice_token)).await;
    assert!(
        status == StatusCode::FORBIDDEN
            || (status == StatusCode::OK
                && body["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|item| item["id"] != approval.id.to_string()))
    );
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

/// Approval policy is a platform-wide setting; tests that change it must not overlap.
static APPROVAL_SETTINGS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

#[tokio::test]
async fn runtime_stops_after_consecutive_failures() {
    runtime_stops_after_consecutive("failed").await;
}

#[tokio::test]
async fn runtime_stops_after_consecutive_timeouts() {
    runtime_stops_after_consecutive("timed_out").await;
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

#[tokio::test]
async fn approval_decisions_require_use_and_optional_four_eyes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = APPROVAL_SETTINGS_LOCK.lock().await;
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
}

#[tokio::test]
async fn expired_approval_cannot_be_decided_via_api() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = APPROVAL_SETTINGS_LOCK.lock().await;
    reset_approval_policy(&app).await;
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

fn worker_request(method: &str, path: &str, token: &str, body: Option<Value>) -> Request<Body> {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"));
    match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

#[tokio::test]
async fn github_proposals_require_review_and_single_use() {
    use orbit_contracts::proposal::{policy_hash, GitProposal};
    let Some(app) = test_app(true).await else {
        return;
    };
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

/// #659: a reviewer decides in the web app from what the worker uploaded for exactly the
/// proposed objects. The diff is bound to the proposal, shown only to people who may
/// decide, and a lost race or a replaced proposal is reported as what actually happened.
#[tokio::test]
async fn git_review_shows_the_diff_checks_and_the_actual_decision() {
    use orbit_contracts::proposal::{policy_hash, GitProposal};
    let Some(app) = test_app(true).await else {
        return;
    };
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
async fn env_mapping_secret_refs_must_be_usable_in_the_callers_org() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mapping = |reference: &str| {
        json!({
            "name": format!("map-{}", Uuid::now_v7()),
            "mappings": [{ "envVar": "TOKEN", "secretRef": reference }]
        })
    };

    // A real secret that belongs to another organization.
    let other = app
        .store
        .create_organization(
            &format!("other-{}", Uuid::now_v7()),
            "Other",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap();
    let foreign = format!("connection/{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(other.id),
            &foreign,
            &orbit_security::SecretValue::new("foreign-super-secret"),
            "t",
        )
        .await
        .unwrap();
    let (status, body) = send(&app.router, post("/api/v1/env-mappings", mapping(&foreign))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(!body.to_string().contains("foreign-super-secret"));

    // Unknown reference.
    let (status, _) = send(
        &app.router,
        post("/api/v1/env-mappings", mapping("connection/does-not-exist")),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Own-org secret that no connection/provider owns.
    let orphan = format!("connection/{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &orphan,
            &orbit_security::SecretValue::new("orphan"),
            "t",
        )
        .await
        .unwrap();
    let (status, _) = send(&app.router, post("/api/v1/env-mappings", mapping(&orphan))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Unknown connection id.
    let (status, _) = send(
        &app.router,
        post(
            "/api/v1/env-mappings",
            json!({
                "name": "bad-conn",
                "mappings": [{ "envVar": "TOKEN", "connectionId": Uuid::now_v7() }]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // A usable connection's credential in the caller's org is accepted (create + update).
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({
                "connectorSlug": "telegram",
                "name": "Mapped bot",
                "credential": "123456:bot-secret",
                "scopes": ["messages.list"]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let connection = app
        .store
        .get_connection(
            app.org_id,
            Uuid::parse_str(created["id"].as_str().unwrap()).unwrap(),
        )
        .await
        .unwrap();
    let reference = connection.credential_ref.unwrap();
    let (status, body) = send(
        &app.router,
        post("/api/v1/env-mappings", mapping(&reference)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap();
    let patch = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/env-mappings/{id}"))
        .header("content-type", "application/json")
        .body(Body::from(mapping(&foreign).to_string()))
        .unwrap();
    let (status, _) = send(&app.router, patch).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn env_mapping_secret_refs_respect_resource_access() {
    let Some(app) = test_app(true).await else {
        return;
    };
    app.store
        .create_custom_role(
            app.org_id,
            "Mapper",
            &["settings:read".into(), "settings:write".into()],
        )
        .await
        .unwrap();
    let erin = app
        .store
        .ensure_user(app.org_id, "map-erin@test.local", "Erin", UserRole::Viewer)
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, erin.id, "Mapper")
        .await
        .unwrap();
    let erin_token = token_for(&app.store, app.org_id, erin.id, "erin").await;
    let frank = app
        .store
        .ensure_user(
            app.org_id,
            "map-frank@test.local",
            "Frank",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let connector = app
        .store
        .get_connector_by_slug(app.org_id, "webhook")
        .await
        .unwrap()
        .expect("webhook connector");
    let reference = format!("connection/{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("franks-token"),
            "t",
        )
        .await
        .unwrap();
    let connection = app
        .store
        .create_connection(
            app.org_id,
            connector.id,
            "Frank private",
            &json!({ "url": "http://127.0.0.1:9/frank" }),
            &[],
            Some(&reference),
            Some(frank.id),
        )
        .await
        .unwrap();
    make_private(
        &app.store,
        app.org_id,
        "connections",
        connection.id,
        frank.id,
    )
    .await;

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/env-mappings",
            &erin_token,
            json!({
                "name": "erin-map",
                "mappings": [{ "envVar": "TOKEN", "secretRef": reference }]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(!body.to_string().contains("franks-token"));

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/env-mappings",
            &erin_token,
            json!({
                "name": "erin-map-conn",
                "mappings": [{ "envVar": "TOKEN", "connectionId": connection.id }]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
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
async fn disabled_users_tokens_are_rejected() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user = app
        .store
        .ensure_user(app.org_id, "off@test.local", "Off", UserRole::Owner)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, user.id, "off").await;
    let (status, _) = send(&app.router, auth_get("/api/v1/me", &token)).await;
    assert_eq!(status, StatusCode::OK);
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(user.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, _) = send(&app.router, auth_get("/api/v1/me", &token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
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

#[tokio::test]
async fn token_permissions_follow_the_owners_current_role() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user = app
        .store
        .ensure_user(app.org_id, "demoted@test.local", "Demoted", UserRole::Owner)
        .await
        .unwrap();
    let issued = orbit_security::issue_api_token();
    let scopes: Vec<String> = orbit_security::Permission::all_for(UserRole::Owner)
        .into_iter()
        .map(str::to_string)
        .collect();
    app.store
        .create_api_token(
            app.org_id,
            user.id,
            "explicit",
            &issued.prefix,
            &issued.hash,
            &scopes,
            None,
        )
        .await
        .unwrap();
    let (status, current) = send(
        &app.router,
        auth_get("/api/v1/settings/access", &issued.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send(
        &app.router,
        put_json("/api/v1/settings/access", &issued.token, &current),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "owner write allowed: {body}");

    app.store
        .set_user_role(app.org_id, user.id, UserRole::Viewer)
        .await
        .unwrap();

    let (status, _) = send(
        &app.router,
        auth_get("/api/v1/settings/access", &issued.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "viewer can still read");
    let (status, body) = send(
        &app.router,
        put_json("/api/v1/settings/access", &issued.token, &current),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/api-tokens",
            &issued.token,
            json!({ "name": "escalate" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn tokens_cannot_be_minted_with_scopes_the_caller_lacks() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user = app
        .store
        .ensure_user(app.org_id, "minter@test.local", "Minter", UserRole::Viewer)
        .await
        .unwrap();
    let role = format!("Token minter {}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &[
                "agents:read".to_string(),
                "settings:read".to_string(),
                "settings:write".to_string(),
            ],
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, user.id, &role)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, user.id, "minter").await;

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/api-tokens",
            &token,
            json!({ "name": "too much", "scopes": ["agents:read", "providers:write", "*"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let details = body["error"]["details"].to_string();
    assert!(details.contains("providers:write"), "{details}");
    assert!(!details.contains("'*'"), "{details}");
    assert!(!details.contains("'agents:read'"), "{details}");

    // `*` is allowed: it resolves to the caller's current permissions at request time.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/api-tokens",
            &token,
            json!({ "name": "wildcard", "scopes": ["*"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/api-tokens",
            &token,
            json!({ "name": "ok", "scopes": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/api-tokens", &token, json!({ "name": "default" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mut got: Vec<String> = serde_json::from_value(body["scopes"].clone()).unwrap();
    got.sort();
    assert_eq!(got, ["agents:read", "settings:read", "settings:write"]);
}

#[tokio::test]
async fn dashboard_summary_hides_other_teams_agents_and_executions() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    // The demo agent created by the harness belongs to the owner only.
    make_private(&app.store, app.org_id, "agents", app.agent_id, owner.id).await;

    let team_x = app
        .store
        .create_access_team(app.org_id, "Team X", "team-x", Some(owner.id))
        .await
        .unwrap();
    let team_y = app
        .store
        .create_access_team(app.org_id, "Team Y", "team-y", Some(owner.id))
        .await
        .unwrap();
    let viewer = app
        .store
        .ensure_user(
            app.org_id,
            "dash-viewer@test.local",
            "Viewer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    app.store
        .upsert_team_member(team_x.id, viewer.id, "viewer")
        .await
        .unwrap();
    app.store
        .set_platform_setting(
            "team_isolation",
            &json!({ "enabled": true }),
            Some(owner.id),
        )
        .await
        .unwrap();

    let (_, exec_x) =
        seed_team_agent_with_execution(&app, owner.id, team_x.id, "visible-to-x").await;
    let (_, exec_y) =
        seed_team_agent_with_execution(&app, owner.id, team_y.id, "SECRET-of-team-y").await;
    let viewer_token = token_for(&app.store, app.org_id, viewer.id, "dash-viewer").await;

    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/dashboard/summary", &viewer_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(recent_ids(&body), vec![exec_x.to_string()]);
    assert!(!body.to_string().contains("SECRET-of-team-y"));
    let summary = &body["summary"];
    assert_eq!(summary["totalAgents"], 1);
    assert_eq!(summary["activeAgents"], 1);
    assert_eq!(summary["executions24h"], 1);
    assert_eq!(summary["runningExecutions"], 1);
    assert_eq!(summary["pendingApprovals"], 1);
    assert_eq!(usage_total(&body), 1);

    // The owner still sees everything: both teams' executions and the private demo agent.
    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/dashboard/summary", "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let recent = recent_ids(&body);
    assert!(recent.contains(&exec_x.to_string()));
    assert!(recent.contains(&exec_y.to_string()));
    let summary = &body["summary"];
    assert_eq!(summary["totalAgents"], 3);
    assert_eq!(summary["executions24h"], 2);
    assert_eq!(summary["pendingApprovals"], 2);
    assert_eq!(usage_total(&body), 2);
}

#[tokio::test]
async fn dashboard_summary_is_empty_for_user_outside_every_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    make_private(&app.store, app.org_id, "agents", app.agent_id, owner.id).await;
    let team_y = app
        .store
        .create_access_team(app.org_id, "Team Y2", "team-y2", Some(owner.id))
        .await
        .unwrap();
    let (_, exec_y) = seed_team_agent_with_execution(&app, owner.id, team_y.id, "hidden").await;
    let outsider = app
        .store
        .ensure_user(
            app.org_id,
            "dash-outsider@test.local",
            "Outsider",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, outsider.id, "dash-outsider").await;
    let (status, body) = send(&app.router, auth_get("/api/v1/dashboard/summary", &token)).await;
    assert_eq!(status, StatusCode::OK);
    let summary = &body["summary"];
    assert_eq!(summary["totalAgents"], 0);
    assert_eq!(summary["executions24h"], 0);
    assert_eq!(summary["pendingApprovals"], 0);
    assert!(recent_ids(&body).is_empty());
    assert_eq!(usage_total(&body), 0);
    assert!(!body.to_string().contains(&exec_y.to_string()));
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
async fn trigger_creation_requires_use_on_the_target_agent() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "trigger-alice@test.local",
            "Alice",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            "trigger-bob@test.local",
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let agent = create_demo_agent(&app.store, app.org_id, alice.id).await;
    make_private(&app.store, app.org_id, "agents", agent, alice.id).await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "trigger-bob").await;
    let alice_token = token_for(&app.store, app.org_id, alice.id, "trigger-alice").await;

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/triggers",
            &bob_token,
            json!({ "agentId": agent, "kind": "manual" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/triggers",
            &alice_token,
            json!({ "agentId": agent, "kind": "manual" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["agentId"], agent.to_string());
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

#[tokio::test]
async fn team_queue_requires_team_view_and_use() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "queue-alice@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            "queue-bob@test.local",
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let charlie = app
        .store
        .ensure_user(
            app.org_id,
            "queue-charlie@test.local",
            "Charlie",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let charlie_token = token_for(&app.store, app.org_id, charlie.id, "charlie").await;

    let team = app
        .store
        .create_agent_team(
            app.org_id,
            "Queue team",
            "",
            &json!({ "steps": [] }),
            Some(alice.id),
        )
        .await
        .unwrap();
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team.id, alice.id)
        .await
        .unwrap();
    let access_team = app
        .store
        .create_access_team(
            app.org_id,
            "Queue viewers",
            &format!("queue-{}", Uuid::now_v7()),
            Some(alice.id),
        )
        .await
        .unwrap();
    app.store
        .upsert_team_member(access_team.id, bob.id, "viewer")
        .await
        .unwrap();
    app.store
        .set_resource_visibility(
            app.org_id,
            "agent_teams",
            team.id,
            "team",
            Some(access_team.id),
        )
        .await
        .unwrap();

    // A non-member cannot see the queue at all.
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &charlie_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &charlie_token,
            json!({ "items": [{ "externalKey": "x" }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A team viewer can read the queue but cannot enqueue or run.
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &bob_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &bob_token,
            json!({ "items": [{ "externalKey": "x" }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &alice_token,
            json!({ "items": [{ "externalKey": "item-1" }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let item_id = body[0]["id"].as_str().unwrap();
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/queue/{item_id}/run", team.id),
            &bob_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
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

#[tokio::test]
async fn operator_cannot_bind_unviewable_provider() {
    let Some(f) = provider_fixture().await else {
        return;
    };
    for management in ["harness", "platform"] {
        // Create.
        let (status, body) = send(
            &f.app.router,
            auth_post(
                "/api/v1/agents",
                &f.operator_token,
                provider_definition(management, &f.provider_name),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{management}: {body}");
        assert_eq!(body["error"]["details"][0]["path"], "spec.model.provider");

        // Update of an agent the operator owns.
        let own = create_demo_agent(&f.app.store, f.app.org_id, f.operator.id).await;
        // `create_demo_agent` records the creator only; the Default team owns the agent,
        // and since 0082 the operator is a member who can see but not manage it.
        make_private(&f.app.store, f.app.org_id, "agents", own, f.operator.id).await;
        let (status, body) = send(
            &f.app.router,
            auth_patch(
                &format!("/api/v1/agents/{own}"),
                &f.operator_token,
                json!({ "definition": provider_definition(management, &f.provider_name) }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{management}: {body}");
        assert_eq!(body["error"]["details"][0]["path"], "spec.model.provider");

        // Execute preflight: an agent that already names the provider (stored before the
        // fix, or written directly) cannot be run by the operator.
        let definition: orbit_domain::AgentDefinition =
            serde_json::from_value(provider_definition(management, &f.provider_name)).unwrap();
        let (agent, _) = f
            .app
            .store
            .create_agent(f.app.org_id, Some(f.operator.id), &definition)
            .await
            .unwrap();
        f.app
            .store
            .set_agent_status(f.app.org_id, agent.id, orbit_domain::AgentStatus::Active)
            .await
            .unwrap();
        let (status, body) = send(
            &f.app.router,
            auth_post(
                &format!("/api/v1/agents/{}/executions", agent.id),
                &f.operator_token,
                json!({ "task": "steal" }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{management}: {body}");
    }

    // The owner can bind it in harness mode.
    let owner_token = token_for(&f.app.store, f.app.org_id, f.owner.id, "victim").await;
    let (status, body) = send(
        &f.app.router,
        auth_post(
            "/api/v1/agents",
            &owner_token,
            provider_definition("harness", &f.provider_name),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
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

fn anon_put(path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("PUT")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn oidc_settings_update_preserves_absent_fields() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let path = "/api/v1/settings/oidc";
    let (status, body) = send(
        &app.router,
        anon_put(
            path,
            json!({ "settings": {
                "issuer": "https://idp.example.com",
                "clientId": "orbit",
                "groupRoles": { "admins": "admin" },
                "teamGroups": { "eng": "platform:lead" },
                "syncRoles": true,
                "roleClaim": "roles",
                "autoCreateTeams": true,
                "requireMappedGroup": true,
            } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A partial body (what the form used to send) must not reset the mappings.
    let (status, body) = send(
        &app.router,
        anon_put(
            path,
            json!({ "settings": { "issuer": "https://idp2.example.com", "clientId": "orbit2" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(&app.router, get(path)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["issuer"], "https://idp2.example.com");
    assert_eq!(body["clientId"], "orbit2");
    assert_eq!(body["groupRoles"], json!({ "admins": "admin" }));
    assert_eq!(body["teamGroups"], json!({ "eng": "platform:lead" }));
    assert_eq!(body["syncRoles"], true);
    assert_eq!(body["roleClaim"], "roles");
    assert_eq!(body["autoCreateTeams"], true);
    assert_eq!(body["requireMappedGroup"], true);

    // Explicit values still clear a mapping.
    let (status, _) = send(
        &app.router,
        anon_put(path, json!({ "settings": { "groupRoles": {} } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = send(&app.router, get(path)).await;
    assert_eq!(body["groupRoles"], json!({}));
    assert_eq!(body["syncRoles"], true);

    // A validation error returns 422 and changes nothing.
    for bad in [
        json!({ "settings": { "issuer": "ftp://nope" } }),
        json!({ "settings": { "groupRoles": { "x": "superuser" } } }),
        json!({ "settings": { "syncRoles": "yes" } }),
        json!({ "settings": "not an object" }),
    ] {
        let (_, before) = send(&app.router, get(path)).await;
        let (status, body) = send(&app.router, anon_put(path, bad.clone())).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {body}");
        assert_eq!(body["error"]["code"], "validation_error");
        let (_, after) = send(&app.router, get(path)).await;
        assert_eq!(before, after, "{bad} changed stored settings");
    }
}

#[tokio::test]
async fn env_mapping_edit_requires_manage_access() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(app.org_id, "env-alice@test.local", "Alice", UserRole::Owner)
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(app.org_id, "env-bob@test.local", "Bob", UserRole::Operator)
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "env-alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "env-bob").await;
    let mapping = app
        .store
        .create_env_mapping(
            app.org_id,
            "private env",
            "",
            &json!([{ "envVar": "TOKEN", "secretKey": "missing" }]),
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "env_mappings", mapping.id, alice.id).await;

    let (status, body) = send(&app.router, auth_get("/api/v1/env-mappings", &bob_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["id"] != mapping.id.to_string()));

    let (status, _) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/env-mappings/{}", mapping.id),
            &bob_token,
            json!({ "name": "hijacked", "mappings": [] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &app.router,
        auth_delete(&format!("/api/v1/env-mappings/{}", mapping.id), &bob_token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/env-mappings/{}", mapping.id),
            &alice_token,
            json!({ "name": "private env renamed", "mappings": [] }),
        ),
    )
    .await;
    // The owner passes the access check; validation still rejects the empty mapping.
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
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

/// #432: an enqueue batch is stored all or nothing, a repeated key is returned
/// unchanged with `created: false`, and older items can be paged to.
#[tokio::test]
async fn team_queue_batches_are_atomic_and_pageable() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let path = format!("/api/v1/agent-teams/{team}/queue");

    let (status, body) = send(
        &app.router,
        post(
            &path,
            json!({ "items": [{ "externalKey": "a" }, { "externalKey": "   " }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (_, listed) = send(&app.router, get(&path)).await;
    assert_eq!(
        listed["items"].as_array().unwrap().len(),
        0,
        "nothing stored: {listed}"
    );

    let (status, body) = send(
        &app.router,
        post(
            &path,
            json!({ "items": [{ "externalKey": "a", "payload": { "task": "first" } }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body[0]["created"], true);
    let (status, body) = send(
        &app.router,
        post(
            &path,
            json!({ "items": [{ "externalKey": "a", "payload": { "task": "second" } }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["created"], false);
    assert_eq!(body[0]["payload"]["task"], "first");
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("team_queue.enqueued"))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "a repeated key is not a new enqueue");

    let items: Vec<Value> = (0..5)
        .map(|i| json!({ "externalKey": format!("k{i}") }))
        .collect();
    let (status, _) = send(&app.router, post(&path, json!({ "items": items }))).await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, page) = send(&app.router, get(&format!("{path}?limit=2"))).await;
    let items = page["items"].as_array().unwrap().clone();
    assert_eq!(page["total"], 6);
    assert_eq!(
        items
            .iter()
            .map(|i| i["externalKey"].clone())
            .collect::<Vec<_>>(),
        [json!("k3"), json!("k4")]
    );
    let cursor = page["nextCursor"].as_str().unwrap();
    let (_, older) = send(
        &app.router,
        get(&format!("{path}?limit=10&cursor={cursor}")),
    )
    .await;
    assert_eq!(
        older["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["externalKey"].clone())
            .collect::<Vec<_>>(),
        [json!("a"), json!("k0"), json!("k1"), json!("k2")]
    );
    assert_eq!(older["nextCursor"], Value::Null);
    let (status, body) = send(&app.router, get(&format!("{path}?limit=0"))).await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
}

#[tokio::test]
async fn concurrent_queue_start_creates_exactly_one_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let item = queue_item(&app, team, "gh#1", 1).await;
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let router = app.router.clone();
        tasks.push(tokio::spawn(async move {
            send(
                &router,
                post(
                    &format!("/api/v1/agent-teams/{team}/queue/{item}/run"),
                    json!({}),
                ),
            )
            .await
            .0
        }));
    }
    let mut created = 0;
    for task in tasks {
        let status = task.await.unwrap();
        if status == StatusCode::CREATED {
            created += 1;
        } else {
            assert_eq!(status, StatusCode::CONFLICT);
        }
    }
    assert_eq!(created, 1);
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id = $1")
        .bind(team)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    assert_eq!(runs, 1);
    let stored = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(stored.status, "running");
    assert!(stored.team_run_id.is_some());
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

/// #299: cancelling a queue item must stop its step execution, not only the run row,
/// and the item cannot start a second run while that execution is still stopping.
#[tokio::test]
async fn cancelling_a_queue_item_stops_its_execution() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;

    // Claimed by a worker: the execution is asked to stop.
    let (item, run) = start_queue_run(&app, team, "gh#299a").await;
    let (execution, _, _) = run_execution(run).await;
    app.store
        .claim_execution(execution, "worker-299")
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, exec_status, cancel_requested) = run_execution(run).await;
    assert_eq!(exec_status, "dispatched");
    assert!(cancel_requested, "the worker must be told to stop");
    assert_eq!(
        app.store
            .get_team_run(app.org_id, run)
            .await
            .unwrap()
            .status,
        "cancelled"
    );
    // #431: the run's steps end with it.
    let steps = app.store.list_team_steps(run).await.unwrap();
    assert!(!steps.is_empty());
    assert!(
        steps.iter().all(|step| step.status == "cancelled"),
        "{:?}",
        steps.iter().map(|step| &step.status).collect::<Vec<_>>()
    );

    // While that execution is still stopping, the item cannot be requeued.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/requeue"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/retry"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    sqlx::query("UPDATE executions SET status = 'cancelled', finished_at = now() WHERE id = $1")
        .bind(execution)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/requeue"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "pending");

    // Not yet claimed: the execution is cancelled outright.
    let (item, run) = start_queue_run(&app, team, "gh#299b").await;
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, exec_status, _) = run_execution(run).await;
    assert_eq!(exec_status, "cancelled");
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

#[tokio::test]
async fn retry_and_requeue_cannot_revive_succeeded_and_retry_respects_max_attempts() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let done = queue_item(&app, team, "gh#3", 3).await;
    app.store
        .set_team_queue_status(app.org_id, done, "succeeded", None)
        .await
        .unwrap();
    for action in ["retry", "requeue", "cancel"] {
        let (status, _) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{team}/queue/{done}/{action}"),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}");
    }
    assert_eq!(
        app.store
            .get_team_queue_item(app.org_id, done)
            .await
            .unwrap()
            .status,
        "succeeded"
    );

    // max_attempts = 1: the first manual retry is allowed, the next is refused.
    let failed = queue_item(&app, team, "gh#4", 1).await;
    app.store
        .set_team_queue_status(app.org_id, failed, "failed", Some("boom"))
        .await
        .unwrap();
    let url = format!("/api/v1/agent-teams/{team}/queue/{failed}/retry");
    let (status, body) = send(&app.router, post(&url, json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "pending");
    assert_eq!(body["attempts"], 1);
    app.store
        .set_team_queue_status(app.org_id, failed, "failed", Some("boom"))
        .await
        .unwrap();
    let (status, _) = send(&app.router, post(&url, json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // requeue is the explicit reset.
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{failed}/requeue"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn terminal_run_with_unclosed_queue_item_is_reconciled() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let item = queue_item(&app, team, "gh#5", 1).await;
    app.store
        .claim_team_queue_item(app.org_id, item)
        .await
        .unwrap()
        .unwrap();
    let run = app
        .store
        .create_team_run(app.org_id, team, &json!({}), None)
        .await
        .unwrap();
    assert!(app
        .store
        .attach_team_run_to_queue_item(app.org_id, item, run.id)
        .await
        .unwrap());
    // Run reached a terminal state but close_queue_loop never completed.
    app.store
        .finish_team_run(run.id, "failed", None, Some("boom"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        app.store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap()
            .status,
        "running"
    );
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let stored = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(stored.status, "failed");
    assert_eq!(stored.error.as_deref(), Some("boom"));
}

/// #384: queue items may only target the team's repositories, like `create_run`.
#[tokio::test]
async fn enqueue_refuses_repositories_outside_the_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "repository": "acme/app", "repositories": [{ "repository": "acme/lib", "path": "lib" }] }),
    )
    .await;
    let enqueue = |items: Value| {
        post(
            &format!("/api/v1/agent-teams/{team}/queue"),
            json!({ "items": items }),
        )
    };
    for items in [
        json!([{ "externalKey": "x#1", "repository": "acme/private-other" }]),
        json!([{ "externalKey": "x#2", "payload": { "repository": "acme/private-other" } }]),
        json!([{ "externalKey": "x#3", "payload": { "repositories": [{ "repository": "acme/private-other", "path": "o" }] } }]),
    ] {
        let (status, body) = send(&app.router, enqueue(items)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let (status, body) = send(
        &app.router,
        enqueue(json!([
            { "externalKey": "x#4", "repository": "ACME/app" },
            { "externalKey": "x#5", "payload": { "repositories": [{ "repository": "acme/lib", "path": "lib" }] } },
            { "externalKey": "x#6" },
        ])),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let keys = app
        .store
        .list_team_queue_external_keys(team, 10)
        .await
        .unwrap();
    assert_eq!(keys.len(), 3, "{keys:?}");
}

/// #384: an item stored with a foreign repository (before enqueue validated it, or by
/// hand) is refused when started, and no run is created for it.
#[tokio::test]
async fn stored_queue_item_with_a_foreign_repository_is_refused_on_start() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "repository": "acme/app" }),
    )
    .await;
    let item = app
        .store
        .try_enqueue_team_item(
            app.org_id,
            team,
            "x#1",
            Some("acme/private-other"),
            &json!({}),
            1,
        )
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
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let stored = app
        .store
        .get_team_queue_item(app.org_id, item.id)
        .await
        .unwrap();
    assert_eq!(stored.status, "failed");
    assert!(stored.error.unwrap_or_default().contains("repository"));
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id = $1")
        .bind(team)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    assert_eq!(runs, 0);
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

/// #384: the outcome writer only touches the work source's repository, whatever
/// repository the queue item carries.
#[tokio::test]
async fn outcome_writer_never_contacts_a_foreign_repository() {
    // The mock GitHub listens on loopback, which the outbound guard (#142) blocks unless
    // explicitly allowed.
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let hits: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let recorded = hits.clone();
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let recorded = recorded.clone();
        async move {
            recorded
                .lock()
                .unwrap()
                .push(format!("{} {}", request.method(), request.uri().path()));
            axum::Json(json!({ "number": 1, "labels": [{ "name": "agent-in-progress" }] }))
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
            &format!("outcome-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}") }),
            &[],
            None,
            None,
        )
        .await
        .unwrap();
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection.id,
            "repository": "acme/app", "pollSeconds": 3600
        } }),
    )
    .await;

    for (key, repository) in [("x#1", "acme/private-other"), ("acme/app#1", "acme/app")] {
        let item = app
            .store
            .try_enqueue_team_item(app.org_id, team, key, Some(repository), &json!({}), 1)
            .await
            .unwrap()
            .unwrap();
        app.store
            .claim_team_queue_item(app.org_id, item.id)
            .await
            .unwrap()
            .unwrap();
        let run = app
            .store
            .create_team_run(app.org_id, team, &json!({}), None)
            .await
            .unwrap();
        assert!(app
            .store
            .attach_team_run_to_queue_item(app.org_id, item.id, run.id)
            .await
            .unwrap());
        app.store
            .finish_team_run(run.id, "succeeded", Some(&json!({ "text": "done" })), None)
            .await
            .unwrap()
            .unwrap();
        orbit_api::team_runs::reconcile_team_outcomes(&app.state)
            .await
            .unwrap();
        let stored = app
            .store
            .get_team_queue_item(app.org_id, item.id)
            .await
            .unwrap();
        assert_eq!(stored.status, "succeeded", "{repository}");
    }
    let hits = hits.lock().unwrap().clone();
    assert!(
        hits.iter().all(|hit| !hit.contains("private-other")),
        "foreign repository contacted: {hits:?}"
    );
    assert!(
        hits.iter().any(|hit| hit == "GET /repos/acme/app/issues/1"),
        "work source repository not updated: {hits:?}"
    );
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

#[tokio::test]
async fn github_check_receipts_are_bound_to_the_claim_and_replay_once() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (team, _) = github_outcome_fixture(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
    source["checkBaseline"] = json!(true);
    source["completionPolicy"] = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main","headPrefix":"orbit/","requiredChecks":["node-test-v1"]}});
    let path = format!("/api/v1/agent-teams/{team}");
    let (status, body) = send(&app.router, patch_json(&path, json!({"workSource":source}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let item = store
        .try_enqueue_team_item(
            org,
            team,
            "acme/app#12",
            Some("acme/app"),
            &json!({"checkBaseline":false}),
            3,
        )
        .await
        .unwrap()
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(&format!("{path}/queue/{}/run", item.id), json!({})),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let token = worker_token(store, org, "check-worker").await;
    let other = worker_token(store, org, "other-worker").await;
    let id = claim_as(&app, &token, "check-worker").await.unwrap();
    let base = format!("/api/v1/worker/executions/{id}");
    let (_, context) = send(
        &app.router,
        worker_request("GET", &format!("{base}/context"), &token, None),
    )
    .await;
    assert_eq!(context["checkPlan"]["baseline"], true, "{context}");
    let (status, _) = send(
        &app.router,
        worker_request("POST", &format!("{base}/running"), &token, Some(json!({}))),
    )
    .await;
    assert!(status.is_success());
    let now = chrono::Utc::now();
    let mut receipt = json!({"check":"node-test-v1","phase":"baseline","dispatchedAt":context["execution"]["startedAt"],
        "startedAt":now,"finishedAt":now,"commit":"a".repeat(40),"tree":"b".repeat(40),"exitCode":1,"result":"failed"});
    let route = format!("{base}/checks");
    let submit = |key: &str, value: Value| worker_request("POST", &route, key, Some(value));
    assert_eq!(
        send(&app.router, submit(&other, receipt.clone())).await.0,
        StatusCode::NOT_FOUND
    );
    let mut unknown = receipt.clone();
    unknown["check"] = json!("arbitrary");
    assert!(send(&app.router, submit(&token, unknown))
        .await
        .0
        .is_client_error());
    for _ in 0..2 {
        let (status, body) = send(&app.router, submit(&token, receipt.clone())).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    receipt["result"] = json!("passed");
    receipt["exitCode"] = json!(0);
    assert_eq!(
        send(&app.router, submit(&token, receipt.clone())).await.0,
        StatusCode::CONFLICT
    );
    receipt["phase"] = json!("final");
    receipt["commit"] = json!("c".repeat(40));
    let forged = send(
        &app.router,
        worker_request(
            "POST",
            &format!("{base}/events"),
            &token,
            Some(json!({"level":"info","kind":"log","message":"passed","data":receipt})),
        ),
    )
    .await;
    assert!(forged.0.is_success());
    assert_eq!(store.execution_checks(org, id).await.unwrap().len(), 1);
    assert_eq!(
        send(&app.router, submit(&token, receipt.clone())).await.0,
        StatusCode::NO_CONTENT
    );
    receipt["stdout"] = json!("must never persist");
    assert!(send(&app.router, submit(&token, receipt.clone()))
        .await
        .0
        .is_client_error());
    receipt.as_object_mut().unwrap().remove("stdout");
    // #696: a version 1 run takes no version 2 receipt.
    let bound = json!({"version": 2, "attemptDigest": "0".repeat(64), "report": receipt});
    let (status, _) = send(
        &app.router,
        worker_request("POST", &format!("{base}/bound-checks"), &token, Some(bound)),
    )
    .await;
    assert!(status.is_client_error(), "{status}");
    assert_eq!(context.get("boundCheckPlan"), None, "{context}");
    receipt["dispatchedAt"] = json!(now);
    assert_eq!(
        send(&app.router, submit(&token, receipt)).await.0,
        StatusCode::CONFLICT
    );
    let saved = store.execution_checks(org, id).await.unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].0, "acme/app");
    assert_eq!(saved[0].1.exit_code, Some(1));
    assert_eq!(saved[1].1.exit_code, Some(0));
    assert!(store
        .execution_checks(Uuid::now_v7(), id)
        .await
        .unwrap()
        .is_empty());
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
                                axum::Json(json!({"id": id, "path_with_namespace": path}))
                                    .into_response()
                            }
                            None => missing(),
                        }
                    }
                    (verb, [issues, iid]) if issues == "issues" => {
                        let iid: u64 = iid.parse().unwrap();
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

/// #696: check receipts of a GitLab policy run. The plan is read from the frozen
/// binding; a receipt is accepted only from the worker of the dispatch, for the
/// attempt the control plane computed; receipts of another project, run or attempt
/// prove nothing; and no receipt, summary or pipeline promotes the result.
#[tokio::test]
async fn gitlab_check_receipts_are_bound_to_the_attempt_and_never_promote() {
    use orbit_contracts::binding::DeliveryBinding;
    use orbit_contracts::checks::BoundCheckPlan;
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabIntentFixture::start().await;
    const API: &str = GitlabIntentFixture::PROJECT;
    const WEB: &str = "acme/platform/web";
    const CHECK: &str = "node-test-v1";
    const BROKEN: &str = "1111111111111111111111111111111111111111";
    const FIXED: &str = "2222222222222222222222222222222222222222";
    const LATER: &str = "3333333333333333333333333333333333333333";
    const TREE: &str = "4444444444444444444444444444444444444444";
    {
        let mut state = gitlab.state.lock().unwrap();
        let known = Some((4712, WEB.to_string()));
        state.projects.insert(WEB.into(), known.clone());
        state.projects.insert("4712".into(), known);
    }
    let policy = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":[CHECK]}});
    // The API project's team has a check step and a delivery step.
    let tester =
        create_demo_agent(store, org, app.state.dev_identity.as_ref().unwrap().user_id).await;
    let (api_team, connection) = gitlab.team(&app, Some(&policy)).await;
    let (web_team, web_connection) = gitlab.team(&app, Some(&policy)).await;
    for (team, project, steps) in [(api_team, API, 2), (web_team, WEB, 1)] {
        let mut source =
            store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
        source["project"] = json!(project);
        source["checkBaseline"] = json!(true);
        let steps: Vec<Value> = [app.agent_id, tester][..steps]
            .iter()
            .map(|agent| json!({"agentId": agent}))
            .collect();
        let (status, body) = send(
            &app.router,
            patch_json(
                &format!("/api/v1/agent-teams/{team}"),
                json!({"workSource": source, "steps": steps}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sqlx::query("UPDATE agent_teams SET last_poll_at = now() WHERE id = $1")
            .bind(team)
            .execute(&pool)
            .await
            .unwrap();
    }
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "gitlab-check-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let stranger = worker_token(store, org, "gitlab-check-stranger").await;
    let post_as = |token: &str, execution: Uuid, path: &str, body: Value| {
        let (app, token, path) = (&app, token.to_owned(), path.to_owned());
        async move {
            send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/{path}"),
                    &token,
                    Some(body),
                ),
            )
            .await
            .0
        }
    };
    // The run's current step, claimed by the worker and running: its id, its
    // dispatch time and the check plan the worker is given.
    let begin = |run: Uuid| {
        let (app, token, post_as) = (&app, token.clone(), &post_as);
        let worker = worker.id;
        async move {
            let execution = app
                .store
                .current_team_step(run)
                .await
                .unwrap()
                .unwrap()
                .execution_id
                .unwrap();
            app.store
                .claim_execution(execution, "gitlab-check-worker")
                .await
                .unwrap()
                .unwrap();
            app.store
                .bind_execution_worker_token(execution, worker)
                .await
                .unwrap();
            assert!(post_as(&token, execution, "running", json!({}))
                .await
                .is_success());
            let (status, context) = send(
                &app.router,
                worker_request(
                    "GET",
                    &format!("/api/v1/worker/executions/{execution}/context"),
                    &token,
                    None,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{context}");
            let dispatched = context["execution"]["startedAt"].clone();
            assert_eq!(context["checkPlan"], Value::Null, "{context}");
            (execution, dispatched, context["boundCheckPlan"].clone())
        }
    };
    let finish_step = |run: Uuid, execution: Uuid, output: Value| {
        let app = &app;
        async move {
            app.store
                .finish_execution(
                    execution,
                    orbit_domain::ExecutionStatus::Succeeded,
                    Some(&output),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            let run = app.store.get_team_run(org, run).await.unwrap();
            orbit_api::team_runs::advance(&app.state, run)
                .await
                .unwrap();
        }
    };
    let now = chrono::Utc::now();
    let report = |dispatched: &Value, phase: &str, commit: &str, result: &str| {
        let exit = match result {
            "passed" => json!(0),
            "failed" => json!(1),
            _ => Value::Null,
        };
        json!({"check":CHECK,"phase":phase,"dispatchedAt":dispatched,"startedAt":now,
            "finishedAt":now,"commit":commit,"tree":TREE,"exitCode":exit,"result":result})
    };
    let bound =
        |digest: &Value, report: Value| json!({"version":2,"attemptDigest":digest,"report":report});
    let binding_of = |run: Uuid| {
        let store = &app.store;
        async move {
            DeliveryBinding::from_run_input(run, &store.get_team_run(org, run).await.unwrap().input)
                .unwrap()
                .unwrap()
        }
    };

    // The plan comes from the frozen binding. What the payload says is not read.
    let payload = json!({"task": "fix it", "checkBaseline": false,
        "boundCheckPlan": {"required": []}, "checkPlan": {"required": []}});
    let (status, body, _) = run_queue_item(&app, api_team, &format!("{API}#7"), payload).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let frozen = binding_of(run).await;
    let (first, dispatched, plan) = begin(run).await;
    assert_eq!(
        plan,
        json!({
            "version": 2,
            "attemptDigest": frozen.attempt_digest(),
            "instance": {"kind": "gitlab", "origin": gitlab.origin()},
            "repositoryId": GitlabIntentFixture::PROJECT_ID,
            "repository": API,
            "connectionId": connection,
            "required": [CHECK],
            "baseline": true
        })
    );
    let digest = plan["attemptDigest"].clone();

    // Refused: the version 1 route, another worker, another attempt's digest, a
    // digest of the worker's choosing, the wrong version, an unknown check, a pass
    // with a failing exit code, and anything beyond the fixed fields (output, a
    // verdict, a pipeline).
    let baseline = report(&dispatched, "baseline", BROKEN, "failed");
    assert!(post_as(&token, first, "checks", baseline.clone())
        .await
        .is_client_error());
    assert_eq!(
        post_as(
            &stranger,
            first,
            "bound-checks",
            bound(&digest, baseline.clone())
        )
        .await,
        StatusCode::NOT_FOUND
    );
    let mut refused = vec![
        bound(
            &json!(frozen.for_attempt(Uuid::now_v7()).attempt_digest()),
            baseline.clone(),
        ),
        bound(&json!("0".repeat(64)), baseline.clone()),
        bound(&json!(frozen.resource_digest()), baseline.clone()),
    ];
    let mut wrong = bound(&digest, baseline.clone());
    wrong["version"] = json!(1);
    refused.push(wrong);
    for (field, value) in [
        ("check", json!("arbitrary")),
        ("check", json!("cargo-test-v1")),
        ("exitCode", json!(0)),
        ("commit", json!("1111111")),
        ("stdout", json!("must never persist")),
        ("pipeline", json!({"status": "success"})),
    ] {
        let mut changed = baseline.clone();
        changed[field] = value;
        refused.push(bound(&digest, changed));
    }
    let mut verdict = bound(&digest, baseline.clone());
    verdict["verified"] = json!(true);
    refused.push(verdict);
    for body in refused {
        let status = post_as(&token, first, "bound-checks", body.clone()).await;
        assert!(status.is_client_error(), "{status}: {body}");
    }
    assert!(store.execution_checks(org, first).await.unwrap().is_empty());

    // Accepted once; the same receipt again is the same receipt; another result for
    // the same check and phase of this dispatch is a conflict.
    for _ in 0..2 {
        assert_eq!(
            post_as(
                &token,
                first,
                "bound-checks",
                bound(&digest, baseline.clone())
            )
            .await,
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(
        post_as(
            &token,
            first,
            "bound-checks",
            bound(&digest, report(&dispatched, "baseline", BROKEN, "passed"))
        )
        .await,
        StatusCode::CONFLICT
    );
    // A receipt-shaped event is an event.
    let fixed = report(&dispatched, "final", FIXED, "passed");
    assert!(post_as(
        &token,
        first,
        "events",
        json!({"level":"info","kind":"log","message":"passed","data":bound(&digest, fixed.clone())})
    )
    .await
    .is_success());
    assert_eq!(store.execution_checks(org, first).await.unwrap().len(), 1);
    assert_eq!(
        post_as(&token, first, "bound-checks", bound(&digest, fixed.clone())).await,
        StatusCode::NO_CONTENT
    );
    // Not of this dispatch.
    assert_eq!(
        post_as(
            &token,
            first,
            "bound-checks",
            bound(&digest, report(&json!(now), "final", FIXED, "passed"))
        )
        .await,
        StatusCode::CONFLICT
    );
    // The stored report keeps its version 1 shape, so approval review reads it.
    let saved = store.execution_checks(org, first).await.unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(
        (
            saved[0].0.as_str(),
            saved[0].1.exit_code,
            saved[1].1.exit_code
        ),
        (API, Some(1), Some(0))
    );

    // The check step ends with a summary of its own. The next step of the same run
    // is the same attempt: the same digest, another dispatch.
    finish_step(
        run,
        first,
        json!({"summary": "all checks passed", "checks": {CHECK: "passed"}}),
    )
    .await;
    let (second, second_dispatched, second_plan) = begin(run).await;
    assert_ne!(second, first);
    assert_eq!(second_plan, plan);
    // The first step's receipt is not accepted as the second step's.
    assert_eq!(
        post_as(
            &token,
            second,
            "bound-checks",
            bound(&digest, fixed.clone())
        )
        .await,
        StatusCode::CONFLICT
    );
    let later = report(&second_dispatched, "final", LATER, "passed");
    assert_eq!(
        post_as(
            &token,
            second,
            "bound-checks",
            bound(&digest, later.clone())
        )
        .await,
        StatusCode::NO_CONTENT
    );

    // Another project of the same instance, the same issue number, the same commit.
    let (status, body, _) = run_queue_item(
        &app,
        web_team,
        &format!("{WEB}#7"),
        json!({"task": "fix it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let web_run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let (web, web_dispatched, web_plan) = begin(web_run).await;
    assert_eq!(
        (
            &web_plan["repositoryId"],
            &web_plan["repository"],
            &web_plan["connectionId"]
        ),
        (&json!(4712), &json!(WEB), &json!(web_connection))
    );
    let web_digest = web_plan["attemptDigest"].clone();
    assert_ne!(web_digest, digest);
    let web_fixed = report(&web_dispatched, "final", FIXED, "passed");
    // Neither run takes the other's receipt, under either digest.
    for (execution, body) in [
        (web, bound(&digest, web_fixed.clone())),
        (web, bound(&digest, fixed.clone())),
        (second, bound(&web_digest, later.clone())),
        (second, bound(&web_digest, web_fixed.clone())),
    ] {
        let status = post_as(&token, execution, "bound-checks", body.clone()).await;
        assert!(status.is_client_error(), "{status}: {body}");
    }
    assert_eq!(
        post_as(&token, web, "bound-checks", bound(&web_digest, web_fixed)).await,
        StatusCode::NO_CONTENT
    );

    // What the receipts prove, read back from the database. For the API run: the
    // fix and the later commit passed, in two steps; the baseline proves nothing;
    // a commit nobody tested has no result. The other project's pass on the same
    // commit is not this run's, nor this run's the other's.
    let plan: BoundCheckPlan = serde_json::from_value(plan).unwrap();
    let web_plan: BoundCheckPlan = serde_json::from_value(web_plan).unwrap();
    let receipts = store.team_run_bound_checks(run).await.unwrap();
    let web_receipts = store.team_run_bound_checks(web_run).await.unwrap();
    assert_eq!((receipts.len(), web_receipts.len()), (3, 1));
    let passed = [(CHECK.to_string(), true)];
    assert_eq!(plan.results_on(&receipts, FIXED, TREE), passed);
    assert_eq!(plan.results_on(&receipts, LATER, TREE), passed);
    assert!(plan.results_on(&receipts, BROKEN, TREE).is_empty());
    assert!(plan.results_on(&receipts, &"f".repeat(40), TREE).is_empty());
    assert!(plan.results_on(&receipts, FIXED, BROKEN).is_empty());
    assert!(plan.results_on(&web_receipts, FIXED, TREE).is_empty());
    assert!(web_plan.results_on(&receipts, FIXED, TREE).is_empty());
    assert_eq!(web_plan.results_on(&web_receipts, FIXED, TREE), passed);

    // The run ends with a claim of success, a green pipeline and a delivered commit
    // of the agent's choosing. None of it is evidence, and neither are the receipts
    // until the delivered revision is read from GitLab (#698): the receipts are
    // listed, the checks stay unproven and the result is not a completion.
    finish_step(
        run,
        second,
        json!({"summary": "merge request !5 opened, pipeline passed",
            "deliveredSha": FIXED, "pipeline": {"status": "success", "sha": FIXED},
            "checks": {CHECK: "passed"}, "verified": true}),
    )
    .await;
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let (status, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["run"]["status"], "succeeded", "{shown}");
    let delivery = &shown["run"]["delivery"];
    assert_eq!(
        (delivery["result"].as_str(), delivery["nextAction"].as_str()),
        (Some("unverified"), Some("inspect_remote")),
        "{delivery}"
    );
    let requirements = delivery["requirements"].as_array().unwrap();
    let check = requirements
        .iter()
        .find(|r| r["id"] == format!("check:{CHECK}"))
        .unwrap_or_else(|| panic!("{delivery}"));
    assert_ne!(check["state"], "satisfied", "{delivery}");
    assert!(delivery["evidence"].get("checks").is_none(), "{delivery}");
    let checks = &delivery["evidence"]["checkReceipts"];
    assert_eq!(
        (
            &checks["required"],
            &checks["kind"],
            &checks["deliveredRevision"]
        ),
        (&json!([CHECK]), &json!("local_worker_checks"), &Value::Null),
        "{delivery}"
    );
    let listed: Vec<(&str, &str, &str)> = checks["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["phase"].as_str().unwrap(),
                r["commit"].as_str().unwrap(),
                r["result"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("baseline", BROKEN, "failed"),
            ("final", FIXED, "passed"),
            ("final", LATER, "passed")
        ]
    );
    assert!(
        delivery["evidence"]["missingGuarantees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["guarantee"] == "check_receipts"),
        "{delivery}"
    );
    // Provider CI was never asked: these are checks the worker ran.
    let reads = gitlab.state.lock().unwrap().reads.clone();
    assert!(
        !reads.iter().any(|path| path.contains("pipeline")
            || path.contains("statuses")
            || path.contains("jobs")),
        "{reads:?}"
    );

    // A rerun is another attempt on the same work. The first attempt's receipts are
    // not the rerun's: it is given another digest, the old receipt is refused and
    // nothing is proven for it.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rerun: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let (again, again_dispatched, again_plan) = begin(rerun).await;
    assert_eq!(
        again_plan["attemptDigest"],
        json!(binding_of(rerun).await.attempt_digest())
    );
    assert_ne!(again_plan["attemptDigest"], digest);
    assert_eq!(
        again_plan["repositoryId"],
        json!(GitlabIntentFixture::PROJECT_ID)
    );
    let replayed = bound(&digest, report(&again_dispatched, "final", FIXED, "passed"));
    assert!(post_as(&token, again, "bound-checks", replayed)
        .await
        .is_client_error());
    let again_plan: BoundCheckPlan = serde_json::from_value(again_plan).unwrap();
    assert!(store.team_run_bound_checks(rerun).await.unwrap().is_empty());
    assert!(again_plan.results_on(&receipts, FIXED, TREE).is_empty());
    // The decided result of the first attempt did not change.
    let (_, after) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(after["run"]["delivery"], *delivery);
}

/// #695: a GitLab work source with a completion policy. The project, issue, goal,
/// connection and attempt are frozen at start as a version 2 binding; edits, payload
/// overrides and unresolvable projects are refused; the same evaluator decides at
/// finalization, replay and rerun; and nothing earns a verified completion while the
/// GitLab adapter guarantees nothing.
#[tokio::test]
async fn gitlab_policy_is_frozen_evaluated_and_never_verified() {
    use orbit_contracts::binding::{policy_hash, DeliveryBinding, RunContract};
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;
    let change = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main","headPrefix":"orbit/","requiredChecks":["unit"]}});
    let read = json!({"version":"v1","goal":{"kind":"read_only"}});
    let (team, connection) = gitlab.team(&app, None).await;
    let path = format!("/api/v1/agent-teams/{team}");
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();

    // The policy is validated for GitLab as for GitHub, and accepted.
    source["completionPolicy"] = change.clone();
    source["completionPolicy"]["goal"]["requiredChecks"] = json!([]);
    let (status, _) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert!(status.is_client_error());
    source["completionPolicy"] = change.clone();
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::query("UPDATE agent_teams SET last_poll_at = now() WHERE id = $1")
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();

    // A direct start is not queue work and carries no contract.
    let manual = start_run(&app, team).await;
    let manual_input = store.get_team_run(org, manual).await.unwrap().input;
    assert_eq!(
        RunContract::of_run(manual, &manual_input),
        Ok(RunContract::Legacy)
    );

    // Frozen at start. What the payload claims about the contract is not read.
    let forged = json!({"task": "do it", "deliveryBinding": {"verified": true},
        "completionSnapshot": {"policy": read}, "completionPolicy": read});
    let (status, body, first_item) =
        run_queue_item(&app, team, &format!("{project}#7"), forged).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let first: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let input = store.get_team_run(org, first).await.unwrap().input;
    assert!(input.get("completionSnapshot").is_none());
    assert_eq!(
        input["deliveryBinding"],
        json!({
            "version": 2,
            "work": {
                "tenant": org,
                "repository": {
                    "instance": {"kind": "gitlab", "origin": gitlab.origin()},
                    "id": GitlabIntentFixture::PROJECT_ID,
                    "path": project
                },
                "issue": 7
            },
            "goal": {"kind": "tested_change", "baseBranch": "main", "headPrefix": "orbit/",
                     "requiredChecks": ["unit"]},
            "policyVersion": "v1",
            "policyHash": policy_hash(&serde_json::from_value(change.clone()).unwrap()),
            "attempt": first,
            "connectionId": connection
        })
    );
    let frozen = DeliveryBinding::from_run_input(first, &input)
        .unwrap()
        .unwrap();

    // The team's policy is edited. The next item gets the new goal; the first run
    // keeps the one it was started with.
    source["completionPolicy"] = read.clone();
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body, second_item) =
        run_queue_item(&app, team, &format!("{project}#8"), json!({"task": "read"})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let second: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let second_input = store.get_team_run(org, second).await.unwrap().input;
    assert_eq!(
        second_input["deliveryBinding"]["goal"],
        json!({"kind": "read_only"})
    );
    assert_eq!(
        DeliveryBinding::from_run_input(
            first,
            &store.get_team_run(org, first).await.unwrap().input
        ),
        Ok(Some(frozen.clone()))
    );

    // Refused before any run exists, and never started as work without a policy:
    // a project the instance does not know, a project that answers under another
    // name, a payload that names another project, and a project outside the source.
    let runs = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM team_runs WHERE team_id = $1")
            .bind(team)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = runs().await;
    let known = gitlab.state.lock().unwrap().projects[project].clone();
    for (case, answer, key, payload, expected) in [
        (
            "unknown project",
            None,
            format!("{project}#9"),
            json!({}),
            "could not be resolved",
        ),
        (
            "renamed project",
            Some((4711, "acme/elsewhere/api".to_string())),
            format!("{project}#10"),
            json!({}),
            "do not name the same project",
        ),
        (
            "payload override",
            known.clone(),
            format!("{project}#11"),
            json!({"repository": "acme/platform/other", "itemRepository": null}),
            "",
        ),
        (
            "foreign project",
            known.clone(),
            "acme/other/site#12".to_string(),
            json!({}),
            "",
        ),
    ] {
        gitlab
            .state
            .lock()
            .unwrap()
            .projects
            .insert(project.to_string(), answer);
        let (status, body, item) = run_queue_item(&app, team, &key, payload).await;
        // The repository rules of every queue start (#384) refuse the last two first.
        assert!(
            status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY,
            "{case}: {status} {body}"
        );
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains(expected), "{case}: {message}");
        let item = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!(
            (item.status.as_str(), item.team_run_id),
            ("failed", None),
            "{case}"
        );
    }
    gitlab
        .state
        .lock()
        .unwrap()
        .projects
        .insert(project.to_string(), known);
    assert_eq!(runs().await, before, "a refused start created a run");

    // The first run finishes well. One evaluator decides: no authorized commit and no
    // verified merge request are on record, and the GitLab adapter guarantees
    // nothing, so the result is not a completion and says what is missing.
    store
        .finish_team_run(
            first,
            "succeeded",
            Some(&json!({"summary": "opened !5"})),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let (status, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{first}"))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let delivery = shown["run"]["delivery"].clone();
    assert_eq!(
        (
            delivery["result"].as_str(),
            delivery["nextAction"].as_str(),
            delivery["retry"].as_bool(),
            delivery["executionStatus"].as_str()
        ),
        (
            Some("unverified"),
            Some("inspect_remote"),
            Some(false),
            Some("succeeded")
        ),
        "{delivery}"
    );
    let reason = delivery["reason"].as_str().unwrap();
    assert_eq!(
        reason,
        "The run finished, but its delivery cannot be verified on this code host yet."
    );
    let requirements = delivery["requirements"].as_array().unwrap();
    let state_of = |id: &str| {
        requirements
            .iter()
            .find(|r| r["id"] == id)
            .map(|r| r["state"].as_str().unwrap().to_string())
    };
    assert_eq!(state_of("execution").as_deref(), Some("satisfied"));
    assert_eq!(state_of("approved_revision").as_deref(), Some("missing"));
    assert_eq!(state_of("guarantees").as_deref(), Some("missing"));
    let unproven = requirements
        .iter()
        .find(|r| r["id"] == "guarantees")
        .unwrap();
    assert!(
        unproven["detail"]
            .as_str()
            .unwrap()
            .contains("frozen policy, "),
        "{unproven}"
    );
    let evidence = &delivery["evidence"];
    assert_eq!(
        (
            &evidence["contract"],
            &evidence["codeHost"],
            &evidence["repository"],
            &evidence["repositoryId"],
            &evidence["issue"],
            &evidence["goal"]
        ),
        (
            &json!(2),
            &json!("gitlab"),
            &json!(project),
            &json!(4711),
            &json!(7),
            &json!("tested_change")
        )
    );
    assert_eq!(evidence["attemptDigest"], json!(frozen.attempt_digest()));
    let owed: Vec<(&str, &str)> = evidence["missingGuarantees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["guarantee"].as_str().unwrap(),
                m["owedBy"].as_str().unwrap(),
            )
        })
        .collect();
    for expected in [
        ("frozen_policy", "adapter"),
        ("remote_verification", "adapter"),
        ("stable_identity", "adapter"),
        ("check_receipts", "worker"),
        ("write_receipts", "worker"),
    ] {
        assert!(owed.contains(&expected), "{expected:?} in {owed:?}");
    }
    // The item is closed as needing a person: no done label, no completion comment,
    // no further attempt although attempts remain. It did not take the path of a
    // run without a policy, which would have closed it as succeeded.
    let item = store.get_team_queue_item(org, first_item).await.unwrap();
    assert_eq!(
        (
            item.status.as_str(),
            item.delivery.as_deref(),
            item.next_action.as_deref()
        ),
        ("failed", Some("unverified"), Some("inspect_remote"))
    );
    assert_eq!(item.error.as_deref(), Some(reason));
    assert_eq!(gitlab.labels(7), ["keep", "agent-failed"]);
    let label_writes = gitlab.writes();
    assert!(label_writes
        .iter()
        .all(|(method, path, _)| method == "PUT" && path.ends_with("/issues/7")));
    assert!(!label_writes.is_empty());

    // Replay: the stored decision, word for word, and nothing written again.
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let (_, again) = send(&app.router, get(&format!("/api/v1/team-runs/{first}"))).await;
    assert_eq!(again["run"]["delivery"], delivery);
    assert_eq!(gitlab.writes().len(), label_writes.len());

    // A rerun is another attempt on the same frozen work: same goal, although the
    // team's policy is read-only by now, and its own attempt.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{first}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rerun: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let rerun_binding = DeliveryBinding::from_run_input(
        rerun,
        &store.get_team_run(org, rerun).await.unwrap().input,
    )
    .unwrap()
    .unwrap();
    assert_eq!(rerun_binding, frozen.for_attempt(rerun));
    assert_eq!(rerun_binding.resource_digest(), frozen.resource_digest());
    assert_ne!(rerun_binding.attempt_digest(), frozen.attempt_digest());

    // The second run fails. Nothing proves that it wrote nothing, so it is not
    // started again on its own, as a GitHub run with receipts would be.
    store
        .finish_team_run(second, "failed", None, Some("boom"))
        .await
        .unwrap()
        .unwrap();
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{second}"))).await;
    let delivery = &shown["run"]["delivery"];
    assert_eq!(
        (
            delivery["result"].as_str(),
            delivery["reason"].as_str(),
            delivery["nextAction"].as_str(),
            delivery["retry"].as_bool()
        ),
        (
            Some("incomplete"),
            Some("The run failed: boom"),
            Some("inspect_remote"),
            Some(false)
        ),
        "{delivery}"
    );
    let item = store.get_team_queue_item(org, second_item).await.unwrap();
    assert_eq!(
        (item.status.as_str(), item.team_run_id),
        ("failed", Some(second)),
        "closed, not released for another attempt"
    );

    // An approved write with no record of what became of it is unknown, not failed.
    let (status, body, third_item) = run_queue_item(
        &app,
        team,
        &format!("{project}#13"),
        json!({"task": "read"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let third: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let execution = store.list_team_steps(third).await.unwrap()[0]
        .execution_id
        .unwrap();
    for (capability, decision) in [("repo.push", "approved"), ("issues.comment", "rejected")] {
        let approval = store
            .create_approval(
                org,
                execution,
                json!({"connector": "gitlab", "capability": capability, "connectionId": connection}),
                None,
            )
            .await
            .unwrap();
        sqlx::query("UPDATE approvals SET status = $2 WHERE id = $1")
            .bind(approval.id)
            .bind(decision)
            .execute(&pool)
            .await
            .unwrap();
    }
    store
        .finish_team_run(third, "succeeded", Some(&json!({"summary": "done"})), None)
        .await
        .unwrap()
        .unwrap();
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{third}"))).await;
    let delivery = &shown["run"]["delivery"];
    assert_eq!(
        (
            delivery["result"].as_str(),
            delivery["reason"].as_str(),
            delivery["nextAction"].as_str()
        ),
        (
            Some("uncertain"),
            Some("A GitLab write has no confirmed result."),
            Some("reconcile_writes")
        ),
        "{delivery}"
    );
    assert_eq!(
        delivery["evidence"]["writes"]["approvedWithoutRecord"],
        json!(1)
    );
    assert_eq!(delivery["evidence"]["refused"], json!(["issues.comment"]));
    assert_eq!(
        store
            .get_team_queue_item(org, third_item)
            .await
            .unwrap()
            .status,
        "failed"
    );

    // A reviewer refuses the push of a tested change and the refusal stands: the
    // change was rejected, whatever the run then reports.
    source["completionPolicy"] = change.clone();
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body, refused_item) = run_queue_item(
        &app,
        team,
        &format!("{project}#16"),
        json!({"task": "change"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let refused: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let refused_execution = store.list_team_steps(refused).await.unwrap()[0]
        .execution_id
        .unwrap();
    let refusal = store
        .create_approval(
            org,
            refused_execution,
            json!({"connector": "gitlab", "capability": "repo.push", "connectionId": connection}),
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE approvals SET status = 'rejected' WHERE id = $1")
        .bind(refusal.id)
        .execute(&pool)
        .await
        .unwrap();
    store
        .finish_team_run(
            refused,
            "succeeded",
            Some(&json!({"summary": "done"})),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{refused}"))).await;
    let delivery = &shown["run"]["delivery"];
    assert_eq!(
        (delivery["result"].as_str(), delivery["nextAction"].as_str()),
        (Some("rejected"), Some("review_rejection")),
        "{delivery}"
    );
    assert_eq!(delivery["evidence"]["refused"], json!(["repo.push"]));
    assert_eq!(
        store
            .get_team_queue_item(org, refused_item)
            .await
            .unwrap()
            .status,
        "failed"
    );

    // A stored binding that no longer reads back is an invalid contract. It is never
    // taken for a run without a policy, and a rerun of it is refused.
    let (status, body, broken_item) = run_queue_item(
        &app,
        team,
        &format!("{project}#14"),
        json!({"task": "read"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let broken: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE team_runs SET input = jsonb_set(input, '{deliveryBinding,work,issue}', '15') WHERE id = $1")
        .bind(broken)
        .execute(&pool)
        .await
        .unwrap();
    store
        .finish_team_run(broken, "succeeded", Some(&json!({"summary": "done"})), None)
        .await
        .unwrap()
        .unwrap();
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{broken}"))).await;
    let delivery = &shown["run"]["delivery"];
    assert_eq!(delivery["result"], json!("incomplete"), "{delivery}");
    assert!(delivery["reason"]
        .as_str()
        .unwrap()
        .contains("delivery binding of this run is invalid"));
    assert_eq!(
        store
            .get_team_queue_item(org, broken_item)
            .await
            .unwrap()
            .status,
        "failed"
    );
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{broken}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // A group source: a project of the group is frozen under its own id and path, by
    // the same rules; a project outside the group is not.
    let (group_team, group_connection) = gitlab
        .team_for(&app, Some(&read), Some("acme/platform"))
        .await;
    let (status, body, _) = run_queue_item(
        &app,
        group_team,
        &format!("{project}#31"),
        json!({"task": "read"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let grouped: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let grouped_binding = DeliveryBinding::from_run_input(
        grouped,
        &store.get_team_run(org, grouped).await.unwrap().input,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        (
            grouped_binding.work.repository.id,
            grouped_binding.work.repository.path.as_str(),
            grouped_binding.work.issue,
            grouped_binding.connection_id
        ),
        (
            Some(GitlabIntentFixture::PROJECT_ID),
            project,
            31,
            group_connection
        )
    );
    let (status, body, outside) =
        run_queue_item(&app, group_team, "acme/other/site#32", json!({})).await;
    assert!(status.is_client_error(), "{status} {body}");
    let outside = store.get_team_queue_item(org, outside).await.unwrap();
    assert_eq!(
        (outside.status.as_str(), outside.team_run_id),
        ("failed", None)
    );

    // The guards of the freeze itself, reached over HTTP on the group source. An
    // item that names a sibling project of the one in its key, and a connection whose
    // allowlist no longer includes the project: refused, no run.
    let group_runs = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM team_runs WHERE team_id = $1")
            .bind(group_team)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let group_before = group_runs().await;
    let (status, body, sibling) = run_queue_item(
        &app,
        group_team,
        &format!("{project}#33"),
        json!({"itemRepository": "acme/platform/other"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("cannot be frozen") && message.contains("do not name the same project"),
        "{message}"
    );
    sqlx::query("UPDATE connections SET config = config || $2 WHERE id = $1")
        .bind(group_connection)
        .bind(json!({"allowedProjects": ["acme/platform/other"]}))
        .execute(&pool)
        .await
        .unwrap();
    let (status, body, excluded) =
        run_queue_item(&app, group_team, &format!("{project}#34"), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("cannot be frozen") && message.contains("allowlist"),
        "{message}"
    );
    sqlx::query("UPDATE connections SET config = config - 'allowedProjects' WHERE id = $1")
        .bind(group_connection)
        .execute(&pool)
        .await
        .unwrap();
    // GitLab refuses the lookup (the token lost access): the item cannot start.
    gitlab.state.lock().unwrap().lookup_status = Some(403);
    let (status, body, forbidden) =
        run_queue_item(&app, group_team, &format!("{project}#35"), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]["message"].as_str().unwrap().contains("403"));
    for item in [sibling, excluded, forbidden] {
        let item = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!((item.status.as_str(), item.team_run_id), ("failed", None));
    }
    // GitLab fails on its own (502). That says nothing about the project: the item
    // goes back to the queue with the reason, one attempt poorer, and starts once
    // GitLab answers. Failing every attempt closes it.
    gitlab.state.lock().unwrap().lookup_status = Some(502);
    let (status, body, waiting) =
        run_queue_item(&app, group_team, &format!("{project}#36"), json!({})).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], json!("upstream_unavailable"));
    let stored = store.get_team_queue_item(org, waiting).await.unwrap();
    assert_eq!(
        (stored.status.as_str(), stored.attempts, stored.team_run_id),
        ("pending", 1, None)
    );
    assert!(stored
        .error
        .as_deref()
        .unwrap()
        .contains("cannot be frozen yet"));
    assert_eq!(
        group_runs().await,
        group_before,
        "a refused start created a run"
    );
    let start_again = || async {
        send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{group_team}/queue/{waiting}/run"),
                json!({}),
            ),
        )
        .await
    };
    gitlab.state.lock().unwrap().lookup_status = None;
    let (status, body) = start_again().await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["run"]["input"]["deliveryBinding"].is_object());
    gitlab.state.lock().unwrap().lookup_status = Some(502);
    let (_, _, exhausted) =
        run_queue_item(&app, group_team, &format!("{project}#37"), json!({})).await;
    for expected in [("pending", 2), ("failed", 3)] {
        let (status, _) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{group_team}/queue/{exhausted}/run"),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        let stored = store.get_team_queue_item(org, exhausted).await.unwrap();
        assert_eq!((stored.status.as_str(), stored.attempts), expected);
    }
    gitlab.state.lock().unwrap().lookup_status = None;

    // A version 2 run proposes no GitHub change: check plans and GitHub verification
    // are version 1 records, and none is produced for it.
    assert_eq!(
        orbit_contracts::checks::CheckPlan::from_run(&input),
        Ok(None)
    );
    let (status, _) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{first}/delivery")),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// #695: rows stored before this change read back as they were. A GitLab run without
/// a policy is closed on how the process ended and shows no delivery result; a
/// version 1 GitHub run keeps the result its evaluator stored; neither gains a
/// verified status, and a version 1 run that is still in flight is decided by the
/// version 1 rules.
#[tokio::test]
async fn stored_github_and_legacy_gitlab_runs_are_read_as_before() {
    use orbit_contracts::binding::RunContract;
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;

    // Legacy GitLab: a source without a policy. Started and finished as before.
    let (team, _) = gitlab.team(&app, None).await;
    let (status, body, item) = run_queue_item(
        &app,
        team,
        &format!("{project}#21"),
        json!({"task": "do it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let input = store.get_team_run(org, run).await.unwrap().input;
    assert_eq!(RunContract::of_run(run, &input), Ok(RunContract::Legacy));
    assert_eq!(
        gitlab.state.lock().unwrap().lookups,
        0,
        "no policy, no project lookup"
    );
    store
        .finish_team_run(run, "succeeded", Some(&json!({"summary": "done"})), None)
        .await
        .unwrap()
        .unwrap();
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert!(shown["run"]["delivery"].is_null(), "{shown}");
    let item = store.get_team_queue_item(org, item).await.unwrap();
    assert_eq!(
        (item.status.as_str(), item.delivery.as_deref()),
        ("succeeded", None)
    );
    assert_eq!(gitlab.labels(21), ["keep", "agent-done"]);

    // In flight across the upgrade: a GitLab run that started without a policy stays
    // without one when the team gets a policy while it runs. It is decided by how the
    // process ended, as it would have been, and gets no delivery result.
    let (status, body, item) = run_queue_item(
        &app,
        team,
        &format!("{project}#22"),
        json!({"task": "do it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let in_flight: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
    source["completionPolicy"] = json!({"version":"v1","goal":{"kind":"read_only"}});
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team}"),
            json!({"workSource": source}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    store
        .finish_team_run(
            in_flight,
            "succeeded",
            Some(&json!({"summary": "done"})),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let stored = store.get_team_run(org, in_flight).await.unwrap();
    assert_eq!(
        RunContract::of_run(in_flight, &stored.input),
        Ok(RunContract::Legacy)
    );
    assert!(stored.delivery.is_none());
    let item = store.get_team_queue_item(org, item).await.unwrap();
    assert_eq!(
        (item.status.as_str(), item.delivery.as_deref()),
        ("succeeded", None)
    );
    assert_eq!(gitlab.labels(22), ["keep", "agent-done"]);

    // GitHub version 1, exactly as stored today: the fixtures of the contract crate.
    let fixture = |name: &str| -> Value {
        let path = format!(
            "{}/../orbit-contracts/tests/fixtures/github-v1/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let (github_team, _) = github_outcome_fixture(&app).await;
    let stored_input = fixture("run-input.json");
    let stored_delivery = fixture("delivery-result.json");
    let old = store
        .create_team_run(org, github_team, &stored_input, None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE team_runs SET status = 'succeeded', finished_at = now(), delivery = $2 WHERE id = $1",
    )
    .bind(old.id)
    .bind(&stored_delivery)
    .execute(&pool)
    .await
    .unwrap();
    let read_back = store.get_team_run(org, old.id).await.unwrap();
    assert_eq!(read_back.input, stored_input);
    assert_eq!(read_back.delivery.as_ref(), Some(&stored_delivery));
    assert!(matches!(
        RunContract::of_run(old.id, &read_back.input),
        Ok(RunContract::V1(_))
    ));
    let (status, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{}", old.id))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["run"]["delivery"], stored_delivery);
    // Deciding again returns the stored result and rewrites nothing.
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    assert_eq!(
        store.get_team_run(org, old.id).await.unwrap().delivery,
        Some(stored_delivery)
    );

    // In flight across the upgrade: a version 1 GitHub run that was started before
    // and finishes after is decided by the version 1 rules. Its result names no
    // contract version and no code host, and is never `unverified`.
    let path = format!("/api/v1/agent-teams/{github_team}");
    let mut source = store
        .get_agent_team(org, github_team)
        .await
        .unwrap()
        .definition["workSource"]
        .clone();
    source["completionPolicy"] = json!({"version":"v1","goal":{"kind":"read_only"}});
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body, _) =
        run_queue_item(&app, github_team, "acme/app#41", json!({"task": "read"})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let v1: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let running = store.get_team_run(org, v1).await.unwrap();
    assert!(running.delivery.is_none() && running.input.get("deliveryBinding").is_none());
    assert!(matches!(
        RunContract::of_run(v1, &running.input),
        Ok(RunContract::V1(_))
    ));
    store
        .finish_team_run(
            v1,
            "succeeded",
            Some(&json!({"summary": "the answer"})),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{v1}"))).await;
    let delivery = &shown["run"]["delivery"];
    assert_eq!(delivery["result"], json!("completed"), "{delivery}");
    assert!(delivery["evidence"].get("contract").is_none(), "{delivery}");
    assert!(delivery["evidence"].get("codeHost").is_none(), "{delivery}");
    assert!(!delivery["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == "guarantees"));
}

#[tokio::test]
async fn github_completion_snapshot_survives_edits_and_rerun() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (team, _) = github_outcome_fixture(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let path = format!("/api/v1/agent-teams/{team}");
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
    assert!(source.get("completionPolicy").is_none());
    let read = json!({"version":"v1","goal":{"kind":"read_only"}});
    let change = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main","headPrefix":"orbit/","requiredChecks":["unit"]}});
    source["completionPolicy"] = change.clone();
    source["completionPolicy"]["goal"]["requiredChecks"] = json!([]);
    let (status, _) = send(&app.router, patch_json(&path, json!({"workSource":source}))).await;
    assert!(status.is_client_error());
    source["completionPolicy"] = change.clone();
    let (status, body) = send(&app.router, patch_json(&path, json!({"workSource":source}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let manual = start_run(&app, team).await;
    assert!(store
        .get_team_run(org, manual)
        .await
        .unwrap()
        .input
        .get("completionSnapshot")
        .is_none());
    let mut original = None;
    for (number, expected) in [(1, &change), (2, &read)] {
        let item = store.try_enqueue_team_item(org,team,&format!("acme/app#{number}"),Some("acme/app"),
            &json!({"task":"do it","completionSnapshot":{"policy":read},"completionPolicy":read}),3).await.unwrap().unwrap();
        let (_, body) = send(
            &app.router,
            post(&format!("{path}/queue/{}/run", item.id), json!({})),
        )
        .await;
        let id: Uuid = body["run"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{body}"))
            .parse()
            .unwrap();
        let input = store.get_team_run(org, id).await.unwrap().input;
        let snapshot = json!({"connectionId":source["connectionId"],"repository":"acme/app","issue":number,"policy":expected});
        assert_eq!(input["completionSnapshot"], snapshot);
        if number == 1 {
            original = Some((id, snapshot));
            source["completionPolicy"] = read.clone();
            let (status, body) =
                send(&app.router, patch_json(&path, json!({"workSource":source}))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
    }
    let (id, frozen) = original.unwrap();
    store
        .update_team_run(id, "failed", None, Some("fixture"))
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{id}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["run"]["input"]["completionSnapshot"], frozen);

    let bad = store
        .try_enqueue_team_item(org, team, "other/app#3", Some("acme/app"), &json!({}), 3)
        .await
        .unwrap()
        .unwrap();
    let (status, _) = send(
        &app.router,
        post(&format!("{path}/queue/{}/run", bad.id), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        store.get_team_queue_item(org, bad.id).await.unwrap().status,
        "failed"
    );
}

#[tokio::test]
async fn github_queue_replays_refusals_and_comments_only_confirmed_pulls() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (team, writes) = github_outcome_fixture(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let user = owner_user(&app).await;
    let url = "https://github.com/acme/app/pull/42";
    for (number, refused, confirmed, replay) in [
        (1, Some(("harness", "bash")), false, false),
        (2, Some(("github", "repo.push")), false, true),
        (3, Some(("harness", "bash")), true, true),
        (4, None, false, true),
        (5, None, true, false),
    ] {
        let item = store
            .try_enqueue_team_item(
                org,
                team,
                &format!("acme/app#{number}"),
                Some("acme/app"),
                &json!({"task":"change"}),
                3,
            )
            .await
            .unwrap()
            .unwrap();
        let (_, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{team}/queue/{}/run", item.id),
                json!({}),
            ),
        )
        .await;
        let run_id: Uuid = body["run"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{body}"))
            .parse()
            .unwrap();
        let run = store.get_team_run(org, run_id).await.unwrap();
        let id = store
            .current_team_step(run_id)
            .await
            .unwrap()
            .unwrap()
            .execution_id
            .unwrap();
        store.claim_execution(id, "test-worker").await.unwrap();
        store.mark_execution_running(id, None).await.unwrap();
        if let Some((connector, capability)) = refused {
            let approval = store
                .create_approval(
                    org,
                    id,
                    json!({"connector":connector,"capability":capability}),
                    None,
                )
                .await
                .unwrap();
            store
                .decide_approval(org, approval.id, "rejected", user.id, None)
                .await
                .unwrap();
        }
        if confirmed {
            let mut data = json!({"writeId":Uuid::now_v7(),"capability":"pulls.create"});
            store
                .append_execution_event(
                    org,
                    id,
                    "tool_call",
                    orbit_domain::LogLevel::Info,
                    orbit_contracts::GITHUB_WRITE_START,
                    &data,
                )
                .await
                .unwrap();
            data["pullUrl"] = json!(url);
            for _ in 0..2 {
                store
                    .append_execution_event(
                        org,
                        id,
                        "tool_call",
                        orbit_domain::LogLevel::Info,
                        orbit_contracts::GITHUB_WRITE_OK,
                        &data,
                    )
                    .await
                    .unwrap();
            }
        }
        let output = if number == 3 {
            json!({"summary":"finished"})
        } else {
            json!({"summary":"finished","urls":[url,url,"https://github.com/acme/app/pull/7"]})
        };
        store
            .finish_execution(
                id,
                orbit_domain::ExecutionStatus::Succeeded,
                Some(&output),
                None,
                None,
                None,
            )
            .await
            .unwrap()
            .unwrap();
        // Recreate a terminal run whose source update was interrupted.
        if replay {
            let mut offline = app.state.clone();
            offline.outbound = orbit_security::OutboundPolicy::default();
            assert!(orbit_api::team_runs::advance(&offline, run).await.is_err());
            assert_eq!(
                store
                    .get_team_queue_item(org, item.id)
                    .await
                    .unwrap()
                    .status,
                "running"
            );
        } else {
            orbit_api::team_runs::advance(&app.state, run)
                .await
                .unwrap();
        }
        for _ in 0..2 {
            orbit_api::team_runs::reconcile_team_outcomes(&app.state)
                .await
                .unwrap();
        }
        let stored = store.get_team_queue_item(org, item.id).await.unwrap();
        let history = store.get_team_run(org, run_id).await.unwrap();
        let path = format!("/repos/acme/app/issues/{number}");
        let mut expected = Vec::new();
        if let Some((_, action)) = refused.filter(|_| !confirmed) {
            assert_eq!(history.status, "failed");
            assert!(history.error.as_deref().unwrap().contains(action));
            assert_eq!(stored.status, "failed");
            assert_eq!(stored.error, history.error);
            expected.push((path, json!({"labels":["agent-failed","keep-me"]})));
        } else {
            assert_eq!(history.status, "succeeded");
            assert_eq!(stored.status, "succeeded");
            let body = if confirmed {
                "ORBIT agent team completed this issue.\n\nLinked changes:\n- https://github.com/acme/app/pull/42\n"
            } else {
                "ORBIT agent team completed this issue."
            };
            expected.push((format!("{path}/comments"), json!({"body":body})));
            expected.push((path, json!({"labels":["agent-done","keep-me"]})));
        }
        assert_eq!(std::mem::take(&mut *writes.lock().unwrap()), expected);
    }
}

/// #393: an operator cancel of a run or of a running queue item applies the cancelled
/// outcome to the source issue: the claim label is removed and the failed label added.
#[tokio::test]
async fn operator_cancel_removes_the_claim_label_from_the_source_issue() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (team, writes) = github_outcome_fixture(&app).await;
    // A claimed item with a running run, cancelled through the run or through the item.
    for (number, through_item) in [(1, false), (2, true)] {
        let key = format!("acme/app#{number}");
        let item = app
            .store
            .try_enqueue_team_item(app.org_id, team, &key, Some("acme/app"), &json!({}), 1)
            .await
            .unwrap()
            .unwrap();
        app.store
            .claim_team_queue_item(app.org_id, item.id)
            .await
            .unwrap()
            .unwrap();
        let run = app
            .store
            .create_team_run(app.org_id, team, &json!({}), None)
            .await
            .unwrap();
        assert!(app
            .store
            .attach_team_run_to_queue_item(app.org_id, item.id, run.id)
            .await
            .unwrap());
        let path = if through_item {
            format!("/api/v1/agent-teams/{team}/queue/{}/cancel", item.id)
        } else {
            format!("/api/v1/team-runs/{}/cancel", run.id)
        };
        let (status, body) = send(&app.router, post(&path, json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if through_item {
            assert_eq!(body["status"], "cancelled", "{body}");
        } else {
            assert_eq!(body["run"]["status"], "cancelled", "{body}");
        }
        let stored = app
            .store
            .get_team_queue_item(app.org_id, item.id)
            .await
            .unwrap();
        assert_eq!(stored.status, "cancelled");
        let writes = writes.lock().unwrap().clone();
        let (_, labels) = writes
            .iter()
            .find(|(path, _)| path == &format!("/repos/acme/app/issues/{number}"))
            .unwrap_or_else(|| panic!("no label update for issue {number}: {writes:?}"));
        let labels: Vec<&str> = labels["labels"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!labels.contains(&"agent-in-progress"), "{labels:?}");
        assert!(labels.contains(&"keep-me"), "{labels:?}");
        assert!(labels.contains(&"agent-failed"), "{labels:?}");
    }
}

#[tokio::test]
async fn enqueue_happens_before_claim_and_claim_failure_withdraws_the_item() {
    let Some(app) = test_app(true).await else {
        return;
    };
    use orbit_api::dispatcher::{enqueue_then_claim, EnqueueOutcome};
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    let payload = json!({ "task": "t" });

    // Claim only runs after the item is durable.
    let store = app.store.clone();
    let connection = Uuid::now_v7();
    let outcome = enqueue_then_claim(
        &app.store,
        &team,
        connection,
        "gh#6",
        None,
        &payload,
        1,
        || async move {
            let keys = store.list_team_queue_external_keys(team_id, 10).await?;
            anyhow::ensure!(
                keys.contains(&"gh#6".to_string()),
                "item not enqueued before claim"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome, EnqueueOutcome::Enqueued);

    // Already queued: no claim attempted.
    let outcome = enqueue_then_claim(
        &app.store,
        &team,
        connection,
        "gh#6",
        None,
        &payload,
        1,
        || async { anyhow::bail!("must not claim") },
    )
    .await
    .unwrap();
    assert_eq!(outcome, EnqueueOutcome::AlreadyQueued);

    // A refusal by the source withdraws the item so the next poll retries.
    let outcome = enqueue_then_claim(
        &app.store,
        &team,
        connection,
        "gh#7",
        None,
        &payload,
        1,
        || async {
            Err(anyhow::Error::new(
                orbit_api::work_sources::ProviderRefusal("label update refused".into()),
            ))
        },
    )
    .await
    .unwrap();
    assert!(matches!(outcome, EnqueueOutcome::ClaimFailed(_)));
    let keys = app
        .store
        .list_team_queue_external_keys(team_id, 10)
        .await
        .unwrap();
    assert!(!keys.contains(&"gh#7".to_string()));

    // Enqueue (database) failure: the claim is never attempted, so the issue keeps its labels.
    let mut broken = team.clone();
    broken.id = Uuid::now_v7();
    let claimed = std::sync::atomic::AtomicBool::new(false);
    let result = enqueue_then_claim(
        &app.store,
        &broken,
        connection,
        "gh#8",
        None,
        &payload,
        1,
        || async {
            claimed.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
    )
    .await;
    assert!(result.is_err());
    assert!(!claimed.load(std::sync::atomic::Ordering::SeqCst));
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
            Some(json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "local" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["execution"]["execution"]["id"]
        .as_str()
        .map(|id| Uuid::parse_str(id).unwrap())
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
    let tokens = app.store.list_worker_tokens(app.org_id).await.unwrap();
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
    let queue = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(queue.status, "failed");
    assert_eq!(queue.error.as_deref(), run.error.as_deref());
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
            "Bob private worker",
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

/// Queue item status, attempts and attached run, for retry assertions.
async fn queue_state(app: &TestApp, item: Uuid) -> (String, i32, Option<Uuid>) {
    let queue = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    (queue.status, queue.attempts, queue.team_run_id)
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

    orbit_api::team_runs::reconcile_team_outcomes(&app.state)
        .await
        .unwrap();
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

    assert!(orbit_api::launches::refresh_active_launches(&state).await);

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
        .list_active_worker_launches_installation(200)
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
    assert!(orbit_api::launches::refresh_active_launches(&state).await);

    let execution = app
        .store
        .get_execution(app.org_id, execution_id)
        .await
        .unwrap();
    assert_eq!(execution.status, "running");
    assert!(execution.error.is_none());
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
async fn agent_specs_require_use_of_referenced_connections_and_providers() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, "pf-spec-alice@test.local").await;
    let bob = operator(&app, "pf-spec-bob@test.local").await;
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let alice_connection = webhook_connection(&app, "Alice hook", alice.id).await;

    let mut with_connection = definition();
    with_connection["spec"]["connectors"] =
        json!([{ "connector": "webhook", "connectionId": alice_connection }]);

    // Invisible connection: 404 with the field path in the envelope details.
    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/agents", &bob_token, with_connection.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        body["error"]["details"][0]["path"],
        "spec.connectors[0].connectionId"
    );

    // The owner can bind it.
    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/agents", &alice_token, with_connection.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Updating an existing agent re-checks the references.
    let bob_agent = bound_agent(&app, bob.id, None, None).await;
    let (status, _) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/agents/{bob_agent}"),
            &bob_token,
            json!({ "definition": with_connection.clone() }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Visible but not usable (team viewer): 403.
    let team = access_team(&app, "pf-spec-team").await;
    app.store
        .upsert_team_member(team, bob.id, "viewer")
        .await
        .unwrap();
    app.store
        .set_resource_visibility(
            app.org_id,
            "connections",
            alice_connection,
            "team",
            Some(team),
        )
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        auth_post("/api/v1/agents", &bob_token, with_connection),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Providers: a private provider cannot be bound by another user.
    let provider = app
        .store
        .create_provider(
            app.org_id,
            "pf-alice-provider",
            "openai_compatible",
            &json!({ "baseUrl": "http://127.0.0.1:9/v1" }),
            None,
            true,
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "providers", provider.id, alice.id).await;
    let mut with_provider = definition();
    with_provider["spec"]["model"] =
        json!({ "management": "platform", "provider": "pf-alice-provider", "model": "m" });
    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/agents", &bob_token, with_provider.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "spec.model.provider");
    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/agents", &alice_token, with_provider),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn agent_writes_reject_connector_bindings_without_connections() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user = operator(&app, "connector-required@test.local").await;
    let token = token_for(&app.store, app.org_id, user.id, "connector-required").await;
    webhook_connection(&app, "Connector required hook", user.id).await;

    let mut invalid = definition();
    invalid["spec"]["connectors"] =
        json!([{ "connector": "webhook", "capabilities": ["messages.send"] }]);

    let assert_envelope = |body: &Value| {
        assert_eq!(body["error"]["code"], "validation_error");
        assert!(body["error"]["requestId"].is_string());
        let details = body["error"]["details"].as_array().unwrap();
        assert!(
            details.iter().any(|issue| {
                issue["path"] == "spec.connectors[0].connectionId"
                    && issue["message"].as_str().unwrap().contains("connectionId")
            }),
            "{body}"
        );
    };

    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/agents", &token, invalid.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_envelope(&body);

    let agent = bound_agent(&app, user.id, None, None).await;
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/agents/{agent}"),
            &token,
            json!({ "definition": invalid }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_envelope(&body);

    // A disabled connector (absent from the spec) and an empty connector list stay valid.
    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/agents", &token, definition()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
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
async fn cancel_and_team_runs_require_use_not_just_view() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, "pf-use-alice@test.local").await;
    let viola = operator(&app, "pf-use-viola@test.local").await;
    let mark = operator(&app, "pf-use-mark@test.local").await;
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let viola_token = token_for(&app.store, app.org_id, viola.id, "viola").await;
    let mark_token = token_for(&app.store, app.org_id, mark.id, "mark").await;
    let team = access_team(&app, "pf-use-team").await;
    app.store
        .upsert_team_member(team, viola.id, "viewer")
        .await
        .unwrap();
    app.store
        .upsert_team_member(team, mark.id, "member")
        .await
        .unwrap();

    let agent = bound_agent(&app, alice.id, None, None).await;
    app.store
        .set_resource_visibility(app.org_id, "agents", agent, "team", Some(team))
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{agent}/executions"),
            &alice_token,
            json!({ "task": "run" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution = body["id"].as_str().unwrap().to_string();

    // A team viewer can see the execution but not cancel it.
    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/executions/{execution}"), &viola_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/executions/{execution}/cancel"),
            &viola_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/executions/{execution}/cancel"),
            &mark_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Team runs: viewer refused, member allowed.
    let team_definition = json!({ "steps": [{ "agentId": agent }] });
    let team_row = app
        .store
        .create_agent_team(app.org_id, "Use team", "", &team_definition, Some(alice.id))
        .await
        .unwrap();
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team_row.id, alice.id)
        .await
        .unwrap();
    app.store
        .set_resource_visibility(app.org_id, "agent_teams", team_row.id, "team", Some(team))
        .await
        .unwrap();
    let runs = format!("/api/v1/agent-teams/{}/runs", team_row.id);
    let (status, _) = send(
        &app.router,
        auth_post(&runs, &viola_token, json!({ "task": "go" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A caller-supplied repository outside the team's configured set is refused.
    let (status, body) = send(
        &app.router,
        auth_post(
            &runs,
            &mark_token,
            json!({ "task": "go", "payload": { "repository": "evil/repo" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "payload.repository");

    let (status, body) = send(
        &app.router,
        auth_post(&runs, &mark_token, json!({ "task": "go" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // A step agent bound to a connection the member cannot use blocks the run.
    let secret = webhook_connection(&app, "Alice private hook", alice.id).await;
    let bound = bound_agent(&app, alice.id, Some(secret), None).await;
    app.store
        .set_resource_visibility(app.org_id, "agents", bound, "team", Some(team))
        .await
        .unwrap();
    let team2 = app
        .store
        .create_agent_team(
            app.org_id,
            "Bound team",
            "",
            &json!({ "steps": [{ "agentId": bound }] }),
            Some(alice.id),
        )
        .await
        .unwrap();
    app.store
        .set_resource_visibility(app.org_id, "agent_teams", team2.id, "team", Some(team))
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/runs", team2.id),
            &mark_token,
            json!({ "task": "go" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn tool_policies_require_manage_on_the_target_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, "pf-policy-alice@test.local").await;
    let carol = operator(&app, "pf-policy-carol@test.local").await;
    // Since #136 a token never exceeds its owner's current role and only owners hold
    // settings:write among the built-in roles (owners manage everything). A custom role
    // gives carol settings:write without privileged resource access, which is the case
    // this test is about.
    app.store
        .create_custom_role(
            app.org_id,
            "Policy author",
            &[
                "settings:write".into(),
                "settings:read".into(),
                "agents:read".into(),
            ],
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, carol.id, "Policy author")
        .await
        .unwrap();
    let carol_token = token_with_scopes(
        &app.store,
        app.org_id,
        carol.id,
        "carol",
        &["settings:write", "settings:read", "agents:read"],
    )
    .await;
    let alice_agent = bound_agent(&app, alice.id, None, None).await;
    make_private(&app.store, app.org_id, "agents", alice_agent, alice.id).await;
    let carol_agent = bound_agent(&app, carol.id, None, None).await;
    let policy = |agent: Option<Uuid>| {
        json!({
            "name": "allow bash",
            "agentId": agent,
            "action": "allow",
            "matcher": { "tool": "bash" }
        })
    };

    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/tool-policies",
            &carol_token,
            policy(Some(alice_agent)),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/tool-policies",
            &carol_token,
            policy(Some(carol_agent)),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let policy_id = body["id"].as_str().unwrap().to_string();

    // Moving the policy onto an agent she cannot manage is refused too.
    let (status, _) = send(
        &app.router,
        auth_json(
            "PATCH",
            &format!("/api/v1/tool-policies/{policy_id}"),
            &carol_token,
            policy(Some(alice_agent)),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Org-wide policies keep requiring only settings:write.
    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/tool-policies", &carol_token, policy(None)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn export_checks_the_read_permission_of_the_resource_kind() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let dave = operator(&app, "pf-export-dave@test.local").await;
    let agents_only = token_with_scopes(
        &app.store,
        app.org_id,
        dave.id,
        "agents-only",
        &["agents:read"],
    )
    .await;
    let dave_agent = bound_agent(&app, dave.id, None, None).await;
    let provider = app
        .store
        .create_provider(
            app.org_id,
            "pf-export-provider",
            "openai_compatible",
            &json!({ "baseUrl": "http://127.0.0.1:9/v1" }),
            None,
            true,
        )
        .await
        .unwrap();
    share_org(&app, "providers", provider.id).await;

    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/export/providers/{}", provider.id),
            &agents_only,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = send(
        &app.router,
        auth_get(&format!("/api/v1/export/agents/{dave_agent}"), &agents_only),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let providers_reader = token_with_scopes(
        &app.store,
        app.org_id,
        dave.id,
        "providers",
        &["agents:read", "providers:read"],
    )
    .await;
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/export/providers/{}", provider.id),
            &providers_reader,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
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

#[tokio::test]
async fn scheduled_trigger_fails_when_its_owner_lost_connection_access() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, "pf-trigger-alice@test.local").await;
    let bob = operator(&app, "pf-trigger-bob@test.local").await;
    // Bob owns the connection and shares it org-wide; alice's agent and trigger use it.
    let connection = webhook_connection(&app, "Bob trigger hook", bob.id).await;
    share_org(&app, "connections", connection).await;
    let agent = bound_agent(&app, alice.id, Some(connection), None).await;
    let trigger = app
        .store
        .create_trigger(
            app.org_id,
            agent,
            "schedule",
            None,
            json!({ "cron": "* * * * *" }),
            true,
        )
        .await
        .unwrap();
    app.store
        .assign_resource_owner(app.org_id, "triggers", trigger.id, alice.id)
        .await
        .unwrap();

    // While the owner can use the connection the trigger runs.
    let current = app.store.get_trigger(app.org_id, trigger.id).await.unwrap();
    orbit_api::background::fire_trigger(&app.state, current)
        .await
        .expect("first fire succeeds");
    let (executions, _, _) = app
        .store
        .list_executions(app.org_id, 50, None, None, Some(agent), None, None)
        .await
        .unwrap();
    assert_eq!(executions.len(), 1);
    app.store
        .request_execution_cancel(app.org_id, executions[0].id)
        .await
        .unwrap();

    // Bob withdraws the connection: the trigger owner has lost access at fire time.
    make_private(&app.store, app.org_id, "connections", connection, bob.id).await;
    let current = app.store.get_trigger(app.org_id, trigger.id).await.unwrap();
    let error = orbit_api::background::fire_trigger(&app.state, current)
        .await
        .expect_err("fire is refused");
    assert!(error.to_string().contains("refused"), "{error}");
    let (executions, _, _) = app
        .store
        .list_executions(app.org_id, 50, None, None, Some(agent), None, None)
        .await
        .unwrap();
    assert_eq!(executions.len(), 1, "no execution may be created");
    let (logs, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("trigger.fire_denied"))
        .await
        .unwrap();
    assert_eq!(logs.len(), 1);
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

#[tokio::test]
async fn settings_updates_are_validated_enveloped_and_audited() {
    let Some(app) = test_app(true).await else {
        return;
    };

    // Malformed bodies use the envelope for all three handlers.
    for path in [
        "/api/v1/settings/oidc",
        "/api/v1/settings/access",
        "/api/v1/settings/harness",
    ] {
        let request = Request::builder()
            .method("PUT")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from("{not json"))
            .unwrap();
        let (status, body) = send(&app.router, request).await;
        assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
    }

    // Invalid OIDC settings are rejected with field-level details.
    let (status, body) = send(
        &app.router,
        put(
            "/api/v1/settings/oidc",
            json!({"settings": {
                "issuer": "not a url",
                "defaultRole": "viewer",
                "groupRoles": {"admins": "no-such-role"},
            }}),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    let paths: Vec<&str> = body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"settings.issuer"), "{paths:?}");
    assert!(paths.contains(&"settings.groupRoles.admins"), "{paths:?}");

    // Valid updates succeed and write audit rows.
    let (status, _) = send(
        &app.router,
        put(
            "/api/v1/settings/oidc",
            json!({"settings": {
                "issuer": "https://idp.example.com",
                "clientId": "orbit",
                "defaultRole": "viewer",
                "groupRoles": {"admins": "admin"},
            }}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app.router,
        put("/api/v1/settings/access", json!({"teamIsolation": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app.router,
        put(
            "/api/v1/settings/harness",
            json!({"defaultHarness": "mock"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    for (action, key, expected) in [
        (
            "settings.oidc.update",
            "after",
            json!("https://idp.example.com"),
        ),
        ("settings.access.update", "after", json!(false)),
        ("settings.harness.update", "after", json!("mock")),
    ] {
        let (rows, _) = app
            .store
            .list_audit_logs(app.org_id, 10, None, Some(action))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{action}");
        let after = &rows[0].metadata[key];
        let found = match action {
            "settings.oidc.update" => &after["issuer"],
            "settings.access.update" => &after["teamIsolation"],
            _ => &after["defaultHarness"],
        };
        assert_eq!(found, &expected, "{action}");
        assert!(rows[0].request_id.is_some());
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

#[tokio::test]
async fn execution_list_applies_visibility_before_paging() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "page-alice@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(app.org_id, "page-bob@test.local", "Bob", UserRole::Operator)
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let agent_a = create_demo_agent(&app.store, app.org_id, alice.id).await;
    let agent_b = create_demo_agent(&app.store, app.org_id, bob.id).await;
    make_private(&app.store, app.org_id, "agents", agent_a, alice.id).await;
    make_private(&app.store, app.org_id, "agents", agent_b, bob.id).await;

    // 3 visible executions first, then 7 newer hidden ones.
    let mut visible_ids = Vec::new();
    for _ in 0..3 {
        visible_ids.push(seed_execution(&app.store, app.org_id, agent_a).await);
    }
    for _ in 0..7 {
        seed_execution(&app.store, app.org_id, agent_b).await;
    }

    let (status, page1) = send(
        &app.router,
        auth_get("/api/v1/executions?limit=2", &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page1}");
    assert_eq!(page1["items"].as_array().unwrap().len(), 2);
    assert!(page1["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["agentId"] == agent_a.to_string()));
    assert_eq!(page1["total"], 3);
    let cursor = page1["nextCursor"]
        .as_str()
        .expect("next cursor")
        .to_string();

    let (status, page2) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/executions?limit=2&cursor={cursor}"),
            &alice_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page2}");
    assert_eq!(page2["items"].as_array().unwrap().len(), 1);
    assert_eq!(page2["items"][0]["agentId"], agent_a.to_string());
    assert!(page2["nextCursor"].is_null(), "{page2}");
    assert_eq!(page2["total"], 3);

    let mut seen: Vec<String> = [&page1, &page2]
        .iter()
        .flat_map(|p| p["items"].as_array().unwrap().iter())
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect();
    seen.sort();
    let mut expected: Vec<String> = visible_ids.iter().map(|id| id.to_string()).collect();
    expected.sort();
    assert_eq!(seen, expected);

    // The org owner (dev identity) sees everything: 10 executions, one full page.
    let (status, owner) = send(&app.router, get("/api/v1/executions?limit=50")).await;
    assert_eq!(status, StatusCode::OK, "{owner}");
    assert_eq!(owner["items"].as_array().unwrap().len(), 10);
    assert_eq!(owner["total"], 10);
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

// ---------------------------------------------------------------------------
// #150: runtime continues after a failed execution (restored, #191)
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// #142: provider credential exposure (restored, #191)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn changing_provider_base_url_requires_reentering_the_credential() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({
                "name": "Rebind Gateway",
                "kind": "openai_compatible",
                "config": { "baseUrl": "http://10.1.2.3:9999/v1", "model": "qwen" },
                "credential": "sk-rebind-secret"
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    let path = format!("/api/v1/providers/{id}");
    let patch = |body: Value| {
        Request::builder()
            .method("PATCH")
            .uri(&path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };

    // New host without a new key: refused, nothing changes.
    let (status, body) = send(
        &app.router,
        patch(json!({ "config": { "baseUrl": "http://evil.example/v1", "model": "qwen" } })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("re-enter the API key"));
    let stored: Value = sqlx::query_scalar("SELECT config FROM providers WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert_eq!(stored["baseUrl"], "http://10.1.2.3:9999/v1");

    // Same URL (trailing slash only) keeps the credential.
    let (status, body) = send(
        &app.router,
        patch(json!({ "config": { "baseUrl": "http://10.1.2.3:9999/v1", "model": "other" } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // New host with a freshly supplied key is accepted.
    let (status, body) = send(
        &app.router,
        patch(json!({
            "config": { "baseUrl": "http://10.9.9.9:9999/v1", "model": "qwen" },
            "credential": "sk-new-key"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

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

/// #303: harness settings in an agent spec are validated by the adapter, and settings
/// that choose what the worker executes are refused.
#[tokio::test]
async fn agent_harness_settings_are_validated_and_restricted() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let with_harness_config = |config: Value| {
        let mut body = definition();
        body["metadata"]["name"] = json!(format!("harness-{}", Uuid::now_v7().simple()));
        body["spec"]["harnessConfig"] = config;
        body
    };
    for (config, path) in [
        (
            json!({ "opencode": { "binary": "/bin/sh" } }),
            "spec.harnessConfig.opencode.binary",
        ),
        (
            json!({ "opencode": { "extraArgs": ["--x"] } }),
            "spec.harnessConfig.opencode.extraArgs",
        ),
        (
            json!({ "opencode": { "orbitMcp": { "command": ["/bin/sh"] } } }),
            "spec.harnessConfig.opencode.orbitMcp",
        ),
        (
            json!({ "pi": { "skills": ["/etc"] } }),
            "spec.harnessConfig.pi.skills[0]",
        ),
        (
            json!({ "opencode": { "workspaceSubdir": "../other" } }),
            "spec.harnessConfig.opencode.workspaceSubdir",
        ),
        (
            json!({ "no-such-harness": {} }),
            "spec.harnessConfig.no-such-harness",
        ),
    ] {
        let (status, body) = send(
            &app.router,
            post("/api/v1/agents", with_harness_config(config.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{config}: {body}");
        assert!(
            body["error"]["details"]
                .as_array()
                .is_some_and(|details| details.iter().any(|detail| detail["path"] == path)),
            "{path} not reported: {body}"
        );
    }

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agents",
            with_harness_config(json!({ "opencode": { "model": "m", "workspaceSubdir": "app" } })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["agent"]["id"]
        .as_str()
        .or_else(|| body["id"].as_str())
        .unwrap()
        .to_string();

    // Updates are validated the same way.
    let mut update = with_harness_config(json!({ "opencode": { "binary": "/bin/sh" } }));
    update["metadata"]["name"] = body["agent"]["name"].clone();
    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("PATCH")
            .uri(format!("/api/v1/agents/{id}"))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "definition": update }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn connection_base_urls_are_validated_on_create_and_update() {
    let Some(app) = test_app(true).await else {
        return;
    };

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({
                "connectorSlug": "github",
                "name": "Bad base URL",
                "config": { "baseUrl": "http://169.254.169.254" }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "baseUrl")));

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({
                "connectorSlug": "github",
                "name": "Good base URL",
                "config": { "baseUrl": "https://93.184.216.34" }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap();

    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("PATCH")
            .uri(format!("/api/v1/connections/{id}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "config": { "baseUrl": "http://169.254.169.254" } }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "baseUrl")));
}

/// #321: a stored credential must not follow an edited endpoint, as for providers.
#[tokio::test]
async fn connection_credential_does_not_follow_an_edited_endpoint() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({
                "connectorSlug": "github",
                "name": "Endpoint edit",
                "config": { "baseUrl": "https://93.184.216.34" },
                "credential": "dummy-token"
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let path = format!("/api/v1/connections/{}", body["id"].as_str().unwrap());

    // A new host without a new credential is refused.
    let (status, body) = send(
        &app.router,
        patch_json(
            &path,
            json!({ "config": { "baseUrl": "https://93.184.216.35" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "credential")));

    // The same endpoint (modulo a trailing slash) and other fields may change freely.
    let (status, body) = send(
        &app.router,
        patch_json(
            &path,
            json!({ "name": "Renamed", "config": { "baseUrl": "https://93.184.216.34/", "defaultRepository": "acme/x" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A new host together with its credential is accepted.
    let (status, body) = send(
        &app.router,
        patch_json(
            &path,
            json!({ "config": { "baseUrl": "https://93.184.216.35" }, "credential": "new-token" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// #321: the Kubernetes endpoint is checked like every other connection URL, and a test
/// sends the credential, so it needs write permission and use of the connection.
#[tokio::test]
async fn kubernetes_api_server_is_guarded_and_testing_needs_write() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({
                "connectorSlug": "kubernetes",
                "name": "Metadata cluster",
                "config": { "authMode": "service_account", "apiServer": "https://169.254.169.254" },
                "credential": "dummy-token"
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "apiServer")));

    // #391: namespaces are spliced into request paths, so a path-like value is refused.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({
                "connectorSlug": "kubernetes",
                "name": "Dot namespace",
                "config": {
                    "authMode": "service_account",
                    "apiServer": "https://93.184.216.34",
                    "defaultNamespace": "a/../b",
                    "namespaces": ["payments", ".."]
                },
                "credential": "dummy-token"
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let paths: Vec<&str> = body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|detail| detail["path"].as_str())
        .collect();
    assert!(paths.contains(&"defaultNamespace"), "{body}");
    assert!(paths.contains(&"namespaces"), "{body}");

    // A loopback API server stored before this check is refused when the test connects,
    // and the response does not echo what the address returned.
    let kubernetes = app
        .store
        .list_connectors(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|connector| connector.slug == "kubernetes")
        .unwrap();
    let user = owner_user(&app).await;
    let reference = format!("connection/{}", Uuid::now_v7());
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
            kubernetes.id,
            "Loopback cluster",
            &json!({ "authMode": "service_account", "apiServer": "https://127.0.0.1:6443" }),
            &[],
            Some(&reference),
            Some(user.id),
        )
        .await
        .unwrap();
    let test_path = format!("/api/v1/connections/{}/test", connection.id);
    let (status, body) = send(&app.router, post(&test_path, json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], false, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("request refused"),
        "{body}"
    );

    // A viewer can see the connection but cannot make ORBIT send its credential.
    let viewer = app
        .store
        .ensure_user(
            app.org_id,
            "conn-viewer@test.local",
            "Viewer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, viewer.id, "conn-viewer").await;
    let (status, _) = send(&app.router, auth_post(&test_path, &token, json!({}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn provider_probe_requires_manage_and_refuses_metadata_addresses() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let provider = app
        .store
        .create_provider(
            app.org_id,
            "Metadata probe",
            "openai_compatible",
            &json!({ "baseUrl": "http://169.254.169.254/v1", "model": "m" }),
            None,
            true,
        )
        .await
        .unwrap();
    // An operator can see org-visible providers but cannot probe (send credentials).
    let operator = app
        .store
        .ensure_user(
            app.org_id,
            "probe-op@test.local",
            "Operator",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let operator_token = token_for(&app.store, app.org_id, operator.id, "probe-op").await;
    let path = format!("/api/v1/providers/{}/test", provider.id);
    let (status, _) = send(&app.router, auth_post(&path, &operator_token, json!({}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The manager's probe is refused by the outbound guard with a generic category.
    let (status, body) = send(&app.router, post(&path, json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], false);
    assert_eq!(body["error"], "endpoint refused (blocked)");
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
            &["repo.checkout".to_string()],
            Some(&reference),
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
            &["repo.checkout".to_string()],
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
            capabilities: vec!["repo.checkout".into()],
        },
        orbit_domain::ConnectorBinding {
            connector: "gitlab".into(),
            connection_id: Some(gitlab_connection.id),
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
            "gh worker",
            "mock",
            "local",
            "process",
            "orbit-worker",
            "0.1.0",
            "selected",
            &[agent.id],
            &[],
            None,
            None,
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

#[tokio::test]
async fn agent_summaries_list_their_skills() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for slug in ["release-notes", "code-review"] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/skills",
                json!({ "name": slug, "slug": slug, "description": "", "content": "# Skill", "files": {} }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let mut with_skills = definition();
    with_skills["metadata"]["name"] = json!("Skilled Agent");
    with_skills["spec"]["skills"] = json!(["release-notes", "code-review"]);
    let (status, body) = send(&app.router, post("/api/v1/agents", with_skills)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap().to_string();

    let (status, body) = send(&app.router, get("/api/v1/agents?limit=50")).await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    let skilled = items
        .iter()
        .find(|item| item["id"] == id)
        .expect("new agent listed");
    assert_eq!(skilled["skills"], json!(["release-notes", "code-review"]));
    // Agents without skills report an empty list rather than omitting the field.
    assert!(items
        .iter()
        .filter(|item| item["id"] != id)
        .all(|item| item["skills"] == json!([])));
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

#[tokio::test]
async fn bulk_agents_archive_delete_manage_access_and_partial_failures() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            "bulk-owner@test.local",
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let admin = app
        .store
        .ensure_user(
            app.org_id,
            "bulk-admin@test.local",
            "Admin",
            UserRole::Admin,
        )
        .await
        .unwrap();
    let lead = app
        .store
        .ensure_user(
            app.org_id,
            "bulk-lead@test.local",
            "Lead",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let member = app
        .store
        .ensure_user(
            app.org_id,
            "bulk-member@test.local",
            "Member",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let outsider = app
        .store
        .ensure_user(
            app.org_id,
            "bulk-outsider@test.local",
            "Outsider",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let team = app
        .store
        .create_access_team(app.org_id, "Bulk ops", "bulk-ops", None)
        .await
        .unwrap();
    app.store
        .upsert_team_member(team.id, lead.id, "lead")
        .await
        .unwrap();
    app.store
        .upsert_team_member(team.id, member.id, "member")
        .await
        .unwrap();

    let tokens = (
        token_for(&app.store, app.org_id, owner.id, "bulk-owner").await,
        token_for(&app.store, app.org_id, admin.id, "bulk-admin").await,
        token_for(&app.store, app.org_id, lead.id, "bulk-lead").await,
        token_for(&app.store, app.org_id, member.id, "bulk-member").await,
        token_for(&app.store, app.org_id, outsider.id, "bulk-outsider").await,
    );
    let (owner_token, admin_token, lead_token, member_token, outsider_token) = tokens;

    let a1 = bulk_team_agent(&app, team.id, owner.id).await;
    let a2 = bulk_team_agent(&app, team.id, owner.id).await;
    let blocked = bulk_team_agent(&app, team.id, owner.id).await;
    let archived = bulk_team_agent(&app, team.id, owner.id).await;
    app.store
        .set_agent_status(app.org_id, archived, orbit_domain::AgentStatus::Archived)
        .await
        .unwrap();
    let private = create_demo_agent(&app.store, app.org_id, outsider.id).await;
    make_private(&app.store, app.org_id, "agents", private, outsider.id).await;

    // An agent used by a team step is exactly what single DELETE refuses (FK RESTRICT).
    let workflow = app
        .store
        .create_agent_team(
            app.org_id,
            "Bulk workflow",
            "",
            &json!({ "steps": [] }),
            Some(owner.id),
        )
        .await
        .unwrap();
    let run = app
        .store
        .create_team_run(app.org_id, workflow.id, &json!({}), Some(owner.id))
        .await
        .unwrap();
    let agent_row = app.store.get_agent(app.org_id, blocked).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent_row)
        .await
        .unwrap();
    app.store
        .create_team_step(
            run.id,
            app.org_id,
            0,
            "blocked",
            blocked,
            version.id,
            &[],
            &json!({}),
            None,
        )
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, blocked, orbit_domain::AgentStatus::Archived)
        .await
        .unwrap();

    // Preview reports mixed states and changes nothing.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agents/bulk/archive",
            &lead_token,
            json!({ "ids": [a1, a2, archived, private, a1], "dryRun": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["updated"].as_array().unwrap().len(), 2);
    assert_eq!(body["unchanged"].as_array().unwrap().len(), 1);
    assert_eq!(bulk_failed_ids(&body), vec![private]);
    assert_eq!(body["failed"][0]["code"], "not_found");
    assert_eq!(
        app.store.get_agent(app.org_id, a1).await.unwrap().status,
        "active"
    );

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agents/bulk/delete",
            &lead_token,
            json!({ "ids": [blocked, a1, archived], "dryRun": true }),
        ),
    )
    .await;
    // Only archived agents are deleted in bulk: a1 is still active, and the archived
    // `blocked` is refused by the same FK rule as single delete.
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"].as_array().unwrap().len(), 1);
    let mut failed = bulk_failed_ids(&body);
    failed.sort();
    let mut expected = vec![blocked, a1];
    expected.sort();
    assert_eq!(failed, expected);
    let failures = body["failed"].as_array().unwrap();
    assert!(failures.iter().all(|f| f["code"] == "conflict"));
    let active = failures
        .iter()
        .find(|f| f["id"] == json!(a1.to_string()))
        .unwrap();
    assert!(active["message"]
        .as_str()
        .unwrap()
        .contains("archive it before deleting"));
    assert!(app.store.get_agent(app.org_id, a1).await.is_ok());

    // Actual archive: lead can manage, outsider's private agent cannot be seen.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agents/bulk/archive",
            &lead_token,
            json!({ "ids": [a1, a2, archived, private] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["updated"].as_array().unwrap().len(), 2);
    assert_eq!(body["unchanged"].as_array().unwrap().len(), 1);
    assert_eq!(bulk_failed_ids(&body), vec![private]);
    for id in [a1, a2, archived] {
        let agent = app.store.get_agent(app.org_id, id).await.unwrap();
        assert_eq!(agent.status, "archived");
        assert!(agent.archived_at.is_some());
    }
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("agent.bulk_archived"))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].metadata["updated"], 2);
    assert_eq!(rows[0].metadata["unchanged"], 1);
    assert_eq!(rows[0].metadata["failed"], 1);

    // Archived agents disappear from the normal list but keep versions and can return.
    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/agents?status=active", &lead_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let visible = body["items"].as_array().unwrap();
    assert!(visible
        .iter()
        .all(|item| item["id"].as_str().unwrap().parse::<Uuid>().unwrap() != a1));
    assert!(!app
        .store
        .list_agent_versions(app.org_id, a1)
        .await
        .unwrap()
        .is_empty());
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{a1}/activate"),
            &lead_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "active");
    let restored = app.store.get_agent(app.org_id, a1).await.unwrap();
    assert_eq!(restored.status, "active");
    assert!(restored.archived_at.is_none());

    // Member cannot manage, outsider cannot view, admin can.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agents/bulk/archive",
            &member_token,
            json!({ "ids": [a1, a2] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(bulk_failed_ids(&body), vec![a1, a2]);
    assert!(body["failed"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["code"] == "forbidden"));

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agents/bulk/archive",
            &outsider_token,
            json!({ "ids": [a1, a2] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(bulk_failed_ids(&body), vec![a1, a2]);
    assert!(body["failed"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["code"] == "not_found"));

    // Bulk delete uses the same FK rule as single delete, and refuses a1, which was
    // restored to active above.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agents/bulk/delete",
            &admin_token,
            json!({ "ids": [a1, blocked, archived] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"].as_array().unwrap().len(), 1);
    let mut failed = bulk_failed_ids(&body);
    failed.sort();
    let mut expected = vec![a1, blocked];
    expected.sort();
    assert_eq!(failed, expected);
    assert!(body["failed"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["code"] == "conflict"));
    assert!(app.store.get_agent(app.org_id, a1).await.is_ok());
    assert!(app.store.get_agent(app.org_id, archived).await.is_err());
    assert!(app.store.get_agent(app.org_id, blocked).await.is_ok());
    let (status, single) = send(
        &app.router,
        auth_delete(&format!("/api/v1/agents/{blocked}?hard=true"), &owner_token),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{single}");
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("agent.bulk_deleted"))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].metadata["deleted"], 1);
    assert_eq!(rows[0].metadata["failed"], 2);
}

#[tokio::test]
async fn bulk_skills_are_delete_only_with_manage_access_and_id_bounds() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            "skill-owner@test.local",
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let admin = app
        .store
        .ensure_user(
            app.org_id,
            "skill-admin@test.local",
            "Admin",
            UserRole::Admin,
        )
        .await
        .unwrap();
    let lead = app
        .store
        .ensure_user(
            app.org_id,
            "skill-lead@test.local",
            "Lead",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let member = app
        .store
        .ensure_user(
            app.org_id,
            "skill-member@test.local",
            "Member",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let outsider = app
        .store
        .ensure_user(
            app.org_id,
            "skill-outsider@test.local",
            "Outsider",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let team = app
        .store
        .create_access_team(app.org_id, "Skill ops", "skill-ops", None)
        .await
        .unwrap();
    app.store
        .upsert_team_member(team.id, lead.id, "lead")
        .await
        .unwrap();
    app.store
        .upsert_team_member(team.id, member.id, "member")
        .await
        .unwrap();

    let owner_token = token_for(&app.store, app.org_id, owner.id, "skill-owner").await;
    let admin_token = token_for(&app.store, app.org_id, admin.id, "skill-admin").await;
    let lead_token = token_for(&app.store, app.org_id, lead.id, "skill-lead").await;
    let member_token = token_for(&app.store, app.org_id, member.id, "skill-member").await;
    let outsider_token = token_for(&app.store, app.org_id, outsider.id, "skill-outsider").await;

    let s1 = bulk_team_skill(&app, "bulk-s1", team.id).await;
    let s2 = bulk_team_skill(&app, "bulk-s2", team.id).await;
    let s3 = bulk_team_skill(&app, "bulk-s3", team.id).await;
    let s4 = bulk_team_skill(&app, "bulk-s4", team.id).await;
    let s5 = bulk_team_skill(&app, "bulk-s5", team.id).await;

    // Preview is read-only; skills have no archive state at all.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/skills/bulk/delete",
            &lead_token,
            json!({ "ids": [s1, s2], "dryRun": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"].as_array().unwrap().len(), 2);
    assert!(app.store.get_skill(app.org_id, s1).await.is_ok());
    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/skills/bulk/archive",
            &lead_token,
            json!({ "ids": [s1] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Duplicate ids are removed; the result contains each id once.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/skills/bulk/delete",
            &lead_token,
            json!({ "ids": [s1, s1, s2] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"].as_array().unwrap().len(), 2);
    assert!(app.store.get_skill(app.org_id, s1).await.is_err());
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("skill.bulk_deleted"))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].metadata["deleted"], 2);
    assert_eq!(rows[0].metadata["failed"], 0);

    // Member is forbidden, non-member gets not_found, admin may delete.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/skills/bulk/delete",
            &member_token,
            json!({ "ids": [s3] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["failed"][0]["code"], "forbidden");
    assert!(app.store.get_skill(app.org_id, s3).await.is_ok());

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/skills/bulk/delete",
            &outsider_token,
            json!({ "ids": [s3] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["failed"][0]["code"], "not_found");

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/skills/bulk/delete",
            &admin_token,
            json!({ "ids": [s3] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"].as_array().unwrap().len(), 1);
    assert!(app.store.get_skill(app.org_id, s3).await.is_err());

    // Bounds apply after dedupe: 500 unique ids are allowed, 501 are rejected.
    let ids: Vec<Uuid> = (0..501).map(|_| Uuid::now_v7()).collect();
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/skills/bulk/delete",
            &owner_token,
            json!({ "ids": ids }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/skills/bulk/delete",
            &owner_token,
            json!({ "ids": [s4, s4, s5] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"].as_array().unwrap().len(), 2);
}

/// #207: the Connections "Test" button called a handler that was never routed.
#[tokio::test]
async fn connection_test_endpoint_is_routed_and_honest_about_unsupported_connectors() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let create = |slug: &'static str, extra: Value| {
        let router = app.router.clone();
        async move {
            let mut body = json!({ "connectorSlug": slug, "name": format!("{slug} test") });
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let (status, body) = send(&router, post("/api/v1/connections", body)).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            body
        }
    };
    let status_of = |id: String| {
        let router = app.router.clone();
        async move {
            let (_, list) = send(&router, get("/api/v1/connections")).await;
            list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id.as_str())
                .map(|row| row["status"].clone())
                .unwrap()
        }
    };

    // A connector with a probe: the result is recorded on the connection.
    let mock = create("mock", json!({})).await;
    let mock_id = mock["id"].as_str().unwrap().to_string();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/connections/{mock_id}/test"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["supported"], true);
    assert_eq!(body["ok"], true);
    // `active` is the only status workers accept; the check time proves it ran.
    assert_eq!(status_of(mock_id.clone()).await, "active");
    let (_, list) = send(&app.router, get("/api/v1/connections")).await;
    let row = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == mock_id.as_str())
        .unwrap();
    assert!(row["lastCheckedAt"].is_string(), "{row}");

    // A failed check is recoverable: testing again restores `active`.
    sqlx::query("UPDATE connections SET status = 'error' WHERE id = $1")
        .bind(Uuid::parse_str(&mock_id).unwrap())
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let (_, body) = send(
        &app.router,
        post(&format!("/api/v1/connections/{mock_id}/test"), json!({})),
    )
    .await;
    assert_eq!(body["ok"], true);
    assert_eq!(status_of(mock_id.clone()).await, "active");

    // A probe never revives a revoked connection.
    sqlx::query("UPDATE connections SET status = 'revoked' WHERE id = $1")
        .bind(Uuid::parse_str(&mock_id).unwrap())
        .execute(&raw_pool().await)
        .await
        .unwrap();
    send(
        &app.router,
        post(&format!("/api/v1/connections/{mock_id}/test"), json!({})),
    )
    .await;
    assert_eq!(status_of(mock_id).await, "revoked");

    // A connector without one: say so, contact nothing, and do not mark it failed.
    let telegram = create("telegram", json!({ "credential": "123456:bot-secret" })).await;
    let telegram_id = telegram["id"].as_str().unwrap().to_string();
    let before = status_of(telegram_id.clone()).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/connections/{telegram_id}/test"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["supported"], false);
    assert_eq!(body["ok"], false);
    assert!(body["message"].as_str().unwrap().contains("Telegram"));
    assert!(!body.to_string().contains("bot-secret"));
    assert_eq!(status_of(telegram_id).await, before);

    // Unknown connection → enveloped 404.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/connections/{}/test", Uuid::now_v7()),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
async fn connection_test_route_returns_connection_test_response() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user = owner_user(&app).await;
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
            "Missing base URL",
            &json!({ "baseUrl": "" }),
            &[],
            None,
            Some(user.id),
        )
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/connections/{}/test", connection.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["supported"], true);
    assert_eq!(body["ok"], false);
    assert!(body["status"].is_null(), "{body}");
    assert!(body["latencyMs"].as_u64().is_some(), "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("missing baseUrl"),
        "{body}"
    );
}

// ---------------------------------------------------------------------------
// #216 memory retention and #215 launch archive guard
// ---------------------------------------------------------------------------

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
            "Archive API",
            "pi",
            "docker",
            "process",
            "orbit-worker-pi",
            "0.3.0",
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
async fn agent_save_rejects_unknown_capability_ids() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let connector = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .expect("connector is seeded");
    let connection = app
        .store
        .create_connection(
            app.org_id,
            connector.id,
            "cap-check",
            &json!({}),
            &[],
            None,
            None,
        )
        .await
        .unwrap();
    let mut body = definition();
    body["metadata"]["name"] = json!("Capability check agent");
    body["spec"]["connectors"] = json!([{
        "connector": "github",
        "connectionId": connection.id,
        "capabilities": ["issues.list", "issues.explode"]
    }]);
    let (status, response) = send(&app.router, post("/api/v1/agents", body.clone())).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{response}");
    let fields: Vec<&str> = response["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["path"].as_str().unwrap())
        .collect();
    assert_eq!(fields, vec!["spec.connectors[0].capabilities[1]"]);

    body["spec"]["connectors"][0]["capabilities"] = json!(["issues.list"]);
    let (status, response) = send(&app.router, post("/api/v1/agents", body)).await;
    assert_eq!(status, StatusCode::CREATED, "{response}");
}

#[tokio::test]
async fn private_skills_cannot_be_attached_by_other_users() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "skill-use-alice@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            "skill-use-bob@test.local",
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let (status, skill) = send(
        &app.router,
        auth_post(
            "/api/v1/skills",
            &alice_token,
            json!({ "name": "Secret", "slug": "alice-secret-skill", "content": "hush", "files": {} }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{skill}");
    app.store
        .set_resource_visibility(
            app.org_id,
            "skills",
            Uuid::parse_str(skill["id"].as_str().unwrap()).unwrap(),
            "private",
            None,
        )
        .await
        .unwrap();
    let bob_agent = create_demo_agent(&app.store, app.org_id, bob.id).await;
    app.store
        .assign_resource_owner(app.org_id, "agents", bob_agent, bob.id)
        .await
        .unwrap();

    // Same error for a private slug and a slug that does not exist.
    let mut messages = Vec::new();
    for slug in ["alice-secret-skill", "no-such-skill"] {
        let (status, body) = send(
            &app.router,
            auth_post(
                &format!("/api/v1/agents/{bob_agent}/executions"),
                &bob_token,
                json!({ "task": "t", "skills": [slug] }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        messages.push(
            body["error"]["details"][0]["message"]
                .as_str()
                .unwrap()
                .replace(slug, "<slug>"),
        );

        let mut agent_definition = definition();
        agent_definition["metadata"]["name"] = json!(format!("skill agent {slug}"));
        agent_definition["spec"]["skills"] = json!([slug]);
        let (status, body) = send(
            &app.router,
            auth_post("/api/v1/agents", &bob_token, agent_definition),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    assert_eq!(messages[0], messages[1]);

    // The owner may use it.
    let alice_agent = create_demo_agent(&app.store, app.org_id, alice.id).await;
    app.store
        .assign_resource_owner(app.org_id, "agents", alice_agent, alice.id)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{alice_agent}/executions"),
            &alice_token,
            json!({ "task": "t", "skills": ["alice-secret-skill"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
}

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

#[tokio::test]
async fn connection_url_fields_report_config_paths_and_cover_clone_base_url() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for (field, url) in [
        ("baseUrl", "http://169.254.169.254/latest"),
        ("cloneBaseUrl", "http://127.0.0.1:8080"),
        ("url", "ftp://example.com"),
    ] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/connections",
                json!({ "connectorSlug": "gitlab", "name": "ssrf", "config": { field: url } }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{url}: {body}");
        assert_eq!(body["error"]["details"][0]["path"], field);
    }
    // Private ranges stay allowed by default (self-hosted GitLab / GitHub Enterprise).
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({ "connectorSlug": "gitlab", "name": "onprem-c1", "config": {
                "baseUrl": "http://10.1.2.3/api/v4", "cloneBaseUrl": "http://10.1.2.3" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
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
    app.store
        .put_secret(
            Some(app.org_id),
            &secret_ref,
            &orbit_security::SecretValue::new("resolved-secret-value"),
            "t",
        )
        .await
        .unwrap();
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
    app.store
        .put_secret(
            Some(app.org_id),
            &secret_ref,
            &orbit_security::SecretValue::new("soon-deleted-value"),
            "t",
        )
        .await
        .unwrap();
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

#[tokio::test]
async fn env_mappings_hold_references_only() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // Inline mappings on a profile: an extra key is refused, nothing is stored.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("inline-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "envMappings": [{ "envVar": "X", "secretKey": "k", "value": "sk-canary-inline" }],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "envMappings");
    assert!(!body.to_string().contains("sk-canary"));

    // Reusable mappings may hold a literal value, but responses only expose hasValue.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/env-mappings",
            json!({
                "name": format!("reusable-{}", Uuid::now_v7()),
                "mappings": [{ "envVar": "X", "value": "sk-canary-reusable" }],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["mappings"][0]["hasValue"], true, "{body}");
    assert!(!body.to_string().contains("sk-canary"));

    // Rows stored by an older version with a stray `value` key are not echoed back.
    let legacy = app
        .store
        .create_env_mapping(
            app.org_id,
            &format!("legacy-{}", Uuid::now_v7()),
            "",
            &json!([{ "envVar": "X", "secretKey": "k", "value": "sk-canary-legacy" }]),
        )
        .await
        .unwrap();
    let (_, listed) = send(&app.router, get("/api/v1/env-mappings")).await;
    assert!(listed.to_string().contains(&legacy.id.to_string()));
    assert!(!listed.to_string().contains("sk-canary"));
    assert_eq!(
        serde_json::to_value(&legacy).unwrap()["mappings"],
        json!([{ "envVar": "X", "secretKey": "k", "hasValue": true }])
    );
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
    // A Secret no profile is bound to yet also needs an Owner or Admin.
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

/// App whose router sees an enterprise license, so premium role endpoints reach their
/// permission checks instead of stopping at the feature gate. The key is registered only
/// for this test binary; no production key or secret is involved.
/// #324: `settings:write` alone does not reach the organization-wide access toggles, and
/// access teams are changed only by privileged users or their own leads.
#[tokio::test]
async fn settings_write_has_a_ceiling_for_toggles_and_access_teams() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let m = fx.mallory_token.as_str();

    let (status, body) = send(
        &app.router,
        put_json(
            "/api/v1/settings/access",
            m,
            &json!({ "teamIsolation": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(
        &app.router,
        put_json(
            "/api/v1/settings/approvals",
            m,
            &json!({ "approvalsRequireDifferentApprover": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(
        &app.router,
        put_json(
            "/api/v1/settings/oidc",
            m,
            &json!({ "settings": { "groupRoles": { format!("g-{}", Uuid::now_v7()): "owner" } } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // #387: whom ORBIT trusts for sign-in is an Owner decision. A delegated
    // settings:write holder cannot swap the issuer or the team mappings.
    for settings in [
        json!({ "issuer": "https://idp-387.example.com", "jwksUrl": "https://idp-387.example.com/jwks" }),
        json!({ "teamGroups": { format!("g-{}", Uuid::now_v7()): "ops:lead" }, "autoCreateTeams": true }),
        // A unique value, so the edit is a change whatever other tests stored.
        json!({ "audience": format!("aud-{}", Uuid::now_v7()) }),
    ] {
        let (status, body) = send(
            &app.router,
            put_json("/api/v1/settings/oidc", m, &json!({ "settings": settings })),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{settings}: {body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("trust settings"),
            "{body}"
        );
    }
    // A role-mapping-only edit within the caller's own permissions still works (#324 ceiling).
    let (status, body) = send(
        &app.router,
        put_json(
            "/api/v1/settings/oidc",
            m,
            &json!({ "settings": { "groupRoles": { format!("g-{}", Uuid::now_v7()): "viewer" } } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Mallory is not a lead of Team A: she cannot rename or delete it.
    let team_path = format!("/api/v1/teams/{}", fx.team_a);
    let (status, body) = send(
        &app.router,
        auth_patch(
            &team_path,
            m,
            json!({ "name": "Taken", "slug": format!("taken-{}", Uuid::now_v7()) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("DELETE")
            .uri(&team_path)
            .header("authorization", format!("Bearer {m}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // As a lead she can rename her own team.
    app.store
        .upsert_team_member(fx.team_a, fx.mallory.id, "lead")
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_patch(
            &team_path,
            m,
            json!({ "name": "Team A", "slug": format!("team-a2-{}", Uuid::now_v7()) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The Default team keeps its slug, so the delete guard cannot be lifted by a rename.
    let default_team = app
        .store
        .ensure_default_access_team(app.org_id)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/teams/{}", default_team.id),
            "test-token",
            json!({ "name": "Default", "slug": format!("renamed-{}", Uuid::now_v7()) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

async fn licensed_test_app() -> Option<TestApp> {
    // The licence is installed as a verified status: signing a token here would need a
    // test key in ORBIT_LICENSE_PUBLIC_KEYS, which is process-wide state (#445).
    test_app_with_license(true, Some(licensed(&["custom_roles", "teams"], json!({})))).await
}

#[tokio::test]
async fn settings_write_holder_cannot_touch_other_teams_worker_objects() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let m = fx.mallory_token.as_str();

    // Worker tokens: rotate, create (for the profile, and org-wide), revoke.
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/worker-profiles/{}/token", fx.profile_id),
            m,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/worker-tokens",
            m,
            json!({ "name": "steal", "profileId": fx.profile_id }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/worker-tokens",
            m,
            json!({ "name": "any", "harnesses": ["mock"] }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "org-wide tokens are privileged-only"
    );
    let profile_token = app
        .store
        .create_worker_token(
            app.org_id,
            Some(fx.profile_id),
            "a",
            &format!("pfx{}", Uuid::now_v7()),
            &format!("h{}", Uuid::now_v7()),
            &["mock".into()],
        )
        .await
        .unwrap();
    let org_token = app
        .store
        .create_worker_token(
            app.org_id,
            None,
            "org",
            &format!("pfx{}", Uuid::now_v7()),
            &format!("h{}", Uuid::now_v7()),
            &["mock".into()],
        )
        .await
        .unwrap();
    for id in [profile_token.id, org_token.id] {
        let (status, _) = send(
            &app.router,
            auth_delete(&format!("/api/v1/worker-tokens/{id}"), m),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, listed) = send(&app.router, auth_get("/api/v1/worker-tokens", m)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["id"] != json!(profile_token.id) && t["id"] != json!(org_token.id)));

    // Profile delete, launch stop/delete/archive.
    let (status, _) = send(
        &app.router,
        auth_delete(&format!("/api/v1/worker-profiles/{}", fx.profile_id), m),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let launch = app
        .store
        .create_worker_launch(
            app.org_id,
            fx.profile_id,
            "launch",
            "local",
            "orbit-worker:test",
            None,
            None,
            false,
        )
        .await
        .unwrap();
    for (method, suffix) in [("POST", "/stop"), ("POST", "/archive"), ("DELETE", "")] {
        let (status, _) = send(
            &app.router,
            auth_json(
                method,
                &format!("/api/v1/worker-launches/{}{suffix}", launch.id),
                m,
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {suffix}");
    }
    // Nothing was changed: the owner can still see the launch.
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/worker-launches/{}", launch.id),
            "test-token",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // A privileged caller (Owner) still manages them, including org-wide tokens.
    let (status, _) = send(
        &app.router,
        auth_delete(
            &format!("/api/v1/worker-tokens/{}", profile_token.id),
            "test-token",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/worker-tokens",
            "test-token",
            json!({ "name": "org", "harnesses": ["mock"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // A team lead can manage their own team's profile token.
    app.store
        .upsert_team_member(fx.team_a, fx.mallory.id, "lead")
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/worker-profiles/{}/token", fx.profile_id),
            m,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn settings_write_holder_cannot_attach_other_teams_mappings_or_profiles() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let m = fx.mallory_token.as_str();
    let mapping = app
        .store
        .create_env_mapping(
            app.org_id,
            "team a env",
            "",
            &json!([{ "envVar": "TOKEN", "secretKey": "x" }]),
        )
        .await
        .unwrap();
    app.store
        .set_resource_visibility(
            app.org_id,
            "env_mappings",
            mapping.id,
            "team",
            Some(fx.team_a),
        )
        .await
        .unwrap();
    let body = json!({
        "name": "m", "mappings": [{ "envVar": "TOKEN", "secretKey": "x" }]
    });
    let (status, _) = send(
        &app.router,
        auth_json(
            "PATCH",
            &format!("/api/v1/env-mappings/{}", mapping.id),
            m,
            body,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &app.router,
        auth_delete(&format!("/api/v1/env-mappings/{}", mapping.id), m),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, listed) = send(&app.router, auth_get("/api/v1/env-mappings", m)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["id"] != json!(mapping.id)));
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/worker-profiles/{}/env-mappings", fx.profile_id),
            m,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Agent teams: step agents, worker profile and env mappings must be visible.
    let hidden_agent = create_demo_agent(&app.store, app.org_id, fx.mallory.id).await;
    app.store
        .set_resource_visibility(app.org_id, "agents", hidden_agent, "team", Some(fx.team_a))
        .await
        .unwrap();
    for (field, value) in [
        ("steps", json!([{ "agentId": hidden_agent }])),
        ("workerProfileId", json!(fx.profile_id)),
        ("envMappingIds", json!([mapping.id])),
    ] {
        let mut request = json!({
            "name": "t", "mode": "pipeline",
            "steps": [{ "agentId": app.agent_id }],
        });
        request[field] = value;
        let (status, body) = send(
            &app.router,
            auth_post("/api/v1/agent-teams", m, request.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}: {body}");
    }
}

/// A fixed team level may lower autonomy freely, but raising a step agent above its own
/// level needs manage access to that agent.
#[tokio::test]
async fn fixed_team_autonomy_requires_manage_to_elevate_an_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    app.store
        .set_resource_visibility(app.org_id, "agents", app.agent_id, "org", None)
        .await
        .unwrap();
    // A custom role can create teams (settings:write) without managing the agent.
    let role = format!("AutonomyWriter-{}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &["agents:read".into(), "settings:write".into()],
        )
        .await
        .unwrap();
    let operator = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autonomy-{}@test.local", Uuid::now_v7()),
            "Autonomy Operator",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, operator.id, &role)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, operator.id, "autonomy").await;
    let request = json!({
        "name": "Fixed autonomy", "mode": "pipeline",
        "steps": [{ "agentId": app.agent_id }],
        "autonomy": { "mode": "fixed", "level": 4, "approvalMode": "auto" }
    });
    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/agent-teams", &token, request.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details
            .iter()
            .any(|detail| detail["path"] == "autonomy.level")));

    // The owner can manage the agent and may explicitly set the team level.
    let (status, team) = send(&app.router, post("/api/v1/agent-teams", request)).await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    assert_eq!(team["definition"]["autonomy"]["level"], 4);

    // The fixed level is snapshotted into the step execution for the worker.
    let team_id = team["id"].as_str().unwrap();
    let (status, detail) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "fixed autonomy run" }),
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
    assert_eq!(execution["input"]["teamAutonomy"]["level"], 4);
    assert_eq!(execution["input"]["teamAutonomy"]["approvalMode"], "auto");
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

/// #385: a fixed team policy that asks less than an agent's own approval mode is an
/// elevation too. It needs manage access, is audited, and the stored elevations are
/// computed by the server.
#[tokio::test]
async fn fixed_team_autonomy_treats_a_looser_approval_mode_as_an_elevation() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = agent_with_autonomy(
        &app,
        &format!("Careful agent {}", Uuid::now_v7()),
        json!({ "level": 4, "approvalMode": "always" }),
    )
    .await;
    let token = team_author_without_manage(&app).await;
    let team = |autonomy: Value| {
        json!({
            "name": format!("Approval team {}", Uuid::now_v7()), "mode": "pipeline",
            "steps": [{ "agentId": agent }],
            "autonomy": autonomy,
        })
    };

    // L4 + auto removes every approval from an L4/always agent: refused without manage.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agent-teams",
            &token,
            team(json!({ "mode": "fixed", "level": 4, "approvalMode": "auto" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details
            .iter()
            .any(|detail| detail["path"] == "autonomy.approvalMode")));

    // As strict as the agent (or keeping its own mode) needs no manage access, and a
    // client-supplied elevation list is ignored.
    for autonomy in [
        json!({ "mode": "fixed", "level": 4, "approvalMode": "always" }),
        json!({ "mode": "fixed", "level": 4 }),
        json!({
            "mode": "fixed", "level": 4, "approvalMode": "always",
            "elevations": [{ "agentId": agent, "baseline": { "level": 4, "approvalMode": "auto" } }]
        }),
    ] {
        let (status, body) = send(
            &app.router,
            auth_post("/api/v1/agent-teams", &token, team(autonomy.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{autonomy}: {body}");
        assert!(
            body["definition"]["autonomy"].get("elevations").is_none(),
            "{body}"
        );
    }

    // Someone who manages the agent may elevate; the elevation and its baseline are
    // recorded and audited.
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            team(json!({ "mode": "fixed", "level": 4, "approvalMode": "auto" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let elevations = &created["definition"]["autonomy"]["elevations"];
    assert_eq!(elevations[0]["agentId"], agent.to_string(), "{created}");
    assert_eq!(elevations[0]["baseline"]["level"], 4);
    assert_eq!(elevations[0]["baseline"]["approvalMode"], "always");
    let team_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let (logs, _) = app
        .store
        .list_audit_logs(app.org_id, 50, None, Some("team.autonomy_elevated"))
        .await
        .unwrap();
    let entry = logs
        .iter()
        .find(|log| log.target_id == Some(team_id))
        .expect("elevation is audited");
    assert_eq!(entry.metadata["approvalMode"], "auto");
    assert_eq!(entry.metadata["agents"][0]["fromApprovalMode"], "always");

    // The worker gets the policy without the server-side elevation list.
    let execution = first_step_input(&app, &team_id.to_string()).await;
    assert_eq!(execution["input"]["teamAutonomy"]["approvalMode"], "auto");
    assert!(execution["input"]["teamAutonomy"]
        .get("elevations")
        .is_none());
    assert!(execution["input"].get("teamAutonomyClamped").is_none());
}

/// #385: an agent whose policy cannot be checked fails the save instead of being skipped.
#[tokio::test]
async fn fixed_team_autonomy_fails_closed_when_a_step_agent_cannot_be_read() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({
                "name": format!("Missing agent team {}", Uuid::now_v7()), "mode": "pipeline",
                "steps": [{ "agentId": Uuid::now_v7() }],
                "autonomy": { "mode": "fixed", "level": 4, "approvalMode": "auto" }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "autonomy")));
}

/// #385: a fixed team never runs an agent less strictly than its current policy unless the
/// elevation authorised at save time still holds.
#[tokio::test]
async fn fixed_team_autonomy_is_clamped_when_the_agent_becomes_stricter() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let name = format!("Lowered agent {}", Uuid::now_v7());
    let agent = agent_with_autonomy(&app, &name, json!({ "level": 3 })).await;
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({
                "name": format!("Clamp team {}", Uuid::now_v7()), "mode": "pipeline",
                "steps": [{ "agentId": agent }],
                "autonomy": { "mode": "fixed", "level": 4, "approvalMode": "auto" }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let team_id = created["id"].as_str().unwrap().to_string();

    // Authorised and unchanged: the team policy applies as saved.
    let execution = first_step_input(&app, &team_id).await;
    assert_eq!(execution["input"]["teamAutonomy"]["level"], 4);
    assert!(execution["input"].get("teamAutonomyClamped").is_none());

    // The agent owner lowers the agent to Observe after an incident.
    let lowered = definition_at_level(&name, 1);
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agents/{agent}"),
            json!({ "definition": lowered }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let execution = first_step_input(&app, &team_id).await;
    assert_eq!(
        execution["input"]["teamAutonomy"]["level"], 1,
        "{execution}"
    );
    assert_eq!(execution["input"]["teamAutonomy"]["approvalMode"], "auto");
    let clamp = &execution["input"]["teamAutonomyClamped"][0];
    assert_eq!(clamp["agentId"], agent.to_string());
    assert_eq!(clamp["requested"]["level"], 4);
    assert_eq!(clamp["agent"]["level"], 1);
    let execution_id: Uuid = execution["id"].as_str().unwrap().parse().unwrap();
    let events = app
        .store
        .list_execution_events(app.org_id, execution_id, 0, 50)
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.level == "warn" && event.message.contains("team autonomy limited")),
        "{events:?}"
    );

    // A team stored without any elevation record (saved before #385) is clamped too.
    let team_uuid: Uuid = team_id.parse().unwrap();
    let team = app
        .store
        .get_agent_team(app.org_id, team_uuid)
        .await
        .unwrap();
    let mut definition = team.definition.clone();
    definition["autonomy"]
        .as_object_mut()
        .unwrap()
        .remove("elevations");
    app.store
        .update_agent_team(
            app.org_id,
            team_uuid,
            &team.name,
            &team.description,
            &definition,
            None,
        )
        .await
        .unwrap();
    let restored = definition_at_level(&name, 3);
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agents/{agent}"),
            json!({ "definition": restored }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let execution = first_step_input(&app, &team_id).await;
    assert_eq!(
        execution["input"]["teamAutonomy"]["level"], 3,
        "{execution}"
    );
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

/// #322: a team author cannot attach a connection they cannot use as a work source, and
/// the dispatcher stops using a work-source credential its team owner cannot use.
#[tokio::test]
async fn work_source_connections_require_use_by_the_team_owner() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            &format!("ws-bob-{}@test.local", Uuid::now_v7()),
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let foreign = private_github_connection(&app, bob.id, "Bob's GitHub").await;
    let work_source = json!({
        "provider": "github",
        "enabled": true,
        "connectionId": foreign,
        "repository": "acme/issues",
        "pollSeconds": 60
    });

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agent-teams",
            &fx.mallory_token,
            json!({
                "name": "ws", "mode": "pipeline",
                "steps": [{ "agentId": app.agent_id }],
                "workSource": work_source,
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details
            .iter()
            .any(|detail| detail["path"] == "workSource.connectionId")));

    // A team stored with that work source (for example before this check existed) and
    // owned by Mallory: the dispatcher refuses to use Bob's credential for it.
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "workSource": work_source }),
    )
    .await;
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team, fx.mallory.id)
        .await
        .unwrap();
    let _ = orbit_api::dispatcher::dispatch_tick(&app.state).await;
    let stored = app.store.get_agent_team(app.org_id, team).await.unwrap();
    let error = stored.last_poll_error.unwrap_or_default();
    assert!(error.contains("can no longer use"), "poll error: {error}");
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

/// #383: work-source auto-run starts the run as the team owner, never as a made-up user.
#[tokio::test]
async fn auto_run_starts_queue_items_as_the_team_owner() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autorun-owner-{}@test.local", Uuid::now_v7()),
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team_id, owner.id)
        .await
        .unwrap();
    let item = queue_item(&app, team_id, "acme/issues#7", 3).await;
    let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();

    orbit_api::dispatcher::auto_run_pending(&app.state, &team, &auto_run_source())
        .await
        .unwrap();

    let stored = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(stored.status, "running", "{:?}", stored.error);
    let run_id = stored.team_run_id.expect("auto-run attached a team run");
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.requested_by, Some(owner.id));
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    assert!(
        step.execution_id.is_some(),
        "the first step has an execution"
    );
}

/// #383: a refused preflight ends the claim with the reason instead of leaving the item
/// running without a run, and a team without an owner does not auto-run at all.
#[tokio::test]
async fn auto_run_refusals_are_recorded_on_the_item_or_the_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autorun-alice-{}@test.local", Uuid::now_v7()),
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autorun-bob-{}@test.local", Uuid::now_v7()),
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    // The step agent is Bob's private agent; the team belongs to Alice.
    let private_agent = bound_agent(&app, bob.id, None, None).await;
    make_private(&app.store, app.org_id, "agents", private_agent, bob.id).await;
    let team_id = make_team(&app, vec![private_agent], json!({})).await;
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team_id, alice.id)
        .await
        .unwrap();
    let item = queue_item(&app, team_id, "acme/issues#8", 3).await;
    let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    orbit_api::dispatcher::auto_run_pending(&app.state, &team, &auto_run_source())
        .await
        .unwrap();
    let stored = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(stored.status, "failed");
    assert!(stored.team_run_id.is_none());
    let error = stored.error.unwrap_or_default();
    assert!(!error.is_empty(), "the refusal is recorded");
    assert!(!error.contains("foreign key"), "{error}");
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id = $1")
        .bind(team_id)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    assert_eq!(runs, 0);

    // No owner: nothing is claimed and the team shows why.
    let ownerless = make_team(&app, vec![app.agent_id], json!({})).await;
    let pending = queue_item(&app, ownerless, "acme/issues#9", 3).await;
    let team = app
        .store
        .get_agent_team(app.org_id, ownerless)
        .await
        .unwrap();
    orbit_api::dispatcher::auto_run_pending(&app.state, &team, &auto_run_source())
        .await
        .unwrap();
    let stored = app
        .store
        .get_team_queue_item(app.org_id, pending)
        .await
        .unwrap();
    assert_eq!(stored.status, "pending");
    let team = app
        .store
        .get_agent_team(app.org_id, ownerless)
        .await
        .unwrap();
    assert!(team
        .last_poll_error
        .unwrap_or_default()
        .contains("needs a team owner"));
}

/// #383: a later step of an auto-launching team whose requester was deleted launches as
/// the team owner instead of a nil user (which `worker_launches.created_by` refuses).
#[tokio::test]
async fn later_auto_launch_uses_the_team_owner_when_the_requester_is_gone() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mock = axum::Router::new().route(
        "/launches",
        axum::routing::post(|| async {
            axum::Json(json!({ "status": "running", "runtimeId": "pod-1", "workerId": "w-1" }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let mut state = app.state.clone();
    state.launcher_url = Some(format!("http://{addr}"));
    state.launcher_token = Some("launcher-token".into());
    let router = build_router(state.clone());

    let (status, created) = send(
        &router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("autolaunch-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "target": "kubernetes",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let profile: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let (status, body) = send(
        &router,
        post(
            &format!("/api/v1/worker-profiles/{profile}/enable"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let owner = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autolaunch-owner-{}@test.local", Uuid::now_v7()),
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let team_id = make_team(
        &app,
        vec![app.agent_id, app.agent_id],
        json!({ "autoLaunch": true, "workerProfileId": profile }),
    )
    .await;
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team_id, owner.id)
        .await
        .unwrap();
    let (status, body) = send(
        &router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "go" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run_id: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();

    // The requester is gone (ON DELETE SET NULL) and the first launch has ended, so the
    // second step needs a new launch created in the background.
    let pool = raw_pool().await;
    sqlx::query("UPDATE team_runs SET requested_by = NULL WHERE id = $1")
        .bind(run_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE worker_launches SET status = 'stopped' WHERE profile_id = $1")
        .bind(profile)
        .execute(&pool)
        .await
        .unwrap();
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&state, run).await.unwrap();

    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "running", "{:?}", run.error);
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 2);
    let creators: Vec<Option<Uuid>> = sqlx::query_scalar(
        "SELECT created_by FROM worker_launches WHERE profile_id = $1 ORDER BY created_at",
    )
    .bind(profile)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(creators.len(), 2, "the second step launched a worker");
    assert_eq!(creators[1], Some(owner.id));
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

/// #322: env mappings named by a team run are checked again when the run starts.
#[tokio::test]
async fn team_env_mappings_are_checked_for_the_run_principal() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    // The secret must exist: an unresolvable mapping fails the run on its own (#436).
    let secret_ref = format!("test/team-env-{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &secret_ref,
            &orbit_security::SecretValue::new("team-env-value"),
            "t",
        )
        .await
        .unwrap();
    let mapping = app
        .store
        .create_env_mapping(
            app.org_id,
            &format!("private-{}", Uuid::now_v7().simple()),
            "",
            &json!([{ "envVar": "TOKEN", "secretKey": secret_ref }]),
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "env_mappings", mapping.id, owner.id).await;
    let mut definition: orbit_domain::AgentDefinition =
        serde_json::from_value(definition()).unwrap();
    definition.metadata.name = format!("env-user-{}", Uuid::now_v7().simple());
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();
    let carol = app
        .store
        .ensure_user(
            app.org_id,
            &format!("env-carol-{}@test.local", Uuid::now_v7()),
            "Carol",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let input = json!({ "task": "x", "team": { "envMappingIds": [mapping.id] } });

    let (status, body) = worker_context_for(&app, &agent, &version, carol.id, input.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.to_string().contains(&mapping.name), "{body}");

    // The mapping's owner may use it.
    let (status, body) = worker_context_for(&app, &agent, &version, owner.id, input).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// #322: skills are referenced by slug, so a referenced skill cannot be deleted (its
/// slug could be registered again by someone else), and the worker context refuses a
/// skill the run's principal cannot use.
#[tokio::test]
async fn skills_are_protected_by_reference_and_checked_at_run_time() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let skill = app
        .store
        .create_skill(
            app.org_id,
            &format!("ref-{}", Uuid::now_v7().simple()),
            "Referenced",
            "",
            "body",
            &json!({}),
        )
        .await
        .unwrap();
    let mut definition: orbit_domain::AgentDefinition =
        serde_json::from_value(definition()).unwrap();
    definition.metadata.name = format!("skill-user-{}", Uuid::now_v7().simple());
    definition.spec.skills = vec![skill.slug.clone()];
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();

    let delete = Request::builder()
        .method("DELETE")
        .uri(format!("/api/v1/skills/{}", skill.id))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(&app.router, delete).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains(&agent.name), "{body}");

    // An agent team that names the skill also holds it.
    let team_skill = app
        .store
        .create_skill(
            app.org_id,
            &format!("team-{}", Uuid::now_v7().simple()),
            "Team skill",
            "",
            "body",
            &json!({}),
        )
        .await
        .unwrap();
    make_team(
        &app,
        vec![app.agent_id],
        json!({ "skills": [team_skill.slug] }),
    )
    .await;
    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("DELETE")
            .uri(format!("/api/v1/skills/{}", team_skill.id))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // A run requested by an operator who cannot use the (private) skill fails closed.
    let carol = app
        .store
        .ensure_user(
            app.org_id,
            &format!("skill-carol-{}@test.local", Uuid::now_v7()),
            "Carol",
            UserRole::Operator,
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "skills", skill.id, owner.id).await;
    let (status, body) =
        worker_context_for(&app, &agent, &version, carol.id, json!({ "task": "x" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.to_string().contains(&skill.slug), "{body}");
}

#[tokio::test]
async fn outputs_require_manage_on_their_target() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let m = fx.mallory_token.as_str();
    // Agent owned by team A (mallory is not a member), and one mallory owns.
    let owner_id = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let team_agent = create_demo_agent(&app.store, app.org_id, owner_id).await;
    app.store
        .set_resource_visibility(app.org_id, "agents", team_agent, "team", Some(fx.team_a))
        .await
        .unwrap();
    let own_agent = create_demo_agent(&app.store, app.org_id, fx.mallory.id).await;
    make_private(&app.store, app.org_id, "agents", own_agent, fx.mallory.id).await;
    let team = app
        .store
        .create_agent_team(
            app.org_id,
            "team a pipeline",
            "",
            &json!({ "mode": "pipeline", "steps": [{ "agentId": team_agent }] }),
            None,
        )
        .await
        .unwrap();
    app.store
        .set_resource_visibility(app.org_id, "agent_teams", team.id, "team", Some(fx.team_a))
        .await
        .unwrap();
    let hook = "http://10.0.0.5/hook";
    let create = |agent: Option<Uuid>, team: Option<Uuid>| json!({ "name": format!("o-{}", Uuid::now_v7()), "kind": "webhook", "agentId": agent, "teamId": team, "webhookUrl": hook });

    let (status, _) = send(
        &app.router,
        auth_post("/api/v1/outputs", m, create(Some(team_agent), None)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "other team's agent");
    let (status, _) = send(
        &app.router,
        auth_post("/api/v1/outputs", m, create(None, Some(team.id))),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "other team's agent team");
    let (status, _) = send(
        &app.router,
        auth_post("/api/v1/outputs", m, create(None, None)),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "org-wide output");
    let (status, own) = send(
        &app.router,
        auth_post("/api/v1/outputs", m, create(Some(own_agent), None)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{own}");
    let own_id = own["id"].as_str().unwrap().to_string();

    // Several agents can share one output target list.
    let second_agent = create_demo_agent(&app.store, app.org_id, fx.mallory.id).await;
    make_private(
        &app.store,
        app.org_id,
        "agents",
        second_agent,
        fx.mallory.id,
    )
    .await;
    let (status, multi) = send(
        &app.router,
        auth_post(
            "/api/v1/outputs",
            m,
            json!({
                "name": format!("multi-{}", Uuid::now_v7()),
                "kind": "webhook",
                "agentIds": [own_agent, second_agent],
                "webhookUrl": hook
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{multi}");
    assert_eq!(multi["agentIds"].as_array().unwrap().len(), 2);

    // Retargeting my output to someone else's agent, or org-wide, is refused.
    for target in [create(Some(team_agent), None), create(None, None)] {
        let (status, _) = send(
            &app.router,
            auth_json("PATCH", &format!("/api/v1/outputs/{own_id}"), m, target),
        )
        .await;
        assert!(
            status == StatusCode::NOT_FOUND || status == StatusCode::FORBIDDEN,
            "{status}"
        );
    }

    // Existing outputs of other teams / org-wide: no update, delete or test, hidden in list.
    let (status, owner_made) = send(
        &app.router,
        auth_post(
            "/api/v1/outputs",
            "test-token",
            create(Some(team_agent), None),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{owner_made}");
    let (status, org_wide) = send(
        &app.router,
        auth_post("/api/v1/outputs", "test-token", create(None, None)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{org_wide}");
    for id in [
        owner_made["id"].as_str().unwrap(),
        org_wide["id"].as_str().unwrap(),
    ] {
        let path = format!("/api/v1/outputs/{id}");
        let (status, _) = send(
            &app.router,
            auth_json("PATCH", &path, m, create(Some(own_agent), None)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "update {id}");
        let (status, _) = send(&app.router, auth_delete(&path, m)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "delete {id}");
        let (status, _) = send(
            &app.router,
            auth_post(&format!("{path}/test"), m, json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "test {id}");
    }
    let (status, listed) = send(&app.router, auth_get("/api/v1/outputs", m)).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&own_id.as_str()));
    assert!(
        !ids.contains(&owner_made["id"].as_str().unwrap()),
        "{ids:?}"
    );
    let (_, owner_list) = send(&app.router, auth_get("/api/v1/outputs", "test-token")).await;
    assert!(owner_list["items"].as_array().unwrap().len() >= 3);
}

#[tokio::test]
async fn settings_write_holder_cannot_escalate_roles_or_revoke_foreign_tokens() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let m = fx.mallory_token.as_str();
    let owner_id = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let victim = app
        .store
        .ensure_user(
            app.org_id,
            &format!("victim-{}@test.local", Uuid::now_v7()),
            "Victim",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let patch_role = |user: Uuid, role: &str| {
        auth_patch(&format!("/api/v1/users/{user}"), m, json!({ "role": role }))
    };
    // Cannot promote anyone to Owner/Admin (permissions above the caller's own).
    for role in ["owner", "admin", "operator"] {
        let (status, body) = send(&app.router, patch_role(victim.id, role)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{role}: {body}");
    }
    // Cannot demote an Owner.
    let (status, _) = send(&app.router, patch_role(owner_id, "viewer")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // The victim (an Operator today) holds more than the caller, so even a demotion to a
    // role the caller holds is refused.
    let (status, _) = send(&app.router, patch_role(victim.id, "viewer")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // A viewer can be moved to another role the caller fully holds.
    let viewer = app
        .store
        .ensure_user(
            app.org_id,
            &format!("viewer-{}@test.local", Uuid::now_v7()),
            "Viewer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let (status, body) = send(&app.router, patch_role(viewer.id, "viewer")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The Owner may assign Owner.
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/users/{}", victim.id),
            "test-token",
            json!({ "role": "owner" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // API tokens: own only, unless privileged.
    token_for(&app.store, app.org_id, victim.id, "victim").await;
    let (status, listed) = send(&app.router, auth_get("/api/v1/api-tokens", m)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["items"].as_array().unwrap().len(), 1, "{listed}");
    let (_, all) = send(&app.router, auth_get("/api/v1/api-tokens", "test-token")).await;
    let victim_token_id = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "victim")
        .map(|t| t["id"].as_str().unwrap().to_string())
        .expect("owner sees every token");
    let (status, _) = send(
        &app.router,
        auth_delete(&format!("/api/v1/api-tokens/{victim_token_id}"), m),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &app.router,
        auth_delete(
            &format!("/api/v1/api-tokens/{victim_token_id}"),
            "test-token",
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "privileged callers may revoke any token"
    );
}

#[tokio::test]
async fn user_list_hides_other_users_oidc_identity_from_non_privileged_callers() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let issuer = format!("https://idp.test/{}", Uuid::now_v7());
    let linked = app
        .store
        .upsert_oidc_user(
            app.org_id,
            &issuer,
            "subject-123",
            Some(&format!("linked-{}@test.local", Uuid::now_v7())),
            Some("Linked"),
            UserRole::Viewer,
            true,
        )
        .await
        .unwrap();
    let find = |list: &Value| {
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["id"] == json!(linked.id))
            .cloned()
            .expect("user listed")
    };
    let (status, list) = send(&app.router, auth_get("/api/v1/users", &fx.mallory_token)).await;
    assert_eq!(status, StatusCode::OK);
    let seen = find(&list);
    assert!(
        seen["oidcSubject"].is_null() && seen["oidcIssuer"].is_null(),
        "{seen}"
    );
    let (_, list) = send(&app.router, auth_get("/api/v1/users", "test-token")).await;
    assert_eq!(find(&list)["oidcSubject"], "subject-123");
}

#[tokio::test]
async fn settings_write_holder_cannot_grant_beyond_own_permissions_in_roles() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let m = fx.mallory_token.as_str();

    // An Owner holds every permission, so the wildcard itself is legal for them. This
    // also proves the licensed router reaches the role handlers (not the feature gate).
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/roles",
            "test-token",
            json!({
                "name": format!("owner-grant-{}", Uuid::now_v7()),
                "permissions": ["*"],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Mallory has settings:write but lacks `*`, audit:read and providers:write.
    let owner_permissions: Vec<String> = orbit_security::Permission::all_for(UserRole::Owner)
        .into_iter()
        .map(str::to_string)
        .collect();
    for (label, permissions) in [
        ("wildcard", json!(["*"])),
        ("unheld audit read", json!(["agents:read", "audit:read"])),
        (
            "unheld providers write",
            json!(["agents:read", "providers:write"]),
        ),
        ("owner's full set", json!(owner_permissions.clone())),
    ] {
        let name = format!("grant-{}-{}", label.replace(' ', "-"), Uuid::now_v7());
        let (status, body) = send(
            &app.router,
            auth_post(
                "/api/v1/roles",
                m,
                json!({ "name": name, "permissions": permissions }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{label}: {body}");
        assert_eq!(body["error"]["code"], "forbidden", "{body}");
        assert!(
            app.store
                .custom_role_permissions(app.org_id, &name)
                .await
                .unwrap()
                .is_none(),
            "{label}: role was created"
        );
    }

    // A role made only of permissions she actually holds is still allowed.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/roles",
            m,
            json!({
                "name": format!("delegated-{}", Uuid::now_v7()),
                "permissions": ["agents:read", "settings:write"],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Updating someone else's role is bounded the same way.
    let target = app
        .store
        .create_custom_role(
            app.org_id,
            &format!("target-{}", Uuid::now_v7()),
            &["agents:read".into()],
        )
        .await
        .unwrap();
    for (label, permissions) in [
        ("wildcard", json!(["*"])),
        ("unheld", json!(["agents:read", "audit:read"])),
        ("owner's full set", json!(owner_permissions)),
    ] {
        let (status, body) = send(
            &app.router,
            auth_patch(
                &format!("/api/v1/roles/{}", target.id),
                m,
                json!({ "name": target.name, "permissions": permissions }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{label}: {body}");
    }
    let unchanged = app
        .store
        .get_custom_role(app.org_id, target.id)
        .await
        .unwrap();
    assert_eq!(unchanged.permissions, vec!["agents:read".to_string()]);

    // Editing the role she holds herself is refused even without new permissions.
    // `fx.mallory` predates the role assignment, so read the current role name back.
    let held_role = app
        .store
        .get_user(app.org_id, fx.mallory.id)
        .await
        .unwrap()
        .role;
    let own = app
        .store
        .list_custom_roles(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|role| role.name == held_role)
        .expect("mallory's custom role");
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/roles/{}", own.id),
            m,
            json!({ "name": own.name, "permissions": own.permissions.clone() }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["error"]["message"], "you cannot edit your own role",
        "{body}"
    );

    // The Owner may still grant the wildcard through an update.
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/roles/{}", target.id),
            "test-token",
            json!({ "name": target.name, "permissions": ["*"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn settings_write_holder_cannot_become_or_assign_owner() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let m = fx.mallory_token.as_str();
    let victim = app
        .store
        .ensure_user(
            app.org_id,
            &format!("victim-{}@test.local", Uuid::now_v7()),
            "Victim",
            UserRole::Viewer,
        )
        .await
        .unwrap();

    // Built-in role names stay reserved in both create and update, so a custom role
    // cannot be used as an alias for Owner.
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/roles",
            m,
            json!({ "name": "owner", "permissions": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let target = app
        .store
        .create_custom_role(
            app.org_id,
            &format!("target-{}", Uuid::now_v7()),
            &["agents:read".into()],
        )
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/roles/{}", target.id),
            m,
            json!({ "name": "owner", "permissions": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let unchanged = app
        .store
        .get_custom_role(app.org_id, target.id)
        .await
        .unwrap();
    assert_eq!(unchanged.name, target.name);

    // Neither self-promotion nor promotion of another user to Owner is allowed.
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/users/{}", fx.mallory.id),
            m,
            json!({ "role": "owner" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/users/{}", victim.id),
            m,
            json!({ "role": "owner" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        app.store
            .get_user(app.org_id, victim.id)
            .await
            .unwrap()
            .role,
        "viewer"
    );

    // An Owner can still assign Owner.
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/users/{}", victim.id),
            "test-token",
            json!({ "role": "owner" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        app.store
            .get_user(app.org_id, victim.id)
            .await
            .unwrap()
            .role,
        "owner"
    );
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
async fn team_resource_overview_enforces_scope_and_isolation() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let owner = owner_user(&app).await;
    let lead = app
        .store
        .ensure_user(
            app.org_id,
            "overview-lead@test.local",
            "Overview Lead",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let member = app
        .store
        .ensure_user(
            app.org_id,
            "overview-member@test.local",
            "Overview Member",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let viewer = app
        .store
        .ensure_user(
            app.org_id,
            "overview-viewer@test.local",
            "Overview Viewer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let outsider = app
        .store
        .ensure_user(
            app.org_id,
            "overview-outsider@test.local",
            "Overview Outsider",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let admin = app
        .store
        .ensure_user(
            app.org_id,
            "overview-admin@test.local",
            "Overview Admin",
            UserRole::Admin,
        )
        .await
        .unwrap();
    let extra = app
        .store
        .ensure_user(
            app.org_id,
            "overview-extra@test.local",
            "Overview Extra",
            UserRole::Operator,
        )
        .await
        .unwrap();

    app.store
        .set_platform_setting(
            "team_isolation",
            &json!({ "enabled": true }),
            Some(owner.id),
        )
        .await
        .unwrap();

    let team_a = app
        .store
        .create_access_team(
            app.org_id,
            "Overview A",
            &format!("overview-a-{}", Uuid::now_v7()),
            None,
        )
        .await
        .unwrap();
    let team_b = app
        .store
        .create_access_team(
            app.org_id,
            "Overview B",
            &format!("overview-b-{}", Uuid::now_v7()),
            None,
        )
        .await
        .unwrap();
    for (user, role) in [(&lead, "lead"), (&member, "member"), (&viewer, "viewer")] {
        app.store
            .upsert_team_member(team_a.id, user.id, role)
            .await
            .unwrap();
    }

    seed_overview_agent(&app, owner.id, "Team agent one", Some(team_a.id), "team", 3).await;
    seed_overview_agent(&app, owner.id, "Team agent two", Some(team_a.id), "team", 2).await;
    let skill = app
        .store
        .create_skill(
            app.org_id,
            &format!("overview-skill-{}", Uuid::now_v7()),
            "Team skill org",
            "",
            "# skill",
            &json!({}),
        )
        .await
        .unwrap();
    app.store
        .set_resource_visibility(app.org_id, "skills", skill.id, "org", Some(team_a.id))
        .await
        .unwrap();
    sqlx::query("UPDATE skills SET updated_at = now() + interval '1 second' WHERE id = $1")
        .bind(skill.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    seed_overview_agent(&app, owner.id, "Org shared agent", None, "org", 0).await;
    // Invisible to this overview: another team's resource and a personal private resource.
    seed_overview_agent(
        &app,
        owner.id,
        "SECRET other team",
        Some(team_b.id),
        "org",
        5,
    )
    .await;
    seed_overview_agent(&app, lead.id, "SECRET personal", None, "private", 4).await;

    let lead_token = token_for(&app.store, app.org_id, lead.id, "overview-lead").await;
    let member_token = token_for(&app.store, app.org_id, member.id, "overview-member").await;
    let viewer_token = token_for(&app.store, app.org_id, viewer.id, "overview-viewer").await;
    let outsider_token = token_for(&app.store, app.org_id, outsider.id, "overview-outsider").await;
    let admin_token = token_for(&app.store, app.org_id, admin.id, "overview-admin").await;
    let url = format!("/api/v1/teams/{}/resources", team_a.id);

    // Team lead: full page, summary and management hint.
    let (status, body) = send(&app.router, auth_get(&url, &lead_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 4, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 4, "{body}");
    assert_eq!(body["summary"]["roles"]["lead"], 1, "{body}");
    assert_eq!(body["summary"]["roles"]["member"], 1, "{body}");
    assert_eq!(body["summary"]["roles"]["viewer"], 1, "{body}");
    assert_eq!(body["summary"]["resources"]["agents"], 3, "{body}");
    assert_eq!(body["summary"]["resources"]["skills"], 1, "{body}");
    assert_eq!(body["summary"]["orgVisibleCount"], 1, "{body}");
    assert_eq!(body["summary"]["canManageTeam"], true, "{body}");
    assert!(body["items"].to_string().contains("Team skill org"));
    assert!(!body.to_string().contains("SECRET"), "{body}");
    let names: Vec<&str> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "Team agent one",
            "Team agent two",
            "Team skill org",
            "Org shared agent"
        ],
        "{body}"
    );
    let team_owned = &body["items"][0];
    assert_eq!(team_owned["ownerTeamId"], team_a.id.to_string());
    assert_eq!(team_owned["isOwnerTeam"], true);
    assert_eq!(team_owned["visibility"], "team");
    assert_eq!(
        team_owned["effectiveAccess"],
        json!(["view", "use", "manage"]),
        "{body}"
    );

    // Team viewer: can read, but cannot use or manage team-owned resources, and cannot
    // change membership.
    let (status, body) = send(&app.router, auth_get(&url, &viewer_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["summary"]["canManageTeam"], false, "{body}");
    assert_eq!(body["total"], 4, "{body}");
    assert_eq!(
        body["items"][0]["effectiveAccess"],
        json!(["view"]),
        "{body}"
    );
    let (status, denied) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/teams/{}/members", team_a.id),
            &viewer_token,
            json!({ "userId": extra.id, "role": "viewer" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(denied["error"]["code"], "forbidden");

    // Team member: use but not manage.
    let (status, body) = send(&app.router, auth_get(&url, &member_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["items"][0]["effectiveAccess"],
        json!(["view", "use"]),
        "{body}"
    );
    assert_eq!(body["summary"]["canManageTeam"], false, "{body}");
    let (status, denied) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/teams/{}/members", team_a.id),
            &member_token,
            json!({ "userId": extra.id, "role": "viewer" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");

    // Non-member: no existence leak, even with a valid team id.
    let (status, body) = send(&app.router, auth_get(&url, &outsider_token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found", "{body}");

    // Org admin: same team-scoped view, never another team's resources.
    let (status, body) = send(&app.router, auth_get(&url, &admin_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 4, "{body}");
    assert_eq!(body["summary"]["canManageTeam"], true, "{body}");
    assert!(!body.to_string().contains("SECRET"), "{body}");
    assert!(body["items"][0]["effectiveAccess"]
        .as_array()
        .unwrap()
        .contains(&json!("manage")));

    // Type filter and keyset pagination keep the same visibility rules.
    let (status, body) = send(
        &app.router,
        auth_get(&format!("{url}?type=skills"), &member_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["items"][0]["resourceType"], "skills", "{body}");

    let (status, body) = send(
        &app.router,
        auth_get(&format!("{url}?limit=2"), &member_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 2, "{body}");
    let cursor = body["nextCursor"].as_str().unwrap().to_string();
    assert!(!cursor.is_empty());
    let (status, body) = send(
        &app.router,
        auth_get(&format!("{url}?limit=2&cursor={cursor}"), &member_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 2, "{body}");
    assert!(body["nextCursor"].is_null(), "{body}");

    let (status, body) = send(
        &app.router,
        auth_get(&format!("{url}?type=outputs"), &member_token),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Team lead and org admin may change membership; API enforces it independently of UI.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/teams/{}/members", team_a.id),
            &lead_token,
            json!({ "userId": extra.id, "role": "viewer" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/teams/{}/members", team_a.id),
            &admin_token,
            json!({ "userId": outsider.id, "role": "member" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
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
    // Let the duplicate miss the fast-path lookup and queue on the lock.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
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

/// #434: providers, connections and agents that are still used cannot be deleted; the 409
/// names what uses them, and a permanent agent delete records what went with it.
#[tokio::test]
async fn in_use_providers_connections_and_agents_refuse_delete() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let suffix = Uuid::now_v7().simple().to_string();

    // Provider named by an agent's model.
    let provider_name = format!("in-use-{suffix}");
    let (status, provider) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({ "name": provider_name, "kind": "openai_compatible",
                    "config": { "baseUrl": "http://localhost:9999/v1", "model": "qwen" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{provider}");
    let provider_id = provider["id"].as_str().unwrap().to_string();
    let mut agent = definition();
    agent["metadata"]["name"] = json!(format!("Uses provider {suffix}"));
    agent["spec"]["model"] =
        json!({ "management": "platform", "provider": provider_name, "model": "qwen" });
    let (status, body) = send(&app.router, post("/api/v1/agents", agent)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let provider_agent = body["id"].as_str().unwrap().to_string();

    let (status, body) = send(
        &app.router,
        delete_req(&format!("/api/v1/providers/{provider_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    assert_eq!(used_by(&body), [format!("agent Uses provider {suffix}")]);

    // Connection used by an environment mapping.
    let (status, connection) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({ "connectorSlug": "telegram", "name": format!("Bot {suffix}"),
                    "credential": "123456:bot-secret" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{connection}");
    let connection_id = connection["id"].as_str().unwrap().to_string();
    let (status, mapping) = send(
        &app.router,
        post(
            "/api/v1/env-mappings",
            json!({ "name": format!("map-{suffix}"),
                    "mappings": [{ "envVar": "TOKEN", "connectionId": connection_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{mapping}");
    let (status, body) = send(
        &app.router,
        delete_req(&format!("/api/v1/connections/{connection_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        used_by(&body),
        [format!("environment mapping map-{suffix}")]
    );

    // Agent listed in a team.
    let team_name = format!("Uses agent {suffix}");
    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": team_name, "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team_id = team["id"].as_str().unwrap().to_string();
    let agent_path = format!("/api/v1/agents/{}", app.agent_id);
    let (status, impact) = send(&app.router, get(&format!("{agent_path}/delete-impact"))).await;
    assert_eq!(status, StatusCode::OK, "{impact}");
    assert_eq!(impact["usedBy"], json!([format!("agent team {team_name}")]));
    assert!(
        impact["removes"]
            .as_array()
            .unwrap()
            .contains(&json!("1 trigger")),
        "{impact}"
    );
    let (status, body) = send(&app.router, delete_req(&format!("{agent_path}?hard=true"))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(used_by(&body), [format!("agent team {team_name}")]);
    // The bulk delete applies the same rule.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agents/bulk/delete",
            json!({ "ids": [app.agent_id], "dryRun": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["failed"][0]["code"], "conflict", "{body}");

    // Once the dependants are gone the deletes go through.
    let (status, _) = send(
        &app.router,
        delete_req(&format!("/api/v1/agent-teams/{team_id}")),
    )
    .await;
    assert!(status.is_success(), "{status}");
    let (status, body) = send(&app.router, delete_req(&format!("{agent_path}?hard=true"))).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (entries, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("agent.deleted"))
        .await
        .unwrap();
    let entry = entries.into_iter().next().expect("audit entry");
    assert!(
        entry.metadata["removed"]
            .as_array()
            .unwrap()
            .contains(&json!("1 trigger")),
        "{:?}",
        entry.metadata
    );

    let (status, _) = send(
        &app.router,
        delete_req(&format!("/api/v1/agents/{provider_agent}?hard=true")),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = send(
        &app.router,
        delete_req(&format!("/api/v1/providers/{provider_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, _) = send(
        &app.router,
        delete_req(&format!(
            "/api/v1/env-mappings/{}",
            mapping["id"].as_str().unwrap()
        )),
    )
    .await;
    assert!(status.is_success(), "{status}");
    let (status, body) = send(
        &app.router,
        delete_req(&format!("/api/v1/connections/{connection_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

#[tokio::test]
async fn bulk_activate_restores_archived_agents_with_a_preview() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            "bulk-activate@test.local",
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, owner.id, "bulk-activate").await;
    let first = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let second = create_demo_agent(&app.store, app.org_id, owner.id).await;
    for id in [first, second] {
        app.store
            .set_agent_status(app.org_id, id, orbit_domain::AgentStatus::Archived)
            .await
            .unwrap();
    }
    let body = json!({ "ids": [first, second], "dryRun": true });
    let (status, preview) = send(
        &app.router,
        auth_post("/api/v1/agents/bulk/activate", &token, body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["updated"].as_array().unwrap().len(), 2);
    for id in [first, second] {
        assert_eq!(
            app.store.get_agent(app.org_id, id).await.unwrap().status,
            "archived"
        );
    }

    let (status, result) = send(
        &app.router,
        auth_post(
            "/api/v1/agents/bulk/activate",
            &token,
            json!({ "ids": [first, second] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["updated"].as_array().unwrap().len(), 2);
    for id in [first, second] {
        assert_eq!(
            app.store.get_agent(app.org_id, id).await.unwrap().status,
            "active"
        );
    }
    let (logs, _) = app
        .store
        .list_audit_logs(app.org_id, 20, None, Some("agent.bulk_activated"))
        .await
        .unwrap();
    assert_eq!(logs.len(), 1);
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

/// #425: audit entries record which API token made the request and the client it
/// reported, so runs started through `orbit-mcp` can be told apart from the web app.
#[tokio::test]
async fn audit_records_api_token_and_client() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user = app
        .store
        .ensure_user(
            app.org_id,
            "mcp-operator@test.local",
            "MCP",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let issued = orbit_security::issue_api_token();
    let token = app
        .store
        .create_api_token(
            app.org_id,
            user.id,
            "mcp",
            &issued.prefix,
            &issued.hash,
            &[],
            None,
        )
        .await
        .unwrap();
    let bearer = format!("Bearer {}", issued.token);
    let (status, body) = send(
        &app.router,
        post_with_headers(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "from mcp" }),
            &[
                ("authorization", bearer.as_str()),
                ("user-agent", "orbit-mcp/9.9.9"),
                ("idempotency-key", "mcp-audit-1"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 20, None, Some("execution.requested"))
        .await
        .unwrap();
    let row = rows
        .iter()
        .find(|row| row.target_id == Some(execution_id))
        .expect("execution.requested audited");
    assert_eq!(row.actor_type, "api_token");
    assert_eq!(row.metadata["client"], "orbit-mcp/9.9.9");
    assert_eq!(row.metadata["tokenId"], json!(token.id));
    assert_eq!(row.metadata["idempotencyKey"], "mcp-audit-1");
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

/// A provider remembers its last test, a report-only test leaves the catalog alone, and
/// usage names what depends on it.
#[tokio::test]
async fn provider_test_result_is_remembered_and_usage_is_listed() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let suffix = Uuid::now_v7().simple().to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let models = axum::Router::new().route(
        "/v1/models",
        axum::routing::get(|| async {
            axum::Json(json!({ "data": [{ "id": "m1" }, { "id": "m2" }] }))
        }),
    );
    tokio::spawn(async move { axum::serve(listener, models).await.unwrap() });

    let name = format!("remembered-{suffix}");
    let (status, provider) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({ "name": name, "kind": "openai_compatible",
                    "config": { "baseUrl": format!("http://{address}/v1"), "model": "m1" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{provider}");
    let id = provider["id"].as_str().unwrap().to_string();
    assert!(provider["lastTest"].is_null());
    let path = format!("/api/v1/providers/{id}");

    // Usage names the agent that picks the provider; an operator may not ask.
    let mut agent = definition();
    agent["metadata"]["name"] = json!(format!("Depends {suffix}"));
    agent["spec"]["model"] = json!({ "management": "platform", "provider": name, "model": "m1" });
    let (status, body) = send(&app.router, post("/api/v1/agents", agent)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, usage) = send(&app.router, get(&format!("{path}/usage"))).await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    assert_eq!(usage["usedBy"], json!([format!("agent Depends {suffix}")]));
    assert_eq!(usage["truncated"], false);
    let operator = app
        .store
        .ensure_user(
            app.org_id,
            &format!("usage-op-{suffix}@test.local"),
            "Operator",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let operator_token = token_for(&app.store, app.org_id, operator.id, "usage-op").await;
    let (status, _) = send(
        &app.router,
        auth_get(&format!("{path}/usage"), &operator_token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Reading one provider follows the list: the operator sees what the list shows them.
    let (_, listed) = send(
        &app.router,
        auth_get("/api/v1/providers?limit=500", &operator_token),
    )
    .await;
    let in_list = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == provider["id"]);
    let (status, _) = send(&app.router, auth_get(&path, &operator_token)).await;
    assert_eq!(
        status,
        if in_list {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        }
    );
    let (status, body) = send(&app.router, get(&path)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], name);

    // A report-only test remembers the outcome and leaves the catalog and `updatedAt` alone.
    let (_, before) = send(&app.router, get(&path)).await;
    let (status, body) = send(
        &app.router,
        post(&format!("{path}/test?saveModels=false"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["models"], json!(["m1", "m2"]));
    let (_, after) = send(&app.router, get(&path)).await;
    assert_eq!(after["lastTest"]["ok"], true);
    assert_eq!(after["lastTest"]["modelCount"], 2);
    assert!(after["lastTest"]["error"].is_null());
    assert!(after["config"]["settings"]["models"].is_null(), "{after}");
    assert_eq!(after["updatedAt"], before["updatedAt"]);

    // The default still stores the catalog, and keeps the result: the target is unchanged.
    let (status, _) = send(&app.router, post(&format!("{path}/test"), json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, after) = send(&app.router, get(&path)).await;
    assert_eq!(after["config"]["settings"]["models"], json!(["m1", "m2"]));
    assert_eq!(after["lastTest"]["ok"], true);

    // Disabling keeps the result; a new base URL forgets it.
    let (status, body) = send(&app.router, patch_json(&path, json!({ "enabled": false }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["lastTest"]["ok"], true);
    let (status, body) = send(
        &app.router,
        patch_json(
            &path,
            json!({ "config": { "baseUrl": "http://127.0.0.1:9/v1", "model": "m1" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["lastTest"].is_null(), "{body}");

    // A failed test is remembered with its reason.
    let (status, body) = send(&app.router, post(&format!("{path}/test"), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], false);
    let (_, after) = send(&app.router, get(&path)).await;
    assert_eq!(after["lastTest"]["ok"], false);
    assert_eq!(after["lastTest"]["error"], body["error"]);
}

#[tokio::test]
async fn connection_usage_matches_the_delete_check() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, connection) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({ "connectorSlug": "mock", "name": "Shared mock", "credential": "mock-secret" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{connection}");
    let connection_id = connection["id"].as_str().unwrap().to_string();
    let (_, unused) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({ "connectorSlug": "mock", "name": "Unused mock" }),
        ),
    )
    .await;

    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "alice-usage@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            "bob-usage@test.local",
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    // One agent anyone can see and one only Bob can see, both bound to the connection.
    let shared_agent = create_demo_agent(&app.store, app.org_id, alice.id).await;
    let private_agent = create_demo_agent(&app.store, app.org_id, bob.id).await;
    make_private(&app.store, app.org_id, "agents", private_agent, bob.id).await;
    sqlx::query("UPDATE agents SET name = 'Bob private agent' WHERE id = $1")
        .bind(private_agent)
        .execute(app.store.pool())
        .await
        .unwrap();
    for agent in [shared_agent, private_agent] {
        sqlx::query(
            "UPDATE agent_versions v SET spec = jsonb_set(v.spec, '{connectors}', $2::jsonb)
             FROM agents a WHERE a.id = v.agent_id AND v.version = a.current_version AND a.id = $1",
        )
        .bind(agent)
        .bind(json!([{ "connector": "mock", "connectionId": connection_id, "capabilities": [] }]))
        .execute(app.store.pool())
        .await
        .unwrap();
    }
    let (status, mapping) = send(
        &app.router,
        post(
            "/api/v1/env-mappings",
            json!({
                "name": "usage-mapping",
                "mappings": [{ "envVar": "MOCK_TOKEN", "connectionId": connection_id }]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{mapping}");

    // The owner sees every user by name; an unused connection is left out.
    let (status, usage) = send(&app.router, get("/api/v1/connections/usage")).await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    let rows = usage.as_array().unwrap();
    assert!(rows.iter().all(|row| row["connectionId"] != unused["id"]));
    let row = rows
        .iter()
        .find(|row| row["connectionId"] == connection_id.as_str())
        .unwrap();
    let mut kinds: Vec<&str> = row["usedBy"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| user["kind"].as_str().unwrap())
        .collect();
    kinds.sort();
    assert_eq!(kinds, vec!["agent", "agent", "environment"]);
    assert_eq!(row["hidden"], 0);

    // The delete check refuses on the same three.
    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/connections/{connection_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let refused: Value = serde_json::from_slice(&bytes).unwrap();
    let mut refused_on: Vec<&str> = refused["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|detail| detail["message"].as_str().unwrap())
        .collect();
    refused_on.sort();
    let mut named: Vec<String> = row["usedBy"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| {
            let kind = match user["kind"].as_str().unwrap() {
                "environment" => "environment mapping",
                other => other,
            };
            format!("{kind} {}", user["name"].as_str().unwrap())
        })
        .collect();
    named.sort();
    assert_eq!(refused_on, named, "{refused}");

    // Alice cannot see Bob's private agent: it is counted, not named.
    let owner_team: Uuid = connection["ownerTeamId"].as_str().unwrap().parse().unwrap();
    app.store
        .upsert_team_member(owner_team, alice.id, "member")
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice-usage").await;
    let (status, usage) = send(
        &app.router,
        auth_get("/api/v1/connections/usage", &alice_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    let row = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["connectionId"] == connection_id.as_str())
        .unwrap_or_else(|| panic!("{usage}"));
    assert_eq!(row["hidden"], 1, "{row}");
    assert!(!row.to_string().contains(&private_agent.to_string()));

    // A failed test keeps its reason; a passing one clears it.
    let connection_uuid: Uuid = connection_id.parse().unwrap();
    app.store
        .set_connection_check(app.org_id, connection_uuid, false, "401 Unauthorized")
        .await
        .unwrap();
    let find = |list: &Value| {
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == connection_id.as_str())
            .unwrap()
            .clone()
    };
    let (_, list) = send(&app.router, get("/api/v1/connections")).await;
    let row = find(&list);
    assert_eq!(row["status"], "error", "{row}");
    assert_eq!(row["lastCheckMessage"], "401 Unauthorized", "{row}");
    let (_, result) = send(
        &app.router,
        post(
            &format!("/api/v1/connections/{connection_id}/test"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    let (_, list) = send(&app.router, get("/api/v1/connections")).await;
    let row = find(&list);
    assert_eq!(row["status"], "active", "{row}");
    assert!(row.get("lastCheckMessage").is_none(), "{row}");

    // Agents can call tools only for connectors the broker serves.
    let (_, connectors) = send(&app.router, get("/api/v1/connectors?limit=100")).await;
    let tools = |slug: &str| {
        connectors["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["slug"] == slug)
            .map(|item| item["agentTools"].clone())
            .unwrap()
    };
    assert_eq!(tools("github"), true);
    assert_eq!(tools("telegram"), false);
    assert_eq!(tools("webhook"), false);
}

/// A harness-managed provider can be named by its ORBIT name or by the harness's own
/// provider id (what Agent Studio stores). Either way the harness receives its own id,
/// the provider's default model and credential.
#[tokio::test]
async fn harness_managed_provider_resolves_to_the_harness_provider_id() {
    let Some(f) = provider_fixture().await else {
        return;
    };
    let name = format!("Zen account {}", Uuid::now_v7());
    let key = format!("zen-{}", Uuid::now_v7());
    let reference = format!("provider/{}", Uuid::now_v7());
    f.app
        .store
        .put_secret(
            Some(f.app.org_id),
            &reference,
            &orbit_security::SecretValue::new("zen-secret"),
            "test",
        )
        .await
        .unwrap();
    f.app
        .store
        .create_provider(
            f.app.org_id,
            &name,
            "harness_managed",
            &json!({ "harness": "opencode", "provider": key, "model": "free-model" }),
            Some(&reference),
            true,
        )
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let token = f
        .app
        .store
        .create_worker_token(f.app.org_id, None, "zen", &issued.prefix, &issued.hash, &[])
        .await
        .unwrap();
    for named in [name.as_str(), key.as_str()] {
        let definition: orbit_domain::AgentDefinition =
            serde_json::from_value(provider_definition("harness", named)).unwrap();
        let (agent, _) = f
            .app
            .store
            .create_agent(f.app.org_id, Some(f.owner.id), &definition)
            .await
            .unwrap();
        let execution = queued_execution(&f, agent.id, Some(f.owner.id), json!({}), token.id).await;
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
        assert_eq!(status, StatusCode::OK, "{named}: {body}");
        assert_eq!(
            body["model"]["selection"]["provider"],
            key.as_str(),
            "{named}"
        );
        assert_eq!(body["model"]["selection"]["model"], "free-model", "{named}");
        assert_eq!(
            body["model"]["credential"]["value"], "zen-secret",
            "{named}"
        );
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

/// E18: a decided approval names the decider by email, in the decision response and the
/// list.
#[tokio::test]
async fn decided_approvals_carry_the_decider_email() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = APPROVAL_SETTINGS_LOCK.lock().await;
    reset_approval_policy(&app).await;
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

/// Matching a harness-managed provider by its harness id must not let someone else's private
/// provider fail (or credential) a run that merely names the same harness provider.
#[tokio::test]
async fn private_harness_managed_provider_is_no_match_for_other_users() {
    let Some(f) = provider_fixture().await else {
        return;
    };
    let key = format!("shared-{}", Uuid::now_v7());
    let reference = format!("provider/{}", Uuid::now_v7());
    f.app
        .store
        .put_secret(
            Some(f.app.org_id),
            &reference,
            &orbit_security::SecretValue::new("owner-only"),
            "test",
        )
        .await
        .unwrap();
    let provider = f
        .app
        .store
        .create_provider(
            f.app.org_id,
            &format!("Owner's {key}"),
            "harness_managed",
            &json!({ "harness": "opencode", "provider": key }),
            Some(&reference),
            true,
        )
        .await
        .unwrap();
    make_private(
        &f.app.store,
        f.app.org_id,
        "providers",
        provider.id,
        f.owner.id,
    )
    .await;
    let issued = orbit_security::issue_worker_token();
    let token = f
        .app
        .store
        .create_worker_token(
            f.app.org_id,
            None,
            "shared",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let definition: orbit_domain::AgentDefinition =
        serde_json::from_value(provider_definition("harness", &key)).unwrap();
    let (agent, _) = f
        .app
        .store
        .create_agent(f.app.org_id, Some(f.operator.id), &definition)
        .await
        .unwrap();
    let execution = queued_execution(&f, agent.id, Some(f.operator.id), json!({}), token.id).await;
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
    assert_eq!(body["model"]["selection"]["provider"], key.as_str());
    assert!(body["model"]["credential"].is_null(), "{body}");
    assert!(!body.to_string().contains("owner-only"));
}

/// `GET /team-memberships` is an access boundary: owners and admins see every membership,
/// anyone else only the members of access teams they belong to.
#[tokio::test]
async fn team_memberships_are_limited_to_the_callers_teams() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            &format!("bob-{}@test.local", Uuid::now_v7()),
            "Bob",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    app.store
        .upsert_team_member(fx.team_a, bob.id, "member")
        .await
        .unwrap();
    let sees_bob_in_team_a = |body: &serde_json::Value| {
        body.as_array().unwrap().iter().any(|m| {
            m["userId"] == bob.id.to_string().as_str()
                && m["teamId"] == fx.team_a.to_string().as_str()
        })
    };

    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/team-memberships", "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        sees_bob_in_team_a(&body),
        "owner sees every membership: {body}"
    );

    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/team-memberships", fx.mallory_token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !sees_bob_in_team_a(&body),
        "outsider must not see Team A: {body}"
    );
    assert!(body
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["teamId"] != fx.team_a.to_string().as_str()));

    app.store
        .upsert_team_member(fx.team_a, fx.mallory.id, "viewer")
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/team-memberships", fx.mallory_token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        sees_bob_in_team_a(&body),
        "a member sees their team: {body}"
    );
}

/// A built-in Admin manages people (members:write) without holding settings:write, and
/// still cannot touch Owners or hand out the Owner role.
#[tokio::test]
async fn built_in_admins_manage_people_but_not_owners() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let admin = app
        .store
        .ensure_user(
            app.org_id,
            &format!("admin-{}@test.local", Uuid::now_v7()),
            "Admin",
            UserRole::Admin,
        )
        .await
        .unwrap();
    let admin_token = token_for(&app.store, app.org_id, admin.id, "admin").await;
    let admin_token = admin_token.as_str();

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/users",
            admin_token,
            json!({ "email": format!("p-{}@example.test", Uuid::now_v7()), "role": "operator" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let person = body["id"].as_str().unwrap().to_string();

    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/users/{person}"),
            admin_token,
            json!({ "role": "viewer" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    for action in ["deactivate", "reactivate"] {
        let (status, body) = send(
            &app.router,
            auth_post(
                &format!("/api/v1/users/{person}/{action}"),
                admin_token,
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{action}: {body}");
    }

    // Owners stay out of reach: no granting Owner, no deactivating one.
    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/users",
            admin_token,
            json!({ "email": format!("o-{}@example.test", Uuid::now_v7()), "role": "owner" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            &format!("owner-{}@test.local", Uuid::now_v7()),
            "Other owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/users/{}/deactivate", owner.id),
            admin_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Installation settings still need settings:write.
    let (status, _) = send(
        &app.router,
        auth_json(
            "PUT",
            "/api/v1/settings/harness",
            admin_token,
            json!({ "default": null }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// People: an admin adds a person before their first sign-in, deactivates and reactivates
/// them, and the guard rails hold (self, last owner, role ceiling, duplicates).
#[tokio::test]
async fn people_can_be_added_deactivated_and_reactivated() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let owner = "test-token";
    let email = format!("new-{}@Example.test", Uuid::now_v7());
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/users",
            owner,
            json!({ "email": email, "role": "operator" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["email"], email.to_lowercase());
    assert_eq!(body["displayName"], email.to_lowercase());
    assert_eq!(body["status"], "active");
    let person = body["id"].as_str().unwrap().to_string();

    // Every new person lands in the Default access team (migration 0082).
    let (status, memberships) =
        send(&app.router, auth_get("/api/v1/team-memberships", owner)).await;
    assert_eq!(status, StatusCode::OK, "{memberships}");
    assert!(memberships
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["userId"] == person.as_str()));

    // Same email again: conflict. Bad email and unknown fields: 422 with the field.
    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/users",
            owner,
            json!({ "email": email, "role": "viewer" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/users",
            owner,
            json!({ "email": "nope", "role": "viewer" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "email");

    // A settings:write holder below Owner cannot add an Owner or an Admin.
    for role in ["owner", "admin"] {
        let (status, body) = send(
            &app.router,
            auth_post(
                "/api/v1/users",
                fx.mallory_token.as_str(),
                json!({ "email": format!("x-{}@example.test", Uuid::now_v7()), "role": role }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{role}: {body}");
    }

    // Deactivate: tokens stop working at once; reactivate restores them.
    let token = token_for(&app.store, app.org_id, person.parse().unwrap(), "p").await;
    let (status, _) = send(&app.router, auth_get("/api/v1/me", &token)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/users/{person}/deactivate"),
            owner,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "disabled");
    let (status, _) = send(&app.router, auth_get("/api/v1/me", &token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/users/{person}/reactivate"),
            owner,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "active");
    let (status, _) = send(&app.router, auth_get("/api/v1/me", &token)).await;
    assert_eq!(status, StatusCode::OK);

    // Nobody deactivates themselves, and the last active owner stays.
    let owner_id = app
        .store
        .list_users(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == "owner")
        .unwrap()
        .id;
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/users/{owner_id}/deactivate"),
            owner,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/users/{owner_id}/deactivate"),
            fx.mallory_token.as_str(),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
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
async fn archived_connection_cleanup_preserves_history_and_protects_live_work() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, c) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({"connectorSlug":"github","name":"Cleanup fixture","credential":"fixture-only"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let cid: Uuid = c["id"].as_str().unwrap().parse().unwrap();
    let path = format!("/api/v1/connections/{cid}");
    let reference = app
        .store
        .get_connection(app.org_id, cid)
        .await
        .unwrap()
        .credential_ref
        .unwrap();
    let mut def = definition();
    def["metadata"]["name"] = json!("Cleanup fixture");
    def["spec"]["triggers"] = json!([]);
    def["spec"]["connectors"] =
        json!([{"connector":"github","connectionId":cid,"capabilities":["issues.get"]}]);
    let (_, a) = send(&app.router, post("/api/v1/agents", def)).await;
    let agent = format!("/api/v1/agents/{}", a["id"].as_str().unwrap());
    assert_eq!(
        send(&app.router, delete_req(&path)).await.0,
        StatusCode::CONFLICT
    );
    let (status, x) = send(
        &app.router,
        post(&format!("{agent}/executions"), json!({"task":"read"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{x}");
    let token = worker_token(&app.store, app.org_id, "cleanup-worker").await;
    let execution_id: Uuid = x["id"].as_str().unwrap().parse().unwrap();
    let (_,claim)=send(&app.router,worker_request("POST","/api/v1/worker/claim",&token,Some(json!({"workerId":"cleanup-worker","harnesses":["mock"],"target":"local","connectors":["github"]})))).await;
    assert_eq!(claim["execution"]["execution"]["id"], x["id"]);
    let lease = || {
        worker_request(
            "GET",
            &format!("/api/v1/worker/connections/{cid}?executionId={execution_id}"),
            &token,
            None,
        )
    };
    assert_eq!(send(&app.router, lease()).await.0, StatusCode::OK);
    assert_eq!(
        send(&app.router, delete_req(&agent)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app.router, delete_req(&path)).await.0,
        StatusCode::CONFLICT
    );
    app.store
        .finish_execution(
            execution_id,
            orbit_domain::ExecutionStatus::Cancelled,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let viewer = app
        .store
        .ensure_user(
            app.org_id,
            "cleanup-viewer@test.local",
            "Viewer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, viewer.id, "cleanup-viewer").await;
    assert_eq!(
        send(&app.router, auth_delete(&path, &token)).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&app.router, delete_req(&path)).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(send(&app.router, lease()).await.0, StatusCode::NOT_FOUND);
    assert!(app.store.get_connection(app.org_id, cid).await.is_err());
    assert!(app
        .store
        .get_secret_value_for_org(app.org_id, &reference)
        .await
        .unwrap()
        .is_none());
    let (status, archived) = send(&app.router, get(&agent)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(archived["versionId"], a["versionId"]);
    assert_eq!(archived["spec"]["connectors"][0]["connectionId"], c["id"]);
    assert_eq!(
        app.store
            .get_execution(app.org_id, x["id"].as_str().unwrap().parse().unwrap())
            .await
            .unwrap()
            .status,
        "cancelled"
    );

    let (status, _) = send(&app.router, post(&format!("{agent}/activate"), json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, error) = send(
        &app.router,
        post(&format!("{agent}/executions"), json!({"task":"retry"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("choose another connection"));
}
/// #660: `maxItems` limits what a poll dispatches, not what it inspects. Records
/// that cannot be dispatched must not hide the eligible issues listed after them.
#[tokio::test]
async fn work_source_scan_pages_past_ineligible_records_within_bounds() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;

    // A deterministic GitHub listing: records in creation order, filtered by the
    // `ready` label and served in pages. Label writes change what later pages hold.
    #[derive(Default)]
    struct Source {
        records: Vec<(u64, bool, Vec<String>)>,
        pages: Vec<u32>,
        throttle: bool,
        ignore_page: bool,
    }
    let source: Arc<std::sync::Mutex<Source>> = Arc::default();
    let shared = source.clone();
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let shared = shared.clone();
        async move {
            let method = request.method().clone();
            let path = request.uri().path().to_string();
            let query = request.uri().query().unwrap_or_default().to_string();
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            let mut source = shared.lock().unwrap();
            if method == axum::http::Method::GET && path == "/repos/acme/app/issues" {
                let value = |name: &str| {
                    query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
                        .unwrap_or_default()
                        .to_string()
                };
                assert_eq!(
                    (value("labels"), value("direction"), value("per_page")),
                    ("ready".into(), "asc".into(), "50".into()),
                    "{query}"
                );
                let page: u32 = value("page").parse().unwrap();
                source.pages.push(page);
                if source.throttle {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "120")],
                        axum::Json(json!({"message":"slow down"})),
                    );
                }
                let page = if source.ignore_page { 1 } else { page } as usize;
                let listed: Vec<Value> = source
                    .records
                    .iter()
                    .filter(|(_, _, labels)| labels.iter().any(|label| label == "ready"))
                    .skip((page - 1) * 50)
                    .take(50)
                    .map(|(number, pull, labels)| {
                        let mut record = json!({"number":number,"title":format!("t{number}"),
                            "labels":labels.iter().map(|l| json!({"name":l})).collect::<Vec<_>>()});
                        if *pull {
                            record["pull_request"] = json!({});
                        }
                        record
                    })
                    .collect();
                return (
                    StatusCode::OK,
                    [("retry-after", "0")],
                    axum::Json(json!(listed)),
                );
            }
            // A claim replaces the issue's labels.
            let number: u64 = path.rsplit('/').next().unwrap().parse().unwrap();
            let labels: Vec<String> = serde_json::from_slice::<Value>(&body).unwrap()["labels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l.as_str().unwrap().to_string())
                .collect();
            let record = source.records.iter_mut().find(|r| r.0 == number).unwrap();
            record.2 = labels;
            (
                StatusCode::OK,
                [("retry-after", "0")],
                axum::Json(json!({"number":number})),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let github = store
        .get_connector_by_slug(org, "github")
        .await
        .unwrap()
        .unwrap();
    let connection = store
        .create_connection(
            org,
            github.id,
            &format!("scan-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}") }),
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .id;
    // Created disabled and marked as just polled, so another test's global tick never
    // polls these teams. Every poll here is explicit.
    let pool = raw_pool().await;
    let new_team = || {
        let (app, pool) = (&app, pool.clone());
        async move {
            let team = make_team(
                app,
                vec![app.agent_id],
                json!({ "workSource": {
                    "provider": "github", "enabled": false, "connectionId": connection,
                    "repository": "acme/app", "labels": ["ready"], "maxItems": 1,
                    "pollSeconds": 86400
                } }),
            )
            .await;
            sqlx::query(
                "UPDATE agent_teams SET last_poll_at = now(),
                 definition = jsonb_set(definition, '{workSource,enabled}', 'true') WHERE id = $1",
            )
            .bind(team)
            .execute(&pool)
            .await
            .unwrap();
            team
        }
    };
    let ready =
        |number: u64, pull: bool| (number, pull, vec!["ready".to_string(), "keep".to_string()]);
    // One poll: the pages it requested, and the team's note and cursor afterwards.
    let poll = |state: &AppState, team: Uuid| {
        let (state, source) = (state.clone(), source.clone());
        let store = store.clone();
        async move {
            source.lock().unwrap().pages.clear();
            let record = store.get_agent_team(org, team).await.unwrap();
            orbit_api::dispatcher::dispatch_team_now(&state, record)
                .await
                .unwrap();
            let after = store.get_agent_team(org, team).await.unwrap();
            let pages = source.lock().unwrap().pages.clone();
            (pages, after.last_poll_error, after.work_source_page)
        }
    };
    let queued = |team: Uuid| {
        let store = store.clone();
        async move {
            let mut keys: Vec<String> = store
                .list_team_queue(org, team, 100, None)
                .await
                .unwrap()
                .into_iter()
                .map(|item| item.external_key)
                .collect();
            keys.sort();
            keys
        }
    };

    // Sixty pull requests carry the label, then an issue this team already queued, one
    // it completed earlier, and three eligible issues.
    let team = new_team().await;
    source.lock().unwrap().records = (1..=60)
        .map(|n| ready(n, true))
        .chain((61..=65).map(|n| ready(n, false)))
        .collect();
    for (key, done) in [("acme/app#61", false), ("acme/app#62", true)] {
        let item = store
            .try_enqueue_team_item(org, team, key, Some("acme/app"), &json!({}), 3)
            .await
            .unwrap()
            .unwrap();
        if done {
            sqlx::query("UPDATE team_queue_items SET status='succeeded' WHERE id=$1")
                .bind(item.id)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    let known = vec!["acme/app#61".to_string(), "acme/app#62".to_string()];
    let with = |extra: &[u64]| {
        let mut keys = known.clone();
        keys.extend(extra.iter().map(|n| format!("acme/app#{n}")));
        keys.sort();
        keys
    };
    // One issue per poll, oldest first, each exactly once. The cursor stays on the page
    // that still holds eligible issues.
    assert_eq!(poll(&app.state, team).await, (vec![1, 2], None, 2));
    assert_eq!(queued(team).await, with(&[63]));
    assert_eq!(poll(&app.state, team).await, (vec![2], None, 2));
    assert_eq!(queued(team).await, with(&[63, 64]));
    // A label removed at the source takes the issue out of scope before it is seen.
    source.lock().unwrap().records[64]
        .2
        .retain(|label| label != "ready");
    assert_eq!(poll(&app.state, team).await, (vec![2, 1], None, 1));
    assert_eq!(queued(team).await, with(&[63, 64]));
    // The claim replaced the source label and kept the unrelated one.
    assert_eq!(
        source.lock().unwrap().records[62].2,
        ["agent-in-progress", "keep"]
    );
    // After a restart the same durable state gives the same answer: nothing new.
    let restarted = app.state.clone();
    assert_eq!(poll(&restarted, team).await, (vec![1, 2], None, 1));
    assert_eq!(queued(team).await, with(&[63, 64]));

    // A second team on the same source has its own queue and cursor. The issue the
    // first team claimed left the listing, so it gets the next one.
    let other = new_team().await;
    source.lock().unwrap().records.push(ready(66, false));
    assert_eq!(poll(&app.state, other).await, (vec![1, 2], None, 2));
    assert_eq!(queued(other).await, ["acme/app#61"]);
    assert_eq!(poll(&app.state, other).await, (vec![2], None, 2));
    assert_eq!(queued(other).await, ["acme/app#61", "acme/app#62"]);
    assert_eq!(poll(&app.state, other).await, (vec![2], None, 2));
    assert_eq!(
        queued(other).await,
        ["acme/app#61", "acme/app#62", "acme/app#66"]
    );
    assert_eq!(queued(team).await, with(&[63, 64]));

    // A long run of ineligible records: each poll is bounded, says so, and the next
    // poll continues where this one stopped until the eligible issue is reached.
    let team = new_team().await;
    source.lock().unwrap().records = (1..=360)
        .map(|n| ready(n, true))
        .chain([ready(361, false)])
        .collect();
    let (pages, note, cursor) = poll(&app.state, team).await;
    assert_eq!((pages, cursor), (vec![1, 2, 3, 4, 5], 6));
    let note = note.unwrap();
    assert!(
        note.contains("250 records on 5 pages") && note.contains("page 6"),
        "{note}"
    );
    assert!(queued(team).await.is_empty());
    assert_eq!(poll(&app.state, team).await, (vec![6, 7, 8], None, 8));
    assert_eq!(queued(team).await, ["acme/app#361"]);

    // Throttled: one request, no retry within the poll, the cursor is kept.
    source.lock().unwrap().throttle = true;
    let (pages, note, cursor) = poll(&app.state, team).await;
    assert_eq!((pages, cursor), (vec![8], 8));
    let note = note.unwrap();
    assert!(
        note.contains("throttled") && note.contains("120 seconds"),
        "{note}"
    );
    source.lock().unwrap().throttle = false;
    // The provider's delay outlives the poll: nothing is requested before it has
    // passed, however soon the next poll comes.
    assert_eq!(poll(&app.state, team).await.0, Vec::<u32>::new());
    let wait: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM work_source_not_before - now())::float8 FROM agent_teams WHERE id = $1",
    )
    .bind(team)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((100.0..=120.0).contains(&wait), "{wait}");
    sqlx::query("UPDATE agent_teams SET work_source_not_before = now() WHERE id = $1")
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();

    // A source that repeats one page forever is read twice, then left for the next poll.
    source.lock().unwrap().ignore_page = true;
    sqlx::query("UPDATE agent_teams SET work_source_page = 1 WHERE id = $1")
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(poll(&app.state, team).await, (vec![1, 2], None, 1));
    assert_eq!(queued(team).await, ["acme/app#361"]);
}
/// #661: the two interruption windows of a source claim. Before the fix, window A
/// left a startable item for an issue nobody had claimed, and window B deleted the
/// item of an issue that was claimed at the source.
#[tokio::test]
async fn interrupted_source_claims_are_neither_started_nor_lost() {
    Box::pin(interrupted_source_claims("github")).await;
}

/// The same scenario against the GitLab issue API (#699).
#[tokio::test]
async fn gitlab_interrupted_source_claims_are_neither_started_nor_lost() {
    Box::pin(interrupted_source_claims("gitlab")).await;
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
    assert_eq!(claim_writes.len(), 2);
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

/// #661: what cannot be settled from the source is kept for an operator, retries are
/// bounded, and nothing is taken or dropped while the source cannot be used.
#[tokio::test]
async fn unconfirmed_source_claims_are_bounded_and_left_to_the_operator() {
    Box::pin(unconfirmed_source_claims("github")).await;
}

/// The same scenario against the GitLab issue API (#699).
#[tokio::test]
async fn gitlab_unconfirmed_source_claims_are_bounded_and_left_to_the_operator() {
    Box::pin(unconfirmed_source_claims("gitlab")).await;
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

/// #661: competing pollers. One replica per team at a time, and one team per issue.
#[tokio::test]
async fn competing_pollers_claim_each_issue_once_for_one_team() {
    Box::pin(competing_pollers("github")).await;
}

/// The same scenario against the GitLab issue API (#699).
#[tokio::test]
async fn gitlab_competing_pollers_claim_each_issue_once_for_one_team() {
    Box::pin(competing_pollers("gitlab")).await;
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
    store
        .cancel_team_queue_item(org, item.id, Some("given up"))
        .await
        .unwrap()
        .unwrap();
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
    writes: Vec<u64>,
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
                let record = |number: u64, labels: &[String], closed: bool| {
                    if gitlab {
                        json!({"iid": number, "id": 9000 + number, "title": format!("t{number}"),
                            "state": if closed { "closed" } else { "opened" },
                            "web_url": format!("https://example.test/{number}"),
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
                let expected = if gitlab { "PUT" } else { "PATCH" };
                let (Some(number), true) = (number, method.as_str() == expected) else {
                    return (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({"message": format!("the fixture has no {method} {path}")})),
                    );
                };
                state.writes.push(number);
                if let Some(status) = state.refuse_writes {
                    return (
                        StatusCode::from_u16(status).unwrap(),
                        axum::Json(json!({"message": "refused"})),
                    );
                }
                let body = serde_json::from_slice::<Value>(&body).unwrap();
                let labels: Vec<String> = if gitlab {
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
                    let mut labels: Vec<String> = state.issues[&number]
                        .0
                        .iter()
                        .filter(|label| !remove.contains(label) && !add.contains(label))
                        .cloned()
                        .collect();
                    labels.extend(add);
                    labels
                } else {
                    body["labels"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|l| l.as_str().unwrap().to_string())
                        .collect()
                };
                state.issues.get_mut(&number).unwrap().0 = labels;
                if state.lose_answer == Some(number) {
                    state.lose_answer = None;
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
        let connector = app
            .store
            .get_connector_by_slug(app.org_id, self.provider)
            .await
            .unwrap()
            .unwrap();
        app.store
            .create_connection(
                app.org_id,
                connector.id,
                &format!("claims-{}", Uuid::now_v7()),
                &json!({ "baseUrl": format!("http://{}", self.addr.get().unwrap()) }),
                &[],
                None,
                None,
            )
            .await
            .unwrap()
            .id
    }

    /// A team on the fixture's repository that only this test polls: created disabled
    /// and marked as just polled, so another test's global tick leaves it alone.
    async fn team(&self, app: &TestApp, connection: Uuid, auto_run: bool) -> Uuid {
        let target = if self.provider == "gitlab" {
            "project"
        } else {
            "repository"
        };
        let team = make_team(
            app,
            vec![app.agent_id],
            json!({ "workSource": {
                "provider": self.provider, "enabled": false, "connectionId": connection,
                target: Self::TARGET, "labels": ["ready"], "maxItems": 5,
                "pollSeconds": 86400, "autoRun": auto_run
            } }),
        )
        .await;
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

    /// The issue's labels, sorted: GitHub replaces the list, GitLab edits it by name.
    fn labels(&self, number: u64) -> Vec<String> {
        let mut labels = self.state.lock().unwrap().issues[&number].0.clone();
        labels.sort();
        labels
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
    let claim = orbit_api::dispatcher::enqueue_then_claim(
        store,
        team,
        connection,
        key,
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

/// #699: with automatic start, no run begins for an issue whose claim is not confirmed
/// at the source, and each issue gets one label write and one run.
#[tokio::test]
async fn automatic_start_waits_for_a_confirmed_source_claim() {
    Box::pin(automatic_start("github")).await;
}

#[tokio::test]
async fn gitlab_automatic_start_waits_for_a_confirmed_source_claim() {
    Box::pin(automatic_start("gitlab")).await;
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

/// #699: the scan's time budget. A poll that runs out of time claims nothing, says
/// where it continues, and leaves open claims for the next poll.
#[tokio::test]
async fn a_scan_out_of_time_claims_nothing_and_continues_later() {
    Box::pin(scan_time_budget("github")).await;
}

#[tokio::test]
async fn gitlab_a_scan_out_of_time_claims_nothing_and_continues_later() {
    Box::pin(scan_time_budget("gitlab")).await;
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

/// #699: the credential loses its rights at the source. Nothing is started on a claim
/// that could not be written or read back, and work resumes when access returns.
#[tokio::test]
async fn lost_source_access_starts_nothing() {
    Box::pin(lost_access("github")).await;
}

#[tokio::test]
async fn gitlab_lost_source_access_starts_nothing() {
    Box::pin(lost_access("gitlab")).await;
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

/// #699: GitLab project and nested group sources through the real dispatcher: page
/// boundaries, ineligible pages, the per-poll bound, the cursor after a restart,
/// throttling, repeated IIDs and records without a project.
#[tokio::test]
async fn gitlab_scan_covers_projects_and_nested_groups_within_bounds() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabSource::start().await;
    const API: &str = "acme/platform/api";
    const CLI: &str = "acme/platform/tools/cli";
    let ready = |project: &str, iid: u64| {
        (
            project.to_string(),
            iid,
            vec!["ready".to_string(), "keep".to_string()],
            true,
        )
    };
    let pages = |scope: &str, pages: &[u32]| -> Vec<(String, u32)> {
        pages
            .iter()
            .map(|page| (scope.to_string(), *page))
            .collect()
    };
    let claim = |project: &str, iid: u64| {
        (
            project.to_string(),
            iid,
            "agent-in-progress".to_string(),
            "ready".to_string(),
        )
    };

    // A project source, addressed by its nested path as one encoded segment.
    let open = gitlab.connection(&app, &[]).await;
    let project_scope = format!("projects/{API}");
    let team = gitlab.team(&app, open, json!({ "project": API }), 1).await;
    // Exactly one full page, every issue finished earlier and labelled again: the poll
    // reads the page and the empty one after it, queues nothing and starts over.
    gitlab.set((1..=50).map(|iid| ready(API, iid)).collect());
    for iid in 1..=50 {
        let item = store
            .try_enqueue_team_item(org, team, &format!("{API}#{iid}"), Some(API), &json!({}), 3)
            .await
            .unwrap()
            .unwrap();
        sqlx::query("UPDATE team_queue_items SET status='succeeded' WHERE id=$1")
            .bind(item.id)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(
        gitlab.poll(&app, team).await,
        (pages(&project_scope, &[1, 2]), None, 1)
    );
    assert_eq!(queue_keys(&app, team).await.len(), 50);
    assert!(gitlab.writes().is_empty());
    // One more issue lands on the second page: it is found, claimed by name and the
    // cursor stays on its page.
    gitlab.state.lock().unwrap().records.push(ready(API, 51));
    assert_eq!(
        gitlab.poll(&app, team).await,
        (pages(&project_scope, &[1, 2]), None, 2)
    );
    assert!(queue_keys(&app, team).await.contains(&format!("{API}#51")));
    assert_eq!(gitlab.writes(), [claim(API, 51)]);
    assert_eq!(gitlab.labels(API, 51), ["keep", "agent-in-progress"]);
    // The claimed issue left the listing. The next poll covers the page it stopped on
    // and the one before it once, then starts over; nothing is claimed twice.
    assert_eq!(
        gitlab.poll(&app, team).await,
        (pages(&project_scope, &[2, 1]), None, 1)
    );
    assert_eq!(gitlab.writes(), [claim(API, 51)]);

    // A nested group: issues of every project below it, and none of another group.
    // The same IID in two projects is two issues, each written in its own project.
    let group_scope = "groups/acme/platform";
    let group = gitlab
        .team(&app, open, json!({ "groupId": "acme/platform" }), 5)
        .await;
    gitlab.set(vec![
        ready(API, 7),
        ready(CLI, 7),
        ready("acme/other/site", 7),
    ]);
    assert_eq!(
        gitlab.poll(&app, group).await,
        (pages(group_scope, &[1]), None, 1)
    );
    assert_eq!(
        queue_keys(&app, group).await,
        [format!("{API}#7"), format!("{CLI}#7")]
    );
    assert_eq!(gitlab.writes(), [claim(API, 7), claim(CLI, 7)]);
    assert_eq!(gitlab.labels("acme/other/site", 7), ["ready", "keep"]);
    for item in store.list_team_queue(org, group, 10, None).await.unwrap() {
        assert_eq!(item.claim_state.as_deref(), Some("claimed"));
        assert_eq!(
            item.repository.as_deref(),
            item.external_key.split('#').next()
        );
    }

    // A record that does not name its project is never queued: its IID alone would be
    // shared by every project of the group. The poll says so and takes the rest.
    gitlab.set(vec![
        (API.to_string(), 9, vec!["ready".to_string()], false),
        ready(CLI, 9),
    ]);
    let (_, note, _) = gitlab.poll(&app, group).await;
    assert!(
        note.as_deref()
            .is_some_and(|note| note.contains("1 issue(s) on page 1 do not name their project")),
        "{note:?}"
    );
    assert_eq!(
        queue_keys(&app, group).await,
        [format!("{API}#7"), format!("{CLI}#7"), format!("{CLI}#9")]
    );
    assert_eq!(gitlab.writes(), [claim(CLI, 9)]);
    assert_eq!(gitlab.labels(API, 9), ["ready"]);

    // Claim recovery inside a group. The claim of `tools/cli#12` was interrupted before
    // its label write, and another project of the group has an issue 12 of its own.
    // The check reads and writes the issue in the item's project, and only there.
    gitlab.set(vec![
        (API.to_string(), 12, vec!["later".to_string()], true),
        ready(CLI, 12),
    ]);
    let group_team = store.get_agent_team(org, group).await.unwrap();
    interrupt_source_claim(store, &group_team, open, &format!("{CLI}#12"), CLI, 12).await;
    assert!(gitlab.writes().is_empty());
    gitlab.poll(&app, group).await;
    assert_eq!(gitlab.state.lock().unwrap().reads, [(CLI.to_string(), 12)]);
    assert_eq!(gitlab.writes(), [claim(CLI, 12)]);
    assert_eq!(gitlab.labels(CLI, 12), ["keep", "agent-in-progress"]);
    assert_eq!(gitlab.labels(API, 12), ["later"]);
    let recovered = store
        .list_team_queue(org, group, 20, None)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.external_key == format!("{CLI}#12"))
        .unwrap();
    assert_eq!(recovered.claim_state.as_deref(), Some("claimed"));

    // Ineligible pages: the connection may only write to one project of the group, and
    // 260 older issues of another project come first. Each poll reads at most five
    // pages and writes nothing outside the allowlist.
    let limited = gitlab.connection(&app, &[CLI]).await;
    let narrow = gitlab
        .team(&app, limited, json!({ "groupId": "acme/platform" }), 1)
        .await;
    gitlab.set(
        (1..=260)
            .map(|iid| ready(API, iid))
            .chain([ready(CLI, 20)])
            .collect(),
    );
    let (listed, note, cursor) = gitlab.poll(&app, narrow).await;
    assert_eq!((listed, cursor), (pages(group_scope, &[1, 2, 3, 4, 5]), 6));
    assert!(
        note.as_deref()
            .is_some_and(|note| note.contains("allowedProjects")),
        "{note:?}"
    );
    assert!(queue_keys(&app, narrow).await.is_empty());
    assert!(gitlab.writes().is_empty());
    // The cursor is durable: a poll after a restart continues on page six, where the
    // one eligible issue is. It was not starved by the 260 before it.
    assert_eq!(gitlab.poll(&app, narrow).await.0, pages(group_scope, &[6]));
    assert_eq!(queue_keys(&app, narrow).await, [format!("{CLI}#20")]);
    assert_eq!(gitlab.writes(), [claim(CLI, 20)]);

    // Throttled with a delay: one request, no retry, and nothing is asked again
    // before the delay has passed.
    let wait = |team: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, f64>(
                "SELECT extract(epoch FROM work_source_not_before - now())::float8 FROM agent_teams WHERE id = $1",
            )
            .bind(team)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let clear = |team: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE agent_teams SET work_source_not_before = now() WHERE id = $1")
                .bind(team)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    gitlab.state.lock().unwrap().throttle = Some((429, vec![("retry-after", "120")]));
    let (listed, note, cursor) = gitlab.poll(&app, narrow).await;
    assert_eq!((listed, cursor), (pages(group_scope, &[6]), 6));
    let note = note.unwrap();
    assert!(
        note.contains("throttled") && note.contains("120 seconds"),
        "{note}"
    );
    assert!(gitlab.poll(&app, narrow).await.0.is_empty());
    assert!((100.0..=120.0).contains(&wait(narrow).await));
    // Throttled without a delay, as GitLab does when the limit counter is at zero: the
    // default wait applies.
    clear(narrow).await;
    gitlab.state.lock().unwrap().throttle = Some((429, vec![("ratelimit-remaining", "0")]));
    assert_eq!(gitlab.poll(&app, narrow).await.0, pages(group_scope, &[6]));
    assert!((40.0..=60.0).contains(&wait(narrow).await));
    gitlab.state.lock().unwrap().throttle = None;
    clear(narrow).await;

    // A source that repeats one page forever is read twice, then left for the next poll.
    gitlab.state.lock().unwrap().ignore_page = true;
    sqlx::query("UPDATE agent_teams SET work_source_page = 1 WHERE id = $1")
        .bind(narrow)
        .execute(&pool)
        .await
        .unwrap();
    let (listed, _, cursor) = gitlab.poll(&app, narrow).await;
    assert_eq!((listed, cursor), (pages(group_scope, &[1, 2]), 1));
    gitlab.state.lock().unwrap().ignore_page = false;

    // Known limit, tracked in #695: a project given by its numeric id is keyed by that
    // id, not by its path. The same issue seen through a group source has another key.
    gitlab
        .state
        .lock()
        .unwrap()
        .project_ids
        .insert("42".into(), API.into());
    let by_id = gitlab.team(&app, open, json!({ "project": "42" }), 1).await;
    gitlab.set(vec![ready(API, 11)]);
    assert_eq!(gitlab.poll(&app, by_id).await.0, pages("projects/42", &[1]));
    assert_eq!(queue_keys(&app, by_id).await, ["42#11"]);
    assert_eq!(gitlab.writes(), [claim("42", 11)]);
}

/// #699: the GitLab issue listing is not narrowed to a board, so a source that names
/// one would claim issues outside it. It is refused when saved and never polled.
#[tokio::test]
async fn gitlab_board_selection_is_refused_before_polling() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let gitlab = GitlabSource::start().await;
    let connection = gitlab.connection(&app, &[]).await;
    // Teams accepted below are briefly enabled in the shared database, so the global tick
    // of another test may poll them. They name their own project, and the checks count
    // only requests for the project of the refused team.
    let source_for = |project: &str, enabled: bool, board: Value| {
        json!({
            "provider": "gitlab", "enabled": enabled, "connectionId": connection,
            "project": project, "labels": ["ready"], "boardId": board
        })
    };
    let source = |enabled: bool, board: Value| source_for("acme/platform/api", enabled, board);
    let requests_for_api = |gitlab: &GitlabSource| {
        let state = gitlab.state.lock().unwrap();
        state
            .listings
            .iter()
            .filter(|(scope, _)| scope.ends_with("acme/platform/api"))
            .count()
            + state
                .reads
                .iter()
                .filter(|(project, _)| project == "acme/platform/api")
                .count()
            + state
                .writes
                .iter()
                .filter(|write| write.0 == "acme/platform/api")
                .count()
    };
    let request = |source: Value| {
        json!({
            "name": format!("board-{}", Uuid::now_v7()),
            "mode": "pipeline", "instructions": "do the work",
            "steps": [{ "agentId": app.agent_id }],
            "workSource": source
        })
    };
    // Enabled with a board: refused, and the field is named.
    let (status, body) = send(
        &app.router,
        post("/api/v1/agent-teams", request(source(true, json!(3)))),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body["error"]["details"]
            .as_array()
            .is_some_and(|details| details.iter().any(|detail| detail["path"]
                == "workSource.boardId"
                && detail["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("not narrowed to a board")))),
        "{body}"
    );
    // Without a board the same source is accepted, and a switched-off source may keep
    // the value so its owner can open the team and clear it.
    for accepted in [
        source_for("acme/platform/accepted", true, Value::Null),
        source_for("acme/platform/accepted", false, json!(3)),
    ] {
        let (status, body) =
            send(&app.router, post("/api/v1/agent-teams", request(accepted))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        // Keep the global tick of other tests away from this team.
        sqlx::query(
            "UPDATE agent_teams SET definition = jsonb_set(definition, '{workSource,enabled}', 'false') WHERE id = $1",
        )
        .bind(Uuid::parse_str(body["id"].as_str().unwrap()).unwrap())
        .execute(&raw_pool().await)
        .await
        .unwrap();
    }
    assert_eq!(requests_for_api(&gitlab), 0);

    // A definition stored before this rule existed: not one request, a visible
    // reason, and nothing queued.
    gitlab.set(vec![(
        "acme/platform/api".to_string(),
        1,
        vec!["ready".to_string()],
        true,
    )]);
    let team = gitlab
        .team(
            &app,
            connection,
            json!({ "project": "acme/platform/api", "boardId": 3 }),
            5,
        )
        .await;
    let stored = store.get_agent_team(org, team).await.unwrap();
    let refused = orbit_api::dispatcher::dispatch_team_now(&app.state, stored).await;
    assert!(refused.is_err());
    assert_eq!(requests_for_api(&gitlab), 0);
    let note = store
        .get_agent_team(org, team)
        .await
        .unwrap()
        .last_poll_error
        .unwrap();
    assert!(
        note.contains("not polled") && note.contains("boardId is not supported"),
        "{note}"
    );
    assert!(queue_keys(&app, team).await.is_empty());
    // With the board removed the same team polls and claims.
    sqlx::query(
        "UPDATE agent_teams SET definition = definition #- '{workSource,boardId}' WHERE id = $1",
    )
    .bind(team)
    .execute(&raw_pool().await)
    .await
    .unwrap();
    gitlab.poll(&app, team).await;
    assert_eq!(queue_keys(&app, team).await, ["acme/platform/api#1"]);

    // The same request is saved through the update path, with the same answer.
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team}"),
            request(source(true, json!(3))),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("workSource.boardId"), "{body}");

    // GitHub has no boards and never read the field. A value left on a GitHub source,
    // as the form kept it when the provider was switched, changes nothing: the source
    // is saved, polled and claims as before.
    let github = ClaimFixture::start("github").await;
    let github_connection = github.connection(&app).await;
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            request(json!({
                "provider": "github", "enabled": true, "connectionId": github_connection,
                "repository": ClaimFixture::TARGET, "labels": ["ready"], "boardId": 3
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    sqlx::query(
        "UPDATE agent_teams SET definition = jsonb_set(definition, '{workSource,enabled}', 'false') WHERE id = $1",
    )
    .bind(Uuid::parse_str(body["id"].as_str().unwrap()).unwrap())
    .execute(&raw_pool().await)
    .await
    .unwrap();
    let github_team = github.team(&app, github_connection, false).await;
    sqlx::query("UPDATE agent_teams SET definition = jsonb_set(definition, '{workSource,boardId}', '3') WHERE id = $1")
        .bind(github_team)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    github.issue(60, &["ready"]);
    let stored = store.get_agent_team(org, github_team).await.unwrap();
    orbit_api::dispatcher::dispatch_team_now(&app.state, stored)
        .await
        .unwrap();
    assert_eq!(queue_keys(&app, github_team).await, [github.key(60)]);
    assert_eq!(github.writes(), [60]);
}

/// #657: receipts recorded by the broker are compared with GitHub by one read-only
/// query per check. Every case states the exact number of remote reads, and no case
/// may send anything but that query and the existing issue label and comment calls.
#[tokio::test]
async fn github_delivery_is_verified_against_the_remote_before_it_counts() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const MOVED: &str = "89abcdef0123456789abcdef0123456789abcdef";
    const BASE_SHA: &str = "1111111111111111111111111111111111111111";

    // A GitHub stand-in: GraphQL answers come from `remote`, everything is recorded.
    let remote: Arc<std::sync::Mutex<(u16, Value)>> = Arc::default();
    let hits: Arc<std::sync::Mutex<Vec<(String, String, Value)>>> = Arc::default();
    let (answers, recorded) = (remote.clone(), hits.clone());
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let (answers, recorded) = (answers.clone(), recorded.clone());
        async move {
            let method = request.method().to_string();
            let path = request.uri().path().to_string();
            let authorized = request.headers().get("authorization").is_some();
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            recorded.lock().unwrap().push((method, path.clone(), body));
            if path == "/graphql" {
                assert!(authorized, "the read must use the connection credential");
                let (status, answer) = answers.lock().unwrap().clone();
                return (StatusCode::from_u16(status).unwrap(), axum::Json(answer));
            }
            (
                StatusCode::OK,
                axum::Json(json!({"number":1,"labels":[{"name":"agent-in-progress"}]})),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let github = store
        .get_connector_by_slug(org, "github")
        .await
        .unwrap()
        .unwrap();
    let reference = orbit_security::new_secret_ref("connection");
    store
        .put_secret(
            Some(org),
            &reference,
            &orbit_security::SecretValue::new("dummy-token"),
            "test",
        )
        .await
        .unwrap();
    let connection = store
        .create_connection(
            org,
            github.id,
            &format!("delivery-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}") }),
            &[],
            Some(&reference),
            None,
        )
        .await
        .unwrap()
        .id;
    let policy = |goal: Value| json!({"version":"v1","goal":goal});
    let source = |goal: Value| {
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection,
            "repository": "acme/app", "pollSeconds": 3600, "completionPolicy": policy(goal)
        } })
    };
    let change = json!({"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":["unit"]});
    let team = make_team(&app, vec![app.agent_id], source(change)).await;

    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "delivery-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let foreign = orbit_security::issue_worker_token();
    store
        .create_worker_token(
            org,
            None,
            "other-worker",
            &foreign.prefix,
            &foreign.hash,
            &[],
        )
        .await
        .unwrap();

    // Start one queue attempt and hand its execution to the worker.
    let start = |team: Uuid, number: u64| {
        let (app, token) = (&app, token.clone());
        async move {
            let item = app
                .store
                .try_enqueue_team_item(
                    org,
                    team,
                    &format!("acme/app#{number}"),
                    Some("acme/app"),
                    &json!({"task":"change"}),
                    3,
                )
                .await
                .unwrap()
                .unwrap();
            let (_, body) = send(
                &app.router,
                post(
                    &format!("/api/v1/agent-teams/{team}/queue/{}/run", item.id),
                    json!({}),
                ),
            )
            .await;
            let run: Uuid = body["run"]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("{body}"))
                .parse()
                .unwrap();
            let execution = app
                .store
                .current_team_step(run)
                .await
                .unwrap()
                .unwrap()
                .execution_id
                .unwrap();
            app.store
                .claim_execution(execution, "delivery-worker")
                .await
                .unwrap()
                .unwrap();
            app.store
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
            let dispatched = app
                .store
                .get_execution(org, execution)
                .await
                .unwrap()
                .started_at
                .unwrap();
            (run, execution, dispatched)
        }
    };
    let receipt = |execution: Uuid, token: &str, body: Value| {
        let (app, token) = (&app, token.to_owned());
        async move {
            send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/github-writes"),
                    &token,
                    Some(body),
                ),
            )
            .await
            .0
        }
    };
    let intent = |capability: &str, dispatched: chrono::DateTime<chrono::Utc>, write: Uuid| {
        let mut body = json!({"phase":"intent","version":1,"writeId":write,"capability":capability,
            "dispatchedAt":dispatched,"connectionId":connection,"repository":"acme/app",
            "branch":"orbit/issue"});
        if capability == "repo.push" {
            body["sha"] = json!(SHA);
        } else {
            body["base"] = json!("main");
        }
        body
    };
    let confirm = |capability: &str, write: Uuid, number: Option<u64>| {
        let mut body = json!({"phase":"confirmation","writeId":write,"capability":capability,
            "repository":"acme/app","branch":"orbit/issue","sha":SHA});
        if let Some(number) = number {
            body["pull"] = json!({"number":number,"id":2_900_000_000_u64 + number,"base":"main","baseSha":BASE_SHA});
        }
        body
    };
    let finish = |run: Uuid, execution: Uuid| {
        let app = &app;
        async move {
            app.store
                .finish_execution(
                    execution,
                    orbit_domain::ExecutionStatus::Succeeded,
                    Some(&json!({"summary":"opened https://github.com/acme/app/pull/4242424"})),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            let run = app.store.get_team_run(org, run).await.unwrap();
            orbit_api::team_runs::advance(&app.state, run)
                .await
                .unwrap();
        }
    };
    let delivery = |run: Uuid| {
        let app = &app;
        async move {
            send(
                &app.router,
                get(&format!("/api/v1/team-runs/{run}/delivery")),
            )
            .await
        }
    };
    // Remote reads since the last call. Anything else must be an issue label or comment.
    let reads = || {
        let taken = std::mem::take(&mut *hits.lock().unwrap());
        let mut reads = 0;
        for (method, path, body) in taken {
            if path == "/graphql" {
                let query = body["query"].as_str().unwrap();
                assert!(
                    method == "POST" && query.starts_with("query(") && !query.contains("mutation")
                );
                assert_eq!(
                    body["variables"],
                    json!({"owner":"acme","name":"app","branch":"orbit/issue","ref":"refs/heads/orbit/issue"})
                );
                reads += 1;
            } else if method == "GET" && path == "/repos/acme/app/issues" {
                // The work source being scanned in the background: a read, and not
                // one this test counts. Whether it lands here depends on timing.
            } else {
                assert!(
                    path.starts_with("/repos/acme/app/issues/"),
                    "{method} {path}"
                );
            }
        }
        reads
    };
    let pull = |number: u64| {
        json!({"number":number,"fullDatabaseId":(2_900_000_000_u64 + number).to_string(),
            "state":"OPEN","createdAt":"2999-01-01T00:00:00Z","baseRefName":"main",
            "headRefName":"orbit/issue","headRefOid":SHA,
            "baseRepository":{"nameWithOwner":"acme/app"},"headRepository":{"nameWithOwner":"acme/app"},
            "closingIssuesReferences":{"totalCount":1,"nodes":[{"number":0,"repository":{"nameWithOwner":"acme/app"}}]}})
    };
    let listed = |pulls: Vec<Value>| {
        (
            200,
            json!({"data":{"repository":{"nameWithOwner":"acme/app",
            "pullRequests":{"totalCount":pulls.len(),"nodes":pulls}}}}),
        )
    };
    let edited = |number: u64, issue: u64, change: &dyn Fn(&mut Value)| {
        let mut value = pull(number);
        value["closingIssuesReferences"]["nodes"][0]["number"] = json!(issue);
        change(&mut value);
        value
    };

    // (name, pull requests listed, creation confirmed, receipt base, expected, remote count)
    type Edit = fn(&mut Value);
    type Case = (
        &'static str,
        Vec<(u64, Edit)>,
        bool,
        &'static str,
        &'static str,
        u64,
    );
    let cases: Vec<Case> = vec![
        ("correct", vec![(7, |_| {})], true, "main", "verified", 1),
        (
            "unrelated",
            vec![
                (7, |_| {}),
                (3, |p| {
                    p["headRepository"]["nameWithOwner"] = json!("mallory/app")
                }),
                (4, |p| {
                    p["createdAt"] = json!("2001-01-01T00:00:00Z");
                    p["state"] = json!("CLOSED")
                }),
            ],
            true,
            "main",
            "verified",
            3,
        ),
        (
            "wrong base",
            vec![(7, |p| p["baseRefName"] = json!("release"))],
            true,
            "release",
            "mismatched",
            1,
        ),
        (
            "changed head",
            vec![(7, |p| p["headRefOid"] = json!(MOVED))],
            true,
            "main",
            "stale",
            1,
        ),
        (
            "duplicate",
            vec![(7, |_| {}), (8, |_| {})],
            true,
            "main",
            "ambiguous",
            2,
        ),
        (
            "closed",
            vec![(7, |p| p["state"] = json!("CLOSED"))],
            true,
            "main",
            "stale",
            1,
        ),
        (
            "merged",
            vec![(7, |p| p["state"] = json!("MERGED"))],
            true,
            "main",
            "verified",
            1,
        ),
        (
            "missing link",
            vec![(7, |p| {
                p["closingIssuesReferences"] = json!({"totalCount":0,"nodes":[]})
            })],
            true,
            "main",
            "mismatched",
            1,
        ),
        (
            "response lost, created",
            vec![(7, |_| {})],
            false,
            "main",
            "verified",
            1,
        ),
        (
            "response lost, not created",
            vec![],
            false,
            "main",
            "missing",
            0,
        ),
        (
            "response lost, twice",
            vec![(7, |_| {}), (8, |_| {})],
            false,
            "main",
            "ambiguous",
            2,
        ),
        ("deleted", vec![], true, "main", "missing", 0),
    ];
    let mut issue = 100;
    for (name, pulls, confirmed, base, expected, count) in cases {
        issue += 1;
        let (run, execution, dispatched) = start(team, issue).await;
        let (push, create) = (Uuid::now_v7(), Uuid::now_v7());
        let mut create_intent = intent("pulls.create", dispatched, create);
        create_intent["base"] = json!(base);
        let mut create_ok = confirm("pulls.create", create, Some(7));
        create_ok["pull"]["base"] = json!(base);
        for (body, sent) in [
            (intent("repo.push", dispatched, push), true),
            (confirm("repo.push", push, None), true),
            (create_intent, true),
            (create_ok, confirmed),
        ] {
            if sent {
                assert_eq!(
                    receipt(execution, &token, body).await,
                    StatusCode::NO_CONTENT,
                    "{name}"
                );
            }
        }
        *remote.lock().unwrap() = listed(
            pulls
                .iter()
                .map(|(number, change)| edited(*number, issue, change))
                .collect(),
        );
        finish(run, execution).await;
        let (status, body) = delivery(run).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert_eq!(body["status"], expected, "{name}: {body}");
        assert_eq!(
            body["observed"]["remote"]["pullRequests"], count,
            "{name}: {body}"
        );
        assert_eq!(body["observed"]["issue"], issue, "{name}");
        assert_eq!(body["observed"]["pushedSha"], SHA, "{name}");
        assert!(
            body["checkedAt"].is_string() && body["nextCheckAt"].is_null(),
            "{name}"
        );
        // The agent's own link (#4242424) is nowhere in the evidence.
        assert!(!body.to_string().contains("4242424"), "{name}: {body}");
        assert_eq!(reads(), 1, "{name}");
        // The outcome path may run again for the same run. It must not read again.
        let finished = store.get_team_run(org, run).await.unwrap();
        orbit_api::github_delivery::verify_finished_run(&app.state, &finished).await;
        assert_eq!(reads(), 0, "{name}");
        assert_eq!(
            delivery(run).await.1["checkedAt"],
            body["checkedAt"],
            "{name}"
        );
    }

    // Receipts answer only their own intent, worker and dispatch.
    issue += 1;
    let (run, execution, dispatched) = start(team, issue).await;
    let write = Uuid::now_v7();
    let push = intent("repo.push", dispatched, write);
    let refused = |body: Value| receipt(execution, &token, body);
    assert_eq!(
        refused(confirm("repo.push", write, None)).await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        receipt(execution, &foreign.token, push.clone()).await,
        StatusCode::NOT_FOUND
    );
    let mut stale = push.clone();
    stale["dispatchedAt"] = json!("2020-01-01T00:00:00Z");
    assert_eq!(refused(stale).await, StatusCode::CONFLICT);
    let mut unapproved = push.clone();
    unapproved["approvalId"] = json!(Uuid::now_v7());
    unapproved["proposalDigest"] = json!("a".repeat(64));
    assert_eq!(refused(unapproved).await, StatusCode::CONFLICT);
    let mut text = push.clone();
    text["branch"] = json!("see https://example.test");
    assert_eq!(refused(text).await, StatusCode::BAD_REQUEST);
    for _ in 0..2 {
        assert_eq!(refused(push.clone()).await, StatusCode::NO_CONTENT);
    }
    let mut changed = push.clone();
    changed["sha"] = json!(MOVED);
    assert_eq!(refused(changed).await, StatusCode::CONFLICT);
    let mut other_branch = confirm("repo.push", write, None);
    other_branch["branch"] = json!("main");
    assert_eq!(refused(other_branch).await, StatusCode::BAD_REQUEST);
    let mut other_sha = confirm("repo.push", write, None);
    other_sha["sha"] = json!(MOVED);
    assert_eq!(refused(other_sha.clone()).await, StatusCode::BAD_REQUEST);
    for _ in 0..2 {
        assert_eq!(
            refused(confirm("repo.push", write, None)).await,
            StatusCode::NO_CONTENT
        );
    }
    // A pushed branch without a pull request is missing whatever GitHub lists. One
    // read-only query records what the branch holds, for the recovery view (#663).
    finish(run, execution).await;
    let (_, body) = delivery(run).await;
    assert_eq!(body["status"], "missing", "{body}");
    assert_eq!(reads(), 1);
    assert_eq!(body["observed"]["branch"], "orbit/issue", "{body}");

    // GitHub is unreadable: record it, schedule a read, write nothing.
    issue += 1;
    let (run, execution, dispatched) = start(team, issue).await;
    let (push, create) = (Uuid::now_v7(), Uuid::now_v7());
    for body in [
        intent("repo.push", dispatched, push),
        confirm("repo.push", push, None),
        intent("pulls.create", dispatched, create),
        confirm("pulls.create", create, Some(7)),
    ] {
        assert_eq!(
            receipt(execution, &token, body).await,
            StatusCode::NO_CONTENT
        );
    }
    for unreadable in [
        (503, Value::Null),
        (403, json!({"message":"Resource not accessible"})),
        (
            200,
            json!({"data":{"repository":null},"errors":[{"type":"NOT_FOUND"}]}),
        ),
    ] {
        *remote.lock().unwrap() = unreadable;
        if store.get_team_run(org, run).await.unwrap().status == "running" {
            finish(run, execution).await;
        } else {
            sqlx::query(
                "UPDATE github_delivery_verifications SET next_check_at=now() WHERE team_run_id=$1",
            )
            .bind(run)
            .execute(&raw_pool().await)
            .await
            .unwrap();
            orbit_api::github_delivery::retry_unreadable(&app.state)
                .await
                .unwrap();
        }
        let (_, body) = delivery(run).await;
        assert_eq!(body["status"], "unreadable", "{body}");
        assert!(body["nextCheckAt"].is_string(), "{body}");
        assert_eq!(reads(), 1);
    }
    // Not due yet: the retry loop leaves it alone.
    orbit_api::github_delivery::retry_unreadable(&app.state)
        .await
        .unwrap();
    assert_eq!(reads(), 0);
    let (_, body) = delivery(run).await;
    assert_eq!(body["unreadableAttempts"], 3, "{body}");
    // While a read is still scheduled the item stays open: not done, not failed and
    // not retried (#658).
    let item = store
        .get_team_queue_item_by_run(run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((item.status.as_str(), item.attempts), ("running", 0));

    // Replay after a restart: a new router over the same database holds the stored
    // result, and an operator's check is one read that writes nothing.
    let restarted = build_router(app.state.clone());
    let (status, stored) = send(
        &restarted,
        get(&format!("/api/v1/team-runs/{run}/delivery")),
    )
    .await;
    assert_eq!(
        (status, &stored["status"]),
        (StatusCode::OK, &json!("unreadable"))
    );
    *remote.lock().unwrap() = listed(vec![edited(7, issue, &|_| {})]);
    let (status, body) = send(
        &restarted,
        post(
            &format!("/api/v1/team-runs/{run}/delivery/verify"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "verified", "{body}");
    assert_eq!(body["observed"]["pull"], 7);
    assert!(
        body["nextCheckAt"].is_null() && body["unreadableAttempts"] == 0,
        "{body}"
    );
    assert_eq!(reads(), 1);
    assert_eq!(
        store
            .get_team_queue_item_by_run(run)
            .await
            .unwrap()
            .unwrap()
            .attempts,
        0
    );

    // Writes recorded only as events by an older worker cannot be verified.
    issue += 1;
    let (run, execution, _) = start(team, issue).await;
    let data = json!({"writeId":Uuid::now_v7(),"capability":"pulls.create",
        "pullUrl":"https://github.com/acme/app/pull/7"});
    for message in [
        orbit_contracts::GITHUB_WRITE_START,
        orbit_contracts::GITHUB_WRITE_OK,
    ] {
        store
            .append_execution_event(
                org,
                execution,
                "tool_call",
                orbit_domain::LogLevel::Info,
                message,
                &data,
            )
            .await
            .unwrap();
    }
    finish(run, execution).await;
    let (_, body) = delivery(run).await;
    assert_eq!(body["status"], "unsupported", "{body}");
    assert_eq!(reads(), 0);

    // A read-only goal declares no pull request, so nothing is verified or read.
    let answers = make_team(
        &app,
        vec![app.agent_id],
        source(json!({"kind":"read_only"})),
    )
    .await;
    let (run, execution, _) = start(answers, 1).await;
    finish(run, execution).await;
    assert_eq!(delivery(run).await.0, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run}/delivery/verify"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(reads(), 0);
}

/// #658: one evaluator decides the delivery result from control-plane records, at
/// finalization and on replay. Every row of the ADR 0019 decision table goes through
/// HTTP and PostgreSQL here; labels, comments, history, queue and retry counts follow
/// the stored result, and nothing short of every proof is reported as done.
#[tokio::test]
async fn delivery_result_decides_labels_comments_history_and_retries() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const MOVED: &str = "89abcdef0123456789abcdef0123456789abcdef";
    const TREE: &str = "2222222222222222222222222222222222222222";
    const CHECK: &str = "node-test-v1";

    let remote: Arc<std::sync::Mutex<Value>> = Arc::default();
    let hits: Arc<std::sync::Mutex<Vec<(String, String, Value)>>> = Arc::default();
    let down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Labels and comments of each issue, as GitHub would hold them.
    type Issues = std::collections::HashMap<String, (Vec<String>, Vec<Value>)>;
    let issues: Arc<std::sync::Mutex<Issues>> = Arc::default();
    // Faults the stand-in injects (#662): "labels-down" answers 500 to label writes
    // without applying them, "forbidden" answers 403 to label writes, and
    // "comment-lost" stores one comment and then fails its answer.
    let faults: Arc<std::sync::Mutex<Vec<&'static str>>> = Arc::default();
    let injected = faults.clone();
    let (answers, recorded, broken, held) =
        (remote.clone(), hits.clone(), down.clone(), issues.clone());
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let (answers, recorded, broken, held) =
            (answers.clone(), recorded.clone(), broken.clone(), held.clone());
        let injected = injected.clone();
        async move {
            let method = request.method().to_string();
            let path = request.uri().path().to_string();
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            recorded
                .lock()
                .unwrap()
                .push((method.clone(), path.clone(), body.clone()));
            if path == "/graphql" {
                return (StatusCode::OK, axum::Json(answers.lock().unwrap().clone()));
            }
            if broken.load(std::sync::atomic::Ordering::SeqCst) {
                return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
            }
            let parts: Vec<&str> = path.split('/').collect();
            let key = parts[..parts.len().min(6)].join("/");
            let mut held = held.lock().unwrap();
            let (labels, comments) = held
                .entry(key)
                .or_insert_with(|| (vec!["agent-in-progress".into()], vec![]));
            let fault = |name: &str| injected.lock().unwrap().contains(&name);
            if method != "GET" && parts.get(6) == Some(&"labels") {
                if fault("labels-down") {
                    return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
                }
                if fault("forbidden") {
                    return (StatusCode::FORBIDDEN, axum::Json(Value::Null));
                }
            }
            if method == "POST" && parts.get(6) == Some(&"comments") && fault("comment-lost") {
                injected.lock().unwrap().retain(|name| *name != "comment-lost");
                comments.push(json!({"id": comments.len() + 1, "body": body["body"]}));
                return (StatusCode::BAD_GATEWAY, axum::Json(Value::Null));
            }
            let answer = match (method.as_str(), parts.get(6).copied()) {
                ("GET", Some("comments")) => json!(comments),
                ("POST", Some("comments")) => {
                    let comment = json!({"id": comments.len() + 1, "body": body["body"]});
                    comments.push(comment.clone());
                    comment
                }
                ("POST", Some("labels")) => {
                    for label in body["labels"].as_array().unwrap() {
                        let label = label.as_str().unwrap().to_owned();
                        if !labels.contains(&label) {
                            labels.push(label);
                        }
                    }
                    json!([])
                }
                ("DELETE", Some("labels")) => {
                    labels.retain(|label| Some(label.as_str()) != parts.get(7).copied());
                    json!([])
                }
                // The whole-set update that runs without a completion policy still use.
                ("PATCH", None) => {
                    *labels = body["labels"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|l| l.as_str().unwrap().to_owned())
                        .collect();
                    json!({})
                }
                ("GET", None) => json!({"number": 1, "labels": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()}),
                other => panic!("unexpected request {other:?} {path}"),
            };
            (StatusCode::OK, axum::Json(answer))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let github = store
        .get_connector_by_slug(org, "github")
        .await
        .unwrap()
        .unwrap();
    let reference = orbit_security::new_secret_ref("connection");
    store
        .put_secret(
            Some(org),
            &reference,
            &orbit_security::SecretValue::new("dummy-token"),
            "test",
        )
        .await
        .unwrap();
    let connection = store
        .create_connection(
            org,
            github.id,
            &format!("result-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}") }),
            &[],
            Some(&reference),
            None,
        )
        .await
        .unwrap()
        .id;
    let source = |goal: Value| {
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection,
            "repository": "acme/app", "pollSeconds": 3600,
            "completionPolicy": {"version":"v1","goal":goal}
        } })
    };
    let change_team = make_team(
        &app,
        vec![app.agent_id],
        source(json!({"kind":"tested_pull_request","baseBranch":"main",
            "headPrefix":"orbit/","requiredChecks":[CHECK]})),
    )
    .await;
    let split_team = make_team(
        &app,
        vec![
            app.agent_id,
            create_demo_agent(store, org, app.state.dev_identity.as_ref().unwrap().user_id).await,
        ],
        source(json!({"kind":"tested_pull_request","baseBranch":"main",
            "headPrefix":"orbit/","requiredChecks":[CHECK]})),
    )
    .await;
    let read_team = make_team(
        &app,
        vec![app.agent_id],
        source(json!({"kind":"read_only"})),
    )
    .await;
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "result-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let user = owner_user(&app).await;
    let pool = raw_pool().await;
    // What the outcome reconciler does, for one run only: other tests share the
    // database and their runs must not be touched from here.
    let replay = |run: Uuid| {
        let app = &app;
        async move {
            let run = app.store.get_team_run(org, run).await.unwrap();
            orbit_api::team_runs::replay_outcome(&app.state, &run).await
        }
    };

    struct Case {
        name: &'static str,
        read_only: bool,
        exit: &'static str,
        /// "" none, "ok" confirmed, "lost" intent without a confirmation, "retried" a
        /// failed push followed by a confirmed one.
        push: &'static str,
        /// "" none, "ok" confirmed, "lost" intent without a confirmation.
        pull: &'static str,
        /// Attempts the queue item allows.
        max: i32,
        /// (commit, result) of the final check receipt.
        check: Option<(&'static str, &'static str)>,
        /// #696: a team of two steps. The first reports the checks and ends; the
        /// second pushes and opens the pull request.
        split: bool,
        /// What GitHub lists: "ok", "other issue", "moved", "foreign", "none".
        remote: &'static str,
        /// "", "push", "pulls", "bash", "push then approved".
        refused: &'static str,
        delivery: &'static str,
        item: (&'static str, i32),
        label: &'static str,
        next: &'static str,
    }
    let base = Case {
        name: "completed",
        read_only: false,
        exit: "succeeded",
        push: "ok",
        pull: "ok",
        max: 3,
        check: Some((SHA, "passed")),
        split: false,
        remote: "ok",
        refused: "",
        delivery: "completed",
        item: ("succeeded", 0),
        label: "agent-done",
        next: "none",
    };
    let failed = |name, delivery, next| Case {
        name,
        delivery,
        item: ("failed", 0),
        label: "agent-failed",
        next,
        ..Case { ..base_like() }
    };
    fn base_like() -> Case {
        Case {
            name: "",
            read_only: false,
            exit: "succeeded",
            push: "ok",
            pull: "ok",
            max: 3,
            check: Some(("0123456789abcdef0123456789abcdef01234567", "passed")),
            split: false,
            remote: "ok",
            refused: "",
            delivery: "",
            item: ("", 0),
            label: "",
            next: "",
        }
    }
    let cases = vec![
        base,
        // #696: the receipt belongs to the run and its commit, not to the step that
        // pushed. A check step followed by a push step delivers; a commit that
        // changed between the two does not.
        Case {
            name: "checks in one step, push in the next",
            split: true,
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            split: true,
            check: Some((MOVED, "passed")),
            ..failed(
                "checked in one step, another commit pushed in the next",
                "partial",
                "inspect_remote",
            )
        },
        Case {
            check: None,
            ..failed("missing check", "partial", "inspect_remote")
        },
        Case {
            check: Some((SHA, "failed")),
            ..failed("failed check", "validation_failed", "review_checks")
        },
        Case {
            check: Some((MOVED, "passed")),
            ..failed("check on another commit", "partial", "inspect_remote")
        },
        Case {
            check: Some((SHA, "skipped")),
            ..failed("skipped check", "partial", "inspect_remote")
        },
        Case {
            remote: "other issue",
            ..failed("missing issue link", "partial", "inspect_remote")
        },
        Case {
            remote: "moved",
            ..failed("mismatched sha", "partial", "inspect_remote")
        },
        Case {
            remote: "foreign",
            ..failed("unrelated pull request", "partial", "inspect_remote")
        },
        Case {
            remote: "none",
            pull: "",
            ..failed("only a branch pushed", "partial", "inspect_remote")
        },
        Case {
            push: "",
            pull: "",
            check: None,
            remote: "none",
            item: ("pending", 1),
            label: "",
            next: "none",
            ..failed("nothing written", "incomplete", "")
        },
        Case {
            exit: "failed",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            item: ("pending", 1),
            label: "",
            next: "none",
            ..failed("run failed before writing", "incomplete", "")
        },
        Case {
            exit: "failed",
            ..failed("run failed after delivering", "partial", "inspect_remote")
        },
        Case {
            refused: "push",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            ..failed("required rejection", "rejected", "review_rejection")
        },
        Case {
            refused: "bash",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            ..failed(
                "optional refusal, nothing delivered",
                "incomplete",
                "requeue",
            )
        },
        Case {
            name: "optional refusal, delivered",
            refused: "bash",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            name: "rejected, then a revised push approved",
            refused: "push then approved",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            exit: "cancelled",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            item: ("cancelled", 0),
            ..failed("cancelled", "cancelled", "requeue")
        },
        Case {
            exit: "cancelled",
            push: "lost",
            pull: "",
            check: None,
            remote: "none",
            ..failed(
                "cancelled with an unconfirmed push",
                "uncertain",
                "reconcile_writes",
            )
        },
        Case {
            push: "lost",
            pull: "",
            check: None,
            remote: "none",
            ..failed("uncertain write", "uncertain", "reconcile_writes")
        },
        Case {
            name: "read-only answer",
            read_only: true,
            push: "",
            pull: "",
            check: None,
            remote: "none",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            name: "pull request created, answer lost",
            pull: "lost",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            name: "push answer lost, head verified on GitHub",
            push: "lost",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            name: "failed push, then a confirmed one",
            push: "retried",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            pull: "lost",
            remote: "none",
            ..failed(
                "pull request answer lost, nothing on GitHub",
                "uncertain",
                "reconcile_writes",
            )
        },
        // A current worker also writes events. They show a start without an
        // acknowledgement, which alone would read as uncertain. Receipts decide.
        Case {
            name: "pull request created, answer lost, worker events too",
            pull: "lost, with events",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            pull: "elsewhere",
            ..failed(
                "delivered, plus a lost creation in another repository",
                "uncertain",
                "reconcile_writes",
            )
        },
        Case {
            exit: "cancelled",
            item: ("cancelled", 0),
            ..failed("cancelled after delivering", "cancelled", "inspect_remote")
        },
        Case {
            refused: "pulls",
            pull: "",
            remote: "none",
            ..failed(
                "pull request rejected after a push",
                "rejected",
                "inspect_remote",
            )
        },
        Case {
            exit: "lost",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            ..failed("worker lost before writing", "incomplete", "requeue")
        },
        Case {
            max: 1,
            push: "",
            pull: "",
            check: None,
            remote: "none",
            ..failed("nothing written, attempts used up", "incomplete", "requeue")
        },
        Case {
            read_only: true,
            pull: "",
            check: None,
            remote: "none",
            ..failed("read-only task that pushed", "partial", "inspect_remote")
        },
    ];

    let listed = |issue: u64, kind: &str| {
        let mut pull = json!({"number":7,"fullDatabaseId":"2900000007",
            "state":"OPEN","createdAt":"2999-01-01T00:00:00Z","baseRefName":"main",
            "headRefName":"orbit/issue","headRefOid":SHA,
            "baseRepository":{"nameWithOwner":"acme/app"},"headRepository":{"nameWithOwner":"acme/app"},
            "closingIssuesReferences":{"totalCount":1,"nodes":[{"number":issue,"repository":{"nameWithOwner":"acme/app"}}]}});
        match kind {
            "other issue" => {
                pull["closingIssuesReferences"]["nodes"][0]["number"] = json!(issue + 1000)
            }
            "moved" => pull["headRefOid"] = json!(MOVED),
            "foreign" => pull["headRepository"]["nameWithOwner"] = json!("mallory/app"),
            _ => {}
        }
        if kind == "unreadable" {
            return json!({"data":{"repository":null},"errors":[{"type":"NOT_FOUND"}]});
        }
        let pulls = if kind == "none" { vec![] } else { vec![pull] };
        json!({"data":{"repository":{"nameWithOwner":"acme/app",
            "pullRequests":{"totalCount":pulls.len(),"nodes":pulls}}}})
    };
    // Label and comment writes for one issue since the last call: (labels written, comments).
    let writes = |issue: u64| {
        let taken = std::mem::take(&mut *hits.lock().unwrap());
        let prefix = format!("/repos/acme/app/issues/{issue}");
        let (mut labels, mut comments, mut reads) = (Vec::<String>::new(), Vec::<String>::new(), 0);
        for (method, path, body) in taken {
            if path == "/graphql" {
                assert!(body["query"].as_str().unwrap().starts_with("query("));
                reads += 1;
                continue;
            }
            assert!(path.starts_with(&prefix), "{method} {path}");
            if method == "GET" {
                continue;
            }
            if path.ends_with("/comments") {
                comments.push(body["body"].as_str().unwrap().to_owned());
            } else {
                // The labels the issue holds after the writes.
                labels = issues.lock().unwrap()[&prefix].0.clone();
            }
        }
        (labels, comments, reads)
    };
    let post_worker = |execution: Uuid, path: &str, body: Value| {
        let (app, token, path) = (&app, token.clone(), path.to_owned());
        async move {
            let (status, answer) = send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/{path}"),
                    &token,
                    Some(body),
                ),
            )
            .await;
            assert!(status.is_success(), "{path}: {status} {answer}");
        }
    };
    // Start one queue attempt, record what the case says happened, end the run.
    let attempt = |case: &Case, issue: u64, sync_down: bool| {
        let (app, pool, user) = (&app, &pool, &user);
        let (post_worker, listed) = (&post_worker, &listed);
        let (remote, down) = (remote.clone(), down.clone());
        let team = if case.read_only {
            read_team
        } else if case.split {
            split_team
        } else {
            change_team
        };
        let (exit, push, pull, check, kind, refused) = (
            case.exit,
            case.push,
            case.pull,
            case.check,
            case.remote,
            case.refused,
        );
        let split = case.split;
        let receipt = |commit: &str, result: &str, dispatched: chrono::DateTime<chrono::Utc>| {
            let now = chrono::Utc::now();
            let exit_code = match result {
                "passed" => json!(0),
                "failed" => json!(1),
                _ => Value::Null,
            };
            json!({"check":CHECK,"phase":"final","dispatchedAt":dispatched,
                "startedAt":now,"finishedAt":now,"commit":commit,"tree":TREE,"exitCode":exit_code,"result":result})
        };
        let max = case.max;
        // Boxed: this future is awaited many times, and each await would otherwise
        // add its full size to the test's own future.
        Box::pin(async move {
            let item = app
                .store
                .try_enqueue_team_item(
                    org,
                    team,
                    &format!("acme/app#{issue}"),
                    Some("acme/app"),
                    &json!({"task":"change"}),
                    max,
                )
                .await
                .unwrap()
                .unwrap();
            let (_, body) = send(
                &app.router,
                post(
                    &format!("/api/v1/agent-teams/{team}/queue/{}/run", item.id),
                    json!({}),
                ),
            )
            .await;
            let run: Uuid = body["run"]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("{body}"))
                .parse()
                .unwrap();
            let mut check = check;
            let (execution, dispatched) = loop {
                let execution = app
                    .store
                    .current_team_step(run)
                    .await
                    .unwrap()
                    .unwrap()
                    .execution_id
                    .unwrap();
                app.store
                    .claim_execution(execution, "result-worker")
                    .await
                    .unwrap()
                    .unwrap();
                app.store
                    .bind_execution_worker_token(execution, worker.id)
                    .await
                    .unwrap();
                post_worker(execution, "running", json!({})).await;
                let dispatched = app
                    .store
                    .get_execution(org, execution)
                    .await
                    .unwrap()
                    .started_at
                    .unwrap();
                let Some((commit, result)) = check.filter(|_| split) else {
                    break (execution, dispatched);
                };
                check = None;
                // The check step: it reports and ends. The next step does the rest.
                post_worker(execution, "checks", receipt(commit, result, dispatched)).await;
                app.store
                    .finish_execution(
                        execution,
                        orbit_domain::ExecutionStatus::Succeeded,
                        Some(&json!({"summary":"checks ran"})),
                        None,
                        None,
                        None,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                let current = app.store.get_team_run(org, run).await.unwrap();
                orbit_api::team_runs::advance(&app.state, current)
                    .await
                    .unwrap();
                assert_ne!(
                    app.store
                        .current_team_step(run)
                        .await
                        .unwrap()
                        .unwrap()
                        .execution_id,
                    Some(execution),
                    "the second step did not start"
                );
            };
            for capability in match refused {
                "" => vec![],
                "bash" => vec![("harness", "bash")],
                "pulls" => vec![("github", "pulls.create")],
                _ => vec![("github", "repo.push")],
            } {
                let approval = app
                    .store
                    .create_approval(
                        org,
                        execution,
                        json!({"connector":capability.0,"capability":capability.1}),
                        None,
                    )
                    .await
                    .unwrap();
                app.store
                    .decide_approval(org, approval.id, "rejected", user.id, None)
                    .await
                    .unwrap();
                if refused == "push then approved" {
                    // A later request for the same action that a reviewer approved.
                    sqlx::query("INSERT INTO approvals (id, org_id, execution_id, requested_action, status, decided_by, decided_at, created_at)
                        SELECT $1, org_id, execution_id, requested_action, 'approved', decided_by, now(), created_at + interval '1 second'
                        FROM approvals WHERE id=$2")
                        .bind(Uuid::now_v7())
                        .bind(approval.id)
                        .execute(pool)
                        .await
                        .unwrap();
                }
            }
            let (push_id, create_id) = (Uuid::now_v7(), Uuid::now_v7());
            let intent = |capability: &str, write: Uuid| {
                let mut body = json!({"phase":"intent","version":1,"writeId":write,"capability":capability,
                    "dispatchedAt":dispatched,"connectionId":connection,"repository":"acme/app","branch":"orbit/issue"});
                if capability == "repo.push" {
                    body["sha"] = json!(SHA)
                } else {
                    body["base"] = json!("main")
                }
                body
            };
            if !push.is_empty() {
                post_worker(execution, "github-writes", intent("repo.push", push_id)).await;
            }
            if push.starts_with("retried") {
                // The first push failed outright: an intent and nothing else.
                post_worker(
                    execution,
                    "github-writes",
                    intent("repo.push", Uuid::now_v7()),
                )
                .await;
            }
            if push == "ok" || push.starts_with("retried") {
                post_worker(execution, "github-writes", json!({"phase":"confirmation","writeId":push_id,
                    "capability":"repo.push","repository":"acme/app","branch":"orbit/issue","sha":SHA})).await;
            }
            if !pull.is_empty() {
                post_worker(
                    execution,
                    "github-writes",
                    intent("pulls.create", create_id),
                )
                .await;
            }
            if pull == "lost, with events" {
                app.store
                    .append_execution_event(
                        org,
                        execution,
                        "tool_call",
                        orbit_domain::LogLevel::Info,
                        orbit_contracts::GITHUB_WRITE_START,
                        &json!({"writeId": create_id, "capability": "pulls.create"}),
                    )
                    .await
                    .unwrap();
            }
            if pull == "elsewhere" {
                // A creation in another repository whose answer was lost.
                let mut other = intent("pulls.create", Uuid::now_v7());
                other["repository"] = json!("acme/other");
                post_worker(execution, "github-writes", other).await;
            }
            if pull == "ok" || pull == "elsewhere" {
                post_worker(execution, "github-writes", json!({"phase":"confirmation","writeId":create_id,
                    "capability":"pulls.create","repository":"acme/app","branch":"orbit/issue","sha":SHA,
                    "pull":{"number":7,"id":2_900_000_007_u64,"base":"main","baseSha":"1".repeat(40)}})).await;
            }
            if let Some((commit, result)) = check {
                post_worker(execution, "checks", receipt(commit, result, dispatched)).await;
            }
            *remote.lock().unwrap() = listed(issue, kind);
            down.store(sync_down, std::sync::atomic::Ordering::SeqCst);
            if exit == "cancelled" {
                let (status, body) = send(
                    &app.router,
                    post(&format!("/api/v1/team-runs/{run}/cancel"), json!({})),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{body}");
            } else {
                let status = if exit == "succeeded" {
                    orbit_domain::ExecutionStatus::Succeeded
                } else {
                    orbit_domain::ExecutionStatus::Failed
                };
                // The platform ended the execution: its worker stopped answering.
                let lost =
                    json!({"code":"harness_unresponsive","message":"worker stopped answering"});
                // The agent's own claim of success is never evidence.
                app.store
                    .finish_execution(execution, status, Some(&json!({"summary":"done, see https://github.com/acme/app/pull/4242424"})), (exit == "lost").then_some(&lost), None, None)
                    .await
                    .unwrap()
                    .unwrap();
                let run = app.store.get_team_run(org, run).await.unwrap();
                let _ = orbit_api::team_runs::advance(&app.state, run).await;
            }
            (run, item.id)
        })
    };
    let settle = |run: Uuid| {
        let pool = &pool;
        async move {
            sqlx::query(
                "UPDATE team_runs SET finished_at = now() - interval '10 minutes' WHERE id=$1",
            )
            .bind(run)
            .execute(pool)
            .await
            .unwrap();
            replay(run).await.unwrap();
        }
    };
    let queue_item = |team: Uuid, id: Uuid| {
        let app = &app;
        async move {
            let (status, body) = send(
                &app.router,
                get(&format!("/api/v1/agent-teams/{team}/queue?limit=200")),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let items = body
                .get("items")
                .unwrap_or(&body)
                .as_array()
                .unwrap_or_else(|| panic!("{body}"))
                .clone();
            items
                .into_iter()
                .find(|i| i["id"] == json!(id))
                .unwrap_or_else(|| panic!("item {id} not listed"))
        }
    };

    let mut issue = 200;
    let (mut done_labels, mut expected_done) = (0, 0);
    for case in &cases {
        issue += 1;
        let name = case.name;
        let team = if case.read_only {
            read_team
        } else if case.split {
            split_team
        } else {
            change_team
        };
        let (run, item_id) = attempt(case, issue, false).await;
        let (_, first) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
        if first["run"]["delivery"]["result"] == "pending" {
            // A fresh mismatch may be GitHub catching up: nothing is written yet.
            assert_eq!(case.remote, "other issue", "{name}: {first}");
            let (labels, comments, _) = writes(issue);
            assert!(labels.is_empty() && comments.is_empty(), "{name}");
            assert_eq!(
                queue_item(team, item_id).await["status"],
                "running",
                "{name}"
            );
            settle(run).await;
        }
        let (status, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        let delivery = &body["run"]["delivery"];
        assert_eq!(delivery["result"], case.delivery, "{name}: {delivery}");
        assert_eq!(delivery["nextAction"], case.next, "{name}: {delivery}");
        assert_eq!(
            delivery["retry"],
            case.item.0 == "pending",
            "{name}: {delivery}"
        );
        assert!(
            delivery["reason"].as_str().is_some_and(|r| !r.is_empty()),
            "{name}"
        );
        // How the run itself ended stays visible next to the delivery result.
        let ended = if case.exit == "lost" {
            "failed"
        } else {
            case.exit
        };
        assert_eq!(body["run"]["status"], ended, "{name}");
        assert_eq!(delivery["executionStatus"], ended, "{name}");
        assert!(
            !delivery.to_string().contains("4242424"),
            "{name}: {delivery}"
        );
        if case.delivery == "completed" {
            assert!(
                delivery["requirements"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|r| r["state"] == "satisfied"),
                "{name}: {delivery}"
            );
        } else {
            assert!(
                delivery["requirements"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["state"] != "satisfied"),
                "{name}: {delivery}"
            );
        }
        let item = queue_item(team, item_id).await;
        assert_eq!(
            (
                item["status"].as_str().unwrap(),
                item["attempts"].as_i64().unwrap() as i32
            ),
            case.item,
            "{name}: {item}"
        );
        assert_eq!(item["delivery"], case.delivery, "{name}: {item}");
        assert_eq!(item["nextAction"], case.next, "{name}: {item}");
        let (labels, comments, _) = writes(issue);
        let done = labels.iter().any(|l| l == "agent-done");
        done_labels += usize::from(done);
        expected_done += usize::from(case.delivery == "completed");
        assert_eq!(done, case.label == "agent-done", "{name}: {labels:?}");
        assert_eq!(
            labels.iter().any(|l| l == "agent-failed"),
            case.label == "agent-failed",
            "{name}: {labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l == "agent-in-progress"),
            "{name}: {labels:?}"
        );
        if case.delivery == "completed" {
            assert_eq!(comments.len(), 1, "{name}: {comments:?}");
            assert!(!comments[0].contains("4242424"), "{name}: {comments:?}");
            assert_eq!(
                comments[0].contains("#7"),
                !case.read_only,
                "{name}: {comments:?}"
            );
        } else {
            assert!(comments.is_empty(), "{name}: {comments:?}");
        }
        // Replaying the outcome changes nothing: no second label, comment or attempt.
        replay(run).await.unwrap();
        let (labels, comments, reads) = writes(issue);
        assert!(
            labels.is_empty() && comments.is_empty() && reads == 0,
            "{name}"
        );
        assert_eq!(
            queue_item(team, item_id).await["attempts"],
            item["attempts"],
            "{name}"
        );
    }
    assert_eq!(done_labels, expected_done);
    assert_eq!(expected_done, 9);

    // History lists the same result as the run and the queue.
    let (_, history) = send(
        &app.router,
        get(&format!("/api/v1/team-runs?teamId={change_team}&limit=100")),
    )
    .await;
    let listed_runs = history
        .get("items")
        .unwrap_or(&history)
        .as_array()
        .unwrap()
        .clone();
    let count = |result: &str| {
        listed_runs
            .iter()
            .filter(|r| r["delivery"]["result"] == result)
            .count()
    };
    assert_eq!(count("completed"), 7, "{history}");
    assert_eq!(count("uncertain"), 4);
    assert_eq!(count("rejected"), 2);

    // GitHub cannot be read: the result stays pending and the item open, with no
    // label, comment or retry, until a read answers or the scheduled reads run out.
    for (name, exhausted, delivery, status, label) in [
        (
            "unreadable, then verified",
            false,
            "completed",
            "succeeded",
            "agent-done",
        ),
        (
            "unreadable, reads used up",
            true,
            "partial",
            "failed",
            "agent-failed",
        ),
    ] {
        issue += 1;
        let case = Case {
            name,
            remote: "unreadable",
            ..base_like()
        };
        let (run, item_id) = attempt(&case, issue, false).await;
        for _ in 0..2 {
            let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
            assert_eq!(
                body["run"]["delivery"]["result"], "pending",
                "{name}: {body}"
            );
            assert_eq!(body["run"]["delivery"]["nextAction"], "wait", "{name}");
            let item = queue_item(change_team, item_id).await;
            assert_eq!(
                (item["status"].as_str(), item["attempts"].as_i64()),
                (Some("running"), Some(0)),
                "{name}"
            );
            // Replaying while the read is still scheduled changes nothing.
            replay(run).await.unwrap();
        }
        let (labels, comments, reads) = writes(issue);
        assert!(labels.is_empty() && comments.is_empty(), "{name}");
        assert_eq!(reads, 1, "{name}");
        if exhausted {
            // The bounded retries ran out without an answer.
            sqlx::query(
                "UPDATE github_delivery_verifications SET next_check_at=NULL WHERE team_run_id=$1",
            )
            .bind(run)
            .execute(&pool)
            .await
            .unwrap();
        } else {
            *remote.lock().unwrap() = listed(issue, "ok");
            let (status, verified) = send(
                &app.router,
                post(
                    &format!("/api/v1/team-runs/{run}/delivery/verify"),
                    json!({}),
                ),
            )
            .await;
            assert_eq!(
                (status, &verified["status"]),
                (StatusCode::OK, &json!("verified")),
                "{verified}"
            );
        }
        replay(run).await.unwrap();
        let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
        assert_eq!(
            body["run"]["delivery"]["result"], delivery,
            "{name}: {body}"
        );
        let item = queue_item(change_team, item_id).await;
        assert_eq!(
            (item["status"].as_str(), item["attempts"].as_i64()),
            (Some(status), Some(0)),
            "{name}"
        );
        let (labels, comments, _) = writes(issue);
        assert!(labels.iter().any(|l| l == label), "{name}: {labels:?}");
        assert_eq!(comments.len(), usize::from(!exhausted), "{name}");
    }

    // A lost answer while GitHub cannot be read is not frozen as uncertain: the
    // scheduled read may settle it.
    issue += 1;
    let case = Case {
        name: "lost answer, unreadable",
        pull: "lost",
        remote: "unreadable",
        ..base_like()
    };
    let (run, item_id) = attempt(&case, issue, false).await;
    let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(body["run"]["delivery"]["result"], "pending", "{body}");
    assert_eq!(queue_item(change_team, item_id).await["status"], "running");
    let (labels, comments, _) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty());
    *remote.lock().unwrap() = listed(issue, "ok");
    let (status, verified) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run}/delivery/verify"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        (status, &verified["status"]),
        (StatusCode::OK, &json!("verified")),
        "{verified}"
    );
    replay(run).await.unwrap();
    let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(body["run"]["delivery"]["result"], "completed", "{body}");
    assert_eq!(
        body["run"]["delivery"]["evidence"]["writes"]["settledByGithub"], 1,
        "{body}"
    );
    assert!(writes(issue).0.iter().any(|l| l == "agent-done"));

    // A direct rerun copies the snapshot, has no queue item and needs its own
    // evidence: it gets its own result and touches no label.
    let (status, rerun) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{rerun}");
    let again: Uuid = rerun["run"]["id"].as_str().unwrap().parse().unwrap();
    let execution = store
        .current_team_step(again)
        .await
        .unwrap()
        .unwrap()
        .execution_id
        .unwrap();
    store
        .claim_execution(execution, "result-worker")
        .await
        .unwrap()
        .unwrap();
    store.mark_execution_running(execution, None).await.unwrap();
    store
        .finish_execution(
            execution,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({"summary":"ok"})),
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let finished = store.get_team_run(org, again).await.unwrap();
    orbit_api::team_runs::advance(&app.state, finished)
        .await
        .unwrap();
    let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{again}"))).await;
    assert_eq!(body["run"]["delivery"]["result"], "incomplete", "{body}");
    assert_eq!(body["run"]["delivery"]["retry"], false);
    assert_eq!(body["run"]["status"], "succeeded");
    let (labels, comments, _) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty());

    // A team without a completion policy keeps the earlier behaviour and claims no result.
    issue += 1;
    let legacy_team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection,
            "repository": "acme/app", "pollSeconds": 3600
        } }),
    )
    .await;
    let item = store
        .try_enqueue_team_item(
            org,
            legacy_team,
            &format!("acme/app#{issue}"),
            Some("acme/app"),
            &json!({"task":"change"}),
            3,
        )
        .await
        .unwrap()
        .unwrap();
    let (_, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{legacy_team}/queue/{}/run", item.id),
            json!({}),
        ),
    )
    .await;
    let run: Uuid = body["run"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{body}"))
        .parse()
        .unwrap();
    let execution = store
        .current_team_step(run)
        .await
        .unwrap()
        .unwrap()
        .execution_id
        .unwrap();
    store
        .claim_execution(execution, "result-worker")
        .await
        .unwrap()
        .unwrap();
    store.mark_execution_running(execution, None).await.unwrap();
    store
        .finish_execution(
            execution,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({"summary":"ok"})),
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let finished = store.get_team_run(org, run).await.unwrap();
    orbit_api::team_runs::advance(&app.state, finished)
        .await
        .unwrap();
    let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert!(body["run"].get("delivery").is_none(), "{body}");
    let item = queue_item(legacy_team, item.id).await;
    assert_eq!(item["status"], "succeeded");
    assert!(
        item.get("delivery").is_none() && item.get("nextAction").is_none(),
        "{item}"
    );
    assert!(writes(issue).0.iter().any(|l| l == "agent-done"));

    // The issue link shows up a moment after the pull request: read again, then done.
    issue += 1;
    let late = Case {
        name: "late link",
        remote: "other issue",
        delivery: "completed",
        item: ("succeeded", 0),
        label: "agent-done",
        next: "none",
        ..base_like()
    };
    let (run, item_id) = attempt(&late, issue, false).await;
    assert_eq!(queue_item(change_team, item_id).await["status"], "running");
    let (labels, comments, reads) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty() && reads == 1);
    *remote.lock().unwrap() = listed(issue, "ok");
    // Not yet due for another read.
    replay(run).await.unwrap();
    assert_eq!(writes(issue).2, 0);
    sqlx::query("UPDATE github_delivery_verifications SET checked_at = now() - interval '20 seconds' WHERE team_run_id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    replay(run).await.unwrap();
    let (labels, comments, reads) = writes(issue);
    assert_eq!((reads, comments.len()), (1, 1));
    assert!(labels.iter().any(|l| l == "agent-done"));
    let item = queue_item(change_team, item_id).await;
    assert_eq!(
        (item["status"].as_str(), item["delivery"].as_str()),
        (Some("succeeded"), Some("completed"))
    );

    // A restart between team completion and issue synchronization (#662): the issue
    // could not be read, so the item closes on the stored decision and the comment and
    // labels stay outstanding on their own. Two reconcilers then write them once,
    // without reading the pull request again, whatever GitHub says by then.
    issue += 1;
    let restart = Case {
        name: "restart",
        delivery: "completed",
        item: ("succeeded", 0),
        label: "agent-done",
        next: "none",
        ..base_like()
    };
    let (run, item_id) = attempt(&restart, issue, true).await;
    let (labels, comments, reads) = writes(issue);
    assert!(
        labels.is_empty() && comments.is_empty(),
        "{labels:?} {comments:?}"
    );
    assert_eq!(reads, 1);
    let item = queue_item(change_team, item_id).await;
    assert_eq!(
        (item["status"].as_str(), item["syncState"].as_str()),
        (Some("succeeded"), Some("pending")),
        "{item}"
    );
    let stored = store.get_team_run(org, run).await.unwrap();
    assert_eq!(stored.delivery.as_ref().unwrap()["result"], "completed");
    let (_, sync) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{run}/issue-sync")),
    )
    .await;
    let sync = sync.as_array().unwrap().clone();
    assert_eq!(sync.len(), 2, "{sync:?}");
    for operation in &sync {
        assert_eq!(operation["state"], "pending", "{operation}");
        assert_eq!(operation["attempts"], 1);
        assert!(operation["nextAttemptAt"].is_string());
        let reason = operation["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("GitHub answered 500 to the "),
            "{reason}"
        );
    }
    *remote.lock().unwrap() = listed(issue, "none");
    down.store(false, std::sync::atomic::Ordering::SeqCst);
    let restarted = build_router(app.state.clone());
    // Not due yet: neither a replay of the outcome nor the schedule writes anything.
    replay(run).await.unwrap();
    orbit_api::issue_sync::run_due(&app.state).await.unwrap();
    let (labels, comments, reads) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty() && reads == 0);
    sqlx::query("UPDATE team_issue_sync SET next_attempt_at = now() WHERE team_run_id = $1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        orbit_api::issue_sync::run_due(&app.state),
        orbit_api::issue_sync::run_due(&app.state)
    );
    first.unwrap();
    second.unwrap();
    // The schedule pass is global. One started by another test may hold this row for
    // a moment after both of ours returned, so wait for the row to settle.
    for _ in 0..100 {
        if queue_item(change_team, item_id).await["syncState"] == "synchronized" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let (labels, comments, reads) = writes(issue);
    assert_eq!((reads, comments.len()), (0, 1), "{comments:?}");
    assert_eq!(labels, vec!["agent-done".to_string()]);
    assert_eq!(
        queue_item(change_team, item_id).await["syncState"],
        "synchronized"
    );
    let (_, body) = send(&restarted, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(
        body["run"]["delivery"]["decidedAt"],
        stored.delivery.as_ref().unwrap()["decidedAt"]
    );
    assert_eq!(
        queue_item(change_team, item_id).await["status"],
        "succeeded"
    );

    // An operator's later check may find the pull request gone. The stored result,
    // the labels and the queue item do not move.
    let (status, verified) = send(
        &restarted,
        post(
            &format!("/api/v1/team-runs/{run}/delivery/verify"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        (status, &verified["status"]),
        (StatusCode::OK, &json!("missing")),
        "{verified}"
    );
    replay(run).await.unwrap();
    let (labels, comments, _) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty());
    let (_, body) = send(&restarted, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(body["run"]["delivery"]["result"], "completed");

    // ---- Issue synchronization on its own (#662) ----
    let completed = || Case {
        name: "sync",
        delivery: "completed",
        item: ("succeeded", 0),
        label: "agent-done",
        next: "none",
        ..base_like()
    };
    let sync_of = |run: Uuid| {
        let app = &app;
        async move {
            let (status, body) = send(
                &app.router,
                get(&format!("/api/v1/team-runs/{run}/issue-sync")),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let state = |name: &str| {
                body.as_array()
                    .unwrap()
                    .iter()
                    .find(|op| op["operation"] == name)
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            (state("comment"), state("labels"))
        }
    };
    let retry = |run: Uuid| {
        let app = &app;
        async move {
            send(
                &app.router,
                post(
                    &format!("/api/v1/team-runs/{run}/issue-sync/retry"),
                    json!({}),
                ),
            )
            .await
        }
    };
    let held_now = |issue: u64| {
        let held = issues.lock().unwrap();
        let (labels, comments) = &held[&format!("/repos/acme/app/issues/{issue}")];
        let mut labels = labels.clone();
        labels.sort();
        (labels, comments.len())
    };
    let work = |run: Uuid| {
        let store = store.clone();
        async move {
            (
                store.team_run_execution_statuses(run).await.unwrap().len(),
                store.github_write_receipts(run).await.unwrap().len(),
            )
        }
    };
    let due = |run: Uuid| {
        let pool = &pool;
        async move {
            sqlx::query("UPDATE team_issue_sync SET next_attempt_at = now() WHERE team_run_id = $1 AND state = 'pending'")
                .bind(run)
                .execute(pool)
                .await
                .unwrap();
        }
    };

    // 1. The comment is posted and the label write then fails. The item is closed, the
    // comment is done, the labels are outstanding, and a retry writes only the labels.
    issue += 1;
    hits.lock().unwrap().clear();
    faults.lock().unwrap().push("labels-down");
    let (run, item_id) = attempt(&completed(), issue, false).await;
    let before = work(run).await;
    let (comment, labels) = sync_of(run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("synchronized"), &json!("pending"))
    );
    assert_eq!(comment["remoteId"], 1);
    assert_eq!(labels["reason"], "GitHub answered 500 to the label update.");
    assert_eq!(held_now(issue), (vec!["agent-in-progress".to_string()], 1));
    let item = queue_item(change_team, item_id).await;
    assert_eq!(
        (
            item["status"].as_str(),
            item["delivery"].as_str(),
            item["syncState"].as_str()
        ),
        (Some("succeeded"), Some("completed"), Some("pending"))
    );
    // A person edits the labels meanwhile: adds one of their own and removes the claim.
    issues
        .lock()
        .unwrap()
        .get_mut(&format!("/repos/acme/app/issues/{issue}"))
        .unwrap()
        .0 = vec!["bug".into()];
    faults.lock().unwrap().clear();
    writes(issue);
    let (status, body) = retry(run).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.as_array()
            .unwrap()
            .iter()
            .all(|op| op["state"] == "synchronized"),
        "{body}"
    );
    assert_eq!(
        held_now(issue),
        (vec!["agent-done".to_string(), "bug".to_string()], 1)
    );
    // Only the missing label was sent: no comment, no removal, nothing of the person's.
    let sent: Vec<_> = std::mem::take(&mut *hits.lock().unwrap())
        .into_iter()
        .filter(|(method, _, _)| method != "GET")
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].2, json!({"labels": ["agent-done"]}));
    assert_eq!(
        work(run).await,
        before,
        "a sync retry starts no work and writes no receipt"
    );
    // Nothing is outstanding now.
    assert_eq!(retry(run).await.0, StatusCode::CONFLICT);

    // 2. The answer to the comment is lost. The next attempt finds the comment by its
    // marker and does not post it again.
    issue += 1;
    hits.lock().unwrap().clear();
    faults.lock().unwrap().push("comment-lost");
    let (run, _) = attempt(&completed(), issue, false).await;
    let (comment, labels) = sync_of(run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("pending"), &json!("synchronized"))
    );
    assert_eq!(comment["reason"], "GitHub answered 502 to the comment.");
    assert_eq!(held_now(issue).1, 1);
    due(run).await;
    let (first, second) = tokio::join!(
        orbit_api::issue_sync::run_due(&app.state),
        orbit_api::issue_sync::run_due(&app.state)
    );
    first.unwrap();
    second.unwrap();
    let (comment, _) = sync_of(run).await;
    assert_eq!(
        (&comment["state"], &comment["remoteId"]),
        (&json!("synchronized"), &json!(1))
    );
    assert_eq!(held_now(issue), (vec!["agent-done".to_string()], 1));

    // 3. The issue already carries the done label and has no comment. The label is no
    // longer taken as proof that the comment exists.
    issue += 1;
    hits.lock().unwrap().clear();
    issues.lock().unwrap().insert(
        format!("/repos/acme/app/issues/{issue}"),
        (vec!["agent-done".into(), "bug".into()], vec![]),
    );
    let (run, _) = attempt(&completed(), issue, false).await;
    let (comment, labels) = sync_of(run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("synchronized"), &json!("synchronized"))
    );
    assert_eq!(
        held_now(issue),
        (vec!["agent-done".to_string(), "bug".to_string()], 1)
    );

    // One write in all: the comment. No label request was sent.
    let sent: Vec<_> = std::mem::take(&mut *hits.lock().unwrap())
        .into_iter()
        .filter(|(method, path, _)| method != "GET" && path != "/graphql")
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.ends_with("/comments"));

    // 4. A crash between recording a write and its answer. The claim lapses, the next
    // attempt reads first and posts once.
    issue += 1;
    hits.lock().unwrap().clear();
    faults.lock().unwrap().push("labels-down");
    let (run, _) = attempt(&completed(), issue, false).await;
    faults.lock().unwrap().clear();
    due(run).await;
    let claimed = store
        .claim_issue_sync(run, "labels", false)
        .await
        .unwrap()
        .unwrap();
    assert!(store.mark_issue_sync_write(&claimed).await.unwrap());
    // Held by the crashed attempt: nobody else takes it, not even an operator.
    orbit_api::issue_sync::run_due(&app.state).await.unwrap();
    assert_eq!(retry(run).await.0, StatusCode::CONFLICT);
    assert_eq!(held_now(issue).0, vec!["agent-in-progress".to_string()]);
    sqlx::query("UPDATE team_issue_sync SET claimed_until = now() - interval '1 second' WHERE team_run_id = $1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    orbit_api::issue_sync::run_due(&app.state).await.unwrap();
    assert_eq!(held_now(issue), (vec!["agent-done".to_string()], 1));
    // The crashed attempt's late report changes nothing.
    store
        .finish_issue_sync(
            &claimed,
            orbit_store::issue_sync::SyncAttempt::Stop { reason: "late" },
        )
        .await
        .unwrap();
    assert_eq!(sync_of(run).await.1["state"], "synchronized");

    // 5. The retry window runs out. A write that was sent and never answered needs
    // review; a write GitHub refused has failed. Both stop repeating and stay visible.
    for (fault, state, reason) in [
        (
            "labels-down",
            "needs_review",
            "GitHub answered 500 to the label update.",
        ),
        (
            "forbidden",
            "failed",
            "GitHub answered 403 to the label update.",
        ),
    ] {
        issue += 1;
        hits.lock().unwrap().clear();
        faults.lock().unwrap().push(fault);
        let (run, item_id) = attempt(&completed(), issue, false).await;
        let before = work(run).await;
        for _ in 0..orbit_contracts::issue_sync::SYNC_BACKOFF_MINUTES.len() {
            assert_eq!(sync_of(run).await.1["state"], "pending");
            due(run).await;
            orbit_api::issue_sync::run_due(&app.state).await.unwrap();
        }
        let (comment, labels) = sync_of(run).await;
        assert_eq!(comment["state"], "synchronized");
        assert_eq!(
            (&labels["state"], &labels["reason"], &labels["attempts"]),
            (&json!(state), &json!(reason), &json!(5)),
            "{labels}"
        );
        assert!(labels["nextAttemptAt"].is_null() && labels["lastAttemptAt"].is_string());
        // No further automatic attempt, and nothing about the task itself moved.
        writes(issue);
        due(run).await;
        orbit_api::issue_sync::run_due(&app.state).await.unwrap();
        assert!(hits.lock().unwrap().is_empty());
        let item = queue_item(change_team, item_id).await;
        assert_eq!(
            (
                item["status"].as_str(),
                item["delivery"].as_str(),
                item["syncState"].as_str()
            ),
            (Some("succeeded"), Some("completed"), Some(state))
        );
        assert_eq!(held_now(issue), (vec!["agent-in-progress".to_string()], 1));
        // The operator repairs access and retries only the synchronization.
        faults.lock().unwrap().clear();
        let (status, body) = retry(run).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(held_now(issue), (vec!["agent-done".to_string()], 1));
        assert_eq!(sync_of(run).await.1["state"], "synchronized");
        assert_eq!(work(run).await, before);
        assert_eq!(
            queue_item(change_team, item_id).await["syncState"],
            "synchronized"
        );
    }
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE action = 'team_run.issue_sync_retried' AND org_id = $1",
    )
    .bind(org)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audited, 3);

    // ---- Recovery after a GitHub write (#663) ----
    let recovery = |item: Uuid| {
        let app = &app;
        async move {
            let (status, body) = send(
                &app.router,
                get(&format!(
                    "/api/v1/agent-teams/{change_team}/queue/{item}/recovery"
                )),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    let resolve = |item: Uuid, kind: &'static str, reason: &'static str| {
        let app = &app;
        async move {
            send(
                &app.router,
                post(
                    &format!("/api/v1/agent-teams/{change_team}/queue/{item}/recovery/resolve"),
                    json!({"kind": kind, "reason": reason}),
                ),
            )
            .await
        }
    };
    let allowed = |view: &Value, action: &str| {
        view["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["action"] == action)
            .unwrap_or_else(|| panic!("{action} not listed: {view}"))["allowed"]
            .as_bool()
            .unwrap()
    };
    // Every route that could start work again, and whether any of them did.
    let refused_everywhere = |item: Uuid, run: Uuid| {
        let (app, pool) = (&app, &pool);
        Box::pin(async move {
            // This team's runs only: other tests start runs in the same database.
            let runs_before: i64 =
                sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id=$1")
                    .bind(change_team)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            for path in [
                format!("/api/v1/agent-teams/{change_team}/queue/{item}/run"),
                format!("/api/v1/agent-teams/{change_team}/queue/{item}/retry"),
                format!("/api/v1/agent-teams/{change_team}/queue/{item}/requeue"),
                format!("/api/v1/team-runs/{run}/rerun"),
            ] {
                let (status, body) = send(&app.router, post(&path, json!({}))).await;
                assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
                let message = body["error"]["message"].as_str().unwrap();
                assert!(message.contains("GitHub"), "{path}: {message}");
            }
            // The dispatcher's claim and the store statements carry the same condition.
            assert!(app
                .store
                .claim_team_queue_item(org, item)
                .await
                .unwrap()
                .is_none());
            let _ = orbit_api::dispatcher::dispatch_tick(&app.state).await;
            let runs_after: i64 =
                sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id=$1")
                    .bind(change_team)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            assert_eq!(runs_before, runs_after, "a held item started a run");
        })
    };

    // 1. The pull request was created and its response was lost.
    issue += 1;
    let lost = Case {
        exit: "lost",
        pull: "lost",
        ..completed()
    };
    let (run, item_id) = attempt(&lost, issue, false).await;
    settle(run).await;
    hits.lock().unwrap().clear();
    let held = queue_item(change_team, item_id).await;
    assert_eq!(
        (&held["status"], &held["recoveryHold"], &held["heldRunId"]),
        (&json!("failed"), &json!("write_unconfirmed"), &json!(run)),
        "{held}"
    );
    refused_everywhere(item_id, run).await;
    let view = recovery(item_id).await;
    assert_eq!(view["hold"], "write_unconfirmed");
    assert_eq!(view["expectedSha"], SHA);
    assert_eq!(view["branch"], "orbit/issue");
    assert_eq!(view["pulls"].as_array().unwrap().len(), 1, "{view}");
    assert_eq!(view["pulls"][0]["number"], 7);
    assert_eq!(view["lastConfirmed"]["capability"], "repo.push");
    assert_eq!(view["unconfirmed"][0]["capability"], "pulls.create");
    // The stand-in is not github.com: no link is invented for another host.
    assert_eq!(view["links"], json!([]));
    assert!(allowed(&view, "reconcile") && allowed(&view, "resolve_absence"));
    assert!(!allowed(&view, "run") && !allowed(&view, "retry") && !allowed(&view, "requeue"));
    // A reason is required, and absence is refused while the pull request exists.
    assert_eq!(
        resolve(item_id, "reconciled", "  ").await.0,
        StatusCode::BAD_REQUEST
    );
    let (status, body) = resolve(item_id, "absence", "nothing there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("1 open or merged pull request(s)"));
    // GitHub cannot be read. This is also what a credential without access to the
    // repository gets (the repository is reported as not found): nothing is
    // resolved, and a repository that cannot be seen is not an absent branch.
    *remote.lock().unwrap() = listed(issue, "unreadable");
    for kind in ["reconciled", "absence"] {
        let (status, body) = resolve(item_id, kind, "it is there").await;
        assert_eq!(status, StatusCode::CONFLICT, "{kind}: {body}");
    }
    assert_eq!(
        queue_item(change_team, item_id).await["recoveryHold"],
        "write_unconfirmed"
    );
    // The pull request moved to another commit: not what was authorized.
    *remote.lock().unwrap() = listed(issue, "moved");
    let (status, body) = resolve(item_id, "reconciled", "it is there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(queue_item(change_team, item_id).await["status"], "failed");
    // Two operators reconcile at once: one resolution, one answer of conflict.
    *remote.lock().unwrap() = listed(issue, "ok");
    hits.lock().unwrap().clear();
    let (first, second) = tokio::join!(
        resolve(item_id, "reconciled", "pull request 7 is the work"),
        resolve(item_id, "reconciled", "pull request 7 is the work"),
    );
    let mut statuses = [first.0, second.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::CONFLICT],
        "{} / {}",
        first.1,
        second.1
    );
    let done = queue_item(change_team, item_id).await;
    assert_eq!(
        (&done["status"], &done["recoveryHold"], &done["resolution"]),
        (&json!("succeeded"), &Value::Null, &json!("reconciled")),
        "{done}"
    );
    let (labels, comments, _) = writes(issue);
    assert!(labels.contains(&"agent-done".to_string()), "{labels:?}");
    assert!(!labels.contains(&"agent-failed".to_string()), "{labels:?}");
    assert_eq!(comments.len(), 1, "{comments:?}");
    assert!(comments[0].contains("#7"), "{comments:?}");
    // The attempt keeps its own result; the resolution is recorded beside it.
    let view = recovery(item_id).await;
    assert_eq!(view["delivery"], "partial", "{view}");
    assert_eq!(view["resolution"]["kind"], "reconciled");
    assert_eq!(view["resolution"]["reason"], "pull request 7 is the work");
    assert_eq!(view["resolution"]["outcome"]["pull"], 7);
    assert_eq!(view["resolution"]["outcome"]["runEnded"], "failed");
    assert_eq!(view["attempts"][0]["resolution"], "reconciled");
    assert_eq!(
        resolve(item_id, "reconciled", "again").await.0,
        StatusCode::CONFLICT
    );
    // The outcome reconciler looks at the run again: the resolution stands.
    replay(run).await.unwrap();
    orbit_api::issue_sync::run_due(&app.state).await.unwrap();
    let done = queue_item(change_team, item_id).await;
    assert_eq!(
        (&done["status"], &done["recoveryHold"]),
        (&json!("succeeded"), &Value::Null),
        "{done}"
    );
    let (labels, comments, _) = writes(issue);
    assert!(
        labels.is_empty() && comments.is_empty(),
        "{labels:?} {comments:?}"
    );
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE action = 'team_queue.recovery_resolved'
         AND metadata->>'itemId' = $1",
    )
    .bind(item_id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audited, 1);

    // The same loss without a passing required check: the pull request is there and
    // matches, but it is not accepted as the delivery.
    issue += 1;
    let untested = Case {
        exit: "lost",
        pull: "lost",
        check: None,
        ..completed()
    };
    let (run, item_id) = attempt(&untested, issue, false).await;
    settle(run).await;
    assert_eq!(
        queue_item(change_team, item_id).await["recoveryHold"],
        "write_unconfirmed"
    );
    let (status, body) = resolve(item_id, "reconciled", "it is there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("check:"),
        "{body}"
    );
    assert_eq!(queue_item(change_team, item_id).await["status"], "failed");

    // 2. The push never arrived: nothing exists, which GitHub must confirm.
    issue += 1;
    let dropped = Case {
        exit: "lost",
        push: "lost",
        pull: "",
        check: None,
        remote: "none",
        ..completed()
    };
    let (run, item_id) = attempt(&dropped, issue, false).await;
    settle(run).await;
    let held = queue_item(change_team, item_id).await;
    assert_eq!(held["recoveryHold"], "write_unconfirmed", "{held}");
    refused_everywhere(item_id, run).await;
    // The branch exists after all: absence is refused and names it.
    let mut with_branch = listed(issue, "none");
    with_branch["data"]["repository"]["branch"] = json!({"target":{"oid":SHA}});
    *remote.lock().unwrap() = with_branch;
    let (status, body) = resolve(item_id, "absence", "the push never arrived").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("orbit/issue exists"));
    // Nothing to reconcile with either.
    *remote.lock().unwrap() = listed(issue, "none");
    let (status, body) = resolve(item_id, "reconciled", "it is fine").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    // A pull request someone closed without merging, its branch deleted: nothing is
    // live, and the closed one is recorded with the resolution.
    let mut closed = listed(issue, "ok");
    closed["data"]["repository"]["pullRequests"]["nodes"][0]["state"] = json!("CLOSED");
    *remote.lock().unwrap() = closed;
    let (status, body) = resolve(item_id, "absence", "the push never arrived").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["resolution"]["outcome"]["branches"],
        json!([{"branch":"orbit/issue","closedPullRequests":[7]}])
    );
    assert_eq!(body["item"]["recoveryHold"], Value::Null);
    assert_eq!(body["item"]["status"], "failed");
    assert_eq!(body["resolution"]["kind"], "absence");
    assert!(allowed(&body, "retry"), "{body}");
    // Resolving started nothing. The operator starts the new attempt, which gets its
    // own approvals: the old run's are not copied.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{change_team}/queue/{item_id}/retry"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{change_team}/queue/{item_id}/run"),
            json!({}),
        ),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let second: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    assert_ne!(second, run);
    let view = recovery(item_id).await;
    let attempts = view["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{view}");
    assert_eq!(attempts[0]["resolution"], "absence");
    assert_eq!(attempts[1]["runId"], json!(second));
    // The first attempt's evidence is still there.
    assert_eq!(app.store.github_write_receipts(run).await.unwrap().len(), 1);
    // Its absence allowed one new start, which the retry was. Running the old run
    // again would be a second one.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{second}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // An item that never ran under a GitHub completion policy (a GitLab or generic
    // one looks the same here) is offered no GitHub action, and none is accepted.
    let plain = app
        .store
        .try_enqueue_team_item(app.org_id, change_team, "plain work", None, &json!({}), 3)
        .await
        .unwrap()
        .unwrap();
    let view = recovery(plain.id).await;
    assert_eq!(view.get("provider"), None, "{view}");
    let offered: Vec<&str> = view["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["action"].as_str().unwrap())
        .collect();
    assert_eq!(offered, ["sync", "run", "retry", "requeue"]);
    for kind in ["reconciled", "absence"] {
        let (status, body) = resolve(plain.id, kind, "not a GitHub item").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("only for GitHub"),
            "{body}"
        );
    }
    let (status, body) = send(
        &app.router,
        post(
            &format!(
                "/api/v1/agent-teams/{change_team}/queue/{}/recovery/refresh",
                plain.id
            ),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // 3. A completed delivery holds nothing, and a member without the team cannot
    // resolve.
    issue += 1;
    let (_, item_id) = attempt(&completed(), issue, false).await;
    let fine = queue_item(change_team, item_id).await;
    assert_eq!(fine["recoveryHold"], Value::Null, "{fine}");
    assert_eq!(
        resolve(item_id, "absence", "nothing").await.0,
        StatusCode::CONFLICT
    );

    // 4. A rerun of that completed run is not the item's attempt. When it writes and
    // fails, it cannot be rerun until its own absence is recorded, and then once.
    let (first, _) = attempt(&completed(), issue + 5000, false).await;
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{first}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rerun: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let execution = app
        .store
        .current_team_step(rerun)
        .await
        .unwrap()
        .unwrap()
        .execution_id
        .unwrap();
    app.store
        .claim_execution(execution, "result-worker")
        .await
        .unwrap()
        .unwrap();
    app.store
        .bind_execution_worker_token(execution, worker.id)
        .await
        .unwrap();
    post_worker(execution, "running", json!({})).await;
    let dispatched = app
        .store
        .get_execution(org, execution)
        .await
        .unwrap()
        .started_at
        .unwrap();
    post_worker(
        execution,
        "github-writes",
        json!({"phase":"intent","version":1,
        "writeId":Uuid::now_v7(),"capability":"repo.push","dispatchedAt":dispatched,
        "connectionId":connection,"repository":"acme/app","branch":"orbit/issue","sha":SHA}),
    )
    .await;
    app.store
        .finish_execution(
            execution,
            orbit_domain::ExecutionStatus::Failed,
            None,
            Some(&json!({"code":"harness_unresponsive","message":"worker stopped answering"})),
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let stored = app.store.get_team_run(org, rerun).await.unwrap();
    let _ = orbit_api::team_runs::advance(&app.state, stored).await;
    settle(rerun).await;
    *remote.lock().unwrap() = listed(issue, "none");
    let again = || {
        send(
            &app.router,
            post(&format!("/api/v1/team-runs/{rerun}/rerun"), json!({})),
        )
    };
    let (status, body) = again().await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let resolve_run = |kind: &'static str| {
        send(
            &app.router,
            post(
                &format!("/api/v1/team-runs/{rerun}/recovery/resolve"),
                json!({"kind": kind, "reason": "the push never arrived"}),
            ),
        )
    };
    assert_eq!(resolve_run("reconciled").await.0, StatusCode::BAD_REQUEST);
    let (status, body) = resolve_run("absence").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(resolve_run("absence").await.0, StatusCode::CONFLICT);
    let (status, body) = again().await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let third: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    // One absence allows one rerun.
    let (status, body) = again().await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{third}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // A read-only task that pushed anyway: no pull request is declared, so there is
    // nothing to accept, and absence is decided on the branch alone.
    issue += 1;
    let wrote = Case {
        read_only: true,
        pull: "",
        check: None,
        remote: "none",
        ..completed()
    };
    let (_, item_id) = attempt(&wrote, issue, false).await;
    let held = queue_item(read_team, item_id).await;
    assert_eq!(held["status"], "failed", "{held}");
    assert_eq!(held["recoveryHold"], "write_attempted", "{held}");
    let resolve_read = |kind: &'static str| {
        send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{read_team}/queue/{item_id}/recovery/resolve"),
                json!({"kind": kind, "reason": "checked the branch"}),
            ),
        )
    };
    let (status, body) = resolve_read("reconciled").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let mut with_branch = listed(issue, "none");
    with_branch["data"]["repository"]["branch"] = json!({"target":{"oid":SHA}});
    *remote.lock().unwrap() = with_branch;
    let (status, body) = resolve_read("absence").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    *remote.lock().unwrap() = listed(issue, "none");
    let (status, body) = resolve_read("absence").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["item"]["recoveryHold"], Value::Null, "{body}");
    assert_eq!(body["resolution"]["kind"], "absence");

    // 5. The result is not decided yet (an unconfirmed write keeps it open for two
    // minutes) and the operator cancelled: the item is held from the write on.
    issue += 1;
    let cancelled = Case {
        exit: "cancelled",
        push: "lost",
        pull: "",
        check: None,
        remote: "none",
        ..completed()
    };
    let (run, item_id) = attempt(&cancelled, issue, false).await;
    let held = queue_item(change_team, item_id).await;
    assert_eq!(
        (&held["status"], &held["recoveryHold"], &held["heldRunId"]),
        (&json!("failed"), &json!("write_unconfirmed"), &json!(run)),
        "{held}"
    );
    refused_everywhere(item_id, run).await;
    // The same before any result exists: the run ended a moment ago, GitHub does not
    // list the issue link yet so the result stays open, and the operator cancels the
    // item and tries again.
    issue += 1;
    let unseen = Case {
        pull: "lost",
        remote: "other issue",
        ..completed()
    };
    let (run, item_id) = attempt(&unseen, issue, false).await;
    let open = queue_item(change_team, item_id).await;
    assert_eq!(open["status"], "running", "{open}");
    assert_eq!(open["recoveryHold"], "write_unconfirmed", "{open}");
    assert_eq!(open["delivery"], Value::Null, "{open}");
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{change_team}/queue/{item_id}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        queue_item(change_team, item_id).await["status"],
        "cancelled"
    );
    refused_everywhere(item_id, run).await;
    // Held for the connection case below.
    issue += 1;
    let (orphan_run, orphan_item) = attempt(&dropped, issue, false).await;
    settle(orphan_run).await;

    // 6. The connection is removed. Nothing can be written, and that is recorded
    // instead of the item closing without a trace.
    issue += 1;
    hits.lock().unwrap().clear();
    faults.lock().unwrap().push("labels-down");
    let (run, item_id) = attempt(&completed(), issue, false).await;
    faults.lock().unwrap().clear();
    sqlx::query("DELETE FROM connections WHERE id = $1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    due(run).await;
    orbit_api::issue_sync::run_due(&app.state).await.unwrap();
    let (_, labels) = sync_of(run).await;
    assert_eq!(
        (&labels["state"], &labels["reason"]),
        (
            &json!("needs_review"),
            &json!("The work source connection was removed.")
        ),
        "{labels}"
    );
    assert_eq!(
        queue_item(change_team, item_id).await["syncState"],
        "needs_review"
    );
    // A held item whose connection is gone: GitHub cannot be read, so nothing is
    // resolved and nothing starts. The view says why.
    let view = recovery(orphan_item).await;
    assert_eq!(view["hold"], "write_unconfirmed");
    for action in [
        "refresh",
        "reconcile",
        "resolve_absence",
        "retry",
        "requeue",
        "run",
    ] {
        assert!(!allowed(&view, action), "{action}: {view}");
    }
    let reason = view["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["action"] == "resolve_absence")
        .unwrap()["detail"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(reason.contains("connection was removed"), "{reason}");
    for kind in ["absence", "reconciled"] {
        let (status, body) = resolve(orphan_item, kind, "the connection is gone").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }
    refused_everywhere(orphan_item, orphan_run).await;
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
            capabilities: operations.iter().map(|op| op.to_string()).collect(),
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
    store
        .create_tool_policy(
            org,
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
