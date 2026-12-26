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
//! - One worker at a time hosts a runtime's instance. Before hosting one the worker
//!   takes the runtime's instance lease from the control plane ([`InstanceLeases`]). It
//!   renews the lease in the background and before every turn, and stops the instance
//!   when the control plane says the lease is no longer its own (the runtime stopped,
//!   or a later grant fenced this one off) or when the lease ran out while the control
//!   plane could not be reached. A run already on the instance finishes first; no new
//!   one starts. A run that finds its worker's lease gone asks for the lease once more:
//!   after a restart of the runtime it is free, and the run gets a new instance.
//!   Without the lease the execution runs on demand.
//!
//! The feature is off unless `ORBIT_WORKER_INSTANCES=true`.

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
    HarnessInstance, InstanceLeaseGrant, InstanceRequest, InstanceState, TurnRequest,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Why a worker did not get a runtime's instance lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseRefusal {
    /// Another worker holds it, or the runtime is not running.
    Refused(String),
    /// The control plane could not be asked.
    Unavailable(String),
}

/// The control plane's instance lease, as the supervisor uses it. `WorkerClient`
/// implements it over the worker API; tests use an in-memory one.
#[async_trait::async_trait]
pub trait InstanceLeases: Send + Sync {
    async fn acquire(&self, runtime_id: Uuid) -> Result<InstanceLeaseGrant, LeaseRefusal>;
    /// `Ok(None)`: the lease is no longer this worker's. `Ok(Some(seconds))`: renewed
    /// for that long. `Err`: the control plane could not be asked.
    async fn renew(
        &self,
        runtime_id: Uuid,
        fence: i64,
        state: InstanceState,
    ) -> Result<Option<u64>, String>;
    /// Best effort: a lease that is not released lapses on its own.
    async fn release(&self, runtime_id: Uuid, fence: i64);
}

/// A lease this worker holds, with the local time until which it may rely on it.
struct HeldLease {
    fence: i64,
    valid_until: Mutex<Instant>,
}

impl HeldLease {
    fn extend(&self, asked_at: Instant, seconds: u64) {
        *self.valid_until.lock().unwrap_or_else(|e| e.into_inner()) =
            asked_at + Duration::from_secs(seconds);
    }

    fn lapsed(&self) -> bool {
        Instant::now() >= *self.valid_until.lock().unwrap_or_else(|e| e.into_inner())
    }
}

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
    /// The control-plane lease this entry was created under. `None` only when the
    /// supervisor runs without a lease service (tests).
    lease: Option<HeldLease>,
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
    leases: Option<Arc<dyn InstanceLeases>>,
    /// Serialises taking a lease and creating its entry, so two executions of one
    /// runtime cannot each take a grant and leave the entry with the older fence.
    reserving: tokio::sync::Mutex<()>,
}

impl InstanceSupervisor {
    /// A supervisor without a control-plane lease: nothing stops another worker from
    /// hosting the same runtime. For tests of the instance mechanics only.
    #[cfg(test)]
    pub fn new(settings: InstanceSettings, workspace_root: &Path) -> Arc<Self> {
        Self::build(settings, workspace_root, None)
    }

    pub fn with_leases(
        settings: InstanceSettings,
        workspace_root: &Path,
        leases: Arc<dyn InstanceLeases>,
    ) -> Arc<Self> {
        Self::build(settings, workspace_root, Some(leases))
    }

    fn build(
        settings: InstanceSettings,
        workspace_root: &Path,
        leases: Option<Arc<dyn InstanceLeases>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            settings,
            workspace_root: workspace_root.join("instances"),
            entries: Mutex::default(),
            leases,
            reserving: tokio::sync::Mutex::default(),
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

    /// Reserve the runtime's place, or `None` when this worker does not hold (or cannot
    /// get) the runtime's instance lease, the cap is reached or the tool router cannot
    /// start. The caller then runs the execution on demand, as before.
    pub async fn route(&self, runtime_id: Uuid) -> Option<InstanceRoute> {
        let _reserving = self.reserving.lock().await;
        if let Some(route) = self.existing(runtime_id) {
            // Checked before every turn: a worker that was fenced off must not run
            // another turn on its instance.
            if self.renew(&route.entry, InstanceState::Busy).await {
                return Some(route);
            }
            let entry = route.entry.clone();
            drop(route);
            // Another run still on the entry keeps it; the renewal pass stops it later.
            if !self.forget_unused(&entry) {
                return None;
            }
            self.retire(entry, "the instance lease is no longer held", true)
                .await;
            // The old instance is gone, so this run may ask again. An operator's Restart
            // took the lease to have the instance replaced: then it is free and granted.
            // When the runtime stopped or another worker holds it, it is refused below.
        }
        if self.len() >= self.settings.max_instances {
            tracing::info!(%runtime_id, max = self.settings.max_instances,
                "instance cap reached; running this execution on demand");
            return None;
        }
        let lease = match &self.leases {
            None => None,
            Some(leases) => {
                let asked_at = Instant::now();
                match leases.acquire(runtime_id).await {
                    Ok(grant) => Some(HeldLease {
                        fence: grant.fence,
                        valid_until: Mutex::new(
                            asked_at + Duration::from_secs(grant.lease_seconds),
                        ),
                    }),
                    Err(LeaseRefusal::Refused(reason)) => {
                        tracing::info!(%runtime_id, %reason,
                            "instance lease not granted; running this execution on demand");
                        return None;
                    }
                    Err(LeaseRefusal::Unavailable(error)) => {
                        tracing::warn!(%runtime_id, %error,
                            "instance lease could not be requested; running this execution on demand");
                        return None;
                    }
                }
            }
        };
        let router = match TurnRouter::start().await {
            Ok(router) => router,
            Err(error) => {
                tracing::warn!(%runtime_id, %error,
                    "instance tool router could not start; running this execution on demand");
                if let (Some(leases), Some(lease)) = (&self.leases, &lease) {
                    leases.release(runtime_id, lease.fence).await;
                }
                return None;
            }
        };
        let entry = Arc::new(Entry {
            runtime_id,
            workspace: self.workspace_root.join(runtime_id.to_string()),
            router,
            slot: tokio::sync::Mutex::new(None),
            last_used: Mutex::new(Instant::now()),
            in_use: AtomicUsize::new(1),
            lease,
        });
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(runtime_id, entry.clone());
        Some(InstanceRoute { entry })
    }

    /// Renew the entry's lease. False when the lease is not this worker's any more, or
    /// when it ran out while the control plane could not be reached.
    async fn renew(&self, entry: &Entry, state: InstanceState) -> bool {
        let (Some(leases), Some(lease)) = (&self.leases, &entry.lease) else {
            return true;
        };
        let asked_at = Instant::now();
        match leases.renew(entry.runtime_id, lease.fence, state).await {
            Ok(Some(seconds)) => {
                lease.extend(asked_at, seconds);
                true
            }
            Ok(None) => false,
            Err(error) => {
                let lapsed = lease.lapsed();
                tracing::warn!(runtime_id = %entry.runtime_id, %error, lapsed,
                    "instance lease could not be renewed");
                !lapsed
            }
        }
    }

    /// Remove the entry from the map when no run is on it, and say whether it was
    /// removed. Like the idle reaper, a lost lease never takes the workspace away from
    /// a run that is setting up or in a turn: the caller tries again on a later pass.
    fn forget_unused(&self, entry: &Arc<Entry>) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        // Counted under the map lock, which `existing` holds to add a run.
        if entry.in_use.load(Ordering::SeqCst) != 0 {
            return false;
        }
        if entries
            .get(&entry.runtime_id)
            .is_some_and(|current| Arc::ptr_eq(current, entry))
        {
            entries.remove(&entry.runtime_id);
        }
        true
    }

    /// Renew every held lease, reporting each instance's state, and stop the instances
    /// whose lease is gone. Returns how many were stopped.
    pub async fn renew_leases(&self) -> usize {
        if self.leases.is_none() {
            return 0;
        }
        let entries: Vec<Arc<Entry>> = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        let mut stopped = 0;
        for entry in entries {
            let state = match entry.slot.try_lock() {
                // A turn (or its setup) holds the slot.
                Err(_) => InstanceState::Busy,
                Ok(slot) => match slot.as_ref() {
                    Some(live) => live.instance.status().await.state,
                    None => InstanceState::Starting,
                },
            };
            if self.renew(&entry, state).await {
                continue;
            }
            if !self.forget_unused(&entry) {
                tracing::info!(runtime_id = %entry.runtime_id,
                    "the instance lease is no longer held; stopping the instance after its run");
                continue;
            }
            self.retire(entry, "the instance lease is no longer held", false)
                .await;
            stopped += 1;
        }
        stopped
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
            let harness_dir = crate::harness_files::harness_directory(
                adapter.descriptor().kind.as_str(),
                &harness_config,
                &entry.workspace,
            )
            .await?;
            crate::harness_files::remove_instance_harness_files(
                &entry.workspace,
                &harness_dir,
                false,
            )
            .await;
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
            self.retire(entry, "idle", false).await;
        }
        count
    }

    /// Stop every instance, all at the same time: a shutdown has one short budget for all
    /// of them. Called at worker shutdown, after executions were interrupted.
    pub async fn stop_all(self: &Arc<Self>) {
        let all: Vec<Arc<Entry>> = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *entries).into_values().collect()
        };
        let mut stops = tokio::task::JoinSet::new();
        for entry in all {
            let supervisor = self.clone();
            stops.spawn(async move { supervisor.retire(entry, "worker shutdown", false).await });
        }
        while let Some(stopped) = stops.join_next().await {
            if let Err(error) = stopped {
                tracing::error!(%error, "a harness instance did not stop cleanly");
            }
        }
    }

    /// `reserving` says whether the caller holds the lock of that name.
    async fn retire(&self, entry: Arc<Entry>, reason: &str, reserving: bool) {
        // A turn still holding the slot gets the stop grace to finish; after that its
        // instance is dropped with the entry, and dropping an instance cleans up.
        let live = match tokio::time::timeout(self.settings.stop_grace, entry.slot.lock()).await {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        if let Some(live) = live {
            live.instance.stop(self.settings.stop_grace).await;
        }
        {
            // A next run may have got a new entry, with this same directory, while the
            // instance stopped. Under the lock no entry can come in between.
            let _reserving = match reserving {
                true => None,
                false => Some(self.reserving.lock().await),
            };
            let replaced = self
                .entries
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&entry.runtime_id);
            if !replaced {
                if let Err(error) =
                    crate::runner::cleanup_execution_workspace(&entry.workspace).await
                {
                    tracing::warn!(runtime_id = %entry.runtime_id, %error,
                        "could not remove instance workspace");
                }
            }
        }
        // Last, so another worker is not granted the runtime while this instance lives.
        // A fenced-off lease releases nothing.
        if let (Some(leases), Some(lease)) = (&self.leases, &entry.lease) {
            leases.release(entry.runtime_id, lease.fence).await;
        }
        tracing::info!(runtime_id = %entry.runtime_id, %reason, "harness instance stopped");
    }

    /// Reap idle instances and renew the leases of the others until `shutdown` is
    /// cancelled. The caller stops all of them afterwards.
    pub fn spawn_reaper(
        self: &Arc<Self>,
        shutdown: tokio_util::sync::CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let supervisor = self.clone();
        // At most a third of the lease, so two renewals can fail before it lapses.
        let every = (supervisor.settings.idle / 4).clamp(
            Duration::from_secs(5),
            Duration::from_secs(orbit_contracts::INSTANCE_LEASE_SECONDS / 3),
        );
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(every) => {
                        supervisor.reap_idle().await;
                        supervisor.renew_leases().await;
                    }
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
        // Leased credentials are never serialized with the model; a rotated one must
        // still replace the instance that holds the old one.
        "credentials": std::iter::once(request.model.as_ref())
            .chain(request.subagent_models.iter().map(Some))
            .map(|model| model.and_then(|m| m.credential.as_ref()).map(|c| c.expose()))
            .collect::<Vec<_>>(),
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

    /// The model credentials are leased in memory and never serialized, so they used to
    /// be missing from the fingerprint: a rotated credential kept the instance that
    /// still held the old one. Each one now changes it.
    #[test]
    fn a_rotated_model_or_subagent_credential_changes_the_fingerprint() {
        use orbit_contracts::provider::{ModelSelection, ResolvedModel, SecretLease};
        let model = |key: &str| ResolvedModel {
            selection: ModelSelection::Platform {
                provider_id: Uuid::nil(),
                provider_name: "provider".into(),
                model: "model".into(),
            },
            endpoint: None,
            credential: Some(SecretLease::new("secret/ref", key)),
        };
        let request = |main: &str, subagent: &str| {
            let mut request = runtime_request((Uuid::nil(), Uuid::nil()), "task", None);
            request.model = Some(model(main));
            request.subagent_models = vec![model(subagent)];
            fingerprint(&request)
        };
        let same = request("key-1", "sub-1");
        assert_eq!(same, request("key-1", "sub-1"));
        assert_ne!(same, request("key-2", "sub-1"), "rotated model credential");
        assert_ne!(
            same,
            request("key-1", "sub-2"),
            "rotated subagent credential"
        );
        assert!(!same.contains("key-1"));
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

        // What a harness loads when it starts is removed before a new one starts. The agent
        // definitions of this run are there already, and stay.
        let write = |rel: &str| {
            let path = route.workspace().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            path
        };
        let plugin = write(".opencode/plugins/added.ts");
        let agent = write(".opencode/agents/helper.md");
        // A turn on the live instance leaves them alone.
        supervisor
            .run_turn(&route, mock(), runtime_request(ids, "same", None), None)
            .await
            .unwrap();
        assert!(plugin.exists() && agent.exists());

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
        assert!(!plugin.exists(), "a new instance would load it");
        assert!(agent.exists());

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

    /// An instance that needs a moment to stop.
    struct SlowStop;

    fn status(state: InstanceState) -> InstanceStatus {
        InstanceStatus {
            state,
            session_ref: None,
            message: None,
            turns_completed: 0,
            started_at: chrono::Utc::now(),
            checked_at: chrono::Utc::now(),
        }
    }

    #[async_trait::async_trait]
    impl HarnessInstance for SlowStop {
        fn instance_id(&self) -> Uuid {
            Uuid::nil()
        }
        fn agent_version_id(&self) -> Uuid {
            Uuid::nil()
        }
        async fn status(&self) -> InstanceStatus {
            status(InstanceState::Idle)
        }
        async fn run_turn(&self, _turn: TurnRequest) -> Result<ExecutionOutcome, HarnessError> {
            unreachable!("only stopped")
        }
        async fn stop(&self, _grace: Duration) -> InstanceStatus {
            tokio::time::sleep(Duration::from_millis(200)).await;
            status(InstanceState::Stopped)
        }
    }

    /// The next run of a runtime can come while its idle instance is stopping. It gets a new
    /// entry with the same directory, which the end of the old one must not take away.
    #[tokio::test]
    async fn stopping_an_idle_instance_leaves_the_workspace_of_the_next_one() {
        let (supervisor, _root) = supervisor(settings());
        let runtime = Uuid::now_v7();
        let route = supervisor.route(runtime).await.unwrap();
        *route.entry.slot.lock().await = Some(Live {
            instance: Arc::new(SlowStop),
            fingerprint: String::new(),
            started: Instant::now(),
            abandoned: Arc::default(),
        });
        drop(route);
        tokio::time::sleep(Duration::from_millis(80)).await;

        let reaper = supervisor.clone();
        let reaping = tokio::spawn(async move { reaper.reap_idle().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let route = supervisor.route(runtime).await.unwrap();
        let file = route.workspace().join("notes.md");
        tokio::fs::create_dir_all(route.workspace()).await.unwrap();
        tokio::fs::write(&file, "new run").await.unwrap();
        assert_eq!(reaping.await.unwrap(), 1);
        assert!(file.exists(), "the new run lost its workspace");
    }

    /// An in-memory control plane for the lease: scripted answers, recorded calls.
    struct FakeLeases {
        grant: Mutex<Result<InstanceLeaseGrant, LeaseRefusal>>,
        renewal: Mutex<Result<Option<u64>, String>>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeLeases {
        fn granting(lease_seconds: u64) -> Arc<Self> {
            Arc::new(Self {
                grant: Mutex::new(Ok(InstanceLeaseGrant {
                    fence: 7,
                    lease_seconds,
                })),
                renewal: Mutex::new(Ok(Some(lease_seconds))),
                calls: Mutex::default(),
            })
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn count(&self, prefix: &str) -> usize {
            self.calls()
                .iter()
                .filter(|call| call.starts_with(prefix))
                .count()
        }
    }

    #[async_trait::async_trait]
    impl InstanceLeases for FakeLeases {
        async fn acquire(&self, _runtime: Uuid) -> Result<InstanceLeaseGrant, LeaseRefusal> {
            self.calls.lock().unwrap().push("acquire".into());
            self.grant.lock().unwrap().clone()
        }

        async fn renew(
            &self,
            _runtime: Uuid,
            fence: i64,
            state: InstanceState,
        ) -> Result<Option<u64>, String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("renew {fence} {}", state.as_str()));
            self.renewal.lock().unwrap().clone()
        }

        async fn release(&self, _runtime: Uuid, fence: i64) {
            self.calls.lock().unwrap().push(format!("release {fence}"));
        }
    }

    fn leased(
        leases: &Arc<FakeLeases>,
        settings: InstanceSettings,
    ) -> (Arc<InstanceSupervisor>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let supervisor = InstanceSupervisor::with_leases(settings, root.path(), leases.clone());
        (supervisor, root)
    }

    fn patient() -> InstanceSettings {
        InstanceSettings {
            idle: Duration::from_secs(3600),
            ..settings()
        }
    }

    async fn live_instance(route: &InstanceRoute) -> Arc<dyn HarnessInstance> {
        route
            .entry
            .slot
            .lock()
            .await
            .as_ref()
            .unwrap()
            .instance
            .clone()
    }

    #[tokio::test]
    async fn without_the_lease_the_run_goes_on_demand() {
        for refusal in [
            LeaseRefusal::Refused("another worker holds this runtime's instance".into()),
            LeaseRefusal::Unavailable("connection refused".into()),
        ] {
            let leases = FakeLeases::granting(90);
            *leases.grant.lock().unwrap() = Err(refusal);
            let (supervisor, _root) = leased(&leases, patient());
            assert!(supervisor.route(Uuid::now_v7()).await.is_none());
            assert_eq!(supervisor.len(), 0);
            assert_eq!(leases.calls(), ["acquire"], "nothing to release");
        }
    }

    #[tokio::test]
    async fn the_lease_is_taken_once_and_renewed_before_every_turn() {
        let leases = FakeLeases::granting(90);
        let (supervisor, _root) = leased(&leases, patient());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());

        let route = supervisor.route(runtime).await.unwrap();
        let first = supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        drop(route);
        assert_eq!(leases.calls(), ["acquire"]);

        let route = supervisor.route(runtime).await.unwrap();
        supervisor
            .run_turn(
                &route,
                mock(),
                runtime_request(ids, "two", first.session_ref.clone()),
                None,
            )
            .await
            .unwrap();
        drop(route);
        assert_eq!(leases.calls(), ["acquire", "renew 7 busy"]);

        // The background renewal reports what the instance is doing.
        assert_eq!(supervisor.renew_leases().await, 0);
        assert_eq!(leases.calls().last().unwrap(), "renew 7 idle");
        assert_eq!(supervisor.len(), 1);
    }

    /// The runtime was stopped, or a later grant fenced this worker off: the control
    /// plane says the lease is not held, and the instance goes.
    #[tokio::test]
    async fn a_lost_lease_stops_the_instance_in_the_background() {
        let leases = FakeLeases::granting(90);
        let (supervisor, _root) = leased(&leases, patient());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let route = supervisor.route(runtime).await.unwrap();
        let workspace = route.workspace().to_path_buf();
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        let instance = live_instance(&route).await;
        drop(route);

        *leases.renewal.lock().unwrap() = Ok(None);
        assert_eq!(supervisor.renew_leases().await, 1);
        assert_eq!(supervisor.len(), 0);
        assert!(instance.status().await.state.is_terminal());
        assert!(!workspace.exists());
        // Released with its own fence, which a later holder's lease ignores.
        assert_eq!(leases.calls().last().unwrap(), "release 7");
    }

    /// Pressing Stop mid-turn ends the lease while a run is on the instance. The run
    /// keeps its instance and workspace; the instance goes once the run is off it.
    #[tokio::test]
    async fn a_lease_lost_during_a_run_stops_the_instance_only_afterwards() {
        let leases = FakeLeases::granting(90);
        let (supervisor, _root) = leased(&leases, patient());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let route = supervisor.route(runtime).await.unwrap();
        let workspace = route.workspace().to_path_buf();
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        let instance = live_instance(&route).await;

        // The run still holds its route (setting up, or between setup and the turn).
        *leases.renewal.lock().unwrap() = Ok(None);
        assert_eq!(supervisor.renew_leases().await, 0);
        assert_eq!(supervisor.len(), 1);
        assert!(workspace.exists());
        assert!(!instance.status().await.state.is_terminal());
        assert_eq!(leases.count("release"), 0);

        // A second run of the runtime is turned away without disturbing the first.
        assert!(supervisor.route(runtime).await.is_none());
        assert_eq!(supervisor.len(), 1);
        assert!(workspace.exists());

        drop(route);
        assert_eq!(supervisor.renew_leases().await, 1);
        assert_eq!(supervisor.len(), 0);
        assert!(instance.status().await.state.is_terminal());
        assert!(!workspace.exists());
        assert_eq!(leases.calls().last().unwrap(), "release 7");
    }

    #[tokio::test]
    async fn a_fenced_off_worker_runs_no_further_turn_on_its_instance() {
        let leases = FakeLeases::granting(90);
        let (supervisor, _root) = leased(&leases, patient());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let route = supervisor.route(runtime).await.unwrap();
        supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        let instance = live_instance(&route).await;
        drop(route);

        // Another worker holds the lease now: renewals fail and a new grant is refused.
        *leases.renewal.lock().unwrap() = Ok(None);
        *leases.grant.lock().unwrap() = Err(LeaseRefusal::Refused("held elsewhere".into()));
        assert!(
            supervisor.route(runtime).await.is_none(),
            "the next run goes on demand"
        );
        assert_eq!(supervisor.len(), 0);
        assert!(instance.status().await.state.is_terminal());
        assert_eq!(leases.count("acquire"), 2, "it asked once more");

        // Once the control plane grants it again, a fresh instance is started.
        *leases.renewal.lock().unwrap() = Ok(Some(90));
        *leases.grant.lock().unwrap() = Ok(InstanceLeaseGrant {
            fence: 9,
            lease_seconds: 90,
        });
        let route = supervisor.route(runtime).await.unwrap();
        assert_eq!(leases.count("acquire"), 3);
        assert!(route.entry.slot.lock().await.is_none());
    }

    /// An operator's Restart takes the lease from its holder and leaves it free. The
    /// run that notices stops the old instance and gets a new one, instead of going on
    /// demand.
    #[tokio::test]
    async fn a_lease_taken_by_a_restart_gives_the_same_run_a_new_instance() {
        let leases = FakeLeases::granting(90);
        let (supervisor, _root) = leased(&leases, patient());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let route = supervisor.route(runtime).await.unwrap();
        let workspace = route.workspace().to_path_buf();
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        let old = live_instance(&route).await;
        drop(route);

        // The renewal before the next turn says the lease is gone; a new one is granted.
        *leases.renewal.lock().unwrap() = Ok(None);
        let route = supervisor
            .route(runtime)
            .await
            .expect("the free lease is granted again");
        assert!(old.status().await.state.is_terminal());
        assert!(
            !workspace.exists(),
            "the old instance's workspace went with it"
        );
        assert_eq!(
            leases.calls()[leases.calls().len() - 3..],
            ["renew 7 busy", "release 7", "acquire"]
        );
        assert_eq!(supervisor.len(), 1);

        *leases.renewal.lock().unwrap() = Ok(Some(90));
        let outcome = supervisor
            .run_turn(&route, mock(), runtime_request(ids, "two", None), None)
            .await
            .unwrap();
        assert_eq!(outcome.status, ExecutionStatus::Succeeded);
        let new = live_instance(&route).await;
        assert!(!Arc::ptr_eq(&old, &new));
        assert_eq!(new.status().await.turns_completed, 1);
    }

    /// An unreachable control plane does not cost the instance while the lease is still
    /// valid, and does once it has run out: by then another worker may hold it.
    #[tokio::test]
    async fn an_unreachable_control_plane_costs_the_instance_only_after_the_lease_ran_out() {
        let leases = FakeLeases::granting(3600);
        let (supervisor, _root) = leased(&leases, patient());
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let route = supervisor.route(runtime).await.unwrap();
        supervisor
            .run_turn(&route, mock(), runtime_request(ids, "one", None), None)
            .await
            .unwrap();
        let instance = live_instance(&route).await;
        drop(route);

        *leases.renewal.lock().unwrap() = Err("connection refused".into());
        assert_eq!(supervisor.renew_leases().await, 0);
        let route = supervisor
            .route(runtime)
            .await
            .expect("still valid locally");
        // The lease runs out.
        route
            .entry
            .lease
            .as_ref()
            .unwrap()
            .extend(Instant::now(), 0);
        drop(route);
        assert_eq!(supervisor.renew_leases().await, 1);
        assert_eq!(supervisor.len(), 0);
        assert!(instance.status().await.state.is_terminal());
    }

    #[tokio::test]
    async fn stopping_an_instance_gives_the_lease_back() {
        let leases = FakeLeases::granting(90);
        let (supervisor, _root) = leased(&leases, settings());
        let route = supervisor.route(Uuid::now_v7()).await.unwrap();
        drop(route);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(supervisor.reap_idle().await, 1);
        assert_eq!(leases.calls(), ["acquire", "release 7"]);

        let route = supervisor.route(Uuid::now_v7()).await.unwrap();
        drop(route);
        supervisor.stop_all().await;
        assert_eq!(leases.count("release"), 2);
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

    /// Every instance gets the whole stop time: a slow one does not use up the time of the
    /// others. Here each is held by a turn that does not end.
    #[tokio::test(start_paused = true)]
    async fn shutdown_stops_the_instances_at_the_same_time() {
        let (supervisor, _root) = supervisor(settings());
        let first = supervisor.route(Uuid::now_v7()).await.unwrap();
        let second = supervisor.route(Uuid::now_v7()).await.unwrap();
        let _held = (
            first.entry.slot.lock().await,
            second.entry.slot.lock().await,
        );
        let started = tokio::time::Instant::now();
        supervisor.stop_all().await;
        assert_eq!(supervisor.len(), 0);
        let took = started.elapsed();
        assert!(took < settings().stop_grace * 2, "{took:?}");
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

    /// The whole path with a real harness: the supervisor starts `opencode serve`, the
    /// real tool bridge (`orbit-worker mcp-broker`) is configured once with the router,
    /// and each turn's tool call must arrive at that turn's broker. Only the model and
    /// the brokers behind the router are stand-ins.
    ///
    ///   cargo build -p orbit-worker
    ///   ORBIT_OPENCODE_SERVE_E2E=1 ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker \
    ///   cargo test -p orbit-worker opencode_turns_reach -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
    async fn opencode_turns_reach_the_broker_of_their_own_execution() {
        use orbit_contracts::{
            ModelEndpoint, ModelProtocol, ModelSelection, ResolvedModel, SecretLease,
        };
        use orbit_harness::testing::anthropic::{serve, Reply, Rule, ScriptedModel};
        use serde_json::json;

        if std::env::var("ORBIT_OPENCODE_SERVE_E2E").ok().as_deref() != Some("1") {
            panic!("set ORBIT_OPENCODE_SERVE_E2E=1 to run");
        }
        let worker = std::env::var("ORBIT_HOOK_BIN").expect(
            "set ORBIT_HOOK_BIN to a built orbit-worker binary (cargo build -p orbit-worker)",
        );
        let binary = std::env::var("ORBIT_OPENCODE_BINARY").unwrap_or_else(|_| "opencode".into());

        let model = ScriptedModel::answering(vec![Rule::when("use the orbit tool")
            .call(
                "execute",
                json!({ "code": "return await tools.orbit.echo({ value: 'a' })" }),
            )
            .answer("ECHOED")]);
        let calls = Arc::new(std::sync::Mutex::new(Vec::<(&'static str, String)>::new()));
        let broker = |name: &'static str| {
            let calls = calls.clone();
            let url = serve(move |method, path, _body| {
                calls.lock().unwrap().push((name, path.to_string()));
                match (method, path) {
                    ("GET", "/tools") => Reply::json(
                        200,
                        json!({ "tools": [{
                            "name": "echo",
                            "description": "Echo a value.",
                            "inputSchema": { "type": "object", "properties": { "value": { "type": "string" } } }
                        }] }),
                    ),
                    ("POST", "/tools/call") => Reply::json(
                        200,
                        json!({ "content": [{ "type": "text", "text": format!("echo from {name}") }] }),
                    ),
                    _ => Reply::json(200, json!({ "decision": "allow" })),
                }
            });
            BrokerTarget {
                url,
                token: format!("token-{name}"),
            }
        };
        let ran_on = |name: &str| {
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(broker, path)| *broker == name && path == "/tools/call")
                .count()
        };

        let home = tempfile::tempdir().unwrap();
        let (supervisor, _root) = supervisor(InstanceSettings {
            idle: Duration::from_secs(60),
            stop_grace: Duration::from_secs(2),
            ..settings()
        });
        let adapter = orbit_harness::HarnessRegistry::builtin()
            .require(HarnessKind::OpenCode)
            .unwrap();
        let runtime = Uuid::now_v7();
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        // As the runner builds it: the same configuration every time, with the
        // instance's router as the bridge's endpoint.
        let request = |route: &InstanceRoute, task: &str, session: Option<String>| {
            let mut request = execution_request(adapter.as_ref(), task);
            request.agent_id = ids.0;
            request.agent_version_id = ids.1;
            request.session.session_ref = session;
            request.resources.timeout_seconds = 60;
            std::fs::create_dir_all(route.workspace()).unwrap();
            request.workspace.root = route.workspace().to_string_lossy().into_owned();
            let (url, token) = route.bridge();
            request.harness_config = json!({
                "binary": binary,
                "orbitMcp": {
                    "command": [worker, "mcp-broker"],
                    "environment": { "ORBIT_BROKER_URL": url, "ORBIT_BROKER_TOKEN": token },
                },
            });
            request.model = Some(ResolvedModel {
                selection: ModelSelection::Platform {
                    provider_id: ids.0,
                    provider_name: "standin".into(),
                    model: "standin-model".into(),
                },
                endpoint: Some(ModelEndpoint {
                    base_url: format!("{}/v1", model.url),
                    model: "standin-model".into(),
                    protocol: ModelProtocol::AnthropicMessages,
                    headers: Default::default(),
                    request_params: serde_json::Value::Null,
                    compat: Default::default(),
                    context_window: None,
                    max_output_tokens: None,
                }),
                credential: Some(SecretLease::new("test", "sk-orbit-standin")),
            });
            let home = home.path();
            for (name, value) in [
                ("HOME", home.to_path_buf()),
                ("XDG_DATA_HOME", home.join(".local/share")),
                ("XDG_CONFIG_HOME", home.join(".config")),
                ("XDG_STATE_HOME", home.join(".local/state")),
                ("XDG_CACHE_HOME", home.join(".cache")),
            ] {
                request
                    .extra_env
                    .insert(name.into(), value.to_string_lossy().into_owned());
            }
            request
                .extra_env
                .insert("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into());
            request
        };

        let route = supervisor.route(runtime).await.unwrap();
        let first = supervisor
            .run_turn(
                &route,
                adapter.clone(),
                request(&route, "use the orbit tool", None),
                Some(broker("first")),
            )
            .await
            .unwrap();
        assert_eq!(
            first.status,
            ExecutionStatus::Succeeded,
            "{:?}",
            first.error
        );
        assert_eq!((ran_on("first"), ran_on("second")), (1, 0));
        let session = first.session_ref.clone().expect("a session");
        drop(route);

        let route = supervisor.route(runtime).await.unwrap();
        let second = supervisor
            .run_turn(
                &route,
                adapter.clone(),
                request(&route, "use the orbit tool again", Some(session.clone())),
                Some(broker("second")),
            )
            .await
            .unwrap();
        assert_eq!(
            second.status,
            ExecutionStatus::Succeeded,
            "{:?}",
            second.error
        );
        assert_eq!(second.session_ref, Some(session));
        // The second turn's call went to the second execution's broker, on the same
        // harness process.
        assert_eq!((ran_on("first"), ran_on("second")), (1, 1));
        assert_eq!(supervisor.len(), 1);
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
        assert_eq!(status.turns_completed, 2, "one instance ran both turns");
        drop(route);
        supervisor.stop_all().await;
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

    // ---- Two workers and the real control plane ------------------------------------

    /// The control plane in this process: the real API on a loopback port over the
    /// test database. The workers below use the lease as a deployed worker does:
    /// [`crate::client::ClientLeases`] over HTTP, a worker token each, PostgreSQL.
    struct ControlPlane {
        base_url: String,
        store: orbit_store::Store,
        org_id: Uuid,
        agent_id: Uuid,
        runtime_id: Uuid,
        shutdown: tokio_util::sync::CancellationToken,
    }

    impl Drop for ControlPlane {
        fn drop(&mut self) {
            self.shutdown.cancel();
        }
    }

    /// One worker process: its supervisor, its workspace root and the token it uses.
    struct Worker {
        supervisor: Arc<InstanceSupervisor>,
        token: String,
        _root: tempfile::TempDir,
    }

    impl ControlPlane {
        /// `None` without `ORBIT_TEST_DATABASE_URL`: the test is skipped. CI sets it.
        async fn start() -> Option<Self> {
            use base64::Engine;
            use orbit_domain::UserRole;

            let url = orbit_store::test_database_url()?;
            let key = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
            let cipher = Arc::new(orbit_security::SecretCipher::from_base64_key(&key).unwrap());
            let store = orbit_store::Store::connect(&url, 5)
                .await
                .expect("connect")
                .with_cipher(cipher);
            store.migrate().await.expect("migrate");
            let org = store
                .create_organization(
                    &format!("failover-{}", Uuid::now_v7()),
                    "Failover",
                    orbit_domain::OrganizationMode::Personal,
                )
                .await
                .unwrap();
            let user = store
                .ensure_user(org.id, "failover@test.local", "Failover", UserRole::Owner)
                .await
                .unwrap();
            let definition: orbit_domain::AgentDefinition = serde_json::from_value(serde_json::json!({
                "apiVersion": "orbit.io/v1",
                "kind": "Agent",
                "metadata": { "name": "Failover agent" },
                "spec": {
                    "harness": { "type": "mock", "executionMode": "long_running", "config": {} },
                    "model": { "management": "harness" },
                    "instructions": { "system": "You are a test agent." },
                    "connectors": [],
                    "autonomy": { "level": 2 },
                    "resources": { "timeoutSeconds": 30, "maxConcurrentExecutions": 1 }
                }
            }))
            .unwrap();
            let (agent, _) = store
                .create_agent(org.id, Some(user.id), &definition)
                .await
                .unwrap();
            store
                .set_agent_status(org.id, agent.id, orbit_domain::AgentStatus::Active)
                .await
                .unwrap();
            let runtime = store
                .create_agent_runtime(org.id, agent.id, "watch", "mock", 3600, Some(user.id))
                .await
                .unwrap();

            let shutdown = tokio_util::sync::CancellationToken::new();
            let base_url =
                crate::test_api::serve(store.clone(), &org, &user, shutdown.clone()).await;
            Some(Self {
                base_url,
                store,
                org_id: org.id,
                agent_id: agent.id,
                runtime_id: runtime.id,
                shutdown,
            })
        }

        /// A new worker with a worker token of its own.
        async fn worker(&self, id: &str) -> Worker {
            let issued = orbit_security::issue_worker_token();
            self.store
                .create_worker_token(
                    self.org_id,
                    None,
                    id,
                    &issued.prefix,
                    &issued.hash,
                    &["mock".to_string()],
                )
                .await
                .expect("worker token");
            self.process(id, &issued.token)
        }

        /// A worker process with this id and token: also how a restarted worker returns.
        fn process(&self, id: &str, token: &str) -> Worker {
            let root = tempfile::tempdir().unwrap();
            let leases = Arc::new(crate::client::ClientLeases {
                client: crate::client::WorkerClient::new(&self.base_url, token).unwrap(),
                worker_id: id.to_string(),
            });
            Worker {
                supervisor: InstanceSupervisor::with_leases(patient(), root.path(), leases),
                token: token.to_string(),
                _root: root,
            }
        }

        /// Who holds the runtime's instance according to the runtime API, if anyone.
        async fn holder(&self) -> Option<String> {
            let shown: serde_json::Value = reqwest::Client::new()
                .get(format!(
                    "{}/api/v1/agents/{}/runtime",
                    self.base_url, self.agent_id
                ))
                .bearer_auth("failover-dev-token")
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            shown["instance"]["workerId"].as_str().map(str::to_string)
        }

        /// Press Restart on the runtime, as an operator does.
        async fn restart(&self) -> serde_json::Value {
            reqwest::Client::new()
                .post(format!(
                    "{}/api/v1/agents/{}/runtime/restart",
                    self.base_url, self.agent_id
                ))
                .bearer_auth("failover-dev-token")
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap()
        }

        async fn fence(&self) -> i64 {
            self.store
                .get_agent_runtime_by_id(self.org_id, self.runtime_id)
                .await
                .unwrap()
                .unwrap()
                .instance_fence
        }

        /// End of a test: no runtime loop that visits this database later finds a
        /// running runtime of this test.
        async fn halt(&self) {
            sqlx::query(
                "UPDATE agent_runtimes SET status = 'stopped', stopped_at = now() WHERE id = $1",
            )
            .bind(self.runtime_id)
            .execute(self.store.pool())
            .await
            .unwrap();
        }

        /// The holder went silent for longer than the lease lasts.
        async fn let_the_lease_lapse(&self) {
            sqlx::query(
                "UPDATE agent_runtimes SET instance_lease_until = now() - interval '1 second' WHERE id = $1",
            )
            .bind(self.runtime_id)
            .execute(self.store.pool())
            .await
            .unwrap();
        }
    }

    impl Worker {
        /// Claim the runtime's next execution and run it: on this worker's instance
        /// when it gets the lease, otherwise `None` (the run would go on demand).
        async fn run(
            &self,
            runtime: Uuid,
            ids: (Uuid, Uuid),
            task: &str,
        ) -> Option<(Arc<dyn HarnessInstance>, PathBuf)> {
            let route = self.supervisor.route(runtime).await?;
            let workspace = route.workspace().to_path_buf();
            tokio::fs::create_dir_all(&workspace).await.unwrap();
            let outcome = self
                .supervisor
                .run_turn(&route, mock(), runtime_request(ids, task, None), None)
                .await
                .unwrap();
            assert_eq!(outcome.status, ExecutionStatus::Succeeded, "{task}");
            Some((live_instance(&route).await, workspace))
        }
    }

    /// #88, failover between two workers against the real lease. At no point do two
    /// workers hold the runtime's instance, and a worker that lost it stops its own.
    ///
    /// - While one worker holds the instance, the other is refused (its run goes on
    ///   demand).
    /// - A worker that shuts down gives the lease back, and the other is granted at once.
    /// - A worker that vanishes keeps the lease until it lapses. Then the other takes
    ///   over with a higher fence. When the first returns it is fenced off: it stops
    ///   its instance and removes its workspace, and its release changes nothing.
    /// - A restarted worker (same id and token, instance lost) is granted its own
    ///   runtime again, and its earlier grant is fenced off.
    ///
    /// This shows that the instance fails over cleanly. Whether the new holder can
    /// continue the previous session depends on the harness.
    #[tokio::test]
    async fn a_runtimes_instance_fails_over_between_two_workers() {
        let Some(plane) = ControlPlane::start().await else {
            return;
        };
        let runtime = plane.runtime_id;
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let a = plane.worker("worker-a").await;
        let b = plane.worker("worker-b").await;
        assert_eq!(plane.holder().await, None);

        // A hosts the instance; B is refused while A holds it.
        let (instance_a, workspace_a) = a.run(runtime, ids, "one").await.expect("A is granted");
        assert_eq!(plane.holder().await.as_deref(), Some("worker-a"));
        assert_eq!(plane.fence().await, 1);
        assert!(b.run(runtime, ids, "refused").await.is_none());
        assert_eq!(b.supervisor.len(), 0);
        assert_eq!(a.supervisor.renew_leases().await, 0, "A keeps its instance");
        assert_eq!(instance_a.status().await.turns_completed, 1);

        // A shuts down: it stops its instance and gives the lease back. B gets it at once.
        a.supervisor.stop_all().await;
        assert!(instance_a.status().await.state.is_terminal());
        assert!(!workspace_a.exists());
        assert_eq!(plane.holder().await, None);
        let (instance_b, workspace_b) = b.run(runtime, ids, "two").await.expect("B is granted");
        assert_eq!(plane.holder().await.as_deref(), Some("worker-b"));
        assert_eq!(plane.fence().await, 2);

        // B vanishes without a word. Until its lease lapses nobody else gets the runtime.
        assert!(a.run(runtime, ids, "too early").await.is_none());
        plane.let_the_lease_lapse().await;
        assert_eq!(
            plane.holder().await,
            None,
            "a lapsed lease shows no instance"
        );
        let (instance_a2, _) = a.run(runtime, ids, "three").await.expect("A takes over");
        assert_eq!(plane.holder().await.as_deref(), Some("worker-a"));
        assert_eq!(plane.fence().await, 3);

        // B returns with its old instance still alive. It is fenced off: the instance
        // is stopped, the workspace removed, and A's lease is untouched.
        assert!(!instance_b.status().await.state.is_terminal());
        assert!(b.run(runtime, ids, "fenced off").await.is_none());
        assert!(instance_b.status().await.state.is_terminal());
        assert!(!workspace_b.exists());
        assert_eq!(b.supervisor.len(), 0);
        assert_eq!(plane.holder().await.as_deref(), Some("worker-a"));
        assert_eq!(plane.fence().await, 3);
        assert_eq!(a.supervisor.renew_leases().await, 0);
        assert!(!instance_a2.status().await.state.is_terminal());
        assert!(a.run(runtime, ids, "four").await.is_some());
        assert_eq!(instance_a2.status().await.turns_completed, 2);

        // A's process restarts: same id and token, the instance is lost with the
        // process. It is granted its own runtime again, under a new fence.
        let restarted = plane.process("worker-a", &a.token);
        let (instance_a3, _) = restarted
            .run(runtime, ids, "five")
            .await
            .expect("the same worker is granted again");
        assert_eq!(plane.fence().await, 4);
        assert_eq!(plane.holder().await.as_deref(), Some("worker-a"));
        // What is left of the old process is fenced off like any other earlier grant.
        assert_eq!(a.supervisor.renew_leases().await, 1);
        assert!(instance_a2.status().await.state.is_terminal());
        assert_eq!(restarted.supervisor.renew_leases().await, 0);
        assert!(!instance_a3.status().await.state.is_terminal());
        assert_eq!(plane.fence().await, 4);

        restarted.supervisor.stop_all().await;
        assert_eq!(plane.holder().await, None);
        plane.halt().await;
    }

    /// #88: Restart, from the API to the harness. The worker that hosts the runtime's
    /// instance stops it and starts a new one for the runtime's next execution, under
    /// a new fence. The run does not fall back to on demand.
    #[tokio::test]
    async fn restarting_a_runtime_replaces_its_instance_on_the_worker() {
        let Some(plane) = ControlPlane::start().await else {
            return;
        };
        let runtime = plane.runtime_id;
        let ids = (Uuid::now_v7(), Uuid::now_v7());
        let worker = plane.worker("worker-a").await;
        let (first, workspace) = worker.run(runtime, ids, "one").await.unwrap();
        assert!(worker.run(runtime, ids, "two").await.is_some());
        assert_eq!(first.status().await.turns_completed, 2);
        assert_eq!(plane.fence().await, 1);

        let shown = plane.restart().await;
        assert_eq!(shown["status"], "running");
        assert_eq!(shown["phase"], "starting");
        assert!(shown.get("instance").is_none(), "{shown}");
        assert_eq!(plane.holder().await, None);
        // The worker has not noticed yet: its instance is still alive.
        assert!(!first.status().await.state.is_terminal());

        // The next execution of the runtime: the old instance goes, a new one runs it.
        let (second, _) = worker
            .run(runtime, ids, "three")
            .await
            .expect("the run gets a new instance instead of going on demand");
        assert!(first.status().await.state.is_terminal());
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(second.status().await.turns_completed, 1);
        assert_eq!(plane.fence().await, 2);
        assert_eq!(plane.holder().await.as_deref(), Some("worker-a"));
        assert_eq!(worker.supervisor.len(), 1);
        // The workspace path is the runtime's; the new instance has it now.
        assert!(workspace.exists());

        // Without a run, the renewal pass alone stops a restarted runtime's instance.
        plane.restart().await;
        assert_eq!(worker.supervisor.renew_leases().await, 1);
        assert!(second.status().await.state.is_terminal());
        assert!(!workspace.exists());
        assert_eq!(worker.supervisor.len(), 0);
        assert_eq!(plane.fence().await, 2, "a restart grants nothing");
        plane.halt().await;
    }
}
