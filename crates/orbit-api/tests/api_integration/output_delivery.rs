//! Output delivery.
use super::*;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{post as route_post, put as route_put};
use orbit_api::output_delivery::deliver_pending;
use orbit_security::SecretValue;
use orbit_store::Output;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::Mutex as StdMutex;

/// deliver_pending is global across orgs; serialize these tests so counts are exact.
pub(super) fn guard() -> &'static tokio::sync::Mutex<()> {
    static GUARD: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    GUARD.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// The test hooks listen on 127.0.0.1, which the outbound guard (#142) refuses unless
/// the app's policy exempts it.
pub(super) async fn delivery_app() -> Option<TestApp> {
    test_app_allowing_loopback().await
}

#[derive(Clone)]
pub(super) struct Hook {
    url: String,
    hits: Arc<StdMutex<Vec<HeaderMap>>>,
    bodies: Arc<StdMutex<Vec<String>>>,
    pub(super) status: Arc<AtomicU16>,
    delay_ms: Arc<AtomicU64>,
}

impl Hook {
    pub(super) fn count(&self) -> usize {
        self.hits.lock().unwrap().len()
    }

    /// The scheme, host and port, as an S3 endpoint has them.
    fn origin(&self) -> String {
        let mut url = reqwest::Url::parse(&self.url).unwrap();
        url.set_path("");
        url.to_string()
    }
}

pub(super) async fn start_hook() -> Hook {
    let hook = Hook {
        url: String::new(),
        hits: Arc::new(StdMutex::new(Vec::new())),
        bodies: Arc::new(StdMutex::new(Vec::new())),
        status: Arc::new(AtomicU16::new(200)),
        delay_ms: Arc::new(AtomicU64::new(0)),
    };
    async fn handle(State(hook): State<Hook>, headers: HeaderMap, body: String) -> StatusCode {
        hook.bodies.lock().unwrap().push(body);
        hook.hits.lock().unwrap().push(headers);
        let delay = hook.delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        StatusCode::from_u16(hook.status.load(Ordering::SeqCst)).unwrap()
    }
    let router = axum::Router::new()
        .route("/hook", route_post(handle))
        .with_state(hook.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Hook { url, ..hook }
}

async fn start_s3_hook() -> Hook {
    let hook = Hook {
        url: String::new(),
        hits: Arc::new(StdMutex::new(Vec::new())),
        bodies: Arc::new(StdMutex::new(Vec::new())),
        status: Arc::new(AtomicU16::new(200)),
        delay_ms: Arc::new(AtomicU64::new(0)),
    };
    async fn handle(State(hook): State<Hook>, headers: HeaderMap) -> StatusCode {
        hook.hits.lock().unwrap().push(headers);
        StatusCode::from_u16(hook.status.load(Ordering::SeqCst)).unwrap()
    }
    let router = axum::Router::new()
        .route("/{*path}", route_put(handle))
        .with_state(hook.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Hook { url, ..hook }
}

pub(super) async fn make_output(app: &TestApp, hook: &Hook, kind: &str) -> Output {
    make_output_of(app, hook, kind, None).await
}

/// An output of one team's runs, or of every agent's when `team` is `None`.
pub(super) async fn make_output_of(
    app: &TestApp,
    hook: &Hook,
    kind: &str,
    team: Option<Uuid>,
) -> Output {
    let secret_ref = format!("secret://output/{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &secret_ref,
            &SecretValue::new(hook.url.clone()),
            "test hook",
        )
        .await
        .unwrap();
    app.store
        .create_output(
            app.org_id,
            &format!("hook-{}", Uuid::now_v7()),
            kind,
            &[],
            team,
            &["succeeded".to_string(), "failed".to_string()],
            &secret_ref,
            None,
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn s3_output_uploads_one_signed_object() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_s3_hook().await;
    let secret_ref = format!("secret://output/s3-{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &secret_ref,
            &SecretValue::new(
                json!({
                    "accessKeyId": "AK",
                    "secretAccessKey": "SK"
                })
                .to_string(),
            ),
            "test s3",
        )
        .await
        .unwrap();
    let output = app
        .store
        .create_output(
            app.org_id,
            &format!("s3-{}", Uuid::now_v7()),
            "s3",
            &[],
            None,
            &["succeeded".to_string()],
            &secret_ref,
            None,
            None,
            None,
            true,
            &json!({
                "provider": "rustfs",
                "endpoint": hook.origin(),
                "region": "us-east-1",
                "pathStyle": true,
                "allowedBuckets": ["orbit"],
                "defaultBucket": "orbit",
                "keyPrefix": "orbit/"
            }),
        )
        .await
        .unwrap();
    finished_execution(&app).await;
    deliver_pending(&app.state).await;
    let delivery = rows(&app, output.id).await;
    let last_error: Option<String> =
        sqlx::query_scalar("SELECT last_error FROM output_deliveries WHERE output_id = $1")
            .bind(output.id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(
        hook.count(),
        1,
        "S3 PutObject reached the mock server: {delivery:?} {last_error:?}"
    );
    assert_eq!(delivery[0].0, "succeeded", "{delivery:?}");
}

/// The body `apps/web/components/outputs/output-form.tsx` sends for an S3 output:
/// `bucket` in the config and no `allowedBuckets` (#386).
fn s3_form_body(name: &str, endpoint: &str, bucket: Option<&str>) -> Value {
    let mut config = json!({
        "provider": "rustfs",
        "endpoint": endpoint,
        "region": "us-east-1",
        "keyPrefix": "",
        "pathStyle": true
    });
    if let Some(bucket) = bucket {
        config["bucket"] = json!(bucket);
    }
    json!({
        "name": name,
        "kind": "s3",
        "agentIds": [],
        "teamId": null,
        "events": ["succeeded", "failed"],
        "s3Credential": json!({ "accessKeyId": "AK", "secretAccessKey": "SK" }).to_string(),
        "config": config,
        "template": null,
        "enabled": true
    })
}

async fn create_s3_output_like_the_form(app: &TestApp, hook: &Hook) -> Uuid {
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            s3_form_body(
                &format!("s3-form-{}", Uuid::now_v7()),
                &hook.origin(),
                Some("orbit"),
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

/// Minimal SMTP server for the output Test button. Plaintext only; the test config
/// explicitly selects `security: none`.
fn start_smtp_hook() -> (u16, Arc<StdMutex<String>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(StdMutex::new(String::new()));
    let recorded = received.clone();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let _ = stream.write_all(b"220 test ESMTP\r\n");
        let mut body = String::new();
        let mut in_data = false;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            if in_data {
                if line == ".\r\n" {
                    in_data = false;
                    *recorded.lock().unwrap() = body.clone();
                    let _ = stream.write_all(b"250 queued\r\n");
                } else {
                    body.push_str(&line);
                }
                continue;
            }
            let command = line.trim_end().to_ascii_uppercase();
            if command.starts_with("EHLO") || command.starts_with("HELO") {
                let _ = stream.write_all(b"250-test\r\n250-AUTH PLAIN LOGIN\r\n250 OK\r\n");
            } else if command.starts_with("AUTH") {
                let _ = stream.write_all(b"235 authentication successful\r\n");
            } else if command.starts_with("DATA") {
                in_data = true;
                let _ = stream.write_all(b"354 send data\r\n");
            } else if command.starts_with("QUIT") {
                let _ = stream.write_all(b"221 bye\r\n");
                break;
            } else {
                let _ = stream.write_all(b"250 OK\r\n");
            }
        }
        *recorded.lock().unwrap() = body;
    });
    (port, received)
}

fn smtp_form_body(name: &str, port: u16) -> Value {
    json!({
        "name": name,
        "kind": "smtp",
        "agentIds": [],
        "teamId": null,
        "events": ["succeeded", "failed"],
        "smtpCredential": json!({ "username": "orbit", "password": "secret" }).to_string(),
        "config": {
            "host": "127.0.0.1",
            "port": port,
            "security": "none",
            "from": "orbit@example.test",
            "to": ["ops@example.test"],
            "subject": "ORBIT test"
        },
        "template": null,
        "enabled": true
    })
}

#[tokio::test]
async fn smtp_output_created_like_the_web_form_sends_a_test_message() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let (port, received) = start_smtp_hook();
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            smtp_form_body(&format!("smtp-{}", Uuid::now_v7()), port),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap();

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/outputs/{id}/test"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let message = received.lock().unwrap().clone();
    assert!(message.contains("Subject: ORBIT test"), "{message}");
    assert!(message.contains("ops@example.test"), "{message}");

    let mut invalid = smtp_form_body("smtp-invalid", port);
    invalid["config"]["to"] = json!([]);
    let (status, body) = send(&app.router, post("/api/v1/outputs", invalid)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

/// The web form sends `smtpCredential` in a PATCH when the password is rotated or an
/// output switches to SMTP; it is a write-only key, not an unknown field.
#[tokio::test]
async fn smtp_output_credential_can_be_rotated_with_a_patch() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            smtp_form_body(&format!("smtp-rotate-{}", Uuid::now_v7()), 2525),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let old_reference = app
        .store
        .get_output(app.org_id, id)
        .await
        .unwrap()
        .secret_ref;
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/outputs/{id}"),
            json!({
                "smtpCredential": json!({ "username": "orbit", "password": "rotated" }).to_string()
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.to_string().contains("rotated"), "{body}");
    let output = app.store.get_output(app.org_id, id).await.unwrap();
    let stored = app
        .store
        .get_secret_value(&output.secret_ref)
        .await
        .unwrap()
        .unwrap();
    assert!(stored.expose().contains("rotated"));
    // The replaced credential is not left behind.
    assert_ne!(output.secret_ref, old_reference);
    assert!(app
        .store
        .get_secret_value(&old_reference)
        .await
        .unwrap()
        .is_none());
}

/// The stored SMTP username and password are sent to the configured server with SMTP
/// AUTH, so pointing an output at another host, port or transport security needs the
/// credential again in the same save (like connection URLs, #321).
#[tokio::test]
async fn smtp_output_endpoint_changes_need_the_credential_again() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            smtp_form_body(&format!("smtp-move-{}", Uuid::now_v7()), 2525),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let path = format!("/api/v1/outputs/{id}");
    let config = body["config"].clone();
    let with = |field: &str, value: Value| {
        let mut config = config.clone();
        config[field] = value;
        json!({ "config": config })
    };
    for (field, value) in [
        ("host", json!("smtp.example.test")),
        ("port", json!(587)),
        ("security", json!("starttls")),
    ] {
        let (status, body) = send(&app.router, patch_json(&path, with(field, value))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}: {body}");
        assert_eq!(
            body["error"]["details"][0]["path"], "smtpCredential",
            "{body}"
        );
    }
    let stored = app.store.get_output(app.org_id, id).await.unwrap();
    assert_eq!(stored.config["host"], "127.0.0.1");

    // Other settings keep the stored credential; a new endpoint with one is saved.
    let (status, body) = send(
        &app.router,
        patch_json(&path, with("subject", json!("Renamed"))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut moved = with("host", json!("smtp.example.test"));
    moved["smtpCredential"] =
        json!(json!({ "username": "orbit", "password": "moved" }).to_string());
    let (status, body) = send(&app.router, patch_json(&path, moved)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["config"]["host"], "smtp.example.test");
}

#[tokio::test]
async fn s3_output_created_like_the_web_form_delivers() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_s3_hook().await;
    let output_id = create_s3_output_like_the_form(&app, &hook).await;

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/outputs/{output_id}/test"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(hook.count(), 1, "the Test button writes one object");

    finished_execution(&app).await;
    deliver_until(&app, output_id, 1).await;
    assert_eq!(rows(&app, output_id).await[0].0, "succeeded");
    assert_eq!(hook.count(), 2);
}

#[tokio::test]
async fn s3_output_config_that_cannot_deliver_is_refused() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let endpoint = "http://127.0.0.1:9";
    for (label, body) in [
        ("no bucket", s3_form_body("s3-none", endpoint, None)),
        (
            "invalid bucket",
            s3_form_body("s3-bad", endpoint, Some("Not_A_Bucket")),
        ),
        (
            "endpoint with a path",
            s3_form_body("s3-path", "http://127.0.0.1:9/s3", Some("orbit")),
        ),
        ("contradicting allowlist", {
            let mut body = s3_form_body("s3-other", endpoint, Some("orbit"));
            body["config"]["allowedBuckets"] = json!(["other"]);
            body
        }),
    ] {
        let (status, response) = send(&app.router, post("/api/v1/outputs", body)).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{label}: {response}"
        );
    }

    // An update that keeps the stored credential is checked too.
    let hook = start_s3_hook().await;
    let output_id = create_s3_output_like_the_form(&app, &hook).await;
    let mut body = s3_form_body("s3-update", &hook.origin(), None);
    body.as_object_mut().unwrap().remove("s3Credential");
    let (status, response) = send(
        &app.router,
        patch_json(&format!("/api/v1/outputs/{output_id}"), body),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{response}");
    let stored = app.store.get_output(app.org_id, output_id).await.unwrap();
    assert_eq!(
        stored.config["bucket"], "orbit",
        "a refused update changes nothing"
    );
}

#[tokio::test]
async fn turning_an_s3_output_off_and_on_keeps_its_settings() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_s3_hook().await;
    let output_id = create_s3_output_like_the_form(&app, &hook).await;
    let before = app.store.get_output(app.org_id, output_id).await.unwrap();
    assert_eq!(before.config["bucket"], "orbit");

    // What the web app's on/off toggle sends: no config, no credential (#390).
    for enabled in [false, true] {
        let mut body = s3_form_body("s3-toggle", &hook.origin(), Some("orbit"));
        let fields = body.as_object_mut().unwrap();
        fields.remove("s3Credential");
        fields.remove("config");
        fields.insert("name".into(), json!(before.name));
        fields.insert("enabled".into(), json!(enabled));
        let (status, response) = send(
            &app.router,
            patch_json(&format!("/api/v1/outputs/{output_id}"), body),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["enabled"], enabled);
        let stored = app.store.get_output(app.org_id, output_id).await.unwrap();
        assert_eq!(stored.config, before.config, "enabled={enabled}");
    }

    // A config that is not an object is refused rather than stored as {}.
    let mut body = s3_form_body("s3-toggle", &hook.origin(), Some("orbit"));
    body.as_object_mut().unwrap().remove("s3Credential");
    body["name"] = json!(before.name);
    body["config"] = json!("bucket=orbit");
    let (status, response) = send(
        &app.router,
        patch_json(&format!("/api/v1/outputs/{output_id}"), body),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{response}");
}

#[tokio::test]
async fn s3_access_denied_is_permanent_and_server_errors_retry() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;

    let hook = start_s3_hook().await;
    hook.status.store(403, Ordering::SeqCst);
    let output_id = create_s3_output_like_the_form(&app, &hook).await;
    finished_execution(&app).await;
    deliver_until(&app, output_id, 1).await;
    assert_eq!(
        rows(&app, output_id).await,
        vec![("failed".to_string(), 1, Some(403))]
    );
    make_due(&app, output_id).await;
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 1, "403 is not retried");

    let hook = start_s3_hook().await;
    hook.status.store(503, Ordering::SeqCst);
    let output_id = create_s3_output_like_the_form(&app, &hook).await;
    finished_execution(&app).await;
    deliver_until(&app, output_id, 1).await;
    assert_eq!(
        rows(&app, output_id).await,
        vec![("pending".to_string(), 1, Some(503))]
    );
}

async fn finished_execution(app: &TestApp) -> Uuid {
    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let request = Request::builder()
        .method("POST")
        .uri(&path)
        .header("content-type", "application/json")
        .header("idempotency-key", Uuid::now_v7().to_string())
        .body(Body::from(json!({ "task": "notify" }).to_string()))
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    app.store.claim_execution(id, "test-worker").await.unwrap();
    app.store.mark_execution_running(id, None).await.unwrap();
    app.store
        .finish_execution(
            id,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({ "text": "done" })),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    id
}

/// Pretend the run finished `hours` ago (e.g. while the API was down).
async fn backdate_execution(app: &TestApp, id: Uuid, hours: i32) {
    sqlx::query(
        "UPDATE executions SET finished_at = now() - make_interval(hours => $2), \
             updated_at = now() - make_interval(hours => $2) WHERE id = $1",
    )
    .bind(id)
    .bind(hours)
    .execute(app.store.pool())
    .await
    .unwrap();
}

async fn backdate_output(app: &TestApp, id: Uuid, hours: i32) {
    sqlx::query(
        "UPDATE outputs SET enqueue_from = now() - make_interval(hours => $2), \
             enqueue_cursor = now() - make_interval(hours => $2) WHERE id = $1",
    )
    .bind(id)
    .bind(hours)
    .execute(app.store.pool())
    .await
    .unwrap();
}

async fn rows(app: &TestApp, output_id: Uuid) -> Vec<(String, i32, Option<i32>)> {
    sqlx::query_as(
        "SELECT status, attempts, response_status FROM output_deliveries \
             WHERE output_id = $1 ORDER BY created_at",
    )
    .bind(output_id)
    .fetch_all(app.store.pool())
    .await
    .unwrap()
}

/// Other tests in the shared database may add deliveries to the same global queue,
/// so one tick is not guaranteed to reach this output. Stop as soon as its attempt
/// count advances.
async fn deliver_until(app: &TestApp, output_id: Uuid, attempts: i32) {
    for _ in 0..100 {
        deliver_pending(&app.state).await;
        if rows(app, output_id)
            .await
            .first()
            .is_some_and(|row| row.1 >= attempts)
        {
            return;
        }
    }
    panic!("delivery for {output_id} did not reach {attempts} attempts");
}

async fn make_due(app: &TestApp, output_id: Uuid) {
    sqlx::query("UPDATE output_deliveries SET next_attempt_at = now() WHERE output_id = $1")
        .bind(output_id)
        .execute(app.store.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn concurrent_deliver_pending_sends_each_delivery_once() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    hook.delay_ms.store(300, Ordering::SeqCst);
    let output = make_output(&app, &hook, "webhook").await;
    for _ in 0..3 {
        finished_execution(&app).await;
    }
    tokio::join!(
        deliver_pending(&app.state),
        deliver_pending(&app.state),
        deliver_pending(&app.state)
    );
    assert_eq!(hook.count(), 3, "each delivery sent exactly once");
    let rows = rows(&app, output.id).await;
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter().all(|r| r.0 == "succeeded" && r.1 == 1),
        "{rows:?}"
    );
    // Idempotency headers carry the delivery id and are unique per delivery.
    let ids: std::collections::HashSet<String> = hook
        .hits
        .lock()
        .unwrap()
        .iter()
        .map(|h| h["idempotency-key"].to_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(hook
        .hits
        .lock()
        .unwrap()
        .iter()
        .all(|h| h.contains_key("x-orbit-delivery-id")));
    // A later tick does not resend.
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 3);
}

/// A receiver that does not answer holds up its own notifications only.
#[tokio::test]
async fn one_slow_receiver_does_not_hold_up_the_others() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let (slow, healthy) = (start_hook().await, start_hook().await);
    slow.delay_ms.store(60_000, Ordering::SeqCst);
    let stuck = make_output(&app, &slow, "webhook").await;
    for _ in 0..10 {
        finished_execution(&app).await;
    }
    app.store.enqueue_output_deliveries().await.unwrap();
    let output = make_output(&app, &healthy, "webhook").await;
    finished_execution(&app).await;
    app.store.enqueue_output_deliveries().await.unwrap();
    // The slow receiver's are all due first.
    sqlx::query("UPDATE output_deliveries SET next_attempt_at = now() - interval '1 hour' WHERE output_id = $1")
        .bind(stuck.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let delivered = async {
        while healthy.count() == 0 || rows(&app, output.id).await[0].0 != "succeeded" {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        _ = deliver_pending(&app.state) => {}
        _ = delivered => {}
        _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
    }
    assert_eq!(rows(&app, output.id).await[0].0, "succeeded");
    let stuck_rows = rows(&app, stuck.id).await;
    let sending = stuck_rows.iter().filter(|row| row.0 == "sending").count();
    assert_eq!(sending, 1, "one at a time to one receiver: {stuck_rows:?}");
    // The rest is another test's no more.
    sqlx::query("UPDATE outputs SET enabled = false WHERE id = $1")
        .bind(stuck.id)
        .execute(app.store.pool())
        .await
        .unwrap();
}

/// A name that does not resolve may resolve a minute later; an address that is refused
/// stays refused.
#[tokio::test]
async fn a_name_that_does_not_resolve_is_tried_again() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    for (url, status) in [
        ("https://name.invalid/hook", "pending"),
        ("http://169.254.169.254/hook", "failed"),
    ] {
        let target = Hook {
            url: url.into(),
            ..hook.clone()
        };
        let output = make_output(&app, &target, "webhook").await;
        finished_execution(&app).await;
        deliver_until(&app, output.id, 1).await;
        let row = &rows(&app, output.id).await[0];
        assert_eq!((row.0.as_str(), row.1), (status, 1), "{url}");
        sqlx::query("DELETE FROM output_deliveries WHERE output_id = $1")
            .bind(output.id)
            .execute(app.store.pool())
            .await
            .unwrap();
    }
}

/// A redirect that turns the message into a read delivers nothing, whatever the read
/// answers. One that keeps the message is followed.
#[tokio::test]
async fn a_redirected_notification_is_delivered_or_fails() {
    use axum::response::IntoResponse;
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let posts = Arc::new(AtomicU64::new(0));
    let received = posts.clone();
    let redirect = |status: u16| {
        route_post(move || async move {
            let status = StatusCode::from_u16(status).unwrap();
            (status, [("location", "/ok")]).into_response()
        })
    };
    let router = axum::Router::new()
        .route("/301", redirect(301))
        .route("/302", redirect(302))
        .route("/303", redirect(303))
        .route("/307", redirect(307))
        .route("/308", redirect(308))
        .route(
            "/ok",
            axum::routing::get(|| async { StatusCode::OK }).post(move || async move {
                received.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let hook = start_hook().await;
    for (code, kept) in [
        (301, false),
        (302, false),
        (303, false),
        (307, true),
        (308, true),
    ] {
        let target = Hook {
            url: format!("{origin}/{code}"),
            ..hook.clone()
        };
        let output = make_output(&app, &target, "webhook").await;
        let before = posts.load(Ordering::SeqCst);
        let sent = orbit_api::output_delivery::send(
            &app.state, &output, "text", None, None, None, None, None,
        )
        .await;
        assert_eq!(sent.is_ok(), kept, "{code}: {sent:?}");
        assert_eq!(
            posts.load(Ordering::SeqCst) - before,
            u64::from(kept),
            "{code}"
        );
        if let Err(error) = sent {
            assert!(error.message.contains(&code.to_string()), "{error:?}");
        }
    }
}

/// A run that reached its time limit failed: a message for failed runs is sent, one for
/// succeeded runs is not.
#[tokio::test]
async fn a_run_that_timed_out_counts_as_failed() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let failed = make_output(&app, &hook, "webhook").await;
    let succeeded = make_output(&app, &hook, "webhook").await;
    for (output, event) in [(failed.id, "failed"), (succeeded.id, "succeeded")] {
        sqlx::query("UPDATE outputs SET events = ARRAY[$2] WHERE id = $1")
            .bind(output)
            .bind(event)
            .execute(app.store.pool())
            .await
            .unwrap();
    }
    let run = finished_execution(&app).await;
    sqlx::query("UPDATE executions SET status = 'timed_out' WHERE id = $1")
        .bind(run)
        .execute(app.store.pool())
        .await
        .unwrap();
    app.store.enqueue_output_deliveries().await.unwrap();
    assert_eq!(rows(&app, failed.id).await.len(), 1);
    assert!(rows(&app, succeeded.id).await.is_empty());
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 1);
}

/// Two replicas that claim at the same time do not both take a message of one output.
#[tokio::test]
async fn claims_at_the_same_time_take_one_message_of_an_output() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let output = make_output(&app, &hook, "slack").await;
    for _ in 0..4 {
        finished_execution(&app).await;
    }
    app.store.enqueue_output_deliveries().await.unwrap();
    let claimed = futures::future::join_all((0..8).map(|_| {
        app.store
            .claim_output_deliveries(1, chrono::Duration::seconds(120))
    }))
    .await;
    let ours = claimed
        .into_iter()
        .flat_map(|jobs| jobs.unwrap())
        .filter(|job| job.output_id == output.id)
        .count();
    assert_eq!(ours, 1);
}

#[tokio::test]
async fn interrupted_send_is_retried_after_lease_expiry() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let output = make_output(&app, &hook, "slack").await;
    finished_execution(&app).await;
    app.store.enqueue_output_deliveries().await.unwrap();
    // A replica claims the row and "crashes" before sending.
    let claimed = app
        .store
        .claim_output_deliveries(10, chrono::Duration::seconds(120))
        .await
        .unwrap();
    assert!(claimed.iter().any(|j| j.output_id == output.id));
    // While the lease is live, nobody else sends it.
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 0);
    assert_eq!(rows(&app, output.id).await[0].0, "sending");
    // Lease expires: the row is reclaimed and delivered; the stale claim cannot finish.
    sqlx::query("UPDATE output_deliveries SET lease_until = now() - interval '1 second' WHERE output_id = $1")
            .bind(output.id)
            .execute(app.store.pool())
            .await
            .unwrap();
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 1);
    let stale = claimed.iter().find(|j| j.output_id == output.id).unwrap();
    let finished = app
        .store
        .finish_output_delivery(
            stale.id,
            stale.claim_token,
            orbit_store::outputs::DeliveryOutcome::Failed,
            None,
            Some("stale"),
            stale.attempts,
        )
        .await
        .unwrap();
    assert!(!finished, "stale claim must not overwrite the result");
    let rows = rows(&app, output.id).await;
    assert_eq!(rows[0].0, "succeeded");
    assert_eq!(rows[0].1, 2, "interrupted attempt counts");
}

#[tokio::test]
async fn runs_finished_during_long_outage_are_delivered_once() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let output = make_output(&app, &hook, "webhook").await;
    // Output existed 5h ago; the API has been down since; the run finished 2h ago.
    backdate_output(&app, output.id, 5).await;
    let id = finished_execution(&app).await;
    backdate_execution(&app, id, 2).await;
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 1);
    deliver_pending(&app.state).await;
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 1, "exactly once");
    assert_eq!(rows(&app, output.id).await.len(), 1);
}

#[tokio::test]
async fn new_output_does_not_backfill_old_runs() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    finished_execution(&app).await;
    let old = finished_execution(&app).await;
    backdate_execution(&app, old, 2).await;
    let output = make_output(&app, &hook, "webhook").await;
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 0);
    assert!(rows(&app, output.id).await.is_empty());
    // A run that finishes after creation is delivered.
    finished_execution(&app).await;
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 1);
}

/// A webhook named by host resolves under the app's own outbound policy (AGENTS.md,
/// connector rule 3), the one its URL was checked against, and not under a policy
/// read from the environment.
#[tokio::test]
async fn webhook_host_names_resolve_under_the_injected_outbound_policy() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    app.state.outbound = orbit_security::OutboundPolicy::new(false, "localhost");
    app.router = build_router(app.state.clone());
    let hook = start_hook().await;
    let named = Hook {
        url: hook.url.replace("127.0.0.1", "localhost"),
        ..hook.clone()
    };
    let output = make_output(&app, &named, "webhook").await;
    orbit_api::output_delivery::deliver(&app.state, &output, "done", None, None)
        .await
        .expect("the host the policy exempts is reached");
    assert_eq!(hook.count(), 1);
}

#[tokio::test]
async fn client_errors_are_permanent_and_server_errors_retry() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;

    // 404: permanent, never retried.
    let hook = start_hook().await;
    hook.status.store(404, Ordering::SeqCst);
    let output = make_output(&app, &hook, "slack").await;
    finished_execution(&app).await;
    deliver_until(&app, output.id, 1).await;
    assert_eq!(
        rows(&app, output.id).await,
        vec![("failed".to_string(), 1, Some(404))]
    );
    make_due(&app, output.id).await;
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 1, "4xx is not retried");

    // 503: retried with backoff, dead after the final attempt.
    let hook = start_hook().await;
    hook.status.store(503, Ordering::SeqCst);
    let output = make_output(&app, &hook, "mattermost").await;
    finished_execution(&app).await;
    deliver_until(&app, output.id, 1).await;
    assert_eq!(
        rows(&app, output.id).await,
        vec![("pending".to_string(), 1, Some(503))]
    );
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 1, "backoff holds the retry");
    make_due(&app, output.id).await;
    deliver_until(&app, output.id, 2).await;
    assert_eq!(hook.count(), 2);
    sqlx::query(
        "UPDATE output_deliveries SET attempts = 4, next_attempt_at = now() WHERE output_id = $1",
    )
    .bind(output.id)
    .execute(app.store.pool())
    .await
    .unwrap();
    deliver_until(&app, output.id, 5).await;
    assert_eq!(
        rows(&app, output.id).await,
        vec![("dead".to_string(), 5, Some(503))]
    );

    // 429 is retryable.
    let hook = start_hook().await;
    hook.status.store(429, Ordering::SeqCst);
    let output = make_output(&app, &hook, "slack").await;
    finished_execution(&app).await;
    deliver_until(&app, output.id, 1).await;
    assert_eq!(rows(&app, output.id).await[0].0, "pending");
}

#[tokio::test]
async fn deleted_or_disabled_output_leaves_no_pending_rows() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;

    // Disabled after enqueue: skipped, nothing sent.
    let disabled = make_output(&app, &hook, "webhook").await;
    finished_execution(&app).await;
    app.store.enqueue_output_deliveries().await.unwrap();
    sqlx::query("UPDATE outputs SET enabled = false WHERE id = $1")
        .bind(disabled.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    deliver_pending(&app.state).await;
    assert_eq!(hook.count(), 0);
    let rows_disabled = rows(&app, disabled.id).await;
    assert_eq!(rows_disabled.len(), 1);
    assert_eq!(rows_disabled[0].0, "skipped");

    // Deleted: its rows are removed with it (cascade), nothing pending remains.
    let deleted = make_output(&app, &hook, "webhook").await;
    finished_execution(&app).await;
    app.store.enqueue_output_deliveries().await.unwrap();
    app.store
        .delete_output(app.org_id, deleted.id)
        .await
        .unwrap();
    deliver_pending(&app.state).await;
    assert!(rows(&app, deleted.id).await.is_empty());
    assert_eq!(hook.count(), 0);
}

#[tokio::test]
async fn delivery_history_shows_results_and_hides_runs_from_members() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    hook.status.store(404, Ordering::SeqCst);
    // Organisation-wide: it reports on every agent's runs.
    let output = make_output(&app, &hook, "slack").await;
    let execution = finished_execution(&app).await;
    deliver_pending(&app.state).await;

    // An admin sees the result and the run it reported on.
    let path = format!("/api/v1/outputs/{}/deliveries", output.id);
    let (status, body) = send(&app.router, get(&path)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["items"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["attempts"], 1);
    assert_eq!(rows[0]["responseStatus"], 404);
    assert_eq!(rows[0]["error"], "webhook returned HTTP 404 Not Found");
    assert_eq!(rows[0]["executionId"], execution.to_string());
    assert_eq!(rows[0]["task"], "notify");
    assert!(
        rows[0]["nextAttemptAt"].is_null(),
        "only pending rows have one"
    );
    assert!(
        !body.to_string().contains(&hook.url),
        "the webhook URL never appears"
    );

    // The list carries the newest delivery, without run details.
    let (status, body) = send(&app.router, get("/api/v1/outputs")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == output.id.to_string())
        .unwrap();
    assert_eq!(listed["lastDelivery"]["status"], "failed");
    assert!(listed["lastDelivery"]["executionId"].is_null());
    assert!(listed["lastDelivery"]["task"].is_null());

    // A member sees that it failed, but not which agent's run it was about.
    let fx = d2_fixture(&app).await;
    let (status, body) = send(&app.router, auth_get(&path, &fx.mallory_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["items"].as_array().unwrap();
    assert_eq!(rows[0]["status"], "failed");
    assert!(rows[0]["executionId"].is_null());
    assert!(rows[0]["task"].is_null());
    assert!(rows[0]["agentName"].is_null());

    let (status, _) = send(
        &app.router,
        get(&format!("/api/v1/outputs/{}/deliveries", Uuid::now_v7())),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// An output of two agents names a run only to somebody who may see that run's agent.
#[tokio::test]
async fn delivery_history_names_only_runs_the_caller_may_see() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let owner = owner_user(&app).await;
    let shared = create_demo_agent(&app.store, app.org_id, owner.id).await;
    make_private(&app.store, app.org_id, "agents", app.agent_id, owner.id).await;
    share_org(&app, "agents", shared).await;
    let (status, output) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            json!({ "name": format!("two-{}", Uuid::now_v7()), "kind": "webhook",
                    "agentIds": [app.agent_id, shared], "webhookUrl": hook.url }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{output}");
    assert_eq!(output["agentIds"], json!([app.agent_id, shared]));
    // Written at once: a row without its targets is, for that moment, an output of
    // every agent.
    assert_eq!(output["createdAt"], output["updatedAt"]);
    let hidden = finished_execution(&app).await;
    let seen = seed_execution(&app.store, app.org_id, shared).await;
    end_execution(&raw_pool().await, seen, "failed").await;
    deliver_pending(&app.state).await;

    let path = format!(
        "/api/v1/outputs/{}/deliveries",
        output["id"].as_str().unwrap()
    );
    let ids = |body: &Value| {
        let mut ids: Vec<Option<String>> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                assert_eq!(row["executionId"].is_null(), row["task"].is_null(), "{row}");
                assert_eq!(row["executionId"].is_null(), row["agentName"].is_null());
                row["executionId"].as_str().map(str::to_string)
            })
            .collect();
        ids.sort();
        ids
    };
    let (_, body) = send(&app.router, get(&path)).await;
    let mut both = vec![Some(hidden.to_string()), Some(seen.to_string())];
    both.sort();
    assert_eq!(ids(&body), both, "{body}");

    let fx = d2_fixture(&app).await;
    let (status, body) = send(&app.router, auth_get(&path, &fx.mallory_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![None, Some(seen.to_string())], "{body}");

    // Reading settings alone does not show runs.
    let scoped = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "settings-only",
        &["settings:read"],
    )
    .await;
    let (status, body) = send(&app.router, auth_get(&path, &scoped)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![None, None], "{body}");

    // Without any agent the caller may see, the output is not there.
    make_private(&app.store, app.org_id, "agents", shared, owner.id).await;
    let (status, body) = send(&app.router, auth_get(&path, &fx.mallory_token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

// ---------------------------------------------------------------------------
// Output delivery (#112, restored by #191)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// #150: runtime continues after a failed execution (restored, #191)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// #142: provider credential exposure (restored, #191)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn output_can_be_created_off() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            json!({
                "name": format!("off-{}", Uuid::now_v7()),
                "kind": "webhook",
                "webhookUrl": "http://10.0.0.5/hook",
                "enabled": false
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        body["enabled"], false,
        "creating an output off keeps it off"
    );
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    assert!(!app.store.get_output(app.org_id, id).await.unwrap().enabled);
}

/// A name that is in use is a conflict on a change as it is on create, not a storage error.
#[tokio::test]
async fn renaming_to_a_name_in_use_is_a_conflict() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for (path, rest) in [
        (
            "/api/v1/outputs",
            json!({ "kind": "webhook", "webhookUrl": "http://10.0.0.5/hook" }),
        ),
        (
            "/api/v1/env-mappings",
            json!({ "mappings": [{ "envVar": "MODE", "value": "test" }] }),
        ),
        (
            "/api/v1/tool-policies",
            json!({ "action": "deny", "matcher": { "capability": "repo.push" } }),
        ),
    ] {
        let named = |name: &str| {
            let mut body = rest.clone();
            body["name"] = json!(name);
            body
        };
        let mut ids = Vec::new();
        for name in ["Taken", "Other"] {
            let (status, body) = send(&app.router, post(path, named(name))).await;
            assert_eq!(status, StatusCode::CREATED, "{path}: {body}");
            ids.push(body["id"].as_str().unwrap().to_string());
        }
        let (status, body) = send(
            &app.router,
            auth_patch(&format!("{path}/{}", ids[1]), "test-token", named("Taken")),
        )
        .await;
        assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
        assert!(
            body.to_string().contains("'Taken' already exists"),
            "{body}"
        );
    }
}

#[tokio::test]
async fn output_webhook_urls_are_validated_on_create_and_update() {
    let Some(app) = test_app(true).await else {
        return;
    };

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            json!({
                "name": "Bad hook",
                "kind": "webhook",
                "webhookUrl": "http://169.254.169.254/latest/meta-data"
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "webhookUrl")));

    let secret_ref = format!("secret://output/{}", Uuid::now_v7());
    app.store
        .put_secret(
            Some(app.org_id),
            &secret_ref,
            &orbit_security::SecretValue::new("http://93.184.216.34/hook"),
            "test hook",
        )
        .await
        .unwrap();
    let output = app
        .store
        .create_output(
            app.org_id,
            "Patchable hook",
            "webhook",
            &[],
            None,
            &["succeeded".to_string()],
            &secret_ref,
            None,
            None,
            None,
            true,
            &serde_json::json!({}),
        )
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("PATCH")
            .uri(format!("/api/v1/outputs/{}", output.id))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "name": "Patchable hook",
                    "kind": "webhook",
                    "events": ["succeeded"],
                    "enabled": true,
                    "webhookUrl": "http://169.254.169.254/latest/meta-data"
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|detail| detail["path"] == "webhookUrl")));
}

/// An output that asks for it announces an approval that waits: once, without the
/// arguments, and not one that was answered before it was sent (#966).
#[tokio::test]
async fn a_waiting_approval_is_announced_once_and_only_when_asked_for() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let finished_only = make_output(&app, &hook, "webhook").await;
    let announces = make_output(&app, &hook, "webhook").await;
    sqlx::query("UPDATE outputs SET events = ARRAY['approval_requested'] WHERE id = $1")
        .bind(announces.id)
        .execute(app.store.pool())
        .await
        .unwrap();

    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let (status, body) = send(&app.router, post(&path, json!({ "task": "ask first" }))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let run = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let ask = || async {
        app.store
            .create_approval(
                app.org_id,
                run,
                json!({ "capability": "issues.create", "arguments": { "title": "private words" } }),
                Some(chrono::Utc::now() + chrono::Duration::seconds(600)),
            )
            .await
            .unwrap()
    };
    let approval = ask().await;
    deliver_until(&app, announces.id, 1).await;
    deliver_pending(&app.state).await;
    let sent = rows(&app, announces.id).await;
    assert_eq!(sent.len(), 1, "announced once");
    assert_eq!(sent[0].0, "succeeded");
    assert!(rows(&app, finished_only.id).await.is_empty());
    let bodies = hook.bodies.lock().unwrap().clone();
    let message: Value = serde_json::from_str(bodies.last().unwrap()).unwrap();
    assert_eq!(message["event"], "approval.requested");
    assert_eq!(message["approval"]["id"], approval.id.to_string());
    assert_eq!(message["approval"]["action"], "issues.create");
    assert!(message["text"].as_str().unwrap().contains("ask first"));
    assert!(!bodies.last().unwrap().contains("private words"));

    // The history says what it was about.
    let history = format!("/api/v1/outputs/{}/deliveries", announces.id);
    let (_, body) = send(&app.router, get(&history)).await;
    assert_eq!(body["items"][0]["approval"], true);
    assert_eq!(body["items"][0]["executionId"], run.to_string());

    // Answered before it was sent: nobody has to act, so nothing is sent.
    let answered = ask().await;
    app.store.enqueue_approval_deliveries().await.unwrap();
    let owner = owner_user(&app).await;
    app.store
        .decide_approval(app.org_id, answered.id, "rejected", owner.id, None)
        .await
        .unwrap();
    let before = hook.count();
    for _ in 0..20 {
        deliver_pending(&app.state).await;
        if rows(&app, announces.id)
            .await
            .iter()
            .any(|row| row.0 == "skipped")
        {
            break;
        }
    }
    assert_eq!(rows(&app, announces.id).await[1].0, "skipped");
    assert_eq!(hook.count(), before);
}

/// Every output answers `agentId: null`, so a client that sends back what it read does not
/// widen the target. `agentIds: []` does, and naming a team replaces the agents.
#[tokio::test]
async fn a_null_agent_does_not_widen_an_output_to_every_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, output) = send(
        &app.router,
        post(
            "/api/v1/outputs",
            json!({ "name": format!("o-{}", Uuid::now_v7()), "kind": "webhook",
                    "agentIds": [app.agent_id], "webhookUrl": "http://10.0.0.5/hook" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{output}");
    let path = format!("/api/v1/outputs/{}", output["id"].as_str().unwrap());
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let kept = json!([app.agent_id]);
    for (patch, agents, team) in [
        (
            json!({ "agentId": null, "enabled": false }),
            &kept,
            Value::Null,
        ),
        (
            json!({ "agentId": null, "teamId": null }),
            &kept,
            Value::Null,
        ),
        (json!({ "agentIds": [] }), &json!([]), Value::Null),
        (json!({ "agentId": app.agent_id }), &kept, Value::Null),
        (
            json!({ "agentId": null, "teamId": team }),
            &json!([]),
            json!(team),
        ),
    ] {
        let (status, body) = send(&app.router, patch_json(&path, patch.clone())).await;
        assert_eq!(status, StatusCode::OK, "{patch}: {body}");
        assert_eq!(&body["agentIds"], agents, "{patch}: {body}");
        assert_eq!(body["teamId"], team, "{patch}: {body}");
    }
}
