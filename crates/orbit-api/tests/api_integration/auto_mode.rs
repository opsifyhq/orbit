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
