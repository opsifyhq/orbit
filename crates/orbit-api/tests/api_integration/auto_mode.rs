use super::*;

/// Auto mode is one organization-wide setting: tests that write it or read its status
/// take turns, or one test's settings decide another test's calls.
static AUTO_MODE_SETTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn auto_mode_settings_and_worker_decision_endpoint() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let _serial = AUTO_MODE_SETTING.lock().await;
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
            None,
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

    // The provider is gone: auto mode can still be switched off, but not be saved as on.
    app.store
        .delete_provider(app.org_id, provider.id)
        .await
        .unwrap();
    for (enabled, expected) in [
        (true, StatusCode::UNPROCESSABLE_ENTITY),
        (false, StatusCode::OK),
    ] {
        let mut off = settings.clone();
        off["settings"]["enabled"] = json!(enabled);
        let (status, body) = send(
            &app.router,
            auth_json("PUT", "/api/v1/settings/auto-mode", "test-token", off),
        )
        .await;
        assert_eq!(status, expected, "{body}");
    }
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
    let _serial = AUTO_MODE_SETTING.lock().await;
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

/// The recent decisions a caller without audit access sees are the newest ones they may
/// view, not the visible part of the newest ten: decisions on hidden executions above
/// them do not push them out of the list.
#[tokio::test]
async fn auto_mode_status_looks_past_hidden_decisions() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = AUTO_MODE_SETTING.lock().await;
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
    for execution in std::iter::once(shown).chain(std::iter::repeat_n(hidden, 12)) {
        app.store
            .append_audit_log(
                app.org_id,
                "system",
                None,
                None,
                "auto_mode.decision",
                Some("execution"),
                Some(execution),
                json!({ "decision": "allow" }),
                None,
                None,
            )
            .await
            .unwrap();
    }
    let token = token_for(&app.store, app.org_id, viewer.id, "viewer").await;
    let (status, body) = send(
        &app.router,
        auth_get("/api/v1/settings/auto-mode/status", &token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let recent = body["recent"].as_array().unwrap();
    assert_eq!(recent.len(), 1, "{body}");
    assert_eq!(recent[0]["executionId"], shown.to_string(), "{body}");
    let (status, body) = send(&app.router, get("/api/v1/settings/auto-mode/status")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["recent"].as_array().unwrap().len(), 10, "{body}");
}

/// A role with settings:write but not every permission may tighten approval controls,
/// not weaken them: turning auto mode on, or letting a proposer approve their own change,
/// needs every permission (an Owner), like the other approval settings (#324).
#[tokio::test]
async fn weakening_approval_controls_needs_every_permission() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let _serial = AUTO_MODE_SETTING.lock().await;
    remove_auto_mode_settings(&app).await;
    let writer = app
        .store
        .ensure_user(
            app.org_id,
            &format!("settings-writer-{}@example.test", Uuid::now_v7()),
            "Writer",
            orbit_domain::UserRole::Viewer,
        )
        .await
        .unwrap();
    let role = format!("Settings writer {}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &[
                "settings:read".to_string(),
                "settings:write".to_string(),
                "agents:read".to_string(),
                "providers:read".to_string(),
            ],
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, writer.id, &role)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, writer.id, "settings-writer").await;
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
            &format!("reviewer-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": "http://127.0.0.1:9/v1" }),
            None,
            true,
        )
        .await
        .unwrap();
    let put = |path: &'static str, token: Option<&str>, body: Value| match token {
        Some(token) => auth_json("PUT", path, token, body),
        None => put(path, body),
    };

    let enable =
        json!({ "settings": { "enabled": true, "providerId": provider.id, "model": "reviewer" } });
    let (status, body) = send(
        &app.router,
        put("/api/v1/settings/auto-mode", Some(&token), enable.clone()),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = send(&app.router, put("/api/v1/settings/auto-mode", None, enable)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Switching it off again tightens approvals: the writer may.
    let (status, body) = send(
        &app.router,
        put(
            "/api/v1/settings/auto-mode",
            Some(&token),
            json!({ "settings": { "enabled": false } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    remove_auto_mode_settings(&app).await;

    let review = |require: bool| json!({ "mode": "off", "requireDifferentReviewer": require });
    let (status, body) = send(
        &app.router,
        put("/api/v1/settings/change-review", None, review(true)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app.router,
        put(
            "/api/v1/settings/change-review",
            Some(&token),
            review(false),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = send(
        &app.router,
        put("/api/v1/settings/change-review", None, review(false)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Turning the rule back on tightens the policy.
    let (status, body) = send(
        &app.router,
        put("/api/v1/settings/change-review", Some(&token), review(true)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Naming a provider in the auto mode settings spends its credential, so a provider
/// the writer cannot use is refused at providerId, as one they cannot see is not found,
/// even while auto mode stays off.
#[tokio::test]
async fn auto_mode_settings_need_use_of_the_provider_they_name() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = AUTO_MODE_SETTING.lock().await;
    let writer = app
        .store
        .ensure_user(
            app.org_id,
            &format!("auto-provider-{}@example.test", Uuid::now_v7()),
            "Writer",
            orbit_domain::UserRole::Viewer,
        )
        .await
        .unwrap();
    let role = format!("Auto provider writer {}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &[
                "settings:read".to_string(),
                "settings:write".to_string(),
                "providers:read".to_string(),
            ],
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, writer.id, &role)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, writer.id, "auto-provider").await;
    let owner = owner_user(&app).await;
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
            &format!("private-reviewer-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": "http://127.0.0.1:9/v1" }),
            None,
            true,
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "providers", provider.id, owner.id).await;
    let (status, body) = send(
        &app.router,
        auth_json(
            "PUT",
            "/api/v1/settings/auto-mode",
            &token,
            json!({ "settings": { "enabled": false, "providerId": provider.id } }),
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
    assert_eq!(
        body["error"]["details"][0]["message"], "provider not found",
        "{body}"
    );
}

/// A settings value of the wrong type is refused without echoing it: it may be a
/// credential pasted into the wrong field.
#[tokio::test]
async fn settings_errors_do_not_echo_the_refused_value() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = AUTO_MODE_SETTING.lock().await;
    for path in [
        "/api/v1/settings/auto-mode",
        "/api/v1/settings/self-learning",
    ] {
        let (status, body) = send(
            &app.router,
            put(
                path,
                json!({ "settings": { "enabled": "sk-pasted-credential" } }),
            ),
        )
        .await;
        assert_envelope(
            status,
            &body,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
        );
        assert!(!body.to_string().contains("sk-pasted"), "{path}: {body}");
    }
}
