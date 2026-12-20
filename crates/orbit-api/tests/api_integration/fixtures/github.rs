//! A controlled GitHub: the stand-in that records issue writes, and a private connection to it.

use crate::*;

pub(crate) type RecordedIssueWrites = Arc<std::sync::Mutex<Vec<(String, Value)>>>;

pub(crate) async fn github_outcome_fixture(app: &TestApp) -> (Uuid, RecordedIssueWrites) {
    let (team, writes, _) = github_outcome_fixture_on(app, "").await;
    (team, writes)
}

/// [`github_outcome_fixture`] with the connection's `baseUrl` ending in `api_path`
/// (`/api/v3` is how a GitHub Enterprise Server is addressed). Also returns the origin of
/// the stand-in, the instance its pull request links are on.
pub(crate) async fn github_outcome_fixture_on(
    app: &TestApp,
    api_path: &str,
) -> (Uuid, RecordedIssueWrites, String) {
    let writes: RecordedIssueWrites = Arc::default();
    let recorded = writes.clone();
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let recorded = recorded.clone();
        async move {
            let method = request.method().clone();
            let path = request.uri().path().to_string();
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            if method != axum::http::Method::GET {
                recorded
                    .lock()
                    .unwrap()
                    .push((path, serde_json::from_slice(&body).unwrap_or(Value::Null)));
            }
            axum::Json(json!({
                "number": 1,
                "labels": [{ "name": "agent-in-progress" }, { "name": "keep-me" }]
            }))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .expect("github connector");
    let connection = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            &format!("cancel-outcome-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}{api_path}") }),
            &[],
            None,
            None,
        )
        .await
        .unwrap();
    let team = make_team(
        app,
        vec![app.agent_id],
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection.id,
            "repository": "acme/app", "pollSeconds": 3600
        } }),
    )
    .await;

    (team, writes, format!("http://{addr}"))
}

pub(crate) async fn private_github_connection(app: &TestApp, owner: Uuid, name: &str) -> Uuid {
    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .expect("github connector");
    let reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("dummy-token"),
            "test",
        )
        .await
        .unwrap();
    let connection = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            name,
            &json!({ "baseUrl": "https://127.0.0.1:9" }),
            &[],
            Some(&reference),
            Some(owner),
        )
        .await
        .unwrap();
    make_private(&app.store, app.org_id, "connections", connection.id, owner).await;
    connection.id
}
