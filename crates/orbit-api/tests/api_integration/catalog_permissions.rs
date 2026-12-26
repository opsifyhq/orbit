//! Providers, connections, skills and other catalog resources, and who may see, use
//! and manage them: visibility, roles, tokens, settings and environment mappings.
//!
//!     cargo test -p orbit-api --test api_integration catalog_permissions::

use super::*;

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

/// #707: in allowlist mode a connection or provider is not saved when it would send
/// requests to a host off the list, including the public default a connector or provider
/// uses when a URL is left out. Open mode saves the same documents, as before.
#[tokio::test]
async fn allowlist_mode_refuses_implicit_and_unlisted_endpoints_at_save() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let open = app.router.clone();
    app.state.outbound = orbit_security::OutboundPolicy::new(true, "192.0.2.0/24").allowlist_only();
    app.router = build_router(app.state.clone());
    let paths = |body: &Value| -> Vec<String> {
        let mut paths: Vec<String> = body["error"]["details"]
            .as_array()
            .map(|details| {
                details
                    .iter()
                    .map(|d| d["path"].as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default();
        paths.sort();
        paths
    };
    let connection = |slug: &str, config: Value| json!({ "connectorSlug": slug, "name": format!("{slug}-{}", Uuid::now_v7()), "config": config });

    // Left on their defaults, GitLab and GitHub would go to the public hosts.
    let (status, body) = send(
        &app.router,
        post("/api/v1/connections", connection("gitlab", json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(paths(&body), ["baseUrl", "cloneBaseUrl"]);
    assert!(body.to_string().contains("https://gitlab.com"), "{body}");
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            connection("github", json!({ "baseUrl": "https://192.0.2.10/api/v3" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(paths(&body), ["cloneBaseUrl"]);

    // The Kubernetes connector's in-cluster default is caught too, even for a kubeconfig
    // credential that ignores it: set apiServer or list kubernetes.default.svc.
    let (status, body) = send(
        &app.router,
        post("/api/v1/connections", connection("kubernetes", json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(paths(&body).contains(&"apiServer".to_string()), "{body}");

    // Named, but off the list.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            connection(
                "gitlab",
                json!({ "baseUrl": "https://198.51.100.7/api/v4", "cloneBaseUrl": "https://192.0.2.10" }),
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(paths(&body), ["baseUrl"]);
    assert!(body.to_string().contains("list of allowed hosts"), "{body}");

    // Internal, on a subpath: saved.
    let internal = json!({
        "baseUrl": "https://192.0.2.10/gitlab/api/v4",
        "cloneBaseUrl": "https://192.0.2.10/gitlab"
    });
    let (status, created) = send(
        &app.router,
        post("/api/v1/connections", connection("gitlab", internal)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap();

    // An edit that drops a field falls back to the default again: refused.
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/connections/{id}"),
            json!({ "config": { "baseUrl": "https://192.0.2.10/gitlab/api/v4" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(paths(&body), ["cloneBaseUrl"]);

    // Providers: Anthropic's default endpoint is public; an internal gateway is not; a
    // harness-managed provider names no endpoint ORBIT can see.
    let provider = |kind: &str, config: Value| json!({ "name": format!("{kind}-{}", Uuid::now_v7()), "kind": kind, "config": config });
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/providers",
            provider("anthropic", json!({ "model": "m" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(paths(&body), ["baseUrl"]);
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/providers",
            provider(
                "openai_compatible",
                json!({ "baseUrl": "https://198.51.100.7/v1", "model": "m" }),
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, created) = send(
        &app.router,
        post(
            "/api/v1/providers",
            provider(
                "openai_compatible",
                json!({ "baseUrl": "https://192.0.2.20/v1", "model": "m" }),
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let provider_id = created["id"].as_str().unwrap();
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/providers/{provider_id}"),
            json!({ "config": { "baseUrl": "https://198.51.100.7/v1", "model": "m" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/providers",
            provider("harness_managed", json!({ "harness": "opencode" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Open mode (the connected default) saves the documents refused above.
    let (status, body) = send(
        &open,
        post(
            "/api/v1/connections",
            connection("gitlab", json!({ "baseUrl": "https://gitlab.com/api/v4" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = send(
        &open,
        post("/api/v1/connections", connection("github", json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = send(
        &open,
        post(
            "/api/v1/providers",
            provider("anthropic", json!({ "model": "m" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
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
            None,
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
            None,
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
            None,
            "Alice worker",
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
    let bob_worker = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            "Bob worker",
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
    let alice_trigger = app
        .store
        .create_trigger(
            app.org_id,
            None,
            alice_agent,
            "manual",
            None,
            json!({}),
            true,
        )
        .await
        .unwrap();
    let bob_trigger = app
        .store
        .create_trigger(app.org_id, None, bob_agent, "manual", None, json!({}), true)
        .await
        .unwrap();
    let alice_policy = app
        .store
        .create_tool_policy(
            app.org_id,
            None,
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

/// An app signing in through a local OIDC provider whose `orbit-viewers` group maps to
/// Viewer with role sync on, and an OIDC user who is its only active owner: the user,
/// the suite's own owner (now an admin) and a token whose groups map to Viewer.
async fn sole_oidc_owner(app: &mut TestApp) -> (orbit_store::User, orbit_store::User, String) {
    use_oidc(app, |oidc| {
        oidc.group_roles = vec![("orbit-viewers".into(), UserRole::Viewer)];
        oidc.sync_roles = true;
    })
    .await;
    let subject = format!("owner-{}", Uuid::now_v7().simple());
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            &format!("{subject}@test.local"),
            "OIDC Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE users SET oidc_issuer = $2, oidc_subject = $3 WHERE id = $1")
        .bind(owner.id)
        .bind(OIDC_ISSUER)
        .bind(&subject)
        .execute(app.store.pool())
        .await
        .unwrap();
    // The suite's own owner steps down, so the OIDC user is the only active owner.
    let fixture_owner = app
        .store
        .get_user_by_email(app.org_id, "api@test.local")
        .await
        .unwrap()
        .unwrap();
    app.store
        .set_user_role(app.org_id, fixture_owner.id, UserRole::Admin)
        .await
        .unwrap();
    let token = oidc_token(&subject, &["orbit-viewers"]);
    (owner, fixture_owner, token)
}

/// OIDC role sync goes through the store's owner guard. A login whose groups map to a
/// lower role keeps the last active owner's role and still signs in; once another
/// owner is active, the next login takes the mapped role.
#[tokio::test]
async fn oidc_role_sync_keeps_the_last_active_owner() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let (owner, fixture_owner, token) = sole_oidc_owner(&mut app).await;
    let (status, me) = send(&app.router, auth_get("/api/v1/me", &token)).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    let kept = app.store.get_user(app.org_id, owner.id).await.unwrap();
    assert_eq!(kept.role, "owner");

    app.store
        .set_user_role(app.org_id, fixture_owner.id, UserRole::Owner)
        .await
        .unwrap();
    let (status, me) = send(&app.router, auth_get("/api/v1/me", &token)).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    let synced = app.store.get_user(app.org_id, owner.id).await.unwrap();
    assert_eq!(synced.role, "viewer");
    // Once in the audit log, however many requests follow.
    send(&app.router, auth_get("/api/v1/me", &token)).await;
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 50, None, Some("user.role_changed"))
        .await
        .unwrap();
    let logged: Vec<_> = rows
        .iter()
        .filter(|row| row.target_id == Some(owner.id))
        .map(|row| {
            (
                &row.metadata["source"],
                &row.metadata["previous"],
                &row.metadata["role"],
            )
        })
        .collect();
    assert_eq!(
        logged,
        [(&json!("oidc"), &json!("owner"), &json!("viewer"))]
    );
}

/// Somebody an administrator added gets in while "Create users on first sign-in" is off;
/// anybody else stays out and leaves no user behind.
#[tokio::test]
async fn an_added_person_signs_in_without_auto_provisioning() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    use_oidc(&mut app, |_| {}).await;
    let subject = format!("added-{}", Uuid::now_v7().simple());
    let added = app
        .store
        .ensure_user(
            app.org_id,
            &format!("{subject}@test.local"),
            "Added",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let (status, me) = send(
        &app.router,
        auth_get("/api/v1/me", &oidc_token(&subject, &[])),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{me}");
    let linked = app.store.get_user(app.org_id, added.id).await.unwrap();
    assert_eq!(linked.role, "operator");
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 50, None, Some("user.linked"))
        .await
        .unwrap();
    assert!(rows.iter().any(|row| row.target_id == Some(added.id)));

    let unknown = format!("unknown-{}", Uuid::now_v7().simple());
    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/me", &oidc_token(&unknown, &[])),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(app
        .store
        .get_user_by_email(app.org_id, &format!("{unknown}@test.local"))
        .await
        .unwrap()
        .is_none());
}

/// Every request of an OIDC user runs the role sync. For the last active owner it is
/// settled with a plain read: the request does not wait for the owner rows' locks,
/// which a concurrent owner change holds here.
#[tokio::test]
async fn oidc_requests_of_the_last_owner_take_no_owner_lock() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let (owner, _, token) = sole_oidc_owner(&mut app).await;
    let mut held = app.store.pool().begin().await.unwrap();
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(owner.id)
        .execute(&mut *held)
        .await
        .unwrap();
    let answered = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        send(&app.router, auth_get("/api/v1/me", &token)),
    )
    .await;
    held.rollback().await.unwrap();
    let (status, me) = answered.expect("the request waited for the owner row lock");
    assert_eq!(status, StatusCode::OK, "{me}");
    let kept = app.store.get_user(app.org_id, owner.id).await.unwrap();
    assert_eq!(kept.role, "owner");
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

/// `*` resolves to the owner's whole role when the new token is used. A token that holds
/// only part of that role cannot mint one: the new token would hold more than the caller.
#[tokio::test]
async fn a_narrow_token_cannot_mint_a_wildcard_token() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let narrow = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "narrow",
        &["settings:write"],
    )
    .await;
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/api-tokens",
            &narrow,
            json!({ "name": "escalate", "scopes": ["*"] }),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    assert_eq!(body["error"]["details"][0]["path"], "scopes", "{body}");
    assert!(body.get("token").is_none(), "{body}");

    // A token that holds the owner's whole role may still ask for `*`.
    let whole = token_with_scopes(&app.store, app.org_id, owner.id, "whole", &["*"]).await;
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/api-tokens",
            &whole,
            json!({ "name": "wildcard", "scopes": ["*"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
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
    // Seeded, never picked up: it is queued, not running.
    assert_eq!(summary["queuedExecutions"], 1);
    assert_eq!(summary["runningExecutions"], 0);
    assert_eq!(summary["pendingApprovals"], 1);
    assert_eq!(usage_total(&body), 1);
    let counters = json!({
        "queuedExecutions": 1, "runningExecutions": 0, "waitingExecutions": 0,
        "pendingApprovals": 1, "pendingChanges": 0,
    });
    let uri = "/api/v1/dashboard/counters";
    let (status, body) = send(&app.router, auth_get(uri, &viewer_token)).await;
    assert_eq!((status, body), (StatusCode::OK, counters));
    let (_, body) = send(&app.router, auth_get(uri, "test-token")).await;
    assert_eq!(body["queuedExecutions"], 2, "{body}");
    assert_eq!(body["pendingApprovals"], 2, "{body}");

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
    // Queued runs finish no setup step.
    assert_eq!(summary["realRunDone"], false);
    assert_eq!(summary["simulatedRunDone"], false);

    // A real run of a team the viewer is outside of does not count for them; a simulated
    // one of their own is not a real one.
    for (id, harness) in [(exec_x, "mock"), (exec_y, "opencode")] {
        sqlx::query("UPDATE executions SET status = 'succeeded', harness_kind = $2 WHERE id = $1")
            .bind(id)
            .bind(harness)
            .execute(app.store.pool())
            .await
            .unwrap();
    }
    for (token, real) in [(viewer_token.as_str(), false), ("test-token", true)] {
        let (_, body) = send(&app.router, auth_get("/api/v1/dashboard/summary", token)).await;
        assert_eq!(body["summary"]["realRunDone"], real);
        assert_eq!(body["summary"]["simulatedRunDone"], true);
    }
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

/// #707: a provider saved before allowlist mode was switched on is refused when a run's
/// model is resolved, since the harness, not ORBIT, makes the model calls.
#[tokio::test]
async fn allowlist_mode_refuses_a_stored_provider_endpoint_before_the_run() {
    let Some(mut f) = provider_fixture().await else {
        return;
    };
    let issued = orbit_security::issue_worker_token();
    let token = f
        .app
        .store
        .create_worker_token(
            f.app.org_id,
            None,
            "allowlist",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let definition: orbit_domain::AgentDefinition =
        serde_json::from_value(provider_definition("platform", &f.provider_name)).unwrap();
    let (agent, _) = f
        .app
        .store
        .create_agent(f.app.org_id, Some(f.owner.id), &definition)
        .await
        .unwrap();
    let context = |id: Uuid| format!("/api/v1/worker/executions/{id}/context");

    // The fixture's endpoint (127.0.0.1) is not on the list.
    f.app.state.outbound =
        orbit_security::OutboundPolicy::new(true, "192.0.2.0/24").allowlist_only();
    f.app.router = build_router(f.app.state.clone());
    let refused = queued_execution(&f, agent.id, Some(f.owner.id), json!({}), token.id).await;
    let (status, body) = send(
        &f.app.router,
        worker_request("GET", &context(refused), &issued.token, None),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.to_string().contains("endpoint refused (not_listed)"),
        "{body}"
    );
    assert!(!body.to_string().contains("sk-victim-secret"));

    // Listed: the run gets its model as before.
    f.app.state.outbound = orbit_security::OutboundPolicy::new(true, "127.0.0.1").allowlist_only();
    f.app.router = build_router(f.app.state.clone());
    let allowed = queued_execution(&f, agent.id, Some(f.owner.id), json!({}), token.id).await;
    let (status, body) = send(
        &f.app.router,
        worker_request("GET", &context(allowed), &issued.token, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["model"]["endpoint"]["baseUrl"], "http://127.0.0.1:9/v1",
        "{body}"
    );
}

#[tokio::test]
async fn oidc_settings_update_preserves_absent_fields() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = OIDC_SETTING.lock().await;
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
            None,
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
            None,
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

/// #1024: attaching a connection or an environment mapping to an Agent Team takes use
/// access, as a run with it does. View access was enough, so a team viewer could attach
/// what somebody with more access then ran. What the team already has stays.
#[tokio::test]
async fn attaching_to_a_team_requires_use_not_just_view() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, "attach-alice@test.local").await;
    app.store
        .create_custom_role(
            app.org_id,
            "Team editor",
            &[
                "agents:read".into(),
                "connections:read".into(),
                "settings:read".into(),
                "settings:write".into(),
            ],
        )
        .await
        .unwrap();
    let viola = app
        .store
        .ensure_user(
            app.org_id,
            "attach-viola@test.local",
            "Viola",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, viola.id, "Team editor")
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, viola.id, "viola").await;
    let team = access_team(&app, "attach-team").await;
    app.store
        .upsert_team_member(team, viola.id, "viewer")
        .await
        .unwrap();

    let agent = bound_agent(&app, alice.id, None, None).await;
    let connection = webhook_connection(&app, "Attach hook", alice.id).await;
    let hidden = webhook_connection(&app, "Attach hidden hook", alice.id).await;
    let mapping = app
        .store
        .create_env_mapping(app.org_id, Some(alice.id), "Attach env", "", &json!([]))
        .await
        .unwrap()
        .id;
    for (table, id) in [
        ("agents", agent),
        ("connections", connection),
        ("env_mappings", mapping),
    ] {
        app.store
            .set_resource_visibility(app.org_id, table, id, "team", Some(team))
            .await
            .unwrap();
    }

    let body = |extra: Value| {
        let mut body = json!({ "name": "Attach team", "steps": [{ "agentId": agent }] });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };
    for (field, id, message) in [
        (
            "connectionIds",
            connection,
            "you cannot use connection 'Attach hook'".to_string(),
        ),
        (
            "envMappingIds",
            mapping,
            "you cannot use environment mapping 'Attach env'".to_string(),
        ),
        // One the caller cannot see still reads like a missing one.
        (
            "connectionIds",
            hidden,
            format!("unknown connection '{hidden}'"),
        ),
    ] {
        let (status, answer) = send(
            &app.router,
            auth_post("/api/v1/agent-teams", &token, body(json!({ field: [id] }))),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{field}: {answer}"
        );
        assert_eq!(answer["error"]["details"][0]["path"], field, "{answer}");
        assert_eq!(answer["error"]["details"][0]["message"], message);
    }

    // Without them the viewer may save the team, and so with what it already has.
    let (status, answer) = send(
        &app.router,
        auth_post("/api/v1/agent-teams", &token, body(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let id: Uuid = answer["id"].as_str().unwrap().parse().unwrap();
    let mut definition = app
        .store
        .get_agent_team(app.org_id, id)
        .await
        .unwrap()
        .definition;
    definition["connectionIds"] = json!([connection]);
    definition["envMappingIds"] = json!([mapping]);
    sqlx::query("UPDATE agent_teams SET definition = $1 WHERE id = $2")
        .bind(&definition)
        .bind(id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let path = format!("/api/v1/agent-teams/{id}");
    let (status, answer) = send(
        &app.router,
        auth_patch(&path, &token, json!({ "description": "edited" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["definition"]["connectionIds"], json!([connection]));
    assert_eq!(answer["definition"]["envMappingIds"], json!([mapping]));

    // Taken off, it is a new attachment again.
    let (status, _) = send(
        &app.router,
        auth_patch(&path, &token, json!({ "connectionIds": [] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, answer) = send(
        &app.router,
        auth_patch(&path, &token, json!({ "connectionIds": [connection] })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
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
            None,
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
            None,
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

#[tokio::test]
async fn settings_updates_are_validated_enveloped_and_audited() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = OIDC_SETTING.lock().await;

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
        // The default. The setting is one for the whole platform and the tests of
        // this suite share a database: another value here is read by tests that
        // rely on the default, in this run and in the next one on the same database.
        put("/api/v1/settings/access", json!({"teamIsolation": true})),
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
        ("settings.access.update", "after", json!(true)),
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
        if action == "settings.oidc.update" {
            // The claims, scopes and redirect are summarised too; mappings by count. The
            // setting is platform-wide and other tests change it, so only the fields this
            // request set have known values.
            for key in ["emailClaim", "scopes", "redirectUri"] {
                assert!(after[key].is_string(), "{key}: {after}");
            }
            assert_eq!(after["groupRoles"], 1, "{after}");
            assert!(after["teamGroups"].is_u64(), "{after}");
        }
    }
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
            None,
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
    // A probe that would send the stored credential upstream is audited, by name.
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("provider.tested"))
        .await
        .unwrap();
    let row = rows
        .iter()
        .find(|row| row.target_id == Some(provider.id))
        .expect("the probe is audited");
    assert_eq!(row.metadata["name"], "Metadata probe", "{}", row.metadata);
    assert_eq!(row.metadata["ok"], false, "{}", row.metadata);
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

    // The agent tells each caller whether they may manage it, so the interface can hide
    // what the next request would refuse (#950 U7).
    for (token, expected) in [(&lead_token, true), (&member_token, false)] {
        let (status, body) = send(
            &app.router,
            auth_get(&format!("/api/v1/agents/{a1}"), token),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["canManage"], expected, "{body}");
    }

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
    // A permanent delete names what it removed.
    assert_eq!(rows[0].metadata["deletedIds"], json!([archived]));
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
    let tested = |id: String| {
        let store = app.store.clone();
        let org_id = app.org_id;
        async move {
            let (rows, _) = store
                .list_audit_logs(org_id, 50, None, Some("connection.tested"))
                .await
                .unwrap();
            rows.into_iter()
                .filter(|row| row.target_id.map(|id| id.to_string()) == Some(id.clone()))
                .collect::<Vec<_>>()
        }
    };
    let audited = tested(mock_id.clone()).await;
    assert_eq!(audited.len(), 1, "a test that ran is audited");
    assert_eq!(
        audited[0].metadata["name"], "mock test",
        "{}",
        audited[0].metadata
    );
    assert_eq!(audited[0].metadata["ok"], true);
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
    assert_eq!(status_of(telegram_id.clone()).await, before);
    // Nothing was sent, so nothing is audited.
    assert!(tested(telegram_id).await.is_empty());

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

/// The broker reads a limit that is not a list of entries as "no limit", so such a value
/// must be refused, not stored.
#[tokio::test]
async fn connection_limits_are_lists_of_entries_on_create_and_update() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let connection = |slug: &str, config: Value| {
        post(
            "/api/v1/connections",
            json!({ "connectorSlug": slug, "name": format!("Limits {}", Uuid::now_v7()), "config": config }),
        )
    };
    let refused = |body: &Value, field: &str| {
        body["error"]["details"]
            .as_array()
            .is_some_and(|details| details.iter().any(|detail| detail["path"] == field))
    };

    for (slug, field, value) in [
        ("github", "allowedRepositories", json!("example/docs")),
        ("github", "allowedRepositories", json!([""])),
        ("github", "allowedRepositories", json!([7])),
        ("github", "allowedRepositories", json!(["example"])),
        (
            "github",
            "allowedRepositories",
            json!(["example/docs/more"]),
        ),
        (
            "github",
            "allowedRepositories",
            json!(["example/docs", "https://github.com/example/app"]),
        ),
        ("gitlab", "allowedProjects", json!("group/project")),
        ("gitlab", "allowedGroups", json!([" "])),
        ("exchange", "allowedFolders", json!("inbox")),
        ("exchange", "allowedRecipients", json!("*@customer.test")),
        ("s3", "allowedBuckets", json!("reports")),
        ("kubernetes", "allowedResources", json!("pods")),
    ] {
        let (status, body) = send(&app.router, connection(slug, json!({ field: value }))).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{field} {value}: {body}"
        );
        assert!(refused(&body, field), "{field} {value}: {body}");
    }

    // No limit, an empty one and well-formed ones are still accepted as before.
    for (slug, config) in [
        ("github", json!({})),
        ("github", json!({ "allowedRepositories": null })),
        ("github", json!({ "allowedRepositories": [] })),
        (
            "gitlab",
            json!({
                "baseUrl": "https://gitlab.com/api/v4",
                "allowedProjects": ["group/sub/project", "42"],
            }),
        ),
        (
            "s3",
            json!({ "endpoint": "https://example.com", "allowedBuckets": ["*"] }),
        ),
    ] {
        let (status, body) = send(&app.router, connection(slug, config.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{config}: {body}");
    }

    let (status, created) = send(
        &app.router,
        connection("github", json!({ "allowedRepositories": ["example/docs"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let uri = format!("/api/v1/connections/{}", created["id"].as_str().unwrap());
    let (status, body) = send(
        &app.router,
        patch_json(
            &uri,
            json!({ "config": { "allowedRepositories": "example/other" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(refused(&body, "allowedRepositories"), "{body}");
    let id = created["id"].as_str().unwrap().parse().unwrap();
    let stored = app.store.get_connection(app.org_id, id).await.unwrap();
    assert_eq!(
        stored.config["allowedRepositories"],
        json!(["example/docs"])
    );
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
            None,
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
    let _serial = OIDC_SETTING.lock().await;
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

    // Mallory is not in Team A: to her it does not exist, as in the team list.
    let team_path = format!("/api/v1/teams/{}", fx.team_a);
    let rename = || {
        auth_patch(
            &team_path,
            m,
            json!({ "name": "Taken", "slug": format!("taken-{}", Uuid::now_v7()) }),
        )
    };
    let delete = || {
        Request::builder()
            .method("DELETE")
            .uri(&team_path)
            .header("authorization", format!("Bearer {m}"))
            .body(Body::empty())
            .unwrap()
    };
    let (status, body) = send(&app.router, rename()).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    let (status, body) = send(&app.router, delete()).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");

    // As a member who is not a lead she still cannot rename or delete it.
    app.store
        .upsert_team_member(fx.team_a, fx.mallory.id, "member")
        .await
        .unwrap();
    let (status, body) = send(&app.router, rename()).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = send(&app.router, delete()).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");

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
            None,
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
    let other = owner_user(&app).await;
    let hidden_agent = create_demo_agent(&app.store, app.org_id, other.id).await;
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
            None,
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
    let mut everyone = create(None, None);
    everyone["agentIds"] = json!([]);
    for target in [create(Some(team_agent), None), everyone] {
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
            true,
        )
        .await
        .unwrap();
    let find = |list: &Value| {
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["id"] == json!(linked.0.id))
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

/// A team names its environment mappings in JSON and a worker profile links them through
/// a table that cascades, so a delete must refuse while either still attaches the mapping.
#[tokio::test]
async fn in_use_env_mappings_refuse_delete() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let suffix = Uuid::now_v7().simple().to_string();
    let (status, mapping) = send(
        &app.router,
        post(
            "/api/v1/env-mappings",
            json!({ "name": format!("attached-{suffix}"),
                    "mappings": [{ "envVar": "GREETING", "value": "hello" }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{mapping}");
    let mapping_id: Uuid = mapping["id"].as_str().unwrap().parse().unwrap();
    let team_name = format!("Uses mapping {suffix}");
    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": team_name, "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }],
                    "envMappingIds": [mapping_id] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team_id = team["id"].as_str().unwrap().to_string();
    let profile_name = format!("Mapping worker {suffix}");
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            &profile_name,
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
        .set_worker_profile_env_mappings(app.org_id, profile.id, &[mapping_id])
        .await
        .unwrap();

    let path = format!("/api/v1/env-mappings/{mapping_id}");
    let (status, body) = send(&app.router, delete_req(&path)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    assert_eq!(
        used_by(&body),
        [
            format!("agent team {team_name}"),
            format!("worker setup {profile_name}")
        ]
    );
    let attached = app
        .store
        .list_worker_profile_env_mappings(profile.id)
        .await
        .unwrap();
    assert_eq!(
        attached.len(),
        1,
        "the refused delete keeps the profile link"
    );

    // Once both let go of it, the delete goes through.
    let (status, _) = send(
        &app.router,
        delete_req(&format!("/api/v1/agent-teams/{team_id}")),
    )
    .await;
    assert!(status.is_success(), "{status}");
    app.store
        .set_worker_profile_env_mappings(app.org_id, profile.id, &[])
        .await
        .unwrap();
    let (status, body) = send(&app.router, delete_req(&path)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

/// ADR 0011: a lead of the owning access team sees its private resources. With team
/// isolation off, `can_view` (every GET by id) let the lead see them while every list
/// hid them. Lists and GETs now agree for a lead, a member and someone outside the team,
/// with isolation off and on, also for what takes its visibility from such a resource:
/// a worker profile's launches and an agent's change proposals, listed and counted. The
/// scope is built directly: isolation is an installation setting, and flipping it would
/// race other tests.
#[tokio::test]
async fn lists_and_gets_agree_on_a_leads_private_team_resources() {
    use orbit_api::access::AccessScope;
    let Some(app) = test_app(true).await else {
        return;
    };
    let suffix = Uuid::now_v7().simple().to_string();
    let owner = operator(&app, &format!("lead-owner-{suffix}@test.local")).await;
    let lead = operator(&app, &format!("lead-{suffix}@test.local")).await;
    let member = operator(&app, &format!("lead-member-{suffix}@test.local")).await;
    let outsider = operator(&app, &format!("lead-outsider-{suffix}@test.local")).await;
    let team = app
        .store
        .create_access_team(app.org_id, "Leads", &format!("leads-{suffix}"), None)
        .await
        .unwrap();
    for (user, role) in [(&lead, "lead"), (&member, "member")] {
        app.store
            .upsert_team_member(team.id, user.id, role)
            .await
            .unwrap();
    }
    let agent = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let skill = app
        .store
        .create_skill(
            app.org_id,
            &format!("lead-skill-{suffix}"),
            "Lead skill",
            "",
            "# skill",
            &json!({}),
        )
        .await
        .unwrap()
        .id;
    let mapping = app
        .store
        .create_env_mapping(
            app.org_id,
            None,
            &format!("lead-map-{suffix}"),
            "",
            &json!([]),
        )
        .await
        .unwrap()
        .id;
    let agent_team = app
        .store
        .create_agent_team(
            app.org_id,
            &format!("Lead team {suffix}"),
            "",
            &json!({}),
            Some(owner.id),
        )
        .await
        .unwrap()
        .id;
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
            &format!("lead-provider-{suffix}"),
            "openai_compatible",
            &json!({ "baseUrl": "http://localhost:9999/v1", "model": "m" }),
            None,
            true,
        )
        .await
        .unwrap()
        .id;
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            &format!("lead-profile-{suffix}"),
            "mock",
            "local",
            "process",
            "orbit-worker",
            "dev",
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
        .unwrap()
        .id;
    let resources = [
        ("agents", agent),
        ("skills", skill),
        ("env_mappings", mapping),
        ("agent_teams", agent_team),
        ("providers", provider),
        ("worker_profiles", profile),
    ];
    // A launch is as visible as its profile.
    let launch = app
        .store
        .create_worker_launch(
            app.org_id,
            profile,
            "lead-launch",
            "local",
            "orbit-worker:test",
            None,
            None,
            false,
        )
        .await
        .unwrap()
        .id;
    for (table, id) in resources {
        app.store
            .set_resource_visibility(app.org_id, table, id, "private", Some(team.id))
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {table} SET owner_user_id = $2 WHERE id = $1"
        )))
        .bind(id)
        .bind(owner.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    }
    // A pending change proposal on the agent and one on the skill: the proposal list
    // and the pending count follow the resource's visibility.
    let proposed = json!({});
    let mut proposals = Vec::new();
    for (resource_type, id) in [("agent", agent), ("skill", skill)] {
        let proposal = app
            .store
            .create_change_proposal(&orbit_store::changes::NewChangeProposal {
                org_id: app.org_id,
                resource_type,
                resource_id: id,
                base_version: 1,
                proposed: &proposed,
                reason: "",
                kind: "edit",
                restore_from: None,
                author_type: "user",
                author_user_id: Some(owner.id),
                author_email: None,
                author_token_id: None,
                client: None,
            })
            .await
            .unwrap();
        proposals.push(proposal.id);
    }

    for isolation in [false, true] {
        for (user, role) in [
            (&lead, Some("lead")),
            (&member, Some("member")),
            (&outsider, None),
        ] {
            let scope = AccessScope {
                user_id: user.id,
                role: UserRole::Operator,
                teams: role
                    .map(|role| [(team.id, role.to_string())].into_iter().collect())
                    .unwrap_or_default(),
                team_isolation: isolation,
            };
            let access = scope.store_access();
            let store = &app.store;
            let org = app.org_id;
            let listed: Vec<Uuid> = [
                store
                    .list_agents(org, 500, None, &Default::default(), Some(&access))
                    .await
                    .unwrap()
                    .0
                    .into_iter()
                    .map(|row| row.agent.id)
                    .collect::<Vec<_>>(),
                store
                    .list_skills(org, Some(&access))
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|row| row.id)
                    .collect(),
                store
                    .list_env_mappings(org, Some(&access))
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|row| row.id)
                    .collect(),
                store
                    .list_agent_teams(org, Some(&access))
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|row| row.id)
                    .collect(),
                store
                    .list_providers(org, Some(&access))
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|row| row.id)
                    .collect(),
                store
                    .list_worker_profiles(org, Some(&access))
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|row| row.id)
                    .collect(),
            ]
            .concat();
            let (launches, launch_total) = store
                .list_visible_worker_launches(org, Some(&access), true, 500, 0)
                .await
                .unwrap();
            for (table, id) in resources {
                let (owner_user, owner_team, visibility): (Option<Uuid>, Option<Uuid>, String) =
                    sqlx::query_as(sqlx::AssertSqlSafe(format!(
                        "SELECT owner_user_id, owner_team_id, visibility FROM {table} WHERE id = $1"
                    )))
                    .bind(id)
                    .fetch_one(store.pool())
                    .await
                    .unwrap();
                let viewable = scope.can_view(owner_user, owner_team, &visibility);
                assert_eq!(
                    listed.contains(&id),
                    viewable,
                    "{table} for {role:?}, isolation {isolation}"
                );
                // The lead and, with isolation on, every member of the team see it.
                let expected = role == Some("lead") || (isolation && role.is_some());
                assert_eq!(
                    viewable, expected,
                    "{table} for {role:?}, isolation {isolation}"
                );
                let dependants = match table {
                    "worker_profiles" => vec![(
                        "worker launches",
                        launches.iter().any(|row| row.id == launch),
                        launch_total,
                    )],
                    _ => Vec::new(),
                };
                for (what, listed, total) in dependants {
                    assert_eq!(
                        listed, viewable,
                        "{what} for {role:?}, isolation {isolation}"
                    );
                    assert_eq!(
                        total,
                        i64::from(viewable),
                        "{what} counted for {role:?}, isolation {isolation}"
                    );
                }
            }
            let expected = role == Some("lead") || (isolation && role.is_some());
            let (listed, _, _) = store
                .list_change_proposals(org, &Default::default(), None, 500, Some(&access))
                .await
                .unwrap();
            let listed: Vec<Uuid> = listed.into_iter().map(|row| row.id).collect();
            for proposal in &proposals {
                assert_eq!(
                    listed.contains(proposal),
                    expected,
                    "proposal for {role:?}, isolation {isolation}"
                );
            }
            let pending = store
                .count_pending_change_proposals(org, Some(&access))
                .await
                .unwrap();
            assert_eq!(
                pending,
                if expected { 2 } else { 0 },
                "pending for {role:?}, isolation {isolation}"
            );
        }
    }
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
    // A responsibility of Bob's acts through it. Responsibilities have no sharing of
    // their own: with team isolation off everyone who may read agents sees them.
    let duty_spec = json!({
        "contract": 1,
        "actor": { "kind": "agent", "id": shared_agent },
        "connections": [connection_id],
        "occurs": { "by": "cadence", "cron": "0 * * * *", "timezone": null },
        "note": "watch it",
    });
    app.store
        .create_responsibility(
            app.org_id,
            Some(bob.id),
            &orbit_store::responsibilities::NewResponsibilityVersion {
                name: "Bob duty",
                owner_user_id: bob.id,
                agent_id: Some(shared_agent),
                agent_team_id: None,
                cadence: Some(("0 * * * *", None)),
                spec: &duty_spec,
                digest: "digest-1",
            },
        )
        .await
        .unwrap();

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
    assert_eq!(
        kinds,
        vec!["agent", "agent", "environment", "responsibility"]
    );
    assert_eq!(row["hidden"], 0);

    // The delete check refuses on the same four.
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
    assert!(!row.to_string().contains(&private_agent.to_string()));
    // Bob's responsibility follows the responsibility read rule: named with team
    // isolation off, counted with it on (the default). Tests only ever turn isolation
    // on, so off after the request means it was off during it.
    let isolation = app
        .store
        .get_platform_setting("team_isolation")
        .await
        .unwrap()
        .is_none_or(|value| value["enabled"] != false);
    let duty_named = row.to_string().contains("Bob duty");
    if !isolation {
        assert!(duty_named, "{row}");
    }
    assert_eq!(row["hidden"], if duty_named { 1 } else { 2 }, "{row}");

    // A responsibility is read with `agents:read`: its owner sees it named with a role
    // that may read connections and agents but not harnesses, whatever the isolation.
    let role = format!("Duty reader {}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &["connections:read".into(), "agents:read".into()],
        )
        .await
        .unwrap();
    let carol = app
        .store
        .ensure_user(
            app.org_id,
            "carol-usage@test.local",
            "Carol",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, carol.id, &role)
        .await
        .unwrap();
    app.store
        .upsert_team_member(owner_team, carol.id, "member")
        .await
        .unwrap();
    app.store
        .create_responsibility(
            app.org_id,
            Some(carol.id),
            &orbit_store::responsibilities::NewResponsibilityVersion {
                name: "Carol duty",
                owner_user_id: carol.id,
                agent_id: Some(shared_agent),
                agent_team_id: None,
                cadence: Some(("0 * * * *", None)),
                spec: &duty_spec,
                digest: "digest-1",
            },
        )
        .await
        .unwrap();
    let carol_token = token_for(&app.store, app.org_id, carol.id, "carol-usage").await;
    let (status, usage) = send(
        &app.router,
        auth_get("/api/v1/connections/usage", &carol_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    let row = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["connectionId"] == connection_id.as_str())
        .unwrap_or_else(|| panic!("{usage}"));
    assert!(row.to_string().contains("Carol duty"), "{row}");

    // A failed test keeps its reason; a passing one clears it.
    let connection_uuid: Uuid = connection_id.parse().unwrap();
    let stored = app
        .store
        .get_connection(app.org_id, connection_uuid)
        .await
        .unwrap();
    app.store
        .set_connection_check(&stored, false, "401 Unauthorized")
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
            None,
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

/// A disabled provider hands out no credential, whichever model management names it: a
/// harness-managed agent that names an API provider used to get its key while the same
/// provider was refused under platform management.
#[tokio::test]
async fn a_disabled_provider_hands_no_credential_to_a_harness_managed_run() {
    let Some(f) = provider_fixture().await else {
        return;
    };
    sqlx::query("UPDATE providers SET enabled = false WHERE org_id = $1 AND name = $2")
        .bind(f.app.org_id)
        .bind(&f.provider_name)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    let token = f
        .app
        .store
        .create_worker_token(
            f.app.org_id,
            None,
            "disabled",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let definition: orbit_domain::AgentDefinition =
        serde_json::from_value(provider_definition("harness", &f.provider_name)).unwrap();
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
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    assert!(body.to_string().contains("is disabled"), "{body}");
    assert!(!body.to_string().contains("sk-victim-secret"), "{body}");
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
            None,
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
    // Whoever may read the members gets the names of their teams.
    let owner = app
        .store
        .get_user_by_email(app.org_id, "api@test.local")
        .await
        .unwrap()
        .unwrap();
    let reader = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "members",
        &["members:read"],
    )
    .await;
    let (status, body) = send(&app.router, auth_get("/api/v1/teams", &reader)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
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
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/users",
            owner,
            json!({ "email": "role@example.test", "role": "nobody" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "role");

    // A custom role without a licence, or one that is gone, keeps nobody signed in.
    let role = format!("Gone {}", Uuid::now_v7());
    let stored = app
        .store
        .create_custom_role(app.org_id, &role, &["agents:read".to_string()])
        .await
        .unwrap();
    for name in ["licence", "deleted"] {
        let person = operator(&app, &format!("{name}-{}@test.local", Uuid::now_v7())).await;
        app.store
            .set_user_role_name(app.org_id, person.id, &role)
            .await
            .unwrap();
        if name == "deleted" {
            sqlx::query("DELETE FROM custom_roles WHERE id = $1")
                .bind(stored.id)
                .execute(app.store.pool())
                .await
                .unwrap();
        }
        let path = format!("/api/v1/users/{}/deactivate", person.id);
        let (status, body) = send(&app.router, auth_post(&path, owner, json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert_eq!(body["status"], "disabled");
    }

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

fn put_json(path: &str, token: &str, body: &Value) -> Request<Body> {
    Request::builder()
        .method("PUT")
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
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

fn anon_put(path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("PUT")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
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

/// A rotated credential is written under a new reference and swapped in only when the
/// update succeeds. A refused update (here a name conflict) keeps the old key working
/// and leaves no orphaned secret behind.
#[tokio::test]
async fn a_refused_update_neither_rotates_nor_leaks_a_credential() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let pool = raw_pool().await;
    let secrets = |pool: sqlx::PgPool, org_id: Uuid| async move {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM secrets WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let suffix = Uuid::now_v7().simple().to_string();
    let mut ids = Vec::new();
    for name in ["first", "second"] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/providers",
                json!({
                    "name": format!("{name}-{suffix}"),
                    "kind": "openai_compatible",
                    "config": { "baseUrl": "http://localhost:9999/v1", "model": "qwen" },
                    "credential": format!("sk-{name}-original"),
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        ids.push(Uuid::parse_str(body["id"].as_str().unwrap()).unwrap());
    }
    let before = app.store.get_provider(app.org_id, ids[0]).await.unwrap();
    let old_ref = before.secret_ref.clone().unwrap();
    let count = secrets(pool.clone(), app.org_id).await;
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/providers/{}", ids[0]),
            json!({ "name": format!("second-{suffix}"), "credential": "sk-first-rotated" }),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    let value = app
        .store
        .get_secret_value_for_org(app.org_id, &old_ref)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value.expose(), "sk-first-original");
    assert_eq!(secrets(pool.clone(), app.org_id).await, count);

    // A successful rotation swaps the reference and removes the old secret.
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/providers/{}", ids[0]),
            json!({ "credential": "sk-first-rotated" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let after = app.store.get_provider(app.org_id, ids[0]).await.unwrap();
    let new_ref = after.secret_ref.unwrap();
    assert_eq!(
        app.store
            .get_secret_value_for_org(app.org_id, &new_ref)
            .await
            .unwrap()
            .unwrap()
            .expose(),
        "sk-first-rotated"
    );
    if new_ref != old_ref {
        assert!(app
            .store
            .get_secret_value_for_org(app.org_id, &old_ref)
            .await
            .unwrap()
            .is_none());
    }
    assert_eq!(secrets(pool.clone(), app.org_id).await, count);

    // The same for a connection.
    let mut connections = Vec::new();
    for name in ["first", "second"] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/connections",
                json!({
                    "connectorSlug": "telegram",
                    "name": format!("bot-{name}-{suffix}"),
                    "credential": format!("123456:{name}"),
                    "scopes": ["messages.list"],
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        connections.push(body["id"].as_str().unwrap().to_string());
    }
    let count = secrets(pool.clone(), app.org_id).await;
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/connections/{}", connections[0]),
            json!({ "name": format!("bot-second-{suffix}"), "credential": "123456:rotated" }),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    assert_eq!(secrets(pool.clone(), app.org_id).await, count);
}

/// The Exchange `ewsUrl` and the S3 `endpoint` are endpoints the credential is sent to,
/// like `baseUrl`: they are checked against the outbound policy when saved, and a stored
/// credential does not follow an edited one (#321).
#[tokio::test]
async fn exchange_and_s3_endpoints_follow_the_connection_url_rules() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    app.state.outbound = orbit_security::OutboundPolicy::new(true, "192.0.2.0/24").allowlist_only();
    app.router = build_router(app.state.clone());
    let paths = |body: &Value| -> Vec<String> {
        body["error"]["details"]
            .as_array()
            .map(|details| {
                details
                    .iter()
                    .map(|d| d["path"].as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let connection = |slug: &str, config: Value| {
        json!({
            "connectorSlug": slug,
            "name": format!("{slug}-{}", Uuid::now_v7()),
            "config": config,
            "credential": "service-account:secret",
        })
    };

    // Off the list: refused on save.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            connection(
                "exchange",
                json!({ "ewsUrl": "https://198.51.100.7/EWS/Exchange.asmx", "mailbox": "ops@example.test" }),
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(paths(&body), ["ewsUrl"], "{body}");
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/connections",
            connection(
                "s3",
                json!({ "provider": "rustfs", "endpoint": "https://198.51.100.8:9000" }),
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(paths(&body), ["endpoint"], "{body}");

    // On the list, but with a path that the requests would drop.
    let config = json!({ "provider": "rustfs", "endpoint": "https://192.0.2.30:9000/s3" });
    let (status, body) = send(
        &app.router,
        post("/api/v1/connections", connection("s3", config)),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(paths(&body), ["endpoint"], "{body}");

    // On the list: saved. Moving the endpoint without the credential is refused.
    for (slug, config, field, moved) in [
        (
            "exchange",
            json!({ "ewsUrl": "https://192.0.2.20/EWS/Exchange.asmx", "mailbox": "ops@example.test" }),
            "ewsUrl",
            "https://192.0.2.21/EWS/Exchange.asmx",
        ),
        (
            "s3",
            json!({ "provider": "rustfs", "endpoint": "https://192.0.2.30:9000" }),
            "endpoint",
            "https://192.0.2.31:9000",
        ),
    ] {
        let (status, created) = send(
            &app.router,
            post("/api/v1/connections", connection(slug, config.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let path = format!("/api/v1/connections/{}", created["id"].as_str().unwrap());
        let mut edited = config.clone();
        edited[field] = json!(moved);
        let (status, body) = send(
            &app.router,
            patch_json(&path, json!({ "config": edited.clone() })),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{slug}: {body}");
        assert_eq!(paths(&body), ["credential"], "{slug}: {body}");
        assert!(body.to_string().contains(field), "{slug}: {body}");
        let (status, body) = send(
            &app.router,
            patch_json(
                &path,
                json!({ "config": edited, "credential": "service-account:rotated" }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{slug}: {body}");
    }
}

/// A skill PATCH applies the name rule of create: a blank name or one longer than the
/// limit is refused, not stored.
#[tokio::test]
async fn skill_updates_apply_the_name_rule_of_create() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let slug = format!("named-{}", Uuid::now_v7().simple());
    let (status, skill) = send(
        &app.router,
        post(
            "/api/v1/skills",
            json!({ "name": "Named skill", "slug": slug, "content": "named", "files": {} }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{skill}");
    let path = format!("/api/v1/skills/{}", skill["id"].as_str().unwrap());
    for name in [
        String::new(),
        "   ".to_string(),
        "x".repeat(orbit_domain::MAX_NAME_CHARS + 1),
    ] {
        let (status, body) = send(&app.router, patch_json(&path, json!({ "name": name }))).await;
        assert_envelope(
            status,
            &body,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
        );
        assert_eq!(body["error"]["details"][0]["path"], "name", "{body}");
    }
    let (status, stored) = send(&app.router, get(&path)).await;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["name"], "Named skill");
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({ "name": "  Renamed skill  " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "Renamed skill");
}

/// Rotating a connection's or provider's credential writes a new secret and removes the
/// old one. Environment mappings and worker profile mappings that alias the old secret
/// follow it to the new one instead of failing with "its secret no longer exists".
#[tokio::test]
async fn rotating_a_credential_keeps_the_mappings_that_alias_it() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let suffix = Uuid::now_v7().simple().to_string();
    let (status, connection) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({
                "connectorSlug": "telegram",
                "name": format!("aliased-bot-{suffix}"),
                "credential": "123456:first",
                "scopes": ["messages.list"],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{connection}");
    let connection_id = Uuid::parse_str(connection["id"].as_str().unwrap()).unwrap();
    let (status, provider) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({
                "name": format!("aliased-gateway-{suffix}"),
                "kind": "openai_compatible",
                "config": { "baseUrl": "http://localhost:9999/v1", "model": "qwen" },
                "credential": "sk-first",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{provider}");
    let provider_id = Uuid::parse_str(provider["id"].as_str().unwrap()).unwrap();
    let old_connection_ref = app
        .store
        .get_connection(app.org_id, connection_id)
        .await
        .unwrap()
        .credential_ref
        .unwrap();
    let old_provider_ref = app
        .store
        .get_provider(app.org_id, provider_id)
        .await
        .unwrap()
        .secret_ref
        .unwrap();

    let (status, mapping) = send(
        &app.router,
        post(
            "/api/v1/env-mappings",
            json!({
                "name": format!("aliases-{suffix}"),
                "mappings": [
                    { "envVar": "BOT_TOKEN", "secretRef": old_connection_ref },
                    { "envVar": "API_KEY", "secretKey": old_provider_ref },
                ],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{mapping}");
    let mapping_id = Uuid::parse_str(mapping["id"].as_str().unwrap()).unwrap();
    let (status, profile) = send(
        &app.router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("aliasing-worker-{suffix}"),
                "harnessKind": "mock",
                "envMappings": [{ "envVar": "BOT_TOKEN", "secretRef": old_connection_ref }],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{profile}");
    let profile_id = Uuid::parse_str(profile["id"].as_str().unwrap()).unwrap();

    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/connections/{connection_id}"),
            json!({ "credential": "123456:rotated" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/providers/{provider_id}"),
            json!({ "credential": "sk-rotated" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let new_connection_ref = app
        .store
        .get_connection(app.org_id, connection_id)
        .await
        .unwrap()
        .credential_ref
        .unwrap();
    let new_provider_ref = app
        .store
        .get_provider(app.org_id, provider_id)
        .await
        .unwrap()
        .secret_ref
        .unwrap();
    assert_ne!(new_connection_ref, old_connection_ref);
    assert_ne!(new_provider_ref, old_provider_ref);
    let value = |reference: String| {
        let store = app.store.clone();
        let org_id = app.org_id;
        async move {
            store
                .get_secret_value_for_org(org_id, &reference)
                .await
                .unwrap()
                .map(|value| value.expose().to_string())
        }
    };
    let mapping = app
        .store
        .get_env_mapping(app.org_id, mapping_id)
        .await
        .unwrap();
    assert_eq!(mapping.mappings[0]["secretRef"], new_connection_ref);
    assert_eq!(mapping.mappings[0]["envVar"], "BOT_TOKEN");
    assert_eq!(mapping.mappings[1]["secretKey"], new_provider_ref);
    let profile = app
        .store
        .get_worker_profile(app.org_id, profile_id)
        .await
        .unwrap();
    assert_eq!(profile.env_mappings[0]["secretRef"], new_connection_ref);
    assert_eq!(
        value(new_connection_ref).await.as_deref(),
        Some("123456:rotated")
    );
    assert_eq!(value(new_provider_ref).await.as_deref(), Some("sk-rotated"));
    assert_eq!(value(old_connection_ref).await, None);
    assert_eq!(value(old_provider_ref).await, None);
}

/// Two rotations of one credential that overlap leave the aliasing mappings on the
/// secret the provider holds. The first rotation's retirement is held back (a test
/// transaction locks the mapping) while a second rotation replaces and retires the
/// first one's secret: the first must then repoint to the provider's current secret,
/// not to its own, which is gone.
#[tokio::test]
async fn overlapping_rotations_leave_mappings_on_the_current_secret() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let suffix = Uuid::now_v7().simple().to_string();
    let (status, provider) = send(
        &app.router,
        post(
            "/api/v1/providers",
            json!({
                "name": format!("racing-rotation-{suffix}"),
                "kind": "openai_compatible",
                "config": { "baseUrl": "http://localhost:9999/v1", "model": "qwen" },
                "credential": "sk-first",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{provider}");
    let provider_id = Uuid::parse_str(provider["id"].as_str().unwrap()).unwrap();
    let current_ref = || {
        let store = app.store.clone();
        let org_id = app.org_id;
        async move {
            store
                .get_provider(org_id, provider_id)
                .await
                .unwrap()
                .secret_ref
                .unwrap()
        }
    };
    let first_ref = current_ref().await;
    let (status, mapping) = send(
        &app.router,
        post(
            "/api/v1/env-mappings",
            json!({
                "name": format!("racing-alias-{suffix}"),
                "mappings": [{ "envVar": "API_KEY", "secretRef": first_ref }],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{mapping}");
    let mapping_id = Uuid::parse_str(mapping["id"].as_str().unwrap()).unwrap();

    let mut lock = app.store.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM env_mappings WHERE id = $1 FOR UPDATE")
        .bind(mapping_id)
        .execute(&mut *lock)
        .await
        .unwrap();
    let rotate = |credential: &'static str| {
        let router = app.router.clone();
        tokio::spawn(async move {
            send(
                &router,
                patch_json(
                    &format!("/api/v1/providers/{provider_id}"),
                    json!({ "credential": credential }),
                ),
            )
            .await
        })
    };
    let first = rotate("sk-second");
    // The first rotation has stored its secret; its retirement waits for the lock.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while current_ref().await == first_ref {
        assert!(
            std::time::Instant::now() < deadline,
            "first rotation stalled"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let second = rotate("sk-third");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    lock.rollback().await.unwrap();
    for rotation in [first, second] {
        let (status, body) = rotation.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let held = current_ref().await;
    let mapping = app
        .store
        .get_env_mapping(app.org_id, mapping_id)
        .await
        .unwrap();
    assert_eq!(mapping.mappings[0]["secretRef"], held, "{mapping:?}");
    let value = app
        .store
        .get_secret_value_for_org(app.org_id, &held)
        .await
        .unwrap()
        .map(|value| value.expose().to_string());
    assert_eq!(value.as_deref(), Some("sk-third"));
    assert!(app
        .store
        .get_secret_value_for_org(app.org_id, &first_ref)
        .await
        .unwrap()
        .is_none());
}

/// Two rotations of one connection's credential that both start from the same stored
/// credential take turns: each retires the secret it replaced, so the aliasing mapping
/// ends on the connection's credential and no superseded secret is left behind. The
/// connection row is held by a test transaction until both rotations are under way.
#[tokio::test]
async fn rotations_from_the_same_credential_retire_every_replaced_secret() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let name = format!("racing-bot-{}", Uuid::now_v7().simple());
    let (status, connection) = send(
        &app.router,
        post(
            "/api/v1/connections",
            json!({
                "connectorSlug": "telegram",
                "name": name,
                "credential": "123456:first",
                "scopes": ["messages.list"],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{connection}");
    let connection_id = Uuid::parse_str(connection["id"].as_str().unwrap()).unwrap();
    let first_ref = app
        .store
        .get_connection(app.org_id, connection_id)
        .await
        .unwrap()
        .credential_ref
        .unwrap();
    let (status, mapping) = send(
        &app.router,
        post(
            "/api/v1/env-mappings",
            json!({
                "name": format!("racing-bot-alias-{}", Uuid::now_v7().simple()),
                "mappings": [{ "envVar": "BOT_TOKEN", "secretRef": first_ref }],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{mapping}");
    let mapping_id = Uuid::parse_str(mapping["id"].as_str().unwrap()).unwrap();
    let secrets = || {
        let pool = app.store.pool().clone();
        let description = format!("connection:{name}");
        async move {
            sqlx::query_scalar::<_, String>("SELECT reference FROM secrets WHERE description = $1")
                .bind(description)
                .fetch_all(&pool)
                .await
                .unwrap()
        }
    };

    let mut hold = app.store.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM connections WHERE id = $1 FOR UPDATE")
        .bind(connection_id)
        .execute(&mut *hold)
        .await
        .unwrap();
    let rotate = |credential: &'static str| {
        let router = app.router.clone();
        tokio::spawn(async move {
            send(
                &router,
                patch_json(
                    &format!("/api/v1/connections/{connection_id}"),
                    json!({ "credential": credential }),
                ),
            )
            .await
        })
    };
    let rotations = [rotate("123456:second"), rotate("123456:third")];
    // Both requests are under way once at least one new secret is stored.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while secrets().await.len() < 2 {
        assert!(std::time::Instant::now() < deadline, "rotations stalled");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    hold.rollback().await.unwrap();
    for rotation in rotations {
        let (status, body) = rotation.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let held = app
        .store
        .get_connection(app.org_id, connection_id)
        .await
        .unwrap()
        .credential_ref
        .unwrap();
    let mapping = app
        .store
        .get_env_mapping(app.org_id, mapping_id)
        .await
        .unwrap();
    assert_eq!(mapping.mappings[0]["secretRef"], held, "{mapping:?}");
    assert_eq!(secrets().await, vec![held]);
}

/// A probe stores the models it found only on the provider it probed: an edit that lands
/// while the probe runs keeps its base URL and model, and the old endpoint's catalog is
/// not written over it.
#[tokio::test]
async fn a_probe_does_not_revert_an_edit_made_while_it_ran() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
            &format!("racing-probe-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": format!("http://{address}/v1"), "model": "m1" }),
            None,
            true,
        )
        .await
        .unwrap();
    let edited = json!({ "baseUrl": "http://192.0.2.10/v1", "model": "m9" });
    let (store, org_id, provider_id, during) =
        (app.store.clone(), app.org_id, provider.id, edited.clone());
    let models = axum::Router::new().route(
        "/v1/models",
        axum::routing::get(move || {
            let (store, during) = (store.clone(), during.clone());
            async move {
                // Someone saves a new endpoint while ORBIT waits for this answer.
                store
                    .update_provider(org_id, provider_id, None, Some(&during), None, None)
                    .await
                    .unwrap();
                axum::Json(json!({ "data": [{ "id": "m1" }, { "id": "m2" }] }))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, models).await.unwrap() });

    let path = format!("/api/v1/providers/{}", provider.id);
    let (status, body) = send(&app.router, post(&format!("{path}/test"), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true, "{body}");
    let (status, after) = send(&app.router, get(&path)).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["config"]["baseUrl"], edited["baseUrl"], "{after}");
    assert_eq!(after["config"]["model"], "m9", "{after}");
    assert!(after["config"]["settings"]["models"].is_null(), "{after}");
}

/// Launching a worker from a profile starts a process with the profile's credentials, so
/// the direct launch needs manage rights on the profile, like stopping or archiving its
/// launches: seeing the profile is not enough.
#[tokio::test]
async fn launching_a_worker_profile_needs_manage_on_it() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, &format!("alice-{}@example.test", Uuid::now_v7())).await;
    let writer = app
        .store
        .ensure_user(
            app.org_id,
            &format!("launcher-{}@example.test", Uuid::now_v7()),
            "Writer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let role = format!("Launcher {}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &[
                "settings:read".to_string(),
                "settings:write".to_string(),
                "harnesses:read".to_string(),
            ],
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, writer.id, &role)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, writer.id, "launcher").await;
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            &format!("alice's worker {}", Uuid::now_v7()),
            "mock",
            "local",
            "process",
            "orbit-worker",
            "0.1.0",
            "all",
            &[],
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
    make_private(
        &app.store,
        app.org_id,
        "worker_profiles",
        profile.id,
        alice.id,
    )
    .await;
    let path = format!("/api/v1/worker-profiles/{}/launch", profile.id);
    let (status, body) = send(&app.router, auth_post(&path, &token, json!({}))).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    share_org(&app, "worker_profiles", profile.id).await;
    let (status, body) = send(
        &app.router,
        auth_get(&format!("/api/v1/worker-profiles/{}", profile.id), &token),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the writer sees the profile: {body}"
    );
    let (status, body) = send(&app.router, auth_post(&path, &token, json!({}))).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert!(app
        .store
        .find_live_launch_for_profile(app.org_id, profile.id)
        .await
        .unwrap()
        .is_none());
}

/// A provider whose credential reference points at a secret that is gone is not probed
/// without it: the test is refused and the endpoint is never called.
#[tokio::test]
async fn a_provider_with_a_missing_credential_is_not_probed() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let counted = hits.clone();
    let models = axum::Router::new().route(
        "/v1/models",
        axum::routing::get(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { axum::Json(json!({ "data": [{ "id": "m1" }] })) }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, models).await.unwrap() });
    let reference = orbit_security::new_secret_ref("provider");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("provider-key"),
            "test provider",
        )
        .await
        .unwrap();
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
            &format!("missing-key-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": format!("http://{address}/v1") }),
            Some(&reference),
            true,
        )
        .await
        .unwrap();
    app.store.delete_secret(&reference).await.unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/providers/{}/test", provider.id),
            json!({}),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// A patch to a worker profile the caller cannot see is not found, even when the patch
/// itself is invalid: validation does not run before the access check.
#[tokio::test]
async fn an_invalid_patch_to_a_hidden_worker_profile_is_not_found() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, &format!("alice-{}@example.test", Uuid::now_v7())).await;
    let writer = app
        .store
        .ensure_user(
            app.org_id,
            &format!("profile-writer-{}@example.test", Uuid::now_v7()),
            "Writer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let role = format!("Profile writer {}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &["settings:read".to_string(), "settings:write".to_string()],
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, writer.id, &role)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, writer.id, "profile-writer").await;
    let profile = app
        .store
        .create_worker_profile(
            app.org_id,
            None,
            &format!("hidden worker {}", Uuid::now_v7()),
            "mock",
            "local",
            "process",
            "orbit-worker",
            "0.1.0",
            "all",
            &[],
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
    make_private(
        &app.store,
        app.org_id,
        "worker_profiles",
        profile.id,
        alice.id,
    )
    .await;
    let path = format!("/api/v1/worker-profiles/{}", profile.id);
    for patch in [
        json!({ "agentScope": 7 }),
        json!({ "nativeToolPermissions": { "bash": "sometimes" } }),
    ] {
        let (status, body) = send(&app.router, auth_patch(&path, &token, patch)).await;
        assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    }
}

/// Renaming a worker profile or an access team onto a name already taken is a conflict
/// (409), as creating one is, not a 500 storage error.
#[tokio::test]
async fn renames_onto_a_taken_name_are_conflicts() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let suffix = Uuid::now_v7();
    let mut profiles = Vec::new();
    for name in ["first", "second"] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/worker-profiles",
                profile_body(&format!("{name}-{suffix}"), json!({})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        profiles.push(body["id"].as_str().unwrap().to_string());
    }
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/worker-profiles/{}", profiles[1]),
            json!({ "name": format!("first-{suffix}") }),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");

    let mut teams = Vec::new();
    for name in ["red", "blue"] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/teams",
                json!({ "name": format!("{name} {suffix}"), "slug": format!("{name}-{suffix}") }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        teams.push(body["id"].as_str().unwrap().to_string());
    }
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/teams/{}", teams[1]),
            json!({ "slug": format!("red-{suffix}") }),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
}

/// The worker list follows worker token visibility: a worker of a profile the caller
/// cannot see is listed for its harnesses, its liveness and which agents it takes (one
/// word, no agent named), without its host, token, profile or credential findings.
#[tokio::test]
async fn workers_of_hidden_profiles_are_listed_without_their_details() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let issued = orbit_security::issue_worker_token();
    app.store
        .create_worker_token(
            app.org_id,
            Some(fx.profile_id),
            "team-a-host",
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    let worker_id = format!("hidden-worker-{}", Uuid::now_v7());
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/heartbeat",
            &issued.token,
            Some(json!({
                "workerId": worker_id,
                "harnesses": ["mock"],
                "target": "local",
                "hostname": "build-host.example.test",
                "isolation": [{ "kind": "environment", "codeHosts": ["github"], "location": "GITHUB_TOKEN" }],
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let find = |body: &Value| {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|worker| worker["workerId"] == worker_id)
            .cloned()
            .expect("listed")
    };
    let (status, body) = send(&app.router, get("/api/v1/workers")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let full = find(&body);
    assert_eq!(full["hostname"], "build-host.example.test", "{full}");
    assert_eq!(full["tokenName"], "team-a-host", "{full}");
    assert_eq!(full["isolation"][0]["location"], "GITHUB_TOKEN", "{full}");
    let (status, body) = send(&app.router, auth_get("/api/v1/workers", &fx.mallory_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let redacted = find(&body);
    assert_eq!(redacted["live"], true, "{redacted}");
    assert_eq!(redacted["harnesses"], json!(["mock"]), "{redacted}");
    for key in ["hostname", "tokenId", "tokenName", "profileId"] {
        assert!(redacted[key].is_null(), "{key}: {redacted}");
    }
    assert_eq!(redacted["isolation"], json!([]), "{redacted}");
    // #950: which agents the worker takes is one word, the same for both callers, and
    // names no agent.
    let scope = full["agentScope"].as_str().unwrap();
    assert!(["all", "selected"].contains(&scope), "{full}");
    assert_eq!(redacted["agentScope"], full["agentScope"], "{redacted}");
    // Its profile disabled, the worker takes nothing.
    app.store
        .set_worker_profile_enabled(app.org_id, fx.profile_id, false)
        .await
        .unwrap();
    let (_, body) = send(&app.router, auth_get("/api/v1/workers", &fx.mallory_token)).await;
    assert_eq!(find(&body)["agentScope"], "none", "{body}");
}

/// A verdict is a decision on the team's work, so it needs use access to the team, not
/// only sight of it: a viewer of the owning access team cannot record one, even with
/// approvals:decide.
#[tokio::test]
async fn a_task_verdict_needs_use_access_to_the_team() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let owners = app
        .store
        .create_access_team(
            app.org_id,
            "Verdict owners",
            &format!("verdict-{}", Uuid::now_v7()),
            None,
        )
        .await
        .unwrap()
        .id;
    app.store
        .set_resource_visibility(app.org_id, "agent_teams", team, "team", Some(owners))
        .await
        .unwrap();
    let item = app
        .store
        .try_enqueue_team_item(
            app.org_id,
            team,
            "acme/app#9",
            Some("acme/app"),
            &json!({}),
            1,
        )
        .await
        .unwrap()
        .unwrap();
    let watcher = app
        .store
        .ensure_user(
            app.org_id,
            &format!("verdict-watcher-{}@test.local", Uuid::now_v7()),
            "Watcher",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let role = format!("Decider-{}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &[
                "agents:read".into(),
                "executions:read".into(),
                "harnesses:read".into(),
                "approvals:decide".into(),
            ],
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, watcher.id, &role)
        .await
        .unwrap();
    app.store
        .upsert_team_member(owners, watcher.id, "viewer")
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, watcher.id, "verdict-watcher").await;
    let verdict = format!("/api/v1/agent-teams/{team}/queue/{}/verdict", item.id);
    let (status, body) = send(
        &app.router,
        auth_get(&format!("/api/v1/agent-teams/{team}"), &token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the watcher sees the team: {body}");
    let (status, body) = send(
        &app.router,
        auth_post(&verdict, &token, json!({ "verdict": "accepted" })),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let recorded: Option<String> =
        sqlx::query_scalar("SELECT verdict FROM task_verdicts WHERE queue_item_id = $1")
            .bind(item.id)
            .fetch_optional(app.store.pool())
            .await
            .unwrap();
    assert_eq!(recorded, None);
}

/// A delete names what it removed in its audit record, as the create and update do.
#[tokio::test]
async fn deletes_name_what_they_removed_in_the_audit() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let suffix = Uuid::now_v7();
    let created = |path: &'static str, body: Value| {
        let router = app.router.clone();
        async move {
            let (status, body) = send(&router, post(path, body)).await;
            assert_eq!(status, StatusCode::CREATED, "{path}: {body}");
            body["id"].as_str().unwrap().to_string()
        }
    };
    let skill = created(
        "/api/v1/skills",
        json!({ "name": format!("Gone skill {suffix}"), "slug": format!("gone-{suffix}"), "content": "# Skill" }),
    )
    .await;
    let policy = created(
        "/api/v1/tool-policies",
        json!({ "name": format!("Gone rule {suffix}"), "action": "deny", "matcher": { "tool": "bash" } }),
    )
    .await;
    let profile = created(
        "/api/v1/worker-profiles",
        profile_body(&format!("Gone profile {suffix}"), json!({})),
    )
    .await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/worker-profiles/{profile}/disable"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let team = created(
        "/api/v1/teams",
        json!({ "name": format!("Gone team {suffix}"), "slug": format!("gone-team-{suffix}") }),
    )
    .await;
    for (path, action, name) in [
        (
            format!("/api/v1/skills/{skill}"),
            "skill.deleted",
            format!("Gone skill {suffix}"),
        ),
        (
            format!("/api/v1/tool-policies/{policy}"),
            "tool_policy.deleted",
            format!("Gone rule {suffix}"),
        ),
        (
            format!("/api/v1/worker-profiles/{profile}"),
            "worker_profile.deleted",
            format!("Gone profile {suffix}"),
        ),
        (
            format!("/api/v1/teams/{team}"),
            "access_team.deleted",
            format!("Gone team {suffix}"),
        ),
    ] {
        let request = Request::builder()
            .method("DELETE")
            .uri(&path)
            .body(Body::empty())
            .unwrap();
        let (status, body) = send(&app.router, request).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {body}");
        let (rows, _) = app
            .store
            .list_audit_logs(app.org_id, 50, None, Some(action))
            .await
            .unwrap();
        assert!(
            rows.iter().any(|row| row.metadata["name"] == name.as_str()),
            "{action} names {name}"
        );
    }

    // A token is listed with its owner, and its removal names both.
    let person = operator(&app, &format!("token-{suffix}@test.local")).await;
    token_for(&app.store, app.org_id, person.id, "gone token").await;
    let (_, tokens) = send(&app.router, get("/api/v1/api-tokens")).await;
    let token = tokens["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|token| token["userId"] == json!(person.id))
        .unwrap();
    assert_eq!(token["userEmail"], person.email);
    let request = Request::builder()
        .method("DELETE")
        .uri(format!(
            "/api/v1/api-tokens/{}",
            token["id"].as_str().unwrap()
        ))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert!(status.is_success(), "{body}");
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 50, None, Some("api_token.revoked"))
        .await
        .unwrap();
    assert!(rows.iter().any(|row| {
        row.metadata["name"] == "gone token" && row.metadata["email"] == person.email.as_str()
    }));
}

/// The OIDC settings are one row for the whole platform: tests that write them or read
/// what nothing stored looks like take turns.
static OIDC_SETTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// With OIDC configured in the environment and no settings stored, the settings page
/// shows the environment's values, and a first save of some fields keeps them: it used
/// to merge onto built-in defaults, storing `autoProvision: true` over
/// `ORBIT_OIDC_AUTO_PROVISION=false` without counting as a trust change. A delegated
/// settings writer may make that first save while the environment maps a group to a
/// role above theirs, and still may not turn auto-provisioning on.
#[tokio::test]
async fn oidc_settings_start_from_the_environment() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let _serial = OIDC_SETTING.lock().await;
    let mut auth = (*app.state.auth).clone();
    auth.oidc = Some(orbit_security::OidcConfig {
        issuer: "https://idp.example.test".into(),
        audience: "orbit-api".into(),
        jwks_url: "https://idp.example.test/jwks".into(),
        client_id: "orbit-web".into(),
        client_secret: Some("not-a-real-secret".into()),
        redirect_uri: "https://orbit.example.test/auth/callback".into(),
        scopes: vec!["openid".into(), "email".into()],
        auto_provision: false,
        default_role: UserRole::Viewer,
        role_claim: "groups".into(),
        email_claim: "email".into(),
        group_roles: vec![("idp-admins".into(), UserRole::Admin)],
        team_groups: Vec::new(),
        auto_create_teams: false,
        require_mapped_group: false,
        sync_roles: true,
        require_verified_email: true,
        clock_skew_seconds: 60,
    });
    app.state.auth = std::sync::Arc::new(auth);
    app.router = orbit_api::build_router(app.state.clone());
    let clear = || async {
        sqlx::query("DELETE FROM platform_settings WHERE key = 'oidc'")
            .execute(app.store.pool())
            .await
            .unwrap();
    };
    clear().await;
    let path = "/api/v1/settings/oidc";

    let (status, body) = send(&app.router, get(path)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["issuer"], "https://idp.example.test", "{body}");
    assert_eq!(body["autoProvision"], false, "{body}");
    assert_eq!(body["scopes"], "openid email", "{body}");
    assert_eq!(
        body["groupRoles"],
        json!({ "idp-admins": "admin" }),
        "{body}"
    );
    assert!(!body.to_string().contains("not-a-real-secret"), "{body}");

    let writer = app
        .store
        .ensure_user(
            app.org_id,
            &format!("oidc-writer-{}@example.test", Uuid::now_v7()),
            "Writer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let role = format!("OIDC writer {}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &["settings:read".to_string(), "settings:write".to_string()],
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, writer.id, &role)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, writer.id, "oidc-writer").await;
    let (status, body) = send(
        &app.router,
        auth_json(
            "PUT",
            path,
            &token,
            json!({ "settings": { "autoProvision": true } }),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert!(body.to_string().contains("autoProvision"), "{body}");
    let (status, body) = send(
        &app.router,
        auth_json(
            "PUT",
            path,
            &token,
            json!({ "settings": { "scopes": "openid email profile" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["autoProvision"], false, "{body}");
    assert_eq!(body["issuer"], "https://idp.example.test", "{body}");
    let stored = app
        .store
        .get_platform_setting("oidc")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored["autoProvision"], false, "{stored}");
    assert_eq!(stored["scopes"], "openid email profile", "{stored}");

    // A row of an older release holds an empty value for what nobody sent: the environment's
    // counts, so that is what is shown and what a change is measured against.
    let legacy = json!({ "issuer": "https://idp.example.test", "audience": "orbit-api",
                         "groupRoles": {}, "teamGroups": {}, "syncRoles": false });
    app.store
        .set_platform_setting("oidc", &legacy, None)
        .await
        .unwrap();
    let mapped = json!({ "idp-admins": "admin" });
    let (_, body) = send(&app.router, get(path)).await;
    assert_eq!(
        (&body["groupRoles"], &body["syncRoles"]),
        (&mapped, &json!(true)),
        "{body}"
    );
    let writes = |settings: Value| auth_json("PUT", path, &token, json!({ "settings": settings }));
    let (status, body) = send(&app.router, writes(json!({ "syncRoles": false }))).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = send(&app.router, writes(json!({ "scopes": "openid" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["groupRoles"], mapped, "{body}");

    // Cleared on purpose, it stays cleared, also after another change.
    for settings in [
        json!({ "groupRoles": {}, "syncRoles": false }),
        json!({ "scopes": "openid email" }),
    ] {
        let (status, body) =
            send(&app.router, anon_put(path, json!({ "settings": settings }))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            (&body["groupRoles"], &body["syncRoles"]),
            (&json!({}), &json!(false)),
            "{body}"
        );
        assert!(body.get("sentFields").is_none(), "{body}");
        let (_, shown) = send(&app.router, get(path)).await;
        assert_eq!(shown, body);
    }
    clear().await;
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
    first_step_of(app, team_id, json!({ "task": "autonomy run" })).await
}

async fn first_step_of(app: &TestApp, team_id: &str, run: Value) -> Value {
    let (status, detail) = send(
        &app.router,
        post(&format!("/api/v1/agent-teams/{team_id}/runs"), run),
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

/// A trigger lists only to a caller who can see what it runs. A spec-managed schedule
/// carries no access of its own, so a private agent's schedule, with its task, was
/// listed to every member of the organization; a team trigger created through the
/// API likewise kept the organization's visibility after its team went private.
#[tokio::test]
async fn triggers_of_a_private_agent_or_team_are_hidden_from_other_users() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, &format!("alice-{}@test.local", Uuid::now_v7())).await;
    let bob = operator(&app, &format!("bob-{}@test.local", Uuid::now_v7())).await;
    let mut spec = definition();
    spec["spec"]["triggers"] = json!([
        { "type": "schedule", "cron": "0 * * * *", "task": "Alice's private schedule task" }
    ]);
    let spec: orbit_domain::AgentDefinition = serde_json::from_value(spec).unwrap();
    let (agent, _) = app
        .store
        .create_agent(app.org_id, Some(alice.id), &spec)
        .await
        .unwrap();
    let managed = app
        .store
        .list_triggers(app.org_id, Some(agent.id), None, None)
        .await
        .unwrap();
    assert_eq!(managed.len(), 1);
    let schedule = managed[0].id;
    let webhook = app
        .store
        .create_trigger(app.org_id, None, agent.id, "webhook", None, json!({}), true)
        .await
        .unwrap()
        .id;
    app.store
        .assign_resource_owner(app.org_id, "triggers", webhook, alice.id)
        .await
        .unwrap();
    let team = make_team(&app, vec![agent.id], json!({})).await;
    let team_schedule = app
        .store
        .create_team_trigger(
            app.org_id,
            None,
            team,
            "schedule",
            json!({ "cron": "0 * * * *", "task": "Alice's team task" }),
            true,
        )
        .await
        .unwrap()
        .id;
    app.store
        .assign_resource_owner(app.org_id, "triggers", team_schedule, alice.id)
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let listed = |token: String, query: String| {
        let router = app.router.clone();
        async move {
            let (status, body) = send(
                &router,
                auth_get(&format!("/api/v1/triggers{query}"), &token),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{query}: {body}");
            body["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["id"].as_str().unwrap().parse::<Uuid>().unwrap())
                .collect::<Vec<_>>()
        }
    };
    let views = [
        (String::new(), vec![schedule, webhook, team_schedule]),
        (format!("?agentId={}", agent.id), vec![schedule, webhook]),
        (format!("?teamId={team}"), vec![team_schedule]),
    ];
    // Shared with the organization, everybody sees them.
    for (query, triggers) in &views {
        let seen = listed(bob_token.clone(), query.clone()).await;
        assert!(
            triggers.iter().all(|id| seen.contains(id)),
            "{query}: {seen:?}"
        );
    }

    make_private(&app.store, app.org_id, "agents", agent.id, alice.id).await;
    make_private(&app.store, app.org_id, "agent_teams", team, alice.id).await;
    for id in [schedule, team_schedule] {
        for path in ["export", "sharing"] {
            let path = format!("/api/v1/{path}/triggers/{id}");
            let (status, body) = send(&app.router, auth_get(&path, &bob_token)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
            let (status, body) = send(&app.router, auth_get(&path, &alice_token)).await;
            // One that belongs to its agent's or team's definition is exported with that.
            let expected = if path.contains("/export/") {
                StatusCode::CONFLICT
            } else {
                StatusCode::OK
            };
            assert_eq!(status, expected, "{path}: {body}");
        }
    }
    for (query, triggers) in &views {
        let seen = listed(bob_token.clone(), query.clone()).await;
        assert!(
            triggers.iter().all(|id| !seen.contains(id)),
            "{query}: another user's private triggers are listed: {seen:?}"
        );
        let seen = listed(alice_token.clone(), query.clone()).await;
        assert!(
            triggers.iter().all(|id| seen.contains(id)),
            "{query}: the owner no longer sees her triggers: {seen:?}"
        );
    }
}

/// A provider saved with a gateway key header before such names were refused can still
/// be saved with its config: an update may carry the stored header unchanged. A changed
/// value or a new credential header is refused.
#[tokio::test]
async fn a_provider_update_keeps_a_stored_credential_header() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let config = |headers: Value| json!({ "baseUrl": "http://127.0.0.1:9/v1", "model": "m", "headers": headers });
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
            &format!("gateway-{}", Uuid::now_v7().simple()),
            "openai_compatible",
            &config(json!({ "Ocp-Apim-Subscription-Key": "0123abcd" })),
            None,
            true,
        )
        .await
        .unwrap();
    let path = format!("/api/v1/providers/{}", provider.id);
    let (status, body) = send(
        &app.router,
        patch_json(
            &path,
            json!({ "config": config(json!({ "Ocp-Apim-Subscription-Key": "0123abcd", "X-Tenant": "a" })) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for headers in [
        json!({ "Ocp-Apim-Subscription-Key": "changed" }),
        json!({ "Ocp-Apim-Subscription-Key": "0123abcd", "X-Functions-Key": "0123abcd" }),
    ] {
        let (status, body) = send(
            &app.router,
            patch_json(&path, json!({ "config": config(headers) })),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(body.to_string().contains("Authorization: Bearer"), "{body}");
    }
}

/// A worker setup hands its variables to a worker, so it may name only the connections and
/// secrets that its author can use, like a reusable variable set.
#[tokio::test]
async fn a_worker_setup_names_only_credentials_its_author_can_use() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let fx = d2_fixture(&app).await;
    let connection = webhook_connection(&app, "hidden", owner.id).await;
    let secret = format!("connection/{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &secret,
            &orbit_security::SecretValue::new("not-for-everybody"),
            "test",
        )
        .await
        .unwrap();
    sqlx::query("UPDATE connections SET credential_ref = $1 WHERE id = $2")
        .bind(&secret)
        .bind(connection)
        .execute(app.store.pool())
        .await
        .unwrap();
    let setup = |mappings: Value| {
        json!({ "name": format!("setup-{}", Uuid::now_v7()), "harnessKind": "mock",
                "envMappings": mappings })
    };
    let by_connection = json!([{ "envVar": "TAKEN", "connectionId": connection }]);
    let by_secret = json!([{ "envVar": "TAKEN", "secretKey": secret }]);
    for mappings in [&by_connection, &by_secret] {
        let (status, body) = send(
            &app.router,
            auth_post(
                "/api/v1/worker-profiles",
                &fx.mallory_token,
                setup(mappings.clone()),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"]["details"][0]["path"], "envMappings", "{body}");
        // The owner of the connection may.
        let (status, body) = send(
            &app.router,
            post("/api/v1/worker-profiles", setup(mappings.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }

    // The same through an update, while what is stored already does not block other edits.
    let (status, own) = send(
        &app.router,
        auth_post(
            "/api/v1/worker-profiles",
            &fx.mallory_token,
            setup(json!([])),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{own}");
    let path = format!("/api/v1/worker-profiles/{}", own["id"].as_str().unwrap());
    let (status, body) = send(
        &app.router,
        auth_patch(
            &path,
            &fx.mallory_token,
            json!({ "envMappings": by_secret }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    sqlx::query("UPDATE worker_profiles SET env_mappings = $1 WHERE id = $2::uuid")
        .bind(&by_secret)
        .bind(own["id"].as_str().unwrap())
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_patch(
            &path,
            &fx.mallory_token,
            json!({ "name": format!("renamed-{}", Uuid::now_v7()) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Adding a person to an access team needs the same rights as changing its members.
#[tokio::test]
async fn a_new_person_joins_only_teams_the_author_leads() {
    let Some(app) = licensed_test_app().await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let role = app
        .store
        .get_user(app.org_id, fx.mallory.id)
        .await
        .unwrap()
        .role;
    let add = |email: String| {
        auth_post(
            "/api/v1/users",
            &fx.mallory_token,
            json!({ "email": email, "role": role,
                    "teams": [{ "teamId": fx.team_a, "role": "lead" }] }),
        )
    };
    let email = |name: &str| format!("{name}-{}@test.local", Uuid::now_v7());
    // No member of the team: it is not found. A member who is no lead is refused.
    for (membership, expected) in [
        (None, StatusCode::NOT_FOUND),
        (Some("member"), StatusCode::FORBIDDEN),
    ] {
        if let Some(role) = membership {
            app.store
                .upsert_team_member(fx.team_a, fx.mallory.id, role)
                .await
                .unwrap();
        }
        let person = email("refused");
        let (status, body) = send(&app.router, add(person.clone())).await;
        assert_eq!(status, expected, "{membership:?}: {body}");
        let created = app.store.get_user_by_email(app.org_id, &person).await;
        assert!(created.unwrap().is_none(), "{membership:?}");
    }
    app.store
        .upsert_team_member(fx.team_a, fx.mallory.id, "lead")
        .await
        .unwrap();
    let (status, body) = send(&app.router, add(email("welcome"))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// Runs are shown only with `executions:read`, also inside another answer, and who started
/// one only with `members:read`.
#[tokio::test]
async fn an_agent_and_the_dashboard_show_runs_only_to_who_may_read_them() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let run = new_execution(&app, app.agent_id).await;
    end_execution(&raw_pool().await, run, "failed").await;
    let token = |name: &'static str, scopes: &'static [&'static str]| {
        token_with_scopes(&app.store, app.org_id, owner.id, name, scopes)
    };
    let agents = token("agents", &["agents:read"]).await;
    let runs = token("runs", &["agents:read", "executions:read"]).await;
    let people = token(
        "people",
        &["agents:read", "executions:read", "members:read"],
    )
    .await;
    let agent = format!("/api/v1/agents/{}", app.agent_id);
    for (path, token, count) in [
        (agent.as_str(), &agents, 0),
        (agent.as_str(), &runs, 1),
        ("/api/v1/dashboard/summary", &agents, 0),
        ("/api/v1/dashboard/summary", &runs, 1),
    ] {
        let (status, body) = send(&app.router, auth_get(path, token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = body["summary"].get("recentExecutions");
        let shown = shown.or(body.get("recentExecutions")).unwrap();
        let shown = shown.as_array().unwrap();
        assert_eq!(shown.len(), count, "{path}: {body}");
    }
    let stream = format!("/api/v1/executions/{run}/events/stream");
    let list = "/api/v1/executions";
    for path in [
        agent.as_str(),
        stream.as_str(),
        list,
        "/api/v1/dashboard/summary",
    ] {
        for (token, named) in [(&runs, false), (&people, true)] {
            let (status, _, body) = send_raw(&app.router, auth_get(path, token)).await;
            assert_eq!(status, StatusCode::OK);
            let body = String::from_utf8(body).unwrap();
            assert!(body.contains(&run.to_string()), "{body}");
            assert_eq!(body.contains(&owner.email), named, "{path}: {body}");
        }
    }
}

/// An agent lists its triggers as the trigger list does: only those the caller may see.
#[tokio::test]
async fn an_agent_shows_only_the_triggers_the_caller_may_see() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    share_org(&app, "agents", app.agent_id).await;
    let (status, trigger) = send(
        &app.router,
        post(
            "/api/v1/triggers",
            json!({ "agentId": app.agent_id, "kind": "schedule", "name": "hidden",
                    "config": { "cron": "0 3 * * *" } }),
        ),
    )
    .await;
    assert!(status.is_success(), "{trigger}");
    let id = Uuid::parse_str(trigger["id"].as_str().unwrap()).unwrap();
    make_private(&app.store, app.org_id, "triggers", id, owner.id).await;
    let reader = operator(&app, "trigger-reader@test.local").await;
    let token = token_for(&app.store, app.org_id, reader.id, "reader").await;
    let path = format!("/api/v1/agents/{}", app.agent_id);
    let listed = |body: Value| {
        body["triggers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trigger| trigger["id"] == id.to_string())
    };
    let (_, body) = send(&app.router, get(&path)).await;
    assert!(listed(body));
    let (status, body) = send(&app.router, auth_get(&path, &token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!listed(body));
}

/// The helpers of a native team run inside the primary agent's execution, so that execution
/// has the strictest approval mode of them all. An approval override does not lift it.
#[tokio::test]
async fn a_native_team_runs_with_the_strictest_approval_mode_of_its_agents() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let name = |role: &str| format!("{role} {}", Uuid::now_v7());
    let primary = agent_with_autonomy(&app, &name("Primary"), json!({ "level": 4 })).await;
    let helper = agent_with_autonomy(
        &app,
        &name("Helper"),
        json!({ "level": 4, "approvalMode": "always" }),
    )
    .await;
    for (steps, expected) in [
        (json!([{ "agentId": primary }]), Value::Null),
        (
            json!([{ "agentId": primary }, { "agentId": helper }]),
            json!("always"),
        ),
    ] {
        let (status, team) = send(
            &app.router,
            post(
                "/api/v1/agent-teams",
                json!({ "name": name("Native"), "mode": "native", "harness": "opencode", "steps": steps,
                        "autonomy": { "mode": "fixed", "level": 4 } }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{team}");
        let execution = first_step_input(&app, team["id"].as_str().unwrap()).await;
        let applied = &execution["input"]["teamAutonomy"];
        assert_eq!(applied["level"], 4, "{execution}");
        assert_eq!(applied["approvalMode"], expected, "{execution}");

        let run = json!({ "task": "go", "autoApprove": true });
        let execution = first_step_of(&app, team["id"].as_str().unwrap(), run).await;
        let mut spec: orbit_domain::AutonomySpec =
            serde_json::from_value(json!({ "level": 4, "approvalMode": "writes" })).unwrap();
        orbit_domain::apply_run_autonomy(&mut spec, &execution["input"]);
        let lifted = expected.is_null();
        assert_eq!(
            spec.approval_mode == orbit_domain::ApprovalMode::Auto,
            lifted,
            "{execution}"
        );
    }
}

/// #1021: a new item gets its access in the create request. Another member never sees a
/// private one, a team the caller is not in is refused like the sharing endpoint refuses
/// it, and a request that is not understood creates nothing.
#[tokio::test]
async fn a_new_item_is_created_with_its_access() {
    let license = licensed(
        &["custom_roles", "teams", "resource_permissions"],
        json!({}),
    );
    let Some(app) = test_app_with_license(true, Some(license)).await else {
        return;
    };
    let permissions = [
        "agents:read",
        "agents:write",
        "providers:read",
        "providers:write",
        "connections:read",
        "connections:write",
        "harnesses:read",
        "settings:read",
        "settings:write",
    ];
    app.store
        .create_custom_role(app.org_id, "Maker", &permissions.map(String::from))
        .await
        .unwrap();
    let mut members = Vec::new();
    for name in ["maker", "other"] {
        let user = app
            .store
            .ensure_user(
                app.org_id,
                &format!("new-access-{name}@test.local"),
                name,
                UserRole::Viewer,
            )
            .await
            .unwrap();
        app.store
            .set_user_role_name(app.org_id, user.id, "Maker")
            .await
            .unwrap();
        let token = token_for(&app.store, app.org_id, user.id, name).await;
        members.push((user.id, token));
    }
    let (maker_id, maker) = &members[0];
    let (other_id, other) = &members[1];
    let own_team = access_team(&app, "new-access-own").await;
    let foreign_team = access_team(&app, "new-access-foreign").await;
    app.store
        .upsert_team_member(own_team, *maker_id, "viewer")
        .await
        .unwrap();
    app.store
        .upsert_team_member(foreign_team, *other_id, "viewer")
        .await
        .unwrap();
    let step_agent = create_demo_agent(&app.store, app.org_id, *maker_id).await;

    // (path, table, whether one item can be fetched, the create body for a name)
    type Body = Box<dyn Fn(&str) -> Value>;
    let kinds: Vec<(&str, &str, bool, Body)> = vec![
        (
            "/api/v1/agents",
            "agents",
            true,
            Box::new(|name| {
                let mut body = definition();
                body["metadata"]["name"] = json!(name);
                body
            }),
        ),
        (
            "/api/v1/skills",
            "skills",
            true,
            Box::new(|name| json!({ "name": name, "slug": name, "content": "Check it." })),
        ),
        (
            "/api/v1/connections",
            "connections",
            false,
            Box::new(
                |name| json!({ "name": name, "connectorSlug": "github", "credential": "fixture-only" }),
            ),
        ),
        (
            "/api/v1/providers",
            "providers",
            true,
            Box::new(|name| {
                json!({
                    "name": name,
                    "kind": "harness_managed",
                    "config": { "harness": "opencode" },
                    "credential": "fixture-only"
                })
            }),
        ),
        (
            "/api/v1/worker-profiles",
            "worker_profiles",
            true,
            Box::new(|name| json!({ "name": name, "harnessKind": "mock" })),
        ),
        (
            "/api/v1/env-mappings",
            "env_mappings",
            false,
            Box::new(
                |name| json!({ "name": name, "mappings": [{ "envVar": "REGION", "value": "eu" }] }),
            ),
        ),
        (
            "/api/v1/agent-teams",
            "agent_teams",
            true,
            Box::new(move |name| json!({ "name": name, "steps": [{ "agentId": step_agent }] })),
        ),
    ];

    let default_team: Uuid =
        sqlx::query_scalar("SELECT id FROM access_teams WHERE org_id = $1 AND slug = 'default'")
            .bind(app.org_id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    // Under team isolation the members of the owning team see an item whatever its
    // visibility, so the second pass also shows that a private item has no owning team.
    for (isolation, (path, table, has_get, body)) in [false, true]
        .into_iter()
        .flat_map(|on| kinds.iter().map(move |kind| (on, kind)))
    {
        let (status, answer) = send(
            &app.router,
            put(
                "/api/v1/settings/access",
                json!({ "teamIsolation": isolation }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let kind = format!("{}-{isolation}", table.replace('_', "-"));
        // Shared references, so the helpers below can be called more than once.
        let (router, pool, org_id) = (&app.router, app.store.pool(), app.org_id);
        let rows = || async move {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM {table} WHERE org_id = $1"
            )))
            .bind(org_id)
            .fetch_one(pool)
            .await
            .unwrap();
            let secrets: i64 = sqlx::query_scalar("SELECT count(*) FROM secrets WHERE org_id = $1")
                .bind(org_id)
                .fetch_one(pool)
                .await
                .unwrap();
            (count, secrets)
        };
        let stored = |id: Uuid| async move {
            sqlx::query_as::<_, (String, Option<Uuid>, Option<Uuid>)>(sqlx::AssertSqlSafe(format!(
                "SELECT visibility, owner_team_id, owner_user_id FROM {table} WHERE id = $1"
            )))
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
        };
        let sees = |token: &str, id: Uuid| {
            let token = token.to_string();
            async move {
                let (status, list) =
                    send(router, auth_get(&format!("{path}?limit=500"), &token)).await;
                assert_eq!(status, StatusCode::OK, "{table}: {list}");
                let items = list
                    .get("items")
                    .unwrap_or(&list)
                    .as_array()
                    .unwrap()
                    .clone();
                let listed = items.iter().any(|item| item["id"] == json!(id));
                if *has_get {
                    let (status, _) = send(router, auth_get(&format!("{path}/{id}"), &token)).await;
                    assert_eq!(
                        status == StatusCode::OK,
                        listed,
                        "{table}: get and list agree"
                    );
                }
                listed
            }
        };
        let create = |query: &str, name: String| {
            let request = auth_post(&format!("{path}{query}"), maker, body(&name));
            async move { send(router, request).await }
        };

        // Private from the first moment: the creator sees it, the other member never does.
        let (status, created) = create("?visibility=private", format!("{kind}-private")).await;
        assert_eq!(status, StatusCode::CREATED, "{table}: {created}");
        let private: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
        assert_eq!(
            stored(private).await,
            ("private".to_string(), None, Some(*maker_id)),
            "{table}"
        );
        assert!(sees(maker, private).await, "{table}: the creator sees it");
        assert!(!sees(other, private).await, "{table}: nobody else does");

        // Owned by a team of the caller: members of another team do not see it.
        let query = format!("?visibility=team&ownerTeamId={own_team}");
        let (status, created) = create(&query, format!("{kind}-team")).await;
        assert_eq!(status, StatusCode::CREATED, "{table}: {created}");
        let shared: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
        assert_eq!(
            stored(shared).await,
            ("team".to_string(), Some(own_team), Some(*maker_id)),
            "{table}"
        );
        assert!(!sees(other, shared).await, "{table}: not for another team");

        // Refused requests create nothing and store no credential.
        let before = rows().await;
        for (query, status, problem) in [
            // A team the caller is not in reads like a missing one, as on the sharing endpoint.
            (
                format!("?visibility=team&ownerTeamId={foreign_team}"),
                StatusCode::NOT_FOUND,
                "access team",
            ),
            (
                format!("?visibility=team&ownerTeamId={}", Uuid::now_v7()),
                StatusCode::NOT_FOUND,
                "access team",
            ),
            (
                "?visibility=team".to_string(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "ownerTeamId is required for team visibility",
            ),
            (
                "?visibility=secret".to_string(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "must be private, team or org",
            ),
            (
                format!("?ownerTeamId={own_team}"),
                StatusCode::UNPROCESSABLE_ENTITY,
                "visibility is required with ownerTeamId",
            ),
            // A misspelt parameter must not create an item everybody sees.
            (
                "?visiblity=private".to_string(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "the only parameters are",
            ),
            (
                "?visibility=private&visibility=org".to_string(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "the only parameters are",
            ),
        ] {
            let (answer, refused) = create(&query, format!("{kind}-refused")).await;
            assert_eq!(answer, status, "{table} {query}: {refused}");
            assert!(
                refused["error"].to_string().contains(problem),
                "{table} {query}: {refused}"
            );
            assert_eq!(rows().await, before, "{table} {query}: nothing is stored");
        }

        // Asked for the organization and no owning team: stored as asked, as the sharing
        // endpoint would store it.
        let (status, created) = create("?visibility=org", format!("{kind}-org")).await;
        assert_eq!(status, StatusCode::CREATED, "{table}: {created}");
        let asked: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
        assert_eq!(
            stored(asked).await,
            ("org".to_string(), None, Some(*maker_id)),
            "{table}"
        );
        assert!(
            created.get("ownerTeamId").is_none_or(Value::is_null),
            "{table}: {created}"
        );
        assert!(sees(other, asked).await, "{table}: for everybody");

        // Without the parameters nothing changes: the item is the organization's and
        // belongs to its Default access team.
        let (status, created) = create("", format!("{kind}-open")).await;
        assert_eq!(status, StatusCode::CREATED, "{table}: {created}");
        let open: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
        assert_eq!(
            stored(open).await,
            (
                "org".to_string(),
                // Environment mappings have no default team.
                (*table != "env_mappings").then_some(default_team),
                Some(*maker_id)
            ),
            "{table}"
        );
        assert!(sees(other, open).await, "{table}: visible as before");

        // The parameters belong to the create request only: an update ignores them.
        let (status, answer) = send(
            &app.router,
            auth_patch(
                &format!("{path}/{open}?visibility=private"),
                maker,
                // Agents and environment mappings are updated with the whole document.
                if matches!(*table, "agents" | "env_mappings") {
                    body(&format!("{kind}-open"))
                } else {
                    json!({ "name": format!("{kind}-open") })
                },
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{table}: {answer}");
        assert_eq!(stored(open).await.0, "org", "{table}: {answer}");
    }

    // The access a new item was created with is in its audit record. Each pass created a
    // private one, one for the team, one for the organization and one without access.
    for action in [
        "agent.created",
        "skill.created",
        "connection.created",
        "provider.created",
        "worker_profile.created",
        "env_mapping.created",
        "team.created",
    ] {
        let recorded: Vec<Value> = sqlx::query_scalar(
            "SELECT metadata FROM audit_logs WHERE org_id = $1 AND action = $2 ORDER BY id",
        )
        .bind(app.org_id)
        .bind(action)
        .fetch_all(app.store.pool())
        .await
        .unwrap();
        assert_eq!(recorded.len(), 8, "{action}: {recorded:?}");
        assert_eq!(recorded[0]["visibility"], "private", "{action}");
        assert!(recorded[0]["ownerTeamId"].is_null(), "{action}");
        assert_eq!(recorded[1]["visibility"], "team", "{action}");
        assert_eq!(recorded[1]["ownerTeamId"], json!(own_team), "{action}");
        assert_eq!(recorded[2]["visibility"], "org", "{action}");
        assert!(recorded[3].get("visibility").is_none(), "{action}");
    }
}

/// #1021: setting access with a create request needs what the sharing endpoint needs.
#[tokio::test]
async fn access_with_a_new_item_needs_the_sharing_rights() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let skill = || json!({ "name": "Unlicensed", "slug": "unlicensed", "content": "Check it." });
    // No licence for resource permissions: refused before anything is stored.
    let (status, body) = send(
        &app.router,
        post("/api/v1/skills?visibility=private", skill()),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_required", "{body}");

    // An operator may create skills but not set access (`settings:write`).
    let erin = operator(&app, "new-access-operator@test.local").await;
    let token = token_for(&app.store, app.org_id, erin.id, "erin").await;
    let (status, body) = send(
        &app.router,
        auth_post("/api/v1/skills?visibility=private", &token, skill()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(&app.router, auth_post("/api/v1/skills", &token, skill())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let stored: i64 =
        sqlx::query_scalar("SELECT count(*) FROM skills WHERE org_id = $1 AND slug = 'unlicensed'")
            .bind(app.org_id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(stored, 1, "only the request without access created a skill");
}
