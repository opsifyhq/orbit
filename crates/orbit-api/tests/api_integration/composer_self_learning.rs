//! Guided composer and self-learning API contracts.
use super::*;

#[tokio::test]
async fn composer_falls_back_deterministically_and_never_grants_capabilities() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        auth_json(
            "POST",
            "/api/v1/composer/draft",
            "test-token",
            json!({
                "resource": "agent",
                "useModel": false,
                "answers": {
                    "purpose": "Review pull requests",
                    "audience": "Reviewer",
                    "capabilities": ["repo.push"],
                    "requiredTools": ["kubectl", "not-a-tool"],
                    "constraints": "Never approve without reading the diff"
                }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provenance"]["fallback"], true);
    assert_eq!(body["rendered"]["spec"]["autonomy"]["level"], 2);
    assert_eq!(body["rendered"]["spec"]["connectors"], json!([]));
    assert_eq!(
        body["rendered"]["spec"]["requiredTools"],
        json!(["kubectl"])
    );
    assert!(body["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap().contains("capabilities")));
    assert!(body["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap().contains("not-a-tool")));
    assert!(body["provenance"]["inputHash"].as_str().unwrap().len() == 64);
}

#[tokio::test]
async fn composer_model_json_is_untrusted_and_invalid_json_falls_back() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let mock = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            axum::Json(json!({
                "choices": [{"message": {"content": "not json at all"}}],
                "usage": {"total_tokens": 7}
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let provider = app
        .store
        .create_provider(
            app.org_id,
            &format!("composer-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": format!("http://{addr}/v1") }),
            None,
            true,
        )
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_json(
            "POST",
            "/api/v1/composer/draft",
            "test-token",
            json!({
                "resource": "skill",
                "providerId": provider.id,
                "model": "test-model",
                "useModel": true,
                "answers": { "purpose": "Triage issues", "requiredTools": [] }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provenance"]["fallback"], true);
    assert_eq!(body["provenance"]["tokens"], 7);
    assert!(body["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap().contains("invalid")));
    assert_eq!(body["rendered"]["files"], json!({}));
}

#[tokio::test]
async fn self_learning_settings_default_off_and_validate() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(&app.router, get("/api/v1/settings/self-learning")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["mode"], "propose");

    let (status, body) = send(
        &app.router,
        auth_json(
            "PUT",
            "/api/v1/settings/self-learning",
            "test-token",
            json!({ "settings": { "enabled": true, "mode": "auto_apply_instructions", "minToolCalls": 2, "minTokens": 100 } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);

    let (status, _) = send(
        &app.router,
        auth_json(
            "PUT",
            "/api/v1/settings/self-learning",
            "test-token",
            json!({ "settings": { "mode": "yolo" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, list) = send(&app.router, get("/api/v1/self-learning/proposals")).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(list.is_array());
    // Reset the org-wide setting for shared test databases.
    let _ = app.store.delete_platform_setting("self_learning").await;
}

/// Drafting with a model spends the provider's credential, so it needs use rights on
/// the provider like an execution does. Someone who cannot see a private provider gets
/// the deterministic template, and the provider is never called.
#[tokio::test]
async fn composer_does_not_call_a_provider_the_caller_cannot_use() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    let mock = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let seen = seen.clone();
            async move {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                axum::Json(json!({
                    "choices": [{"message": {"content": "not json at all"}}],
                    "usage": {"total_tokens": 7}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let provider = app
        .store
        .create_provider(
            app.org_id,
            &format!("composer-private-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": format!("http://{addr}/v1") }),
            None,
            true,
        )
        .await
        .unwrap();
    let owner = owner_user(&app).await;
    make_private(&app.store, app.org_id, "providers", provider.id, owner.id).await;
    let member = operator(&app, "composer-member@test.local").await;
    let token = token_for(&app.store, app.org_id, member.id, "composer").await;
    let (status, body) = send(
        &app.router,
        auth_json(
            "POST",
            "/api/v1/composer/draft",
            &token,
            json!({
                "resource": "skill",
                "providerId": provider.id,
                "model": "test-model",
                "useModel": true,
                "answers": { "purpose": "Triage issues", "requiredTools": [] }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provenance"]["fallback"], true, "{body}");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "{body}");
    assert!(
        body["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("not found")),
        "{body}"
    );
}

/// Choosing the self-learning provider makes the platform spend its credential, so a
/// settings writer needs use rights on it; a private provider of someone else reads as
/// not found.
#[tokio::test]
async fn self_learning_settings_refuse_a_provider_the_caller_cannot_use() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let provider = app
        .store
        .create_provider(
            app.org_id,
            &format!("learning-private-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": "http://provider.example.test/v1" }),
            None,
            true,
        )
        .await
        .unwrap();
    let owner = owner_user(&app).await;
    make_private(&app.store, app.org_id, "providers", provider.id, owner.id).await;
    let writer = app
        .store
        .ensure_user(
            app.org_id,
            "learning-writer@test.local",
            "Writer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let role = format!("Settings writer {}", Uuid::now_v7());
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
    let token = token_for(&app.store, app.org_id, writer.id, "learning").await;
    let (status, body) = send(
        &app.router,
        auth_json(
            "PUT",
            "/api/v1/settings/self-learning",
            &token,
            json!({ "settings": { "providerId": provider.id, "model": "m" } }),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    assert_eq!(body["error"]["details"][0]["path"], "providerId", "{body}");
    let stored = app
        .store
        .get_platform_setting("self_learning")
        .await
        .unwrap()
        .unwrap_or_default();
    assert_ne!(stored["providerId"], json!(provider.id), "{stored}");
}

/// The proposal list applies its limit to what the caller may see, not before: a newer
/// proposal on a private agent no longer empties a page of one. An out-of-range limit
/// is a 400, as elsewhere (#443), instead of being clamped.
#[tokio::test]
async fn self_learning_list_limits_what_the_caller_can_see() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, &format!("alice-{}@example.test", Uuid::now_v7())).await;
    let bob = operator(&app, &format!("bob-{}@example.test", Uuid::now_v7())).await;
    let private_agent = create_demo_agent(&app.store, app.org_id, alice.id).await;
    make_private(&app.store, app.org_id, "agents", private_agent, alice.id).await;
    for resource_id in [app.agent_id, private_agent] {
        app.store
            .create_self_learning_proposal(&orbit_store::self_learning::NewSelfLearningProposal {
                org_id: app.org_id,
                resource_type: "agent",
                resource_id,
                source_execution_id: None,
                base_version: 1,
                change_proposal_id: None,
                before_text: "before",
                after_text: "after",
                evidence: &json!({}),
                rationale: "test",
                confidence: "medium",
                risk: "low",
                estimated_tool_calls_saved: 0,
                estimated_tokens_saved: 0,
                provider_id: None,
                model: None,
            })
            .await
            .unwrap();
    }
    let token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/self-learning/proposals?limit=1", &token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body.as_array().unwrap();
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(items[0]["resourceId"], app.agent_id.to_string());
    for limit in ["0", "100000"] {
        let (status, body) = send(
            &app.router,
            auth_get(
                &format!("/api/v1/self-learning/proposals?limit={limit}"),
                &token,
            ),
        )
        .await;
        assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
    }
}
