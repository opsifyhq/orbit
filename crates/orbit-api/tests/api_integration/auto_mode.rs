use super::*;

#[tokio::test]
async fn auto_mode_settings_and_worker_decision_endpoint() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let mock = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            axum::Json(json!({
                "choices": [{"message": {"content": "{\"decision\":\"allow\",\"risk\":\"low\",\"reason\":\"read-only\",\"impact\":\"none\"}"}}],
                "usage": {"total_tokens": 9}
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
            &format!("auto-mode-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": format!("http://{addr}/v1") }),
            None,
            true,
        )
        .await
        .unwrap();

    // An earlier run on this database may have ended with it on.
    remove_auto_mode_settings(&app).await;
    let (status, body) = send(&app.router, get("/api/v1/settings/auto-mode")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);

    let settings = json!({
        "settings": {
            "enabled": true,
            "protocol": "openai_compatible",
            "providerId": provider.id,
            "model": "reviewer",
            "timeoutSeconds": 5,
            "maxOutputTokens": 64,
            "fallback": "ask",
            "maxCallsPerExecution": 5,
            "maxTokensPerExecution": 1000
        }
    });
    let (status, body) = send(
        &app.router,
        auth_json(
            "PUT",
            "/api/v1/settings/auto-mode",
            "test-token",
            settings.clone(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["providerId"], provider.id.to_string());
    assert!(body.get("credential").is_none());

    let (status, body) = send(
        &app.router,
        auth_json(
            "POST",
            "/api/v1/settings/auto-mode/test",
            "test-token",
            json!({ "settings": settings["settings"].clone() }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["decision"], "allow");
    assert_eq!(body["model"], "reviewer");

    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            None,
            "auto-mode-test",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let execution_id = new_execution(&app, app.agent_id).await;
    app.store
        .claim_execution(execution_id, "auto-mode-worker")
        .await
        .unwrap()
        .expect("queued");
    app.store
        .bind_execution_worker_token(execution_id, token.id)
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{execution_id}/decision"),
            &issued.token,
            Some(json!({
                "tool": "bash",
                "effect": "external_side_effect",
                "arguments": { "command": "ls", "token": "do-not-send" }
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["decision"], "allow");
    assert_eq!(body["source"], "model");
    assert_eq!(body["tokens"], 9);

    let events = app
        .store
        .list_execution_events(app.org_id, execution_id, 0, 50)
        .await
        .unwrap();
    assert!(events.iter().any(|event| {
        event.data.get("source").and_then(Value::as_str) == Some("auto_mode")
            && event.data.get("outcome").and_then(Value::as_str) == Some("allow")
            && !event.data.to_string().contains("do-not-send")
    }));

    let (status, body) = send(&app.router, get("/api/v1/settings/auto-mode/status")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    let recent = body["recent"].as_array().unwrap();
    assert_eq!(recent.len(), 1, "{body}");
    assert_eq!(recent[0]["executionId"], execution_id.to_string());
    assert_eq!(recent[0]["decision"], "allow");
    assert_eq!(recent[0]["model"], "reviewer");
    assert_eq!(recent[0]["tokens"], 9);
    remove_auto_mode_settings(&app).await;
}

async fn remove_auto_mode_settings(app: &TestApp) {
    sqlx::query("DELETE FROM platform_settings WHERE key = 'auto_mode'")
        .execute(app.store.pool())
        .await
        .unwrap();
}

/// The recent auto mode decisions name executions and the model's reasons: a caller
/// without audit access sees only decisions on executions they may view.
#[tokio::test]
async fn auto_mode_status_shows_only_decisions_on_visible_executions() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, &format!("alice-{}@example.test", Uuid::now_v7())).await;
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
    let private_agent = create_demo_agent(&app.store, app.org_id, alice.id).await;
    make_private(&app.store, app.org_id, "agents", private_agent, alice.id).await;
    let hidden = seed_execution(&app.store, app.org_id, private_agent).await;
    let shown = seed_execution(&app.store, app.org_id, app.agent_id).await;
    for execution in [shown, hidden] {
        app.store
            .append_audit_log(
                app.org_id,
                "system",
                None,
                None,
                "auto_mode.decision",
                Some("execution"),
                Some(execution),
                json!({ "decision": "allow", "reason": "private reasoning" }),
                None,
                None,
            )
            .await
            .unwrap();
    }
    let ids = |body: &Value| -> Vec<String> {
        body["recent"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["executionId"].as_str().unwrap_or_default().to_string())
            .collect()
    };
    let token = token_for(&app.store, app.org_id, viewer.id, "viewer").await;
    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/settings/auto-mode/status", &token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), [shown.to_string()], "{body}");
    let (status, body) = send(&app.router, get("/api/v1/settings/auto-mode/status")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(ids(&body).contains(&hidden.to_string()), "{body}");
}
