//! Intake over the worker API (#743, ADR 0024): the statuses a worker of any release sees.
//! What admission answers is tested where the worker's client is
//! (`services/worker/src/intake.rs`).

use super::*;
use orbit_contracts::intake::{testing::shapes, MAX_REQUEST_BYTES};
use orbit_store::intake_control::IntakeOperator;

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
    assert_eq!(grant["version"], 1);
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

    // A reader says that it has read everything; without the field it says nothing.
    let caught_up = || async {
        let status = app.store.intake_status(app.org_id, source).await;
        status.unwrap().caught_up_at
    };
    let (status, body) = call(&token, path("renew"), current()).await;
    assert_eq!((status, &body["held"]), (StatusCode::OK, &json!(true)));
    assert_eq!(caught_up().await, None);
    let says = json!({ "generation": 1, "caughtUp": true });
    let (status, body) = call(&token, path("renew"), says).await;
    assert_eq!((status, &body["held"]), (StatusCode::OK, &json!(true)));
    assert!(caught_up().await.is_some());

    // Paused: said in the answer, at both places a reader asks. The lease stands.
    let by = IntakeOperator {
        reason: "maintenance".into(),
        ..Default::default()
    };
    let pause = |paused: bool| {
        app.store
            .pause_intake_source(app.org_id, source, paused, &by)
    };
    assert!(pause(true).await.unwrap());
    let place = auth_get(&path("checkpoint?generation=1"), &token);
    let (status, body) = send(&app.router, place).await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "lease": "paused" }))
    );
    let mut next = batch.clone();
    next["order"]["after"] = json!(1);
    let (status, body) = call(&token, batches(), next.clone()).await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "answer": "paused" }))
    );
    let (status, body) = call(&token, path("renew"), current()).await;
    assert_eq!((status, &body["held"]), (StatusCode::OK, &json!(true)));
    assert!(pause(false).await.unwrap());
    let (status, body) = call(&token, batches(), next).await;
    assert_eq!(
        (status, &body["answer"]),
        (StatusCode::OK, &json!("stored"))
    );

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

#[tokio::test]
async fn incident_review_fences_competing_operators_and_requires_new_observations() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let admin = token_for(&app.store, app.org_id, owner.id, "review").await;
    let read = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "review-reader",
        &["audit:read"],
    )
    .await;
    let viewer = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "run-reader",
        &["executions:read"],
    )
    .await;
    let profile = d2_profile(&app, &format!("incident-{}", Uuid::now_v7())).await;
    let worker = reader_token(&app, Some(profile)).await;
    let source = app
        .store
        .create_intake_source(app.org_id, Some(profile), &shapes::kubernetes())
        .await
        .unwrap();
    let lease = format!("/api/v1/worker/intake/sources/{source}/lease");
    let (status, grant) = send(
        &app.router,
        auth_post(&lease, &worker, json!({"workerId":"observer"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{grant}");
    let observe = |after: u64, attention: bool| {
        auth_post(
            "/api/v1/worker/intake/batches",
            &worker,
            json!({
                "contract":1,"tenant":app.org_id,"source":source,
                "order":{"by":"reader","generation":grant["generation"],"after":after},
                "checkpoint":after.to_string(),
                "records":[{"kind":"state","key":"private-key","revision":{"order":"opaque","value":after.to_string()},"present":true,"attention":attention,"payload":{"message":"private-text"}}]
            }),
        )
    };
    for answer in ["stored", "duplicate"] {
        let (status, body) = send(&app.router, observe(0, true)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["answer"], answer, "{body}");
    }
    let path = "/api/v1/incidents";
    assert_eq!(
        send(&app.router, auth_get(path, &viewer)).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, list) = send(&app.router, auth_get(path, &read)).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(!list.to_string().contains("private-"));
    let rows: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["sourceId"] == json!(source))
        .collect();
    assert_eq!(rows.len(), 1);
    let id = rows[0]["id"].as_str().unwrap();
    let history = format!("{path}/{id}/history");
    let request = |token: &str, version: i64, sequence: i64, phase: &str| {
        auth_post(
            &history,
            token,
            json!({
                "expectedVersion":version,"observedSequence":sequence,"phase":phase,"severity":"warning"
            }),
        )
    };
    assert_eq!(
        send(&app.router, request(&read, 1, 1, "investigating"))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let investigate = || send(&app.router, request(&admin, 1, 1, "investigating"));
    let (a, b) = tokio::join!(investigate(), investigate());
    assert!(
        matches!(
            (a.0, b.0),
            (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)
        ),
        "{a:?} {b:?}"
    );
    assert_eq!(
        send(&app.router, request(&admin, 2, 1, "observing"))
            .await
            .1,
        json!(3)
    );
    assert_eq!(
        send(&app.router, request(&admin, 3, 1, "resolved")).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(&app.router, observe(1, false)).await.1["answer"],
        "stored"
    );
    assert_eq!(
        send(&app.router, request(&admin, 3, 1, "resolved")).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(&app.router, request(&admin, 3, 2, "resolved")).await.1,
        json!(4)
    );
    let (status, rows) = send(&app.router, auth_get(&format!("{history}?after=3"), &read)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["ownerId"], json!(owner.id));
    assert_eq!(rows[0]["phase"], "resolved");
    assert_eq!(
        send(&app.router, observe(2, true)).await.1["answer"],
        "stored"
    );
    let (_, list) = send(&app.router, auth_get(path, &read)).await;
    assert!(list
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["sourceId"] == json!(source) && r["id"] != id && r["phase"] == "reopened"));
}

#[tokio::test]
async fn incident_review_paginates_latest_first_without_changing_legacy_cursors() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let pool = app.store.pool();
    let source = app
        .store
        .create_intake_source(app.org_id, None, &shapes::kubernetes())
        .await
        .unwrap();
    // Equal timestamps force the second page to use the ID tie-breaker.
    sqlx::query(
        "INSERT INTO intake_records(source_id,key,present,attention,payload)
                 SELECT $1,i::text,true,true,'{}' FROM generate_series(1,101)i",
    )
    .bind(source)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO intake_openings(source_id,key,occurrence)
                 SELECT source_id,key,1 FROM intake_records WHERE source_id=$1",
    )
    .bind(source)
    .execute(pool)
    .await
    .unwrap();
    let mut ids: Vec<Uuid> = sqlx::query_scalar("INSERT INTO incidents(org_id,source_id,key,occurrence)
                 SELECT $1,source_id,key,occurrence FROM intake_openings WHERE source_id=$2 RETURNING id")
        .bind(app.org_id).bind(source).fetch_all(pool).await.unwrap();
    ids.sort_unstable();
    sqlx::query("INSERT INTO incident_transitions(incident_id,version,recorded_at,observed_sequence,phase,severity)
                 SELECT id,1,now(),1,'open','warning' FROM incidents WHERE source_id=$1")
        .bind(source).execute(pool).await.unwrap();
    let newest = ids[100];
    let owner = owner_user(&app).await;
    sqlx::query("INSERT INTO incident_transitions(incident_id,version,owner_id,observed_sequence,phase,severity)
                 SELECT $1,i,$2,1,'investigating','critical' FROM generate_series(2,101)i")
        .bind(newest).bind(owner.id).execute(pool).await.unwrap();

    let list = "/api/v1/incidents";
    let history = format!("{list}/{newest}/history");
    let read = |url: String| send(&app.router, get(&url));
    let (status, page) = read(format!("{list}?recent=true")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page.as_array().unwrap().len(), 100);
    assert_eq!(page[0]["id"], json!(newest));
    assert_eq!(page[0]["severity"], "critical");
    assert_eq!(page[99]["id"], json!(ids[1]));
    let time = page[99]["recordedAt"].as_str().unwrap();
    let (status, last) = read(format!(
        "{list}?recent=true&beforeTime={time}&beforeId={}",
        ids[1]
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{last}");
    assert_eq!(last.as_array().unwrap().len(), 1);
    assert_eq!(last[0]["id"], json!(ids[0]));
    assert_eq!(
        read(format!("{list}?after={}", ids[99])).await.1[0]["id"],
        json!(newest)
    );
    assert_eq!(
        read(format!("{history}?recent=true")).await.1[0]["version"],
        101
    );
    assert_eq!(
        read(format!("{history}?recent=true&before=2")).await.1[0]["version"],
        1
    );
    assert_eq!(read(format!("{history}?after=1")).await.1[0]["version"], 2);
    for url in [
        format!("{list}?recent=true&beforeId={newest}"),
        format!("{list}?recent=true&after={newest}"),
        format!("{history}?recent=true&after=1"),
        format!("{history}?recent=true&before=0"),
        format!("{history}?before=2"),
    ] {
        assert_eq!(read(url.clone()).await.0, StatusCode::BAD_REQUEST, "{url}");
    }
    let other = test_app(true).await.unwrap();
    assert_eq!(
        send(&other.router, get(&format!("{list}?recent=true")))
            .await
            .1,
        json!([])
    );
    assert_eq!(
        send(&other.router, get(&format!("{history}?recent=true")))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}
