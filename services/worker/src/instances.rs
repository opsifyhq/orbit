//! Long-running harness instances owned by this worker (#88).
//!
//! A continuous runtime produces one execution after another. With instances enabled, a
//! worker keeps one harness instance alive per runtime and delivers each execution to it
//! as a turn, instead of starting a harness per execution.
//!
//! What this module guarantees:
//!
//! - An instance is started only inside a claimed execution, so its tool broker, events
//!   and credential leases always belong to a real run.
//! - One turn at a time per runtime.
//! - The instance is replaced when anything it fixed at start has changed (agent version,
//!   instructions, model, grants, autonomy, harness settings, environment), when it died,
//!   when a turn was abandoned on it, when it holds another session than the run expects,
//!   or when it is older than the maximum lifetime.
//! - The harness talks to one stable loopback endpoint ([`TurnRouter`]) for its whole
//!   life. Each turn's execution-scoped broker is bound to it for the turn; between turns
//!   every tool call is refused.
//! - Idle instances are stopped, the number of instances is capped, and all are stopped
//!   at shutdown.
//!
//! What it does not guarantee: that only one worker holds an instance for a runtime.
//! There is no control-plane lease yet, so the feature is off unless
//! `ORBIT_WORKER_INSTANCES=true` and is meant for single-worker installations until the
//! lease exists.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
#[cfg(test)]
use orbit_contracts::InstanceStatus;
use orbit_contracts::{
    ExecutionOutcome, ExecutionRequest, HarnessAdapter, HarnessError, HarnessErrorKind,
    HarnessInstance, InstanceRequest, TurnRequest,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Environment variable that turns instance hosting on.
pub const INSTANCES_ENV: &str = "ORBIT_WORKER_INSTANCES";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceSettings {
    /// Stop an instance that has not run a turn for this long.
    pub idle: Duration,
    /// Replace an instance older than this at its next turn.
    pub max_lifetime: Duration,
    /// Most instances this worker hosts at once. Further runtimes run on demand.
    pub max_instances: usize,
    /// How long an instance gets to stop before it is killed.
    pub stop_grace: Duration,
}

impl Default for InstanceSettings {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(900),
            max_lifetime: Duration::from_secs(24 * 3600),
            max_instances: 4,
            stop_grace: Duration::from_secs(10),
        }
    }
}

impl InstanceSettings {
    /// `None` unless `ORBIT_WORKER_INSTANCES=true`.
    pub fn from_env() -> Option<Self> {
        Self::parse(|name| std::env::var(name).ok())
    }

    fn parse(var: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let enabled = var(INSTANCES_ENV)
            .map(|value| matches!(value.trim(), "true" | "1"))
            .unwrap_or(false);
        if !enabled {
            return None;
        }
        let defaults = Self::default();
        let seconds = |name: &str, default: Duration, min: u64| {
            var(name)
                .and_then(|value| value.trim().parse::<u64>().ok())
                .map(|value| Duration::from_secs(value.max(min)))
                .unwrap_or(default)
        };
        Some(Self {
            idle: seconds("ORBIT_INSTANCE_IDLE_SECONDS", defaults.idle, 10),
            max_lifetime: seconds(
                "ORBIT_INSTANCE_MAX_LIFETIME_SECONDS",
                defaults.max_lifetime,
                60,
            ),
            max_instances: var("ORBIT_INSTANCE_MAX")
                .and_then(|value| value.trim().parse::<usize>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(defaults.max_instances),
            stop_grace: defaults.stop_grace,
        })
    }
}

/// The continuous runtime an execution belongs to, from its server-built provenance.
///
/// Only the runtime tick writes `source: "runtime"`; a run started by a person gets
/// `user:<email>` whatever its payload says, so a caller cannot steer a run onto an
/// instance.
pub fn runtime_of(input: &serde_json::Value) -> Option<Uuid> {
    let provenance = input.get("provenance")?;
    if provenance.get("source")?.as_str()? != "runtime" {
        return None;
    }
    provenance.get("subject")?.as_str()?.parse().ok()
}

/// The execution-scoped broker a turn's tool calls go to.
#[derive(Clone)]
pub struct BrokerTarget {
    pub url: String,
    pub token: String,
}

/// One loopback endpoint for the whole life of an instance. The harness is configured
/// with it once, at start; per turn it forwards to that turn's broker.
pub struct TurnRouter {
    pub url: String,
    /// A credential: never logged, never put in an event.
    pub token: String,
    target: Arc<RwLock<Option<BrokerTarget>>>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
struct RouterState {
    token: String,
    target: Arc<RwLock<Option<BrokerTarget>>>,
    http: reqwest::Client,
}

/// Unbinds the turn's broker when dropped, on every exit path of a turn.
pub struct BoundTurn {
    target: Arc<RwLock<Option<BrokerTarget>>>,
}

impl Drop for BoundTurn {
    fn drop(&mut self) {
        *self.target.write().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl TurnRouter {
    pub async fn start() -> std::io::Result<Self> {
        let token = format!("{}{}", Uuid::now_v7().simple(), Uuid::new_v4().simple());
        let target: Arc<RwLock<Option<BrokerTarget>>> = Arc::default();
        let state = RouterState {
            token: token.clone(),
            target: target.clone(),
            // No request timeout: a tool call may wait on a human approval for as long
            // as the broker allows. The broker bounds the wait.
            http: reqwest::Client::builder()
                .no_proxy()
                .build()
                .map_err(std::io::Error::other)?,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let app = Router::new().fallback(forward).with_state(state);
        let task = tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, app).await {
                tracing::error!(%error, "instance tool router stopped");
            }
        });
        Ok(Self {
            url: format!("http://{address}"),
            token,
            target,
            task,
        })
    }

    /// Send tool calls to `target` until the returned guard is dropped. `None` (a turn
    /// without a broker) refuses them.
    pub fn bind(&self, target: Option<BrokerTarget>) -> BoundTurn {
        *self.target.write().unwrap_or_else(|e| e.into_inner()) = target;
        BoundTurn {
            target: self.target.clone(),
        }
    }
}

impl Drop for TurnRouter {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(serde_json::json!({ "error": message }))).into_response()
}

async fn forward(
    State(state): State<RouterState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let authorized = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|value| value == state.token);
    if !authorized {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    // Only the broker's own surface is forwarded.
    let path = uri.path();
    let known = matches!(
        (&method, path),
        (&Method::GET, "/tools") | (&Method::POST, "/tools/call") | (&Method::POST, "/policy")
    );
    if !known {
        return refuse(StatusCode::NOT_FOUND, "not found");
    }
    // The target is read once, when the call arrives: a call that arrives between turns
    // is refused, and a call in flight when its turn ends fails against that turn's
    // broker instead of reaching the next turn's.
    let target = state
        .target
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(target) = target else {
        return refuse(
            StatusCode::CONFLICT,
            "no turn is in progress; tool calls are refused between turns",
        );
    };
    let request = state
        .http
        .request(method, format!("{}{}", target.url, path))
        .bearer_auth(&target.token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(body);
    match request.send().await {
        Ok(response) => {
            let status =
                StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("application/json")
                .to_string();
            match response.bytes().await {
                Ok(bytes) => (
                    status,
                    [(axum::http::header::CONTENT_TYPE, content_type)],
                    bytes,
                )
                    .into_response(),
                Err(_) => refuse(StatusCode::BAD_GATEWAY, "the turn's tool broker went away"),
            }
        }
        Err(_) => refuse(StatusCode::BAD_GATEWAY, "the turn's tool broker went away"),
    }
}

struct Live {
    instance: Arc<dyn HarnessInstance>,
    fingerprint: String,
    started: Instant,
    /// Set while a turn is running; still set afterwards if the turn's future was dropped
    /// before the instance returned (runner timeout or cancel backstop).
    abandoned: Arc<AtomicBool>,
}

struct Entry {
    runtime_id: Uuid,
    workspace: PathBuf,
    router: TurnRouter,
    /// Held for a whole turn: one turn at a time per runtime.
    slot: tokio::sync::Mutex<Option<Live>>,
    last_used: Mutex<Instant>,
    /// Executions currently routed here (setup included). The reaper leaves such an
    /// entry alone.
    in_use: AtomicUsize,
}

/// A claimed execution's place on an instance. Holding it keeps the entry from being
/// reaped while the run sets up its workspace and broker.
pub struct InstanceRoute {
    entry: Arc<Entry>,
}

impl InstanceRoute {
    pub fn runtime_id(&self) -> Uuid {
        self.entry.runtime_id
    }

    /// The directory the instance lives in. It outlives executions: the runner must not
    /// delete it after a turn.
    pub fn workspace(&self) -> &Path {
        &self.entry.workspace
    }

    /// The stable tool-bridge endpoint to configure the harness with: `(url, token)`.
    pub fn bridge(&self) -> (&str, &str) {
        (&self.entry.router.url, &self.entry.router.token)
    }
}

impl Drop for InstanceRoute {
    fn drop(&mut self) {
        *self
            .entry
            .last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Instant::now();
        self.entry.in_use.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Clears the abandoned flag only when the turn returned.
struct AbandonGuard {
    flag: Arc<AtomicBool>,
    returned: bool,
}

impl Drop for AbandonGuard {
    fn drop(&mut self) {
        if self.returned {
            self.flag.store(false, Ordering::SeqCst);
        }
    }
}

pub struct InstanceSupervisor {
    settings: InstanceSettings,
    workspace_root: PathBuf,
    entries: Mutex<BTreeMap<Uuid, Arc<Entry>>>,
}

impl InstanceSupervisor {
    pub fn new(settings: InstanceSettings, workspace_root: &Path) -> Arc<Self> {
        Arc::new(Self {
            settings,
            workspace_root: workspace_root.join("instances"),
            entries: Mutex::default(),
        })
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Identity and status of the runtime's instance, when one is alive and idle.
    #[cfg(test)]
    pub async fn inspect(&self, runtime_id: Uuid) -> Option<(Uuid, InstanceStatus)> {
        let entry = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&runtime_id)?
            .clone();
        let slot = entry.slot.lock().await;
        let live = slot.as_ref()?;
        Some((live.instance.instance_id(), live.instance.status().await))
    }

    /// Reserve the runtime's place, or `None` when the cap is reached or the tool router
    /// cannot start. The caller then runs the execution on demand, as before.
    pub async fn route(&self, runtime_id: Uuid) -> Option<InstanceRoute> {
        if let Some(route) = self.existing(runtime_id) {
            return Some(route);
        }
        if self.len() >= self.settings.max_instances {
            tracing::info!(%runtime_id, max = self.settings.max_instances,
                "instance cap reached; running this execution on demand");
            return None;
        }
        let router = match TurnRouter::start().await {
            Ok(router) => router,
            Err(error) => {
                tracing::warn!(%runtime_id, %error,
                    "instance tool router could not start; running this execution on demand");
                return None;
            }
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        // Another execution of this runtime may have reserved the entry meanwhile, and
        // the cap is re-checked under the lock.
        if !entries.contains_key(&runtime_id) && entries.len() >= self.settings.max_instances {
            return None;
        }
        let entry = entries
            .entry(runtime_id)
            .or_insert_with(|| {
                Arc::new(Entry {
                    runtime_id,
                    workspace: self.workspace_root.join(runtime_id.to_string()),
                    router,
                    slot: tokio::sync::Mutex::new(None),
                    last_used: Mutex::new(Instant::now()),
                    in_use: AtomicUsize::new(0),
                })
            })
            .clone();
        entry.in_use.fetch_add(1, Ordering::SeqCst);
        Some(InstanceRoute { entry })
    }

    fn existing(&self, runtime_id: Uuid) -> Option<InstanceRoute> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get(&runtime_id)?.clone();
        // Counted under the map lock, which the reaper also holds to remove an entry.
        entry.in_use.fetch_add(1, Ordering::SeqCst);
        Some(InstanceRoute { entry })
    }

    /// Run `request` as a turn on the runtime's instance, starting or replacing the
    /// instance first when needed. `broker` is this execution's tool broker.
    pub async fn run_turn(
        &self,
        route: &InstanceRoute,
        adapter: Arc<dyn HarnessAdapter>,
        request: ExecutionRequest,
        broker: Option<BrokerTarget>,
    ) -> Result<ExecutionOutcome, HarnessError> {
        let entry = &route.entry;
        let runtime_id = entry.runtime_id;
        let mut slot = entry.slot.lock().await;

        let fingerprint = fingerprint(&request);
        if let Some(live) = slot.as_ref() {
            let status = live.instance.status().await;
            let reason = if live.abandoned.load(Ordering::SeqCst) {
                Some("a turn was abandoned on it".to_string())
            } else if live.fingerprint != fingerprint {
                Some("its configuration changed".to_string())
            } else if !status.state.accepts_turn() {
                Some(format!("it is {}", status.state.as_str()))
            } else if matches!(
                (&request.session.session_ref, &status.session_ref),
                (Some(wanted), Some(held)) if wanted != held
            ) {
                Some("the run continues another session".to_string())
            } else if live.started.elapsed() >= self.settings.max_lifetime {
                Some("it reached the maximum lifetime".to_string())
            } else {
                None
            };
            if let Some(reason) = reason {
                tracing::info!(%runtime_id, %reason, "replacing harness instance");
                if let Some(live) = slot.take() {
                    live.instance.stop(self.settings.stop_grace).await;
                }
            }
        }

        let ExecutionRequest {
            execution_id,
            agent_id,
            agent_version_id,
            agent_name,
            instructions,
            input,
            model,
            subagent_models,
            grants,
            autonomy,
            resources,
            harness_config,
            extra_env,
            session,
            workspace,
            events,
            cancel,
            pause,
        } = request;

        if slot.is_none() {
            let instance = adapter
                .start_instance(InstanceRequest {
                    instance_id: runtime_id,
                    agent_id,
                    agent_version_id,
                    agent_name,
                    instructions,
                    model,
                    subagent_models,
                    grants,
                    autonomy,
                    resources: resources.clone(),
                    harness_config,
                    extra_env,
                    session_ref: session.session_ref,
                    workspace,
                    events: None,
                })
                .await?;
            tracing::info!(%runtime_id, %agent_version_id, "harness instance started");
            *slot = Some(Live {
                instance: Arc::from(instance),
                fingerprint,
                started: Instant::now(),
                abandoned: Arc::new(AtomicBool::new(false)),
            });
        }
        let Some(live) = slot.as_ref() else {
            return Err(HarnessError::new(
                HarnessErrorKind::Internal,
                "harness instance is missing after start",
            ));
        };

        let _bound = entry.router.bind(broker);
        live.abandoned.store(true, Ordering::SeqCst);
        let mut guard = AbandonGuard {
            flag: live.abandoned.clone(),
            returned: false,
        };
        let result = live
            .instance
            .run_turn(TurnRequest {
                execution_id,
                agent_version_id,
                input,
                timeout_seconds: resources.timeout_seconds,
                events,
                cancel,
                pause,
            })
            .await;
        guard.returned = true;
        drop(guard);

        // A harness that died during the turn is cleaned up now, not at the next turn.
        if live.instance.status().await.state.is_terminal() {
            if let Some(live) = slot.take() {
                tracing::warn!(%runtime_id, "harness instance ended during a turn");
                live.instance.stop(self.settings.stop_grace).await;
            }
        }
        result
    }

    /// Stop instances that have been idle for the configured time and forget their
    /// entries. Returns how many entries were removed.
    pub async fn reap_idle(&self) -> usize {
        let idle: Vec<Arc<Entry>> = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let expired: Vec<Uuid> = entries
                .iter()
                .filter(|(_, entry)| {
                    entry.in_use.load(Ordering::SeqCst) == 0
                        && entry
                            .last_used
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .elapsed()
                            >= self.settings.idle
                })
                .map(|(id, _)| *id)
                .collect();
            expired.iter().filter_map(|id| entries.remove(id)).collect()
        };
        let count = idle.len();
        for entry in idle {
            self.retire(entry, "idle").await;
        }
        count
    }

    /// Stop every instance. Called at worker shutdown, after executions were interrupted.
    pub async fn stop_all(&self) {
        let all: Vec<Arc<Entry>> = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *entries).into_values().collect()
        };
        for entry in all {
            self.retire(entry, "worker shutdown").await;
        }
    }

    async fn retire(&self, entry: Arc<Entry>, reason: &str) {
        // A turn still holding the slot gets the stop grace to finish; after that its
        // instance is dropped with the entry, and dropping an instance cleans up.
        let live = match tokio::time::timeout(self.settings.stop_grace, entry.slot.lock()).await {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        if let Some(live) = live {
            live.instance.stop(self.settings.stop_grace).await;
        }
        if let Err(error) = tokio::fs::remove_dir_all(&entry.workspace).await {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(runtime_id = %entry.runtime_id, %error,
                    "could not remove instance workspace");
            }
        }
        tracing::info!(runtime_id = %entry.runtime_id, %reason, "harness instance stopped");
    }

    /// Reap idle instances until `shutdown` is cancelled, then stop all of them.
    pub fn spawn_reaper(
        self: &Arc<Self>,
        shutdown: tokio_util::sync::CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let supervisor = self.clone();
        let every =
            (supervisor.settings.idle / 4).clamp(Duration::from_secs(5), Duration::from_secs(60));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(every) => { supervisor.reap_idle().await; }
                }
            }
        })
    }
}

/// Everything an instance fixes at start, as one comparable value. Held in memory only:
/// it covers environment values and the bridge token, so it is a digest, never the data.
fn fingerprint(request: &ExecutionRequest) -> String {
    let resources = orbit_domain::ResourceLimits {
        // The timeout belongs to the turn.
        timeout_seconds: 0,
        ..request.resources.clone()
    };
    let value = serde_json::json!({
        "agentId": request.agent_id,
        "agentVersionId": request.agent_version_id,
        "instructions": request.instructions,
        "model": request.model,
        "subagentModels": request.subagent_models,
        "grants": request.grants,
        "autonomy": request.autonomy.level(),
        "resources": resources,
        "harnessConfig": request.harness_config,
        "env": request.extra_env,
    });
    hex::encode(Sha256::digest(value.to_string().as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_domain::{ExecutionStatus, HarnessKind};
    use orbit_harness::testing::execution_request;

    fn settings() -> InstanceSettings {
        InstanceSettings {
            idle: Duration::from_millis(50),
            max_lifetime: Duration::from_secs(3600),
            max_instances: 2,
            stop_grace: Duration::from_millis(200),
        }
    }

    fn mock() -> Arc<dyn HarnessAdapter> {
        orbit_harness::HarnessRegistry::builtin()
            .require(HarnessKind::Mock)
            .unwrap()
    }

    /// A runtime execution as the runner hands it over: same agent and version every
    /// time, the previous run's session, a fresh execution id.
    fn runtime_request(ids: (Uuid, Uuid), task: &str, session: Option<String>) -> ExecutionRequest {
        let adapter = mock();
        let mut request = execution_request(adapter.as_ref(), task);
        request.agent_id = ids.0;
        request.agent_version_id = ids.1;
        request.session.session_ref = session;
        request.harness_config = serde_json::json!({ "slowMs": 3000 });
        request
    }

    fn supervisor(settings: InstanceSettings) -> (Arc<InstanceSupervisor>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        (InstanceSupervisor::new(settings, root.path()), root)
    }

    #[test]
    fn hosting_is_off_unless_switched_on() {
        assert_eq!(InstanceSettings::parse(|_| None), None);
        assert_eq!(
            InstanceSettings::parse(|name| (name == INSTANCES_ENV).then(|| "false".into())),
            None
        );
        let on = InstanceSettings::parse(|name| match name {
            INSTANCES_ENV => Some("true".into()),
            "ORBIT_INSTANCE_IDLE_SECONDS" => Some("1".into()),
            "ORBIT_INSTANCE_MAX" => Some("0".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(on.idle, Duration::from_secs(10), "idle has a floor");
        assert_eq!(on.max_instances, InstanceSettings::default().max_instances);
    }

    #[test]
    fn only_a_server_built_runtime_run_names_a_runtime() {
        let runtime = Uuid::now_v7();
        let input = serde_json::json!({
            "task": "t",
            "payload": { "runtimeId": runtime },
            "provenance": { "source": "runtime", "trusted": true, "subject": runtime },
        });
        assert_eq!(runtime_of(&input), Some(runtime));
        // A person's run cannot claim a runtime through its payload.
        let forged = serde_json::json!({
            "task": "t",
            "payload": { "runtimeId": runtime },
            "provenance": { "source": "user:someone@example.test", "subject": runtime },
        });
        assert_eq!(runtime_of(&forged), None);
        assert_eq!(runtime_of(&serde_json::json!({ "task": "t" })), None);
    }

    #[tokio::test]
    async fn turns_of_one_runtime_share_one_instance_and_session() {
        let (supervisor, _root) = supervisor(settings());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());

        let route = supervisor.route(runtime).await.unwrap();
        let first = supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        assert_eq!(first.status, ExecutionStatus::Succeeded);
        let session = first
            .session_ref
            .clone()
            .expect("the instance has a session");
        drop(route);

        let route = supervisor.route(runtime).await.unwrap();
        let second = supervisor
            .run_turn(
                &route,
                mock(),
                runtime_request(ids, "two", Some(session.clone())),
                None,
            )
            .await
            .unwrap();
        assert_eq!(second.session_ref.as_deref(), Some(session.as_str()));
        assert_eq!(supervisor.len(), 1);
        let turns = route
            .entry
            .slot
            .lock()
            .await
            .as_ref()
            .unwrap()
            .instance
            .status()
            .await;
        assert_eq!(
            turns.turns_completed, 2,
            "both turns ran on the same instance"
        );
    }

    #[tokio::test]
    async fn a_changed_configuration_replaces_the_instance() {
        let (supervisor, _root) = supervisor(settings());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let route = supervisor.route(runtime).await.unwrap();
        supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();

        // A rotated environment value: same agent version, different instance.
        let mut request = runtime_request(ids, "two", None);
        request.extra_env.insert("API_KEY".into(), "rotated".into());
        supervisor
            .run_turn(&route, mock(), request, None)
            .await
            .unwrap();
        let status = route
            .entry
            .slot
            .lock()
            .await
            .as_ref()
            .unwrap()
            .instance
            .status()
            .await;
        assert_eq!(
            status.turns_completed, 1,
            "the second turn ran on a new instance"
        );

        // A new agent version likewise.
        let request = runtime_request((ids.0, Uuid::now_v7()), "three", None);
        let outcome = supervisor
            .run_turn(&route, mock(), request, None)
            .await
            .unwrap();
        assert_eq!(outcome.status, ExecutionStatus::Succeeded);
    }

    #[tokio::test]
    async fn an_abandoned_turn_costs_the_instance() {
        let (supervisor, _root) = supervisor(settings());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let route = supervisor.route(runtime).await.unwrap();
        let first = supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        let session = first.session_ref.clone();

        // The runner gives up on a turn (timeout or cancel backstop) by dropping it.
        let abandoned = tokio::time::timeout(
            Duration::from_millis(150),
            supervisor.run_turn(
                &route,
                mock(),
                runtime_request(ids, "slow task", session.clone()),
                None,
            ),
        )
        .await;
        assert!(abandoned.is_err(), "the slow turn was dropped mid-flight");

        let outcome = supervisor
            .run_turn(
                &route,
                mock(),
                runtime_request(ids, "after", session.clone()),
                None,
            )
            .await
            .unwrap();
        assert_eq!(outcome.status, ExecutionStatus::Succeeded);
        assert_eq!(
            outcome.session_ref, session,
            "the replacement resumes the session"
        );
        let status = route
            .entry
            .slot
            .lock()
            .await
            .as_ref()
            .unwrap()
            .instance
            .status()
            .await;
        assert_eq!(status.turns_completed, 1, "a fresh instance took the turn");
    }

    #[tokio::test]
    async fn the_cap_sends_further_runtimes_to_the_on_demand_path() {
        let (supervisor, _root) = supervisor(settings());
        let first = supervisor.route(Uuid::now_v7()).await;
        let second_id = Uuid::now_v7();
        let second = supervisor.route(second_id).await;
        assert!(first.is_some() && second.is_some());
        assert!(supervisor.route(Uuid::now_v7()).await.is_none());
        // A runtime that already has its place keeps it.
        assert!(supervisor.route(second_id).await.is_some());
    }

    #[tokio::test]
    async fn idle_instances_are_stopped_and_their_workspace_removed() {
        let (supervisor, _root) = supervisor(settings());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let route = supervisor.route(runtime).await.unwrap();
        let workspace = route.workspace().to_path_buf();
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        let instance = route
            .entry
            .slot
            .lock()
            .await
            .as_ref()
            .unwrap()
            .instance
            .clone();

        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            supervisor.reap_idle().await,
            0,
            "an entry in use is left alone"
        );
        drop(route);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(supervisor.reap_idle().await, 1);

        assert_eq!(supervisor.len(), 0);
        assert!(instance.status().await.state.is_terminal());
        assert!(!workspace.exists());
    }

    #[tokio::test]
    async fn shutdown_stops_every_instance() {
        let (supervisor, _root) = supervisor(settings());
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let route = supervisor.route(Uuid::now_v7()).await.unwrap();
        supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        let instance = route
            .entry
            .slot
            .lock()
            .await
            .as_ref()
            .unwrap()
            .instance
            .clone();
        drop(route);
        supervisor.stop_all().await;
        assert_eq!(supervisor.len(), 0);
        assert!(instance.status().await.state.is_terminal());
    }

    /// A stand-in for a turn's broker: answers every route with its own name.
    async fn fake_broker(name: &'static str) -> (BrokerTarget, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let token = format!("token-{name}");
        let expected = format!("Bearer {token}");
        let app = Router::new().fallback(move |headers: HeaderMap, uri: Uri| {
            let expected = expected.clone();
            async move {
                let sent = headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default();
                if sent != expected {
                    return (StatusCode::UNAUTHORIZED, "wrong token".to_string());
                }
                (StatusCode::OK, format!("{name}{}", uri.path()))
            }
        });
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (BrokerTarget { url, token }, task)
    }

    #[tokio::test]
    async fn the_router_forwards_only_during_a_turn_and_only_to_that_turns_broker() {
        let router = TurnRouter::start().await.unwrap();
        let http = reqwest::Client::new();
        let call = |path: &'static str, token: String| {
            let http = http.clone();
            let url = format!("{}{path}", router.url);
            async move {
                let response = http
                    .post(url)
                    .bearer_auth(token)
                    .body("{}")
                    .send()
                    .await
                    .unwrap();
                (response.status().as_u16(), response.text().await.unwrap())
            }
        };

        // Between turns every call is refused.
        let (status, _) = call("/tools/call", router.token.clone()).await;
        assert_eq!(status, 409);

        let (first, first_task) = fake_broker("first").await;
        let (second, _second_task) = fake_broker("second").await;
        {
            let _turn = router.bind(Some(first));
            assert_eq!(
                call("/tools/call", router.token.clone()).await,
                (200, "first/tools/call".to_string())
            );
            assert_eq!(call("/policy", router.token.clone()).await.0, 200);
            // The harness never learns a broker's token; a wrong router token is refused.
            assert_eq!(call("/tools/call", "token-first".into()).await.0, 401);
            // Nothing but the broker's surface is forwarded.
            assert_eq!(call("/anything", router.token.clone()).await.0, 404);
        }
        assert_eq!(call("/tools/call", router.token.clone()).await.0, 409);

        // The next turn's calls reach the next turn's broker, never the previous one.
        first_task.abort();
        let _turn = router.bind(Some(second));
        assert_eq!(
            call("/tools/call", router.token.clone()).await,
            (200, "second/tools/call".to_string())
        );
        drop(_turn);

        // A turn without a broker refuses tool calls.
        let _turn = router.bind(None);
        assert_eq!(call("/tools/call", router.token.clone()).await.0, 409);
    }
}
