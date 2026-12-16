//! Intake over the worker API (#743, ADR 0024): the statuses a worker of any release sees.
//! What admission answers is tested where the worker's client is
//! (`services/worker/src/intake.rs`).

use super::*;
use orbit_contracts::intake::{testing::shapes, MAX_REQUEST_BYTES};

async fn reader_token(app: &TestApp, profile: Option<Uuid>) -> String {
    let issued = orbit_security::issue_worker_token();
    app.store
        .create_worker_token(
            app.org_id,
            profile,
            &format!("reader-{}", Uuid::now_v7()),
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    issued.token
}

#[tokio::test]
async fn the_worker_intake_routes_answer_with_documented_statuses() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let profile = d2_profile(&app, &format!("readers-{}", Uuid::now_v7())).await;
    let other = d2_profile(&app, &format!("others-{}", Uuid::now_v7())).await;
    let source = app
        .store
        .create_intake_source(app.org_id, Some(profile), &shapes::kafka())
        .await
        .unwrap();
    let token = reader_token(&app, Some(profile)).await;
    let path = |call: &str| format!("/api/v1/worker/intake/sources/{source}/{call}");
    let call = |token: &str, path: String, body: Value| {
        let request = auth_post(&path, token, body);
        let router = app.router.clone();
        async move { send(&router, request).await }
    };
    let ask = || json!({ "workerId": "one" });

    // Not this token's source: it does not exist for it.
    let strangers = [
        reader_token(&app, None).await,
        reader_token(&app, Some(other)).await,
    ];
    for stranger in &strangers {
        let (status, body) = call(stranger, path("lease"), ask()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"]["code"], "not_found");
    }
    let (status, _) = call("orbit_wk_none", path("lease"), ask()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, grant) = call(&token, path("lease"), ask()).await;
    assert_eq!(status, StatusCode::OK, "{grant}");
    assert_eq!(grant["generation"], 1);
    assert_eq!(grant["tenant"], json!(app.org_id));
    let (status, body) = call(&token, path("lease"), json!({ "workerId": "two" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _) = call(&token, path("lease"), json!({ "workerId": " " })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // The lease of another token is gone, and stays with whoever has it.
    let current = || json!({ "generation": 1 });
    for stranger in &strangers {
        let (status, body) = call(stranger, path("renew"), current()).await;
        assert_eq!((status, &body["held"]), (StatusCode::OK, &json!(false)));
        let (status, _) = call(stranger, path("release"), current()).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let place = auth_get(&path("checkpoint?generation=1"), stranger);
        let (status, body) = send(&app.router, place).await;
        assert_eq!((status, body), (StatusCode::OK, json!({ "lease": "lost" })));
    }
    let place = auth_get(&path("checkpoint?generation=1"), &token);
    let (status, body) = send(&app.router, place).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "lease": "held", "sequence": 0, "position": null })
    );

    // Every answer of admission is a 200.
    let batches = || "/api/v1/worker/intake/batches".to_string();
    let batch = json!({
        "contract": 1, "tenant": app.org_id, "source": source,
        "order": { "by": "reader", "generation": 1, "after": 0 },
        "records": [{ "kind": "event", "key": "a", "payload": "a\u{0}b" }],
    });
    let (status, body) = call(&strangers[1], batches(), batch.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "answer": "refused", "reason": "unknown_source" })
    );
    let (status, body) = call(&token, batches(), batch.clone()).await;
    assert_eq!(
        (status, &body["answer"]),
        (StatusCode::OK, &json!("stored"))
    );
    let (status, body) = call(&token, batches(), batch.clone()).await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "answer": "duplicate" }))
    );
    let (status, body) = call(&token, batches(), json!({ "contract": 2 })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["reason"], "unsupported_version");

    // No batch: an error in the envelope.
    let broken = Request::builder()
        .method("POST")
        .uri(batches())
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from("{"))
        .unwrap();
    let (status, body) = send(&app.router, broken).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");
    let (status, body) = call(&token, batches(), json!("x".repeat(MAX_REQUEST_BYTES))).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body["error"]["code"], "payload_too_large");

    sqlx::query("UPDATE worker_profiles SET enabled = false WHERE id = $1")
        .bind(profile)
        .execute(app.store.pool())
        .await
        .unwrap();
    for (call_path, body) in [
        (path("lease"), ask()),
        (path("renew"), current()),
        (path("release"), current()),
        (batches(), batch),
    ] {
        let (status, body) = call(&token, call_path.clone(), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{call_path}: {body}");
        assert_eq!(body["error"]["code"], "forbidden");
    }
    let place = auth_get(&path("checkpoint?generation=1"), &token);
    assert_eq!(send(&app.router, place).await.0, StatusCode::FORBIDDEN);
}
