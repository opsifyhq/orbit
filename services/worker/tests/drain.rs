//! A real worker process with a loopback control plane and a sleeping mock harness.
#![cfg(unix)]
use axum::{extract::State, http::Uri, routing::any, Json, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

fn context_json(task: &str, harness: &str, spec: Value) -> Value {
    let now = chrono::Utc::now();
    json!({
        "execution": {
            "id": Uuid::now_v7(),
            "orgId": Uuid::now_v7(),
            "agentId": Uuid::now_v7(),
            "agentVersionId": Uuid::now_v7(),
            "agentName": "lifecycle test",
            "harnessKind": harness,
            "triggerId": null,
            "triggerSource": "manual",
            "placement": "local",
            "status": "dispatched",
            "sessionRef": null,
            "input": {
                "task": task,
                "payload": {},
                "provenance": { "source": "test", "trusted": false, "receivedAt": now }
            },
            "skills": [],
            "output": null,
            "error": null,
            "usage": {},
            "timeoutSeconds": 30,
            "idempotencyKey": null,
            "requestedBy": null,
            "workerId": "lifecycle-test",
            "teamRunId": null,
            "teamStepIndex": null,
            "createdAt": now,
            "startedAt": null,
            "finishedAt": null,
            "updatedAt": now,
            "archivedAt": null
        },
        "spec": spec,
        "model": null,
        "grants": [],
        "skills": [],
    })
}

#[derive(Default)]
struct Calls {
    claims: usize,
    offline_after_completion: bool,
    delay_claim: bool,
    beats: usize,
    running: bool,
    complete: Vec<Value>,
    cancel: bool,
}

type Log = Arc<Mutex<Calls>>;

async fn respond(State(log): State<Log>, uri: Uri, body: axum::body::Bytes) -> Json<Value> {
    if uri.path().ends_with("/claim") {
        let delay = {
            let mut calls = log.lock().unwrap();
            calls.claims += 1;
            calls.delay_claim
        };
        if delay {
            sleep(Duration::from_millis(400)).await;
        }
    }
    let mut calls = log.lock().unwrap();
    Json(match uri.path().rsplit('/').next().unwrap() {
        "lifecycle-test" => {
            calls.offline_after_completion = calls.complete.len() == 1;
            json!({})
        }
        "session" => json!({"harnesses":["mock"],"agentIds":[]}),
        "env" => json!([]),
        "heartbeat" => {
            calls.beats += 1;
            json!({})
        }
        "claim" => {
            if calls.claims == 1 {
                json!({"execution":context_json("slow","mock",json!({"instructions":{"system":"test"},"harnessConfig":{"mock":{"slowMs":3000}}}))})
            } else {
                json!({"execution":null})
            }
        }
        "running" => {
            calls.running = true;
            json!({})
        }
        "cancel" => json!({"cancelRequested":calls.cancel}),
        "complete" => {
            calls.complete.push(serde_json::from_slice(&body).unwrap());
            json!({"updated":true})
        }
        _ => json!({}),
    })
}

async fn exercise(seconds: u64, cancel: bool, delay_claim: bool) -> Value {
    let calls = Log::default();
    calls.lock().unwrap().delay_claim = delay_claim;
    let app = Router::new()
        .fallback(any(respond))
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut worker = tokio::process::Command::new(env!("CARGO_BIN_EXE_orbit-worker"))
        .env_clear()
        .current_dir(dir.path())
        .env("ORBIT_API_URL", format!("http://{addr}"))
        .env("ORBIT_WORKER_TOKEN", Uuid::now_v7().to_string())
        .env("ORBIT_WORKER_ID", "lifecycle-test")
        .env("ORBIT_WORKSPACE_ROOT", dir.path())
        .env("ORBIT_WORKER_CONCURRENCY", "1")
        .env("ORBIT_WORKER_POLL_MS", "30")
        .env("ORBIT_WORKER_HEARTBEAT_SECONDS", "2")
        .env("ORBIT_WORKER_DRAIN_SECONDS", seconds.to_string())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    timeout(Duration::from_secs(15), async {
        while !{
            let log = calls.lock().unwrap();
            if delay_claim {
                log.claims > 0
            } else {
                log.running
            }
        } {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker did not start execution");
    calls.lock().unwrap().cancel = cancel;
    // SAFETY: this is our unreaped child process.
    assert_eq!(
        unsafe { libc::kill(worker.id().unwrap() as i32, libc::SIGTERM) },
        0
    );
    let status = timeout(Duration::from_secs(12), worker.wait())
        .await
        .unwrap()
        .unwrap();
    server.abort();
    assert!(status.success());
    let log = calls.lock().unwrap();
    assert!(log.offline_after_completion);
    assert_eq!(log.claims, 1);
    assert_eq!(log.complete.len(), 1);
    if seconds > 3 && !cancel {
        assert!(log.beats >= 2, "missing heartbeat during drain");
    }
    log.complete[0].clone()
}

#[tokio::test]
async fn finishes_after_sigterm() {
    assert_eq!(exercise(8, false, false).await["status"], "succeeded");
}
#[tokio::test]
async fn reports_expired_drain() {
    assert_eq!(
        exercise(1, false, false).await["error"]["details"]["code"],
        "worker_shutdown"
    );
}
#[tokio::test]
async fn cancellation_still_wins() {
    assert_eq!(exercise(8, true, false).await["status"], "cancelled");
}

#[tokio::test]
async fn settles_claim_already_sent_when_signalled() {
    assert_eq!(exercise(8, false, true).await["status"], "succeeded");
}
