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
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/agents/{}/executions", app.agent_id))
        .header("content-type", "application/json")
        .header("idempotency-key", Uuid::now_v7().to_string())
        .body(Body::from(json!({ "task": "triage" }).to_string()))
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    // Enough tokens for a signal, and the skill the run used.
    sqlx::query(
        "UPDATE executions SET status = 'succeeded', finished_at = now(), skills = $2, \
         usage = $3 WHERE id = $1",
    )
    .bind(execution_id)
    .bind(vec![slug.clone()])
    .bind(json!({ "totalTokens": 5000 }))
    .execute(app.store.pool())
    .await
    .unwrap();
    let execution = app
        .store
        .get_execution(app.org_id, execution_id)
        .await
        .unwrap();
    app.store
        .set_platform_setting(
            "self_learning",
            &json!({ "enabled": true, "mode": "auto_apply_instructions", "resources": ["skill"] }),
            None,
        )
        .await
        .unwrap();
    let result = orbit_api::self_learning::analyze_execution_now(&app.state, &execution).await;
    let _ = app.store.delete_platform_setting("self_learning").await;
    assert_eq!(result, Ok("applied"));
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
