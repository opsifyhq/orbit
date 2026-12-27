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
            None,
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
    let _guard = self_learning_setting().lock().await;
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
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
        let change = orbit_store::changes::NewChangeProposal {
            org_id: app.org_id,
            resource_type: "agent",
            resource_id,
            base_version: 1,
            proposed: &json!({}),
            reason: "test",
            kind: "edit",
            restore_from: None,
            author_type: "api_token",
            author_user_id: None,
            author_email: None,
            author_token_id: None,
            client: None,
        };
        let proposal = orbit_store::self_learning::NewSelfLearningProposal {
            org_id: app.org_id,
            resource_type: "agent",
            resource_id,
            source_execution_id: None,
            base_version: 1,
            before_text: "before",
            after_text: "after",
            evidence: &json!({}),
            rationale: "test",
            confidence: "medium",
            risk: "low",
            estimated_tool_calls_saved: 0,
            estimated_tokens_saved: 0,
            analyzer_version: 2,
            provider_id: None,
            model: None,
        };
        app.store
            .propose_self_learning_change(&change, &proposal)
            .await
            .unwrap();
        // A second proposal for the same version is refused as a whole: nothing of it
        // stays behind on the Changes page.
        let again = app
            .store
            .propose_self_learning_change(&change, &proposal)
            .await;
        assert!(matches!(again, Err(orbit_store::StoreError::Conflict(_))));
        let changes: i64 =
            sqlx::query_scalar("SELECT count(*) FROM change_proposals WHERE resource_id = $1")
                .bind(resource_id)
                .fetch_one(app.store.pool())
                .await
                .unwrap();
        assert_eq!(changes, 1);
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
            None,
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

/// The self-learning setting is one row for the whole database. Tests that change it
/// run one at a time.
fn self_learning_setting() -> &'static tokio::sync::Mutex<()> {
    static GUARD: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    GUARD.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[tokio::test]
async fn self_learning_settings_default_off_and_validate() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _guard = self_learning_setting().lock().await;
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

    // It can be switched off when its provider is disabled, and when it is gone.
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
            &format!("learning-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": "http://localhost:8000/v1" }),
            None,
            true,
        )
        .await
        .unwrap();
    let save = |enabled: bool| {
        send(
            &app.router,
            auth_json(
                "PUT",
                "/api/v1/settings/self-learning",
                "test-token",
                json!({ "settings": { "enabled": enabled, "mode": "propose", "providerId": provider.id, "model": "m" } }),
            ),
        )
    };
    let (status, body) = save(true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stored = app
        .store
        .get_platform_setting("self_learning")
        .await
        .unwrap()
        .unwrap();
    for gone in [false, true] {
        if gone {
            app.store
                .delete_provider(app.org_id, provider.id)
                .await
                .unwrap();
        } else {
            sqlx::query("UPDATE providers SET enabled = false WHERE id = $1")
                .bind(provider.id)
                .execute(app.store.pool())
                .await
                .unwrap();
        }
        app.store
            .set_platform_setting("self_learning", &stored, None)
            .await
            .unwrap();
        let (status, body) = save(true).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, body) = save(false).await;
        assert_eq!(status, StatusCode::OK, "gone: {gone}: {body}");
        assert_eq!(body["enabled"], false);
    }

    let (status, list) = send(&app.router, get("/api/v1/self-learning/proposals")).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(list.is_array());
    // Reset the org-wide setting for shared test databases.
    let _ = app.store.delete_platform_setting("self_learning").await;
}

/// A provider credential that cannot be decrypted stops a one-shot model call. The
/// request is not sent without it, where the provider would only answer 401.
#[tokio::test]
async fn unreadable_provider_credential_stops_the_model_call() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (result, calls) = call_model_after(
        &app,
        "UPDATE secrets SET ciphertext = 'not-a-ciphertext' WHERE reference = $1",
    )
    .await;
    assert_eq!(result.unwrap_err(), "provider credential could not be read");
    assert_eq!(calls, 0, "nothing was sent");
}

/// A provider whose stored key is no longer in the secret store stops the call too,
/// with a message that says so, instead of calling the provider without a key.
#[tokio::test]
async fn missing_provider_credential_stops_the_model_call() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (result, calls) = call_model_after(&app, "DELETE FROM secrets WHERE reference = $1").await;
    assert_eq!(result.unwrap_err(), "provider credential is missing");
    assert_eq!(calls, 0, "nothing was sent");
}

/// Stores a provider key, applies `damage` (SQL with the reference as `$1`) to it and
/// makes a one-shot model call to a loopback provider. Returns the call's result and
/// how many requests reached the provider.
async fn call_model_after(
    app: &TestApp,
    damage: &'static str,
) -> (Result<orbit_api::model_client::ModelReply, String>, usize) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let mock = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let seen = seen.clone();
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({"choices": [{"message": {"content": "{}"}}]}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let reference = format!("secret://provider/{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("sk-test-not-real"),
            "test provider key",
        )
        .await
        .unwrap();
    sqlx::query(damage)
        .bind(&reference)
        .execute(app.store.pool())
        .await
        .unwrap();
    let provider = app
        .store
        .create_provider(
            app.org_id,
            None,
            &format!("broken-key-{}", Uuid::now_v7()),
            "openai_compatible",
            &json!({ "baseUrl": format!("http://{addr}/v1") }),
            Some(&reference),
            true,
        )
        .await
        .unwrap();
    let result =
        orbit_api::model_client::call_model(&app.state, &provider, "m", "system", "user", 5, 16)
            .await;
    (result, calls.load(Ordering::SeqCst))
}

/// A finished run whose trace repeats one call, and opened `skill` when given.
async fn wasteful_run(app: &TestApp, skill: Option<&str>) -> orbit_store::ExecutionRecord {
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/agents/{}/executions", app.agent_id))
        .header("content-type", "application/json")
        .header("idempotency-key", Uuid::now_v7().to_string())
        .body(Body::from(json!({ "task": "triage" }).to_string()))
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let mut calls = vec![json!({"tool":"read","status":"completed","input":{"path":"a"}}); 3];
    calls.extend(
        skill.map(|slug| json!({"tool":"skill","status":"completed","input":{"name":slug}})),
    );
    for data in calls {
        app.store
            .append_execution_event(
                app.org_id,
                id,
                "tool_call",
                orbit_domain::LogLevel::Debug,
                "call",
                &data,
            )
            .await
            .unwrap();
    }
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(id)
        .execute(app.store.pool())
        .await
        .unwrap();
    app.store.get_execution(app.org_id, id).await.unwrap()
}

/// Analyze one run with these settings; the caller holds `self_learning_setting`.
async fn analyze(app: &TestApp, run: &orbit_store::ExecutionRecord, settings: Value) -> String {
    app.store
        .set_platform_setting("self_learning", &settings, None)
        .await
        .unwrap();
    let result = orbit_api::self_learning::analyze_execution_now(&app.state, run).await;
    let _ = app.store.delete_platform_setting("self_learning").await;
    result.unwrap().to_string()
}

async fn analysis_status(app: &TestApp, execution_id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM self_learning_analyses WHERE execution_id = $1")
        .bind(execution_id)
        .fetch_one(app.store.pool())
        .await
        .unwrap()
}

/// Two replicas share the runs: each run costs one model call, leaves one entry on the
/// Changes page and keeps its result.
#[tokio::test]
async fn replicas_analyze_a_run_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let mock = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let seen = seen.clone();
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                axum::Json(json!({"choices": [{"message": {"content": "{}"}}]}))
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
            None,
            "self-learning",
            "openai_compatible",
            &json!({ "baseUrl": format!("http://{addr}/v1") }),
            None,
            true,
        )
        .await
        .unwrap();
    let _guard = self_learning_setting().lock().await;
    let run = wasteful_run(&app, None).await;
    let settings = json!({
        "enabled": true, "resources": ["agent"], "providerId": provider.id, "model": "m",
        "enabledAt": run.created_at,
    });
    app.store
        .set_platform_setting("self_learning", &settings, None)
        .await
        .unwrap();
    let pass = || orbit_api::self_learning::analyze_pending_in(&app.state, Some(app.org_id));
    let (first, second) = tokio::join!(pass(), pass());
    let _ = app.store.delete_platform_setting("self_learning").await;
    assert_eq!(first.unwrap() + second.unwrap(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "model calls");
    assert_eq!(analysis_status(&app, run.id).await, "proposed");
    let changes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM change_proposals WHERE org_id = $1")
            .bind(app.org_id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(changes, 1);
}

/// An analysis that stopped half way is taken over, but not one that is still going.
#[tokio::test]
async fn a_stopped_analysis_is_taken_over() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _guard = self_learning_setting().lock().await;
    let settings = json!({ "enabled": true, "resources": ["agent"] });
    let run = wasteful_run(&app, None).await;
    sqlx::query(
        "INSERT INTO self_learning_analyses (execution_id, org_id, status) VALUES ($1, $2, 'running')",
    )
    .bind(run.id)
    .bind(app.org_id)
    .execute(app.store.pool())
    .await
    .unwrap();
    assert_eq!(analyze(&app, &run, settings.clone()).await, "running");
    let pending = || {
        app.store
            .list_executions_pending_self_learning(Some(app.org_id), 10)
    };
    assert!(pending().await.unwrap().is_empty());
    sqlx::query(
        "UPDATE self_learning_analyses SET created_at = now() - interval '16 minutes' WHERE execution_id = $1",
    )
    .bind(run.id)
    .execute(app.store.pool())
    .await
    .unwrap();
    assert_eq!(pending().await.unwrap().len(), 1);
    assert_eq!(analyze(&app, &run, settings.clone()).await, "proposed");
    assert_eq!(analysis_status(&app, run.id).await, "proposed");
    // A person may ask again for a run that was analyzed; the loop does not come back to it.
    assert!(pending().await.unwrap().is_empty());
    assert_eq!(analyze(&app, &run, settings).await, "no_signals");
}

async fn agent_proposals(app: &TestApp) -> Vec<orbit_store::self_learning::SelfLearningProposal> {
    app.store
        .list_self_learning_proposals(
            app.org_id,
            Some("agent"),
            Some(app.agent_id),
            None,
            None,
            50,
        )
        .await
        .unwrap()
}

/// Auto-apply is a change without a person, so change review holds it back in every mode
/// but `off`. Once applied, no person is recorded as the one who approved it.
#[tokio::test]
async fn auto_apply_respects_change_review_and_names_no_approver() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _guard = self_learning_setting().lock().await;
    let owner = owner_user(&app).await;
    let settings =
        json!({ "enabled": true, "mode": "auto_apply_instructions", "resources": ["agent"] });
    for mode in ["all", "api_tokens"] {
        app.store
            .set_change_review_policy(app.org_id, mode, true, owner.id)
            .await
            .unwrap();
        let run = wasteful_run(&app, None).await;
        assert_eq!(analyze(&app, &run, settings.clone()).await, "proposed");
        let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
        assert_eq!(agent.current_version, 1, "{mode}");
        // Clear the way for the next mode without deciding on the advice.
        sqlx::query("DELETE FROM self_learning_proposals WHERE org_id = $1")
            .bind(app.org_id)
            .execute(app.store.pool())
            .await
            .unwrap();
    }
    app.store
        .set_change_review_policy(app.org_id, "off", true, owner.id)
        .await
        .unwrap();
    let run = wasteful_run(&app, None).await;
    assert_eq!(analyze(&app, &run, settings).await, "applied");
    let proposal = agent_proposals(&app).await.remove(0);
    assert_eq!(proposal.status, "applied");
    assert_eq!(proposal.result_version, Some(2));
    assert_eq!(proposal.analyzer_version, 2);
    let change = app
        .store
        .get_change_proposal(app.org_id, proposal.change_proposal_id.unwrap())
        .await
        .unwrap();
    assert_eq!(change.status, "approved");
    assert_eq!(change.decided_by, None);
    assert_eq!(
        change.decided_by_email.as_deref(),
        Some("self-learning@orbit.local")
    );
}

/// Rejected advice does not come back, also when it was rejected on the Changes page and
/// after the agent moved on. A proposal the agent moved past expires instead of piling up.
#[tokio::test]
async fn decided_advice_is_not_proposed_again() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _guard = self_learning_setting().lock().await;
    let settings = json!({ "enabled": true, "resources": ["agent"] });
    let edit = |text: &'static str| {
        let app = &app;
        async move {
            let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
            let uri = format!("/api/v1/agents/{}", app.agent_id);
            let change_id = agent_proposals(app).await[0].change_proposal_id.unwrap();
            let change = app.store.get_change_proposal(app.org_id, change_id).await;
            let mut definition = change.unwrap().proposed;
            definition["spec"]["instructions"]["system"] = json!(text);
            let (status, body) = send(
                &app.router,
                auth_json(
                    "PATCH",
                    &uri,
                    "test-token",
                    json!({ "definition": definition }),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let edited = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
            assert_eq!(edited.current_version, agent.current_version + 1);
        }
    };

    let run = wasteful_run(&app, None).await;
    assert_eq!(analyze(&app, &run, settings.clone()).await, "proposed");
    let run = wasteful_run(&app, None).await;
    assert_eq!(analyze(&app, &run, settings.clone()).await, "no_signals");

    // The agent moves on: the open proposal expires and one takes its place.
    edit("Second version.").await;
    let run = wasteful_run(&app, None).await;
    assert_eq!(analyze(&app, &run, settings.clone()).await, "proposed");
    let proposals = agent_proposals(&app).await;
    let statuses: Vec<&str> = proposals.iter().map(|p| p.status.as_str()).collect();
    assert_eq!(statuses, ["proposed", "expired"]);
    let change_of = |index: usize| proposals[index].change_proposal_id.unwrap();
    let stale = app
        .store
        .get_change_proposal(app.org_id, change_of(1))
        .await
        .unwrap();
    assert_eq!(stale.status, "superseded");

    let (status, body) = send(
        &app.router,
        auth_json(
            "POST",
            &format!("/api/v1/change-proposals/{}/reject", change_of(0)),
            "test-token",
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run = wasteful_run(&app, None).await;
    assert_eq!(analyze(&app, &run, settings.clone()).await, "no_signals");
    edit("Third version.").await;
    let run = wasteful_run(&app, None).await;
    assert_eq!(analyze(&app, &run, settings).await, "no_signals");
    assert_eq!(agent_proposals(&app).await.len(), 2);
}

/// Turning auto-apply on weakens approvals, so `settings:write` alone is not enough
/// (#324). The same role may still turn on proposals.
#[tokio::test]
async fn turning_on_auto_apply_needs_every_permission() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _guard = self_learning_setting().lock().await;
    let writer = app
        .store
        .ensure_user(
            app.org_id,
            "auto-apply-writer@test.local",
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
    let token = token_for(&app.store, app.org_id, writer.id, "auto-apply").await;
    let save = |token: &str, settings: Value| {
        send(
            &app.router,
            auth_json(
                "PUT",
                "/api/v1/settings/self-learning",
                token,
                json!({ "settings": settings }),
            ),
        )
    };
    let auto =
        json!({ "enabled": true, "mode": "auto_apply_instructions", "resources": ["agent"] });
    let (status, body) = save(&token, auto.clone()).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = save(&token, json!({ "enabled": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Not by switching the mode afterwards, nor by widening what an owner turned on.
    let (status, body) = save(&token, json!({ "mode": "auto_apply_instructions" })).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = save("test-token", auto).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = save(&token, json!({ "resources": ["agent", "skill"] })).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = save(&token, json!({ "mode": "propose" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let _ = app.store.delete_platform_setting("self_learning").await;
}

/// An instruction change applied to a skill without review is audited as it is for an
/// agent: the proposal and the applied version.
#[tokio::test]
async fn auto_applied_skill_changes_are_audited() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _guard = self_learning_setting().lock().await;
    let slug = format!("triage-{}", Uuid::now_v7().simple());
    let skill = app
        .store
        .create_skill(
            app.org_id,
            &slug,
            "Triage",
            "Triage issues",
            "Read the issue first.",
            &json!({}),
        )
        .await
        .unwrap();
    // The agent's own skill, not one added to the run.
    sqlx::query(
        "UPDATE agent_versions SET spec = jsonb_set(spec, '{skills}', to_jsonb($2::text[])) \
         WHERE agent_id = $1",
    )
    .bind(app.agent_id)
    .bind(vec![slug.clone()])
    .execute(app.store.pool())
    .await
    .unwrap();
    let settings =
        json!({ "enabled": true, "mode": "auto_apply_instructions", "resources": ["skill"] });
    // A run that never opened the skill says nothing about it.
    let run = wasteful_run(&app, None).await;
    assert_eq!(analyze(&app, &run, settings.clone()).await, "no_signals");
    let run = wasteful_run(&app, Some(&slug)).await;
    assert_eq!(analyze(&app, &run, settings).await, "applied");
    let applied = app.store.get_skill(app.org_id, skill.id).await.unwrap();
    assert!(applied.version > skill.version);
    let actions: Vec<(String, Value)> = sqlx::query_as(
        "SELECT action, metadata FROM audit_logs WHERE org_id = $1 \
         AND action LIKE 'self_learning.proposal_%' AND metadata->>'resourceId' = $2",
    )
    .bind(app.org_id)
    .bind(skill.id.to_string())
    .fetch_all(app.store.pool())
    .await
    .unwrap();
    let mut names: Vec<&str> = actions.iter().map(|(action, _)| action.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "self_learning.proposal_applied",
            "self_learning.proposal_created"
        ]
    );
    let (_, metadata) = actions
        .iter()
        .find(|(action, _)| action == "self_learning.proposal_applied")
        .unwrap();
    assert_eq!(metadata["resourceType"], "skill");
    assert_eq!(metadata["version"], json!(applied.version));
}
