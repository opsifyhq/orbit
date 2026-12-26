//! The HTTP surface itself: public routes, authentication, the docs, the error
//! envelope, paging, request ids and the audit log.
use super::*;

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

/// An event bus that never answers does not keep the readiness probe waiting: the probe
/// gives up after three seconds and takes the pod out of the Service.
#[tokio::test]
async fn readyz_does_not_wait_for_the_event_bus() {
    struct SilentBus(orbit_events::MemoryEventBus);
    #[async_trait::async_trait]
    impl orbit_events::EventBus for SilentBus {
        fn driver(&self) -> &'static str {
            "nats"
        }
        async fn publish(&self, event: orbit_contracts::OrbitEvent) -> Result<(), EventBusError> {
            self.0.publish(event).await
        }
        async fn subscribe(
            &self,
            filter: orbit_contracts::SubjectFilter,
        ) -> Result<orbit_events::EventStream, EventBusError> {
            self.0.subscribe(filter).await
        }
        async fn health(&self) -> Result<(), EventBusError> {
            std::future::pending().await
        }
    }
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut state = app.state.clone();
    state.bus = Arc::new(SilentBus(orbit_events::MemoryEventBus::new(8)));
    let router = build_router(state);
    let answer = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        send(&router, get("/readyz")),
    );
    let (status, body) = answer.await.expect("an answer within two seconds");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ready");
    assert_eq!(body["checks"]["eventBus"], "unavailable");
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

/// A stream does not outlive the access it was opened with.
#[tokio::test]
async fn execution_sse_stream_ends_when_the_reader_loses_access() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, &format!("alice-{}@test.local", Uuid::now_v7())).await;
    let bob = operator(&app, &format!("bob-{}@test.local", Uuid::now_v7())).await;
    let token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let agent = create_demo_agent(&app.store, app.org_id, alice.id).await;
    let execution = seed_execution(&app.store, app.org_id, agent).await;
    let uri = format!("/api/v1/executions/{execution}/events/stream");
    let response = app
        .router
        .clone()
        .oneshot(auth_get(&uri, &token))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    make_private(&app.store, app.org_id, "agents", agent, alice.id).await;
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        response.into_body().collect(),
    )
    .await
    .expect("the stream ends once the agent is private")
    .unwrap()
    .to_bytes();
    assert!(String::from_utf8_lossy(&bytes).contains("event: error"));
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
    // So is an empty connection rename (it was dropped as "no change") and an empty
    // worker token name (it was stored).
    let (status, connection) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({
                "connectorSlug": "telegram",
                "name": format!("named-{}", Uuid::now_v7()),
                "credential": "123456:bot-secret",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{connection}");
    let path = format!("/api/v1/connections/{}", connection["id"].as_str().unwrap());
    let (status, body) = send(&app.router, patch_json(&path, json!({ "name": "  " }))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "name", "{body}");
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/worker-tokens",
            json!({ "name": " ", "harnesses": ["mock"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "name", "{body}");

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
    // A patch without `target` is checked against the stored one: Docker refuses a CPU
    // limit below 0.01, so a docker profile cannot be patched to one.
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/worker-profiles/{profile_id}"),
            json!({ "resources": { "requests": { "cpu": "5m" }, "limits": { "cpu": "5m" } } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("10m"), "{body}");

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

    // By person (a literal part of the address) and by period.
    let soon = (chrono::Utc::now() + chrono::Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    for (query, expected) in [
        ("actor=AUDIT%40test".to_string(), 4),
        ("actor=audit%25test".to_string(), 0),
        (format!("actor=audit%40test&since={soon}"), 0),
        (format!("actor=audit%40test&until={soon}"), 4),
    ] {
        let path = format!("/api/v1/audit-logs?area=team_run&{query}");
        let (status, body) = send(&app.router, get(&path)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["items"].as_array().unwrap().len(), expected, "{path}");
    }

    let (status, body) = send(&app.router, get("/api/v1/audit-logs?area=agent.%25")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}
