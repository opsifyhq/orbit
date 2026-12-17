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
