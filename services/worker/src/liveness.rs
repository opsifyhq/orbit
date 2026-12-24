//! Worker heartbeat.
//!
//! Orphaned-execution reaping is a control-plane responsibility and runs in `orbit-api`
//! against the same heartbeat table. Every worker, including a single-execution worker
//! started by the launcher, keeps its heartbeat fresh for as long as it runs: the API
//! fails executions whose worker has not reported for 90 seconds.

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::runner::WorkerState;

/// Beat now, then every `heartbeat_interval` until the returned task is aborted.
pub fn spawn(state: WorkerState, heartbeat_interval: Duration) -> JoinHandle<()> {
    spawn_at(state, heartbeat_interval, Instant::now())
}

/// Like [`spawn`], with the first beat at `start`. Abort the task before calling
/// `offline`, so a late beat cannot recreate the heartbeat row the worker just removed.
pub fn spawn_at(
    state: WorkerState,
    heartbeat_interval: Duration,
    start: Instant,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval_at(start, heartbeat_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            beat(&state).await;
        }
    })
}

/// Write one heartbeat. Failures are logged; the next tick tries again.
pub async fn beat(state: &WorkerState) {
    let hostname = std::env::var("HOSTNAME").ok();
    let active_execution_ids = crate::runner::active_ids(state);
    if let Err(error) = state
        .client
        .heartbeat(&crate::client::HeartbeatRequest {
            worker_id: &state.worker_id,
            harnesses: &state.harnesses,
            target: &state.target,
            hostname: hostname.as_deref(),
            version: Some(env!("CARGO_PKG_VERSION")),
            connectors: orbit_contracts::BROKER_CONNECTORS,
            tools: crate::tools::reported(),
            boot_id: state.boot_id,
            boot_started_at: state.boot_started_at,
            active_execution_ids: &active_execution_ids,
            guarantees: &crate::isolation::remembered().declaration,
            isolation: &crate::isolation::remembered().findings,
            concurrency: state.concurrency,
        })
        .await
    {
        tracing::warn!(%error, "failed to write worker heartbeat");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};

    use super::*;
    use crate::retry::RetryPolicy;

    #[derive(Default)]
    struct HeartbeatCapture {
        count: AtomicUsize,
        bodies: Mutex<Vec<serde_json::Value>>,
    }

    async fn heartbeat(
        State(capture): State<Arc<HeartbeatCapture>>,
        Json(body): Json<serde_json::Value>,
    ) -> StatusCode {
        capture.count.fetch_add(1, Ordering::SeqCst);
        capture.bodies.lock().unwrap().push(body);
        StatusCode::NO_CONTENT
    }

    async fn state_with_counter() -> (WorkerState, Arc<HeartbeatCapture>) {
        let capture = Arc::new(HeartbeatCapture::default());
        let app = Router::new()
            .route("/api/v1/worker/heartbeat", post(heartbeat))
            .with_state(capture.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let state = WorkerState {
            worker_id: "worker-test".into(),
            boot_id: uuid::Uuid::nil(),
            boot_started_at: chrono::Utc::now(),
            client: crate::client::WorkerClient::new(format!("http://{addr}"), "token").unwrap(),
            registry: Arc::new(orbit_harness::HarnessRegistry::builtin()),
            workspace_root: std::env::temp_dir(),
            harnesses: vec!["mock".into()],
            concurrency: 4,
            execution_driver: "process".into(),
            target: "docker".into(),
            profile_agent_ids: vec![],
            allow_web_search: false,
            allow_web_fetch: false,
            native_tool_permissions: serde_json::Value::Null,
            active: Default::default(),
            shutdown: tokio_util::sync::CancellationToken::new(),
            retry: RetryPolicy {
                attempts: 1,
                base: Duration::from_millis(5),
                max_delay: Duration::from_millis(5),
            },
            instances: None,
        };
        (state, capture)
    }

    /// The single-execution path used to send one heartbeat and nothing after it, so the
    /// API reaped every run longer than 90 seconds as `worker_lost` (#298).
    #[tokio::test]
    async fn heartbeats_repeat_until_aborted() {
        let (state, capture) = state_with_counter().await;
        let handle = spawn(state, Duration::from_millis(40));
        tokio::time::sleep(Duration::from_millis(150)).await;
        handle.abort();
        let _ = handle.await;
        let beats = capture.count.load(Ordering::SeqCst);
        assert!(beats >= 3, "expected repeated heartbeats, got {beats}");

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            capture.count.load(Ordering::SeqCst),
            beats,
            "no heartbeat may be written after the task is aborted"
        );
    }

    #[tokio::test]
    async fn spawn_at_waits_for_the_first_beat() {
        let (state, capture) = state_with_counter().await;
        let handle = spawn_at(
            state,
            Duration::from_millis(40),
            Instant::now() + Duration::from_millis(100),
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(capture.count.load(Ordering::SeqCst), 0);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(capture.count.load(Ordering::SeqCst) >= 1);
        handle.abort();
    }

    #[tokio::test]
    async fn heartbeat_includes_boot_identity_and_active_executions() {
        let (state, capture) = state_with_counter().await;
        let execution_id = uuid::Uuid::now_v7();
        state
            .active
            .lock()
            .unwrap()
            .insert(execution_id, tokio_util::sync::CancellationToken::new());

        beat(&state).await;

        assert_eq!(capture.count.load(Ordering::SeqCst), 1);
        let bodies = capture.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(
            bodies[0]["bootId"],
            serde_json::Value::String(state.boot_id.to_string())
        );
        assert_eq!(
            bodies[0]["startedAt"],
            serde_json::to_value(state.boot_started_at).unwrap()
        );
        assert_eq!(
            bodies[0]["activeExecutionIds"],
            serde_json::json!([execution_id])
        );
        assert_eq!(bodies[0]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(bodies[0]["concurrency"], 4);
        assert_eq!(
            bodies[0]["connectors"],
            serde_json::json!(orbit_contracts::BROKER_CONNECTORS)
        );
    }
}
