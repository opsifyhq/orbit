//! Agent memory management and retrieval.
use super::*;

#[tokio::test]
async fn agent_memory_can_be_curated_edited_deleted_and_cleared() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut definition = definition();
    definition["metadata"]["name"] = json!("Memory Agent");
    definition["spec"]["memory"] = json!({
        "enabled": true,
        "strategy": "short_term",
        "retentionDays": 30,
        "maxEntries": 2,
        "maxContextBytes": 600
    });
    let (status, created) = send(&app.router, post("/api/v1/agents", definition)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let agent_id = created["id"].as_str().unwrap().to_string();
    let base = format!("/api/v1/agents/{agent_id}/memory");

    let (status, page) = send(&app.router, get(&base)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["items"], json!([]));
    assert_eq!(page["config"]["enabled"], true);
    assert_eq!(page["config"]["strategy"], "short_term");
    assert_eq!(page["config"]["retentionDays"], 30);
    assert_eq!(page["config"]["maxEntries"], 2);
    assert_eq!(page["config"]["maxContextBytes"], 600);

    let (status, preference) = send(
        &app.router,
        post(
            &base,
            json!({
                "kind": "preference",
                "content": "Always report amounts in EUR."
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{preference}");
    let preference_id = preference["id"].as_str().unwrap().to_string();
    assert_eq!(preference["kind"], "preference");
    assert_eq!(preference["metadata"]["source"], "manual");

    let (status, updated) = send(
        &app.router,
        Request::builder()
            .method("PATCH")
            .uri(format!("{base}/{preference_id}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"kind": "fact", "content": "Report amounts in USD."}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["kind"], "fact");
    assert_eq!(updated["content"], "Report amounts in USD.");

    let (status, page) = send(&app.router, get(&format!("{base}?kind=fact&q=USD"))).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let (status, body) = send(&app.router, get(&format!("{base}?limit=0"))).await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
    let (status, body) = send(&app.router, get("/api/v1/change-proposals?limit=101")).await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
    // An empty filter (a cleared select in a form) is no filter.
    let (status, page) = send(&app.router, get(&format!("{base}?kind="))).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1, "{page}");

    let (status, _) = send(
        &app.router,
        post(&base, json!({ "kind": "long_term", "content": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _) = send(
        &app.router,
        post(&base, json!({ "kind": "state", "content": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _) = send(
        &app.router,
        Request::builder()
            .method("DELETE")
            .uri(format!("{base}/{preference_id}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    for content in ["Fact one", "Fact two"] {
        let (status, body) = send(
            &app.router,
            post(&base, json!({ "kind": "fact", "content": content })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let (status, cleared) = send(
        &app.router,
        Request::builder()
            .method("DELETE")
            .uri(&base)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["deleted"], 2);
    let (_, page) = send(&app.router, get(&base)).await;
    assert_eq!(page["items"], json!([]));
}

/// The agent's execution list checks its status filter like the org-wide list: an
/// unknown status is a 400, not an empty page, and a list of statuses may have spaces.
#[tokio::test]
async fn agent_execution_list_validates_its_status_filter() {
    let Some(app) = test_app(true).await else {
        return;
    };
    seed_execution(&app.store, app.org_id, app.agent_id).await;
    let base = format!("/api/v1/agents/{}/executions", app.agent_id);
    let (status, body) = send(&app.router, get(&format!("{base}?status=bogus"))).await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
    let (status, all) = send(&app.router, get(&base)).await;
    assert_eq!(status, StatusCode::OK, "{all}");
    let total = all["items"].as_array().unwrap().len();
    assert!(total > 0, "{all}");
    let first = all["items"][0]["status"].as_str().unwrap().to_string();
    let (status, page) = send(
        &app.router,
        get(&format!("{base}?status=timed_out,%20{first}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(!page["items"].as_array().unwrap().is_empty(), "{page}");
}
