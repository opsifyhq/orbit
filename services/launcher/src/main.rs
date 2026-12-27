//! Optional worker launcher.
//!
//! Receives already-authorized launch requests from `orbit-api` and creates Docker
//! containers or Kubernetes Pods. It is the only component with Docker socket or
//! Kubernetes Workload RBAC; the API never receives those privileges.

mod mapping;

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use tokio::sync::Semaphore;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::process::Command;
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    token: String,
    docker: String,
    docker_network: Option<String>,
    kubectl: String,
    kubectl_slots: Arc<Semaphore>,
    namespace: String,
    opencode_auth_export: Option<String>,
    opencode_auth_host_path: Option<String>,
    pi_agent_dir: Option<String>,
    pi_agent_host_dir: Option<String>,
    image_pull_secret: Option<String>,
    image_aliases: Vec<(String, String)>,
    /// Harness auth Secrets a launch may mount (`ORBIT_WORKER_AUTH_SECRETS`). The launcher
    /// cannot read Secrets, so the rule is by name, enforced here and not only in the API.
    auth_secrets: orbit_domain::AuthSecretPolicy,
    /// Capability, privilege, PID and user restrictions for Docker-target containers.
    docker_sandbox: orbit_domain::DockerSandbox,
    /// Image carrying the catalog tools (`ORBIT_LAUNCHER_TOOLS_IMAGE`). The request never
    /// chooses it.
    tools_image: Option<String>,
    /// Catalog tools a launch may deliver (`ORBIT_WORKER_TOOLS`), checked again here.
    tool_policy: orbit_contracts::WorkerToolPolicy,
    /// The outbound policy variables set on the launcher (#707), handed to every worker it
    /// starts. While any is set, a worker profile may not set them itself.
    outbound_env: Vec<(String, String)>,
}

// Each kubectl has its own discovery cache and working set. Concurrent launches
// and status polls share the same pod budget. Hold a slot for one child at a
// time, never across calls to other helpers which may need a slot themselves.
const MAX_KUBECTL: usize = 2;

impl AppState {
    async fn kubectl_command(&self) -> (tokio::sync::SemaphorePermit<'_>, Command) {
        let permit = self
            .kubectl_slots
            .acquire()
            .await
            .expect("launcher never closes its semaphore");
        let mut command = Command::new(&self.kubectl);
        command.kill_on_drop(true);
        (permit, command)
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LaunchRequest {
    launch_id: Uuid,
    profile_id: Uuid,
    name: String,
    harness_kind: String,
    target: String,
    execution_driver: String,
    image: String,
    image_tag: String,
    auth_secret_name: Option<String>,
    #[serde(default)]
    env: Value,
    #[serde(default)]
    resources: Value,
    api_url: String,
    worker_token: String,
    worker_id: String,
    /// Fixed replica count for a long-lived Kubernetes Deployment; 1 for Jobs/Docker.
    #[serde(default = "one_replica")]
    replicas: i32,
    #[serde(default)]
    ca_secret_name: Option<String>,
    #[serde(default = "default_ca_key")]
    ca_secret_key: String,
    #[serde(default)]
    single_execution_id: Option<Uuid>,
    /// Execution timeout for single-execution launches; bounds the Job's
    /// `activeDeadlineSeconds`.
    #[serde(default)]
    timeout_seconds: Option<u64>,
    /// Catalog tool slugs to copy into the worker (ADR 0018).
    #[serde(default)]
    tools: Vec<String>,
}

/// Names the worker-profile env variables and shows that a token is present, never the
/// values: either may carry a credential.
impl std::fmt::Debug for LaunchRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env_names: Vec<&str> = self
            .env
            .as_object()
            .map(|env| env.keys().map(String::as_str).collect())
            .unwrap_or_default();
        f.debug_struct("LaunchRequest")
            .field("launch_id", &self.launch_id)
            .field("profile_id", &self.profile_id)
            .field("name", &self.name)
            .field("harness_kind", &self.harness_kind)
            .field("target", &self.target)
            .field("execution_driver", &self.execution_driver)
            .field("image", &self.image)
            .field("image_tag", &self.image_tag)
            .field("auth_secret_name", &self.auth_secret_name)
            .field("env", &env_names)
            .field("resources", &self.resources)
            .field("api_url", &self.api_url)
            .field("worker_token", &"[redacted]")
            .field("worker_id", &self.worker_id)
            .field("replicas", &self.replicas)
            .field("ca_secret_name", &self.ca_secret_name)
            .field("ca_secret_key", &self.ca_secret_key)
            .field("single_execution_id", &self.single_execution_id)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("tools", &self.tools)
            .finish()
    }
}

fn one_replica() -> i32 {
    1
}

/// Deadline for single-execution Jobs whose request carries no timeout (older API).
fn default_job_deadline_seconds() -> u64 {
    std::env::var("ORBIT_LAUNCHER_JOB_DEADLINE_SECONDS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(7200)
}

/// Single-execution Docker containers are kept this long after they ended (logs and OOM
/// state stay inspectable) and then removed on the next single-execution launch.
fn docker_retention() -> Duration {
    let value = std::env::var("ORBIT_LAUNCHER_DOCKER_RETENTION").unwrap_or_default();
    match value.trim() {
        "" => Duration::hours(1),
        value => parse_duration(value).unwrap_or_else(|| {
            tracing::warn!(
                value,
                "ORBIT_LAUNCHER_DOCKER_RETENTION is not a duration such as 90m or 1h30m; using 1h"
            );
            Duration::hours(1)
        }),
    }
}

/// A duration as Docker writes it, in whole hours, minutes and seconds.
fn parse_duration(value: &str) -> Option<Duration> {
    let mut seconds = 0i64;
    let mut rest = value;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let unit = match rest.as_bytes()[digits] {
            b'h' => 3600,
            b'm' => 60,
            b's' => 1,
            _ => return None,
        };
        let count: i64 = rest[..digits].parse().ok()?;
        seconds = seconds.checked_add(count.checked_mul(unit)?)?;
        rest = &rest[digits + 1..];
    }
    Duration::try_seconds(seconds)
}

fn default_ca_key() -> String {
    "ca-bundle.crt".into()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LaunchStatus {
    status: String,
    runtime_id: Option<String>,
    worker_id: Option<String>,
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    termination: Option<orbit_contracts::WorkerTermination>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Logs {
    logs: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct DriverQuery {
    target: Option<String>,
}

fn docker_target(target: Option<&str>) -> bool {
    matches!(target, Some("docker") | Some("local"))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let subscriber = tracing_subscriber::fmt().with_env_filter(
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
    );
    if log_format() == "json" {
        subscriber.json().flatten_event(true).init();
    } else {
        subscriber.init();
    }
    let state = AppState {
        token: launcher_token(std::env::var("ORBIT_LAUNCHER_TOKEN").ok())?,
        docker_network: std::env::var("ORBIT_LAUNCHER_DOCKER_NETWORK")
            .ok()
            .filter(|v| !v.trim().is_empty()),
        docker: std::env::var("ORBIT_LAUNCHER_DOCKER").unwrap_or_else(|_| "docker".into()),
        kubectl_slots: Arc::new(Semaphore::new(MAX_KUBECTL)),
        kubectl: std::env::var("ORBIT_LAUNCHER_KUBECTL").unwrap_or_else(|_| "kubectl".into()),
        namespace: std::env::var("ORBIT_LAUNCHER_NAMESPACE").unwrap_or_else(|_| "orbit".into()),
        opencode_auth_export: std::env::var("ORBIT_OPENCODE_AUTH_EXPORT")
            .ok()
            .filter(|value| !value.trim().is_empty()),
        opencode_auth_host_path: std::env::var("ORBIT_OPENCODE_AUTH_HOST_PATH")
            .ok()
            .filter(|value| !value.trim().is_empty()),
        pi_agent_dir: std::env::var("ORBIT_PI_AGENT_DIR")
            .ok()
            .filter(|value| !value.trim().is_empty()),
        pi_agent_host_dir: std::env::var("ORBIT_PI_AGENT_HOST_DIR")
            .ok()
            .filter(|value| !value.trim().is_empty()),
        image_pull_secret: std::env::var("ORBIT_LAUNCHER_IMAGE_PULL_SECRET")
            .ok()
            .filter(|value| !value.trim().is_empty()),
        image_aliases: parse_image_aliases(
            &std::env::var("ORBIT_LAUNCHER_IMAGE_ALIASES").unwrap_or_default(),
        ),
        auth_secrets: orbit_domain::AuthSecretPolicy::from_env(),
        docker_sandbox: orbit_domain::DockerSandbox::from_env(),
        tools_image: std::env::var("ORBIT_LAUNCHER_TOOLS_IMAGE")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        tool_policy: orbit_contracts::WorkerToolPolicy::from_env(),
        outbound_env: orbit_domain::outbound_policy_env(|name| std::env::var(name).ok()),
    };
    let addr = std::env::var("ORBIT_LAUNCHER_ADDR").unwrap_or_else(|_| "0.0.0.0:8090".into());
    let app = Router::new()
        .route("/healthz", get(healthz))
        .route("/launches", post(launch))
        .route("/launches/{launch_id}", get(status))
        .route("/launches/{launch_id}/stop", post(stop))
        .route("/launches/{launch_id}/drain", post(drain))
        .route("/launches/{launch_id}/logs", get(logs))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(%addr, "ORBIT launcher listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

/// Resolves on SIGINT or SIGTERM. As PID 1 of its container a process gets no signal it
/// has no handler for, so without this a stop waits out the whole grace period.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.expect("ctrl-c handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}

async fn healthz() -> impl IntoResponse {
    StatusCode::OK
}

/// `ORBIT_LAUNCHER_TOKEN`, which must be set and not blank: the launcher starts workloads
/// for whoever presents it.
fn launcher_token(value: Option<String>) -> anyhow::Result<String> {
    value
        .filter(|token| !token.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("ORBIT_LAUNCHER_TOKEN is required and must not be empty"))
}

/// Whether the request carries the launcher's bearer token. The bytes are compared in
/// constant time; the length is not hidden. An empty token admits nobody.
fn authorized(headers: &HeaderMap, token: &str) -> bool {
    let Some(sent) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return false;
    };
    let (sent, token) = (sent.as_bytes(), token.as_bytes());
    !token.is_empty()
        && sent.len() == token.len()
        && sent
            .iter()
            .zip(token)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// Workload name for a launch: `orbit-worker-` plus the full UUID without hyphens
/// (45 chars, DNS-1123 safe, well under the 63 char label/name limit even with the
/// suffixes Kubernetes appends to pod names).
///
/// Earlier launchers used only the first 8 hex chars of the UUIDv7, which are timestamp
/// bits and identical for every launch within ~65 s (issue #106).
fn pod_name(launch_id: Uuid) -> String {
    format!("orbit-worker-{}", launch_id.simple())
}

/// Pre-fix name. Only used to find workloads started by an older launcher, and only
/// acted on when the workload's `orbit.launch-id` label proves it belongs to this launch.
fn legacy_pod_name(launch_id: Uuid) -> String {
    format!("orbit-worker-{}", &launch_id.to_string()[..8])
}

/// True when a label value read from a workload identifies `launch_id`.
fn label_matches_launch(label: &str, launch_id: Uuid) -> bool {
    label.trim() == launch_id.to_string()
}

async fn docker_launch_label(state: &AppState, name: &str) -> Option<String> {
    let output = Command::new(&state.docker)
        .args([
            "inspect",
            "-f",
            "{{index .Config.Labels \"orbit.launch-id\"}}",
            name,
        ])
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).to_string())
}

/// Container name for a launch: the unique name, or the legacy short name if a container
/// from an older launcher with that name carries this launch's label.
async fn docker_workload_name(state: &AppState, launch_id: Uuid) -> String {
    let name = pod_name(launch_id);
    if docker_exists(state, &name).await {
        return name;
    }
    let legacy = legacy_pod_name(launch_id);
    match docker_launch_label(state, &legacy).await {
        Some(label) if label_matches_launch(&label, launch_id) => legacy,
        _ => name,
    }
}

async fn kubernetes_launch_label(state: &AppState, kind: &str, name: &str) -> Option<String> {
    let (_slot, mut command) = state.kubectl_command().await;
    let output = command
        .args([
            "-n",
            &state.namespace,
            "get",
            kind,
            name,
            "-o",
            "jsonpath={.metadata.labels.orbit\\.launch-id}",
        ])
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).to_string())
}

/// Workload name for a launch on Kubernetes (Deployment, Job or legacy Pod), falling back
/// to the legacy short name only when that workload carries this launch's label.
async fn kubernetes_workload_name(state: &AppState, launch_id: Uuid) -> String {
    let name = pod_name(launch_id);
    let legacy = legacy_pod_name(launch_id);
    for kind in ["deployment", "job", "pod"] {
        if kubernetes_launch_label(state, kind, &name).await.is_some() {
            return name;
        }
    }
    for kind in ["deployment", "job", "pod"] {
        if let Some(label) = kubernetes_launch_label(state, kind, &legacy).await {
            if label_matches_launch(&label, launch_id) {
                return legacy;
            }
        }
    }
    name
}

fn rewrite_api(url: &str) -> String {
    url.replace("//localhost:", "//host.docker.internal:")
        .replace("//127.0.0.1:", "//host.docker.internal:")
}

async fn launch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<LaunchRequest>,
) -> Result<Json<LaunchStatus>, (StatusCode, Json<Value>)> {
    if !authorized(&headers, &state.token) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        ));
    }
    let result = match request.target.as_str() {
        "docker" | "local" => launch_docker(&state, &request).await,
        "kubernetes" => launch_kubernetes(&state, &request).await,
        other => Err(anyhow::anyhow!("unsupported launch target '{other}'")),
    };
    match result {
        Ok(status) => Ok(Json(status)),
        Err(error) => {
            tracing::error!(launch_id = %request.launch_id, %error, "launch failed");
            Err((
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": error.to_string() })),
            ))
        }
    }
}

async fn docker_image_exists(state: &AppState, image: &str) -> bool {
    Command::new(&state.docker)
        .args(["image", "inspect", image])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Parse `ORBIT_LAUNCHER_IMAGE_ALIASES` (`from=to,from=to`). An empty `to` strips the
/// prefix, so `ghcr.io/opsifyhq/orbit/=` maps published names to local builds such as
/// `orbit-worker:dev`.
fn parse_image_aliases(raw: &str) -> Vec<(String, String)> {
    raw.split(',')
        .filter_map(|pair| pair.trim().split_once('='))
        .map(|(from, to)| (from.trim().to_string(), to.trim().to_string()))
        .filter(|(from, _)| !from.is_empty())
        .collect()
}

/// Docker treats an IP and a DNS name for the same registry as different repositories.
/// Resolve configured aliases (`ORBIT_LAUNCHER_IMAGE_ALIASES`) to a locally present image
/// instead of attempting a registry pull while offline, and pull when there is none.
async fn resolve_docker_image(state: &AppState, image: &str, tag: &str) -> anyhow::Result<String> {
    let exact = format!("{image}:{tag}");
    if docker_image_exists(state, &exact).await {
        return Ok(exact);
    }
    for (from, to) in &state.image_aliases {
        if let Some(suffix) = image.strip_prefix(from) {
            let candidate = format!("{to}{suffix}:{tag}");
            if docker_image_exists(state, &candidate).await {
                return Ok(candidate);
            }
        }
    }
    // A task of its own: the API gives up on a launch after 20 seconds, and a large image
    // must still arrive for the next one.
    let mut pull = Command::new(&state.docker);
    pull.args(["pull", "--quiet", &exact]);
    let output = tokio::spawn(async move { pull.output().await }).await??;
    anyhow::ensure!(
        output.status.success(),
        "docker pull failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(exact)
}

/// Remove single-execution containers that ended longer ago than `retention`. Docker's own
/// `prune --filter until=` counts from the creation, which drops a long run as it ends.
async fn remove_expired_containers(state: &AppState, retention: Duration) {
    let ended = [
        "ps",
        "-a",
        "-q",
        "--no-trunc",
        "--filter",
        "label=orbit.single-execution=true",
        "--filter",
        "status=exited",
        "--filter",
        "status=dead",
    ];
    let Ok(listed) = Command::new(&state.docker).args(ended).output().await else {
        return;
    };
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    if listed.trim().is_empty() {
        return;
    }
    let Ok(inspected) = Command::new(&state.docker)
        .args(["inspect", "-f", "{{.Id}} {{.State.FinishedAt}}"])
        .args(listed.split_whitespace())
        .output()
        .await
    else {
        return;
    };
    let cutoff = Utc::now() - retention;
    let inspected = String::from_utf8_lossy(&inspected.stdout).into_owned();
    let expired: Vec<&str> = inspected
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, finished_at)| {
            DateTime::parse_from_rfc3339(finished_at).is_ok_and(|at| at < cutoff)
        })
        .map(|(id, _)| id)
        .collect();
    if !expired.is_empty() {
        let _ = Command::new(&state.docker)
            .arg("rm")
            .args(expired)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

/// The launcher's own log format, which the workers it starts use too.
fn log_format() -> String {
    std::env::var("ORBIT_LOG_FORMAT").unwrap_or_else(|_| "text".into())
}

/// Env values that must never appear in argv, Job/Deployment specs or logs: every
/// worker-profile env value (which may carry provider keys) and, last, the worker token.
fn docker_secret_env(request: &LaunchRequest) -> anyhow::Result<Vec<(String, String)>> {
    let mut env = profile_env(request)?;
    env.push((
        "ORBIT_WORKER_TOKEN".to_string(),
        request.worker_token.clone(),
    ));
    Ok(env)
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Worker-profile env as validated key/value pairs (`env` is an optional JSON object of
/// strings; anything else, which an older API could store, fails the launch).
/// A profile may not set the launcher's own worker variables or the outbound policy.
fn profile_env(request: &LaunchRequest) -> anyhow::Result<Vec<(String, String)>> {
    let mut env = BTreeMap::new();
    match &request.env {
        Value::Null => {}
        Value::Object(map) => {
            for (key, value) in map {
                // Name the variable only: the value may be a credential.
                let Value::String(value) = value else {
                    anyhow::bail!(
                        "worker setup env value for '{key}' is not a string; save the setup again with a string value"
                    );
                };
                env.insert(key.clone(), value.clone());
            }
        }
        _ => anyhow::bail!(
            "worker setup env is not an object of variable names to string values; save the setup again"
        ),
    }
    for key in env.keys() {
        anyhow::ensure!(valid_env_name(key), "invalid worker setup env name '{key}'");
        anyhow::ensure!(
            !orbit_contracts::RESERVED_WORKER_ENV.contains(&key.as_str()),
            "worker setup env may not set {key}: the launcher sets it for the worker"
        );
        anyhow::ensure!(
            !orbit_domain::is_outbound_policy_env(key),
            "worker setup env may not set {key}: the platform's outbound policy applies to every worker"
        );
    }
    Ok(env.into_iter().collect())
}

/// The `--env` / `--env-file` portion of `docker run`. Contains no secret values.
fn docker_env_args(
    request: &LaunchRequest,
    api_url: &str,
    env_file: &std::path::Path,
    outbound_env: &[(String, String)],
) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    for (key, value) in [
        ("ORBIT_API_URL", api_url.to_string()),
        ("ORBIT_WORKER_PROFILE_ID", request.profile_id.to_string()),
        ("ORBIT_WORKER_HARNESSES", request.harness_kind.clone()),
        ("ORBIT_WORKER_TARGET", request.target.clone()),
        ("ORBIT_EXECUTION_DRIVER", request.execution_driver.clone()),
        ("ORBIT_WORKER_ID", request.worker_id.clone()),
        ("ORBIT_WORKSPACE_ROOT", "/tmp/orbit-workspaces".to_string()),
        ("ORBIT_LOG_FORMAT", log_format()),
    ] {
        args.push("--env".into());
        args.push(format!("{key}={value}"));
    }
    if let Some(execution_id) = request.single_execution_id {
        args.push("--env".into());
        args.push(format!("ORBIT_SINGLE_EXECUTION_ID={execution_id}"));
        args.push("--env".into());
        args.push(format!(
            "{}={}",
            orbit_contracts::MAX_APPROVAL_WAIT_ENV,
            orbit_contracts::max_approval_wait_seconds()
        ));
        args.push("--env".into());
        args.push(format!(
            "{}={}",
            orbit_contracts::APPROVAL_WAIT_ENV,
            orbit_contracts::approval_wait_seconds()
        ));
    }
    for (key, value) in outbound_env {
        args.push("--env".into());
        args.push(format!("{key}={value}"));
    }
    args.push("--env-file".into());
    args.push(env_file.display().to_string());
    args
}

/// A 0600 `KEY=value` file for `docker run --env-file`, removed on drop.
struct EnvFile {
    path: std::path::PathBuf,
}

impl EnvFile {
    fn write(launch_id: Uuid, env: &[(String, String)]) -> anyhow::Result<Self> {
        use std::io::Write;
        let mut contents = String::new();
        for (key, value) in env {
            anyhow::ensure!(
                !value.contains(['\n', '\r', '\0']),
                "env value for '{key}' contains a line break or NUL and cannot be passed safely"
            );
            contents.push_str(&format!("{key}={value}\n"));
        }
        let path = std::env::temp_dir().join(format!("orbit-launch-{launch_id}.env"));
        let _ = std::fs::remove_file(&path);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        // From here on, Drop removes the file even if the write fails.
        let guard = Self { path };
        file.write_all(contents.as_bytes())?;
        Ok(guard)
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for EnvFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Start of `docker run` for a worker container: name, launch label and the sandbox
/// flags (capabilities dropped, no-new-privileges, PID limit, non-root user, host gateway
/// only when the API URL needs it). CPU and memory limits are added from the profile.
fn docker_run_base_args(
    sandbox: &orbit_domain::DockerSandbox,
    network: Option<&str>,
    name: &str,
    launch_id: Uuid,
    api_url: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "run".into(),
        "-d".into(),
        "--name".into(),
        name.to_string(),
        "--label".into(),
        format!("orbit.launch-id={launch_id}"),
    ];
    if let Some(network) = network {
        args.extend(["--network".into(), network.into()]);
    }
    args.extend(sandbox.args(api_url));
    args
}

/// The tools image for a launch that asks for tools, after checking every slug against
/// the catalog and this installation's policy. `None` when the launch has no tools.
fn tools_for_launch<'a>(
    state: &'a AppState,
    request: &LaunchRequest,
) -> anyhow::Result<Option<&'a str>> {
    if request.tools.is_empty() {
        return Ok(None);
    }
    state
        .tool_policy
        .check(&request.tools)
        .map_err(|problems| anyhow::anyhow!("tools refused: {}", problems.join("; ")))?;
    let image = state.tools_image.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "the setup adds tools ({}) but ORBIT_LAUNCHER_TOOLS_IMAGE is not set",
            request.tools.join(", ")
        )
    })?;
    Ok(Some(image))
}

/// `export PATH=...; ` putting the delivered tools first.
fn tools_path_prefix() -> String {
    format!(
        "export PATH=\"{}:$PATH\"; ",
        orbit_contracts::WORKER_TOOLS_DIR
    )
}

/// Prefix a worker command so the delivered tools come first on `PATH`. The image's own
/// `PATH` is kept: it differs between the harness images.
fn with_tools_path(command: Vec<String>) -> Vec<String> {
    let export = tools_path_prefix();
    match command.as_slice() {
        [shell, flag, script] if shell == "/bin/sh" && flag == "-c" => {
            vec![shell.clone(), flag.clone(), format!("{export}{script}")]
        }
        _ => vec![
            "/bin/sh".into(),
            "-c".into(),
            format!("{export}exec {}", command.join(" ")),
        ],
    }
}

/// Docker volume holding one set of tools from one tools image. Launches with the same
/// set share it read-only, so it is filled once and never removed while in use; unused
/// ones are removed with
/// `docker volume prune --all --filter label=orbit.worker-tools=true`.
fn docker_tools_volume(image: &str, tools: &[String]) -> String {
    // FNV-1a: stable across builds, unlike `DefaultHasher`.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in image
        .bytes()
        .chain(std::iter::once(0))
        .chain(tools.join(",").bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("orbit-tools-{hash:016x}")
}

/// Fill the tools volume with a one-shot copy container: sandboxed like the worker, no
/// network, slugs passed as arguments. Re-running it is a no-op once the files match.
async fn prepare_docker_tools(
    state: &AppState,
    image: &str,
    tools: &[String],
) -> anyhow::Result<String> {
    let volume = docker_tools_volume(image, tools);
    let created = Command::new(&state.docker)
        .args([
            "volume",
            "create",
            "--label",
            "orbit.worker-tools=true",
            &volume,
        ])
        .stdout(Stdio::null())
        .output()
        .await?;
    anyhow::ensure!(
        created.status.success(),
        "docker volume create failed: {}",
        String::from_utf8_lossy(&created.stderr).trim()
    );
    let mut args: Vec<String> = vec![
        "run".into(),
        "--rm".into(),
        "--network".into(),
        "none".into(),
    ];
    // No API URL: the copy never needs the host gateway.
    args.extend(state.docker_sandbox.args(""));
    args.push("-v".into());
    args.push(format!("{volume}:{}", orbit_contracts::WORKER_TOOLS_DIR));
    args.push(image.to_string());
    args.push(orbit_contracts::WORKER_TOOLS_DIR.to_string());
    args.extend(tools.iter().cloned());
    let output = Command::new(&state.docker).args(&args).output().await?;
    anyhow::ensure!(
        output.status.success(),
        "copying tools ({}) from {image} failed: {}",
        tools.join(", "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(volume)
}

/// The Kubernetes side of tool delivery: an init container that copies the tools into
/// an `emptyDir`, the volume, and the read-only mount for the worker container.
fn kubernetes_tools(image: &str, tools: &[String]) -> (Value, Value, Value) {
    let mut args = vec![orbit_contracts::WORKER_TOOLS_DIR.to_string()];
    args.extend(tools.iter().cloned());
    let init = json!({
        "name": "tools",
        "image": image,
        "imagePullPolicy": "IfNotPresent",
        "args": args,
        "volumeMounts": [{ "name": "orbit-tools", "mountPath": orbit_contracts::WORKER_TOOLS_DIR }],
        "resources": {
            "requests": { "cpu": "10m", "memory": "16Mi" },
            "limits": { "cpu": "500m", "memory": "128Mi" }
        },
        "securityContext": {
            "runAsNonRoot": true,
            "allowPrivilegeEscalation": false,
            "readOnlyRootFilesystem": true,
            "capabilities": { "drop": ["ALL"] }
        }
    });
    let volume = json!({ "name": "orbit-tools", "emptyDir": { "sizeLimit": "1Gi" } });
    let mount = json!({
        "name": "orbit-tools",
        "mountPath": orbit_contracts::WORKER_TOOLS_DIR,
        "readOnly": true
    });
    (init, volume, mount)
}

async fn launch_docker(state: &AppState, request: &LaunchRequest) -> anyhow::Result<LaunchStatus> {
    if request.single_execution_id.is_none() && request.replicas > 1 {
        anyhow::bail!("worker replicas above 1 require the kubernetes target");
    }
    let tools_image = tools_for_launch(state, request)?;
    // Before anything is removed or started: a limit that does not parse fails the launch.
    let limit_args = docker_limit_args(&worker_resources(&request.resources))?;
    let name = pod_name(request.launch_id);
    let _ = Command::new(&state.docker)
        .args(["rm", "-f", &name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    let api_url = rewrite_api(&request.api_url);
    let mut args = docker_run_base_args(
        &state.docker_sandbox,
        state.docker_network.as_deref(),
        &name,
        request.launch_id,
        &api_url,
    );
    if request.single_execution_id.is_some() {
        // Not `--rm`: status (exit code, OOMKilled) and logs are read after the container
        // exits. Instead label it and remove ended ones past the retention.
        args.push("--label".into());
        args.push("orbit.single-execution=true".into());
        remove_expired_containers(state, docker_retention()).await;
    }
    args.extend(limit_args);
    let secret_env = docker_secret_env(request)?;
    // Secret values travel in a 0600 env-file that is removed right after `docker run`
    // returns, never in argv (visible in `ps`) and never in the launcher's own logs.
    let env_file = EnvFile::write(request.launch_id, &secret_env)?;
    args.extend(docker_env_args(
        request,
        &api_url,
        env_file.path(),
        &state.outbound_env,
    ));
    let mut tools_volume = None;
    if let Some(image) = tools_image {
        let volume = prepare_docker_tools(state, image, &request.tools).await?;
        args.push("-v".into());
        args.push(format!("{volume}:{}:ro", orbit_contracts::WORKER_TOOLS_DIR));
        // The per-execution Docker driver mounts the same volume into its containers.
        args.push("--env".into());
        args.push(format!("ORBIT_TOOLS_VOLUME={volume}"));
        tools_volume = Some(volume);
    }
    if request.harness_kind == "opencode" {
        // A launcher running in a container must pass the host path used by the Docker
        // daemon; a native launcher can use the path it can see directly.
        let path = state
            .opencode_auth_host_path
            .as_ref()
            .or(state.opencode_auth_export.as_ref())
            .filter(|path| {
                state.opencode_auth_host_path.is_some() || std::path::Path::new(path).exists()
            });
        if let Some(path) = path {
            args.push("-v".into());
            args.push(format!("{path}:/seed/auth-export.json:ro"));
        }
    }
    if request.harness_kind == "pi" {
        let path = state
            .pi_agent_host_dir
            .as_ref()
            .or(state.pi_agent_dir.as_ref())
            .filter(|path| {
                state.pi_agent_host_dir.is_some() || std::path::Path::new(path).exists()
            });
        if let Some(path) = path {
            args.push("-v".into());
            args.push(format!("{path}:/home/orbit/.pi/agent"));
        }
    }
    let image = resolve_docker_image(state, &request.image, &request.image_tag).await?;
    args.push("--pull=never".into());
    args.push("--entrypoint".into());
    args.push("/bin/sh".into());
    args.push(image);
    args.push("-c".into());
    let path_prefix = if tools_volume.is_some() {
        tools_path_prefix()
    } else {
        String::new()
    };
    args.push(format!("{path_prefix}{OPENCODE_SIGN_IN_COMMAND}"));
    // When the API has given up, no container may start for this launch any more.
    let output = Command::new(&state.docker)
        .args(&args)
        .kill_on_drop(true)
        .output()
        .await?;
    drop(env_file);
    if !output.status.success() {
        anyhow::bail!(
            "docker run failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    tracing::info!(launch_id = %request.launch_id, profile = %request.name, container = %name, "worker container started");
    Ok(LaunchStatus {
        status: "running".into(),
        runtime_id: Some(name),
        worker_id: Some(request.worker_id.clone()),
        error: None,
        termination: None,
    })
}

/// Starts a worker after importing the mounted OpenCode sign-in, when there is one.
const OPENCODE_SIGN_IN_COMMAND: &str = "mkdir -p \"$HOME/.local/share/opencode\"; \
    if command -v opencode >/dev/null 2>&1 && [ -f /seed/auth-export.json ]; then \
    opencode auth import --standalone /seed/auth-export.json || true; \
    fi; exec /usr/local/bin/orbit-worker";

async fn docker_exists(state: &AppState, name: &str) -> bool {
    Command::new(&state.docker)
        .args(["inspect", name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Whether Docker said that the container does not exist. The capitals differ per release.
fn docker_not_found(output: &std::process::Output) -> bool {
    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
    stderr.contains("no such object") || stderr.contains("no such container")
}

/// The runtime could not be asked, which says nothing about the worker: never terminal.
fn unreadable_status(name: String, error: impl std::fmt::Display) -> LaunchStatus {
    LaunchStatus {
        status: "starting".into(),
        runtime_id: Some(name),
        worker_id: None,
        error: Some(format!("could not read workload state: {error}")),
        termination: None,
    }
}

fn stopped_status(name: String) -> LaunchStatus {
    LaunchStatus {
        status: "stopped".into(),
        runtime_id: Some(name),
        worker_id: None,
        error: None,
        termination: None,
    }
}

/// The state of a container; `None` when Docker says that it does not exist, an error when
/// Docker could not be asked.
async fn docker_status(state: &AppState, name: &str) -> Result<Option<LaunchStatus>, String> {
    let output = match Command::new(&state.docker)
        .args([
            "inspect",
            "-f",
            "{{.State.Status}}|{{.State.OOMKilled}}|{{.State.ExitCode}}|{{.State.FinishedAt}}|{{.RestartCount}}|{{if .State.Error}}{{.State.Error}}{{end}}",
            name,
        ])
        .output()
        .await
    {
        Ok(output) => output,
        Err(error) => return Err(error.to_string()),
    };
    if !output.status.success() {
        if !docker_not_found(&output) {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        return Ok(None);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    // The free-text daemon error is last so a `|` inside it cannot shift the other fields.
    let mut parts = stdout.trim().splitn(6, '|');
    let state_value = parts.next().unwrap_or_default();
    // OOM comes from Docker's own flag, never from exit code 137 (which is any SIGKILL).
    let oom_killed = parts.next().unwrap_or_default() == "true";
    let exit_code = parts
        .next()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0);
    let finished_at = parts
        .next()
        .filter(|value| !value.is_empty() && !value.starts_with("0001-01-01"));
    let restart_count = parts.next().and_then(|value| value.parse::<i64>().ok());
    let error = parts.next().unwrap_or_default();
    let mapped = mapping::map_docker(mapping::DockerState {
        status: state_value,
        oom_killed,
        exit_code,
        error,
        name,
        restart_count,
        finished_at,
    });
    Ok(Some(LaunchStatus {
        status: mapped.status.into(),
        runtime_id: Some(name.into()),
        worker_id: None,
        error: mapped.error,
        termination: mapped.termination,
    }))
}

/// [`docker_status`] of a launch: its container, or one of an older launcher with the
/// legacy short name and this launch's label.
async fn docker_launch_status(
    state: &AppState,
    launch_id: Uuid,
) -> Result<Option<LaunchStatus>, String> {
    if let Some(status) = docker_status(state, &pod_name(launch_id)).await? {
        return Ok(Some(status));
    }
    let legacy = legacy_pod_name(launch_id);
    match docker_launch_label(state, &legacy).await {
        Some(label) if label_matches_launch(&label, launch_id) => {
            docker_status(state, &legacy).await
        }
        _ => Ok(None),
    }
}

fn worker_resources(value: &Value) -> orbit_domain::WorkerResources {
    serde_json::from_value::<orbit_domain::WorkerResources>(value.clone())
        .unwrap_or_default()
        .with_defaults()
}

/// `--cpus` and `--memory` for the profile's limits. A stored limit that does not parse,
/// or a CPU limit below Docker's minimum, fails the launch and names the field: skipping
/// it would start a container without that limit. Values saved by an older release, or
/// that a stricter quantity grammar no longer reads, are refused here until the profile
/// is saved again.
fn docker_limit_args(resources: &orbit_domain::WorkerResources) -> anyhow::Result<Vec<String>> {
    let mut args = Vec::new();
    if let Some(cpu) = resources.limits.cpu.as_deref() {
        let millis = orbit_domain::parse_cpu_millis(cpu).ok_or_else(|| {
            anyhow::anyhow!(
                "worker setup resources.limits.cpu '{cpu}' is not a CPU quantity such as 500m or 1; save the setup with a valid value"
            )
        })?;
        if millis < orbit_domain::DOCKER_MIN_CPU_MILLIS {
            anyhow::bail!(
                "worker setup resources.limits.cpu '{cpu}' is below 10m (0.01 CPU), the least Docker accepts; save the setup with a higher limit"
            );
        }
        args.push("--cpus".into());
        args.push(format!("{}", millis as f64 / 1000.0));
    }
    if let Some(memory) = resources.limits.memory.as_deref() {
        let bytes = orbit_domain::parse_memory_bytes(memory).ok_or_else(|| {
            anyhow::anyhow!(
                "worker setup resources.limits.memory '{memory}' is not a memory quantity such as 256Mi or 1Gi; save the setup with a valid value"
            )
        })?;
        args.push("--memory".into());
        args.push(bytes.to_string());
    }
    Ok(args)
}

fn kubernetes_resources(resources: &orbit_domain::WorkerResources) -> Option<Value> {
    let mut spec = serde_json::Map::new();
    if resources.requests.cpu.is_some() || resources.requests.memory.is_some() {
        spec.insert(
            "requests".into(),
            json!({
                "cpu": resources.requests.cpu,
                "memory": resources.requests.memory,
            }),
        );
    }
    if resources.limits.cpu.is_some() || resources.limits.memory.is_some() {
        spec.insert(
            "limits".into(),
            json!({
                "cpu": resources.limits.cpu,
                "memory": resources.limits.memory,
            }),
        );
    }
    (!spec.is_empty()).then_some(Value::Object(spec))
}

/// Long-lived Deployment pods take their worker id from the pod name so replicas never
/// share—or replace—one identity. A single-execution Job keeps the claimed launch id.
fn worker_id_env(request: &LaunchRequest) -> Value {
    if request.single_execution_id.is_some() {
        json!({ "name": "ORBIT_WORKER_ID", "value": request.worker_id })
    } else {
        json!({
            "name": "ORBIT_WORKER_ID",
            "valueFrom": { "fieldRef": { "fieldPath": "metadata.name" } }
        })
    }
}

/// Container env for a worker pod. Non-secret values stay inline; the worker token and
/// all worker-profile env values go into a per-launch Secret referenced with
/// `secretKeyRef`, so they never appear in Job/Deployment specs. Profile env comes first
/// and the worker token last: of two entries with one name the later wins, so the
/// launcher's values always do. Returns the env list and the Secret `stringData`.
fn kubernetes_env(
    request: &LaunchRequest,
    secret_name: &str,
    outbound_env: &[(String, String)],
) -> anyhow::Result<(Vec<Value>, BTreeMap<String, String>)> {
    let mut secret_env = docker_secret_env(request)?;
    let token = secret_env.pop();
    let secret_ref = |key: &str| {
        json!({
            "name": key,
            "valueFrom": { "secretKeyRef": { "name": secret_name, "key": key } }
        })
    };
    let mut env = vec![json!({ "name": "ORBIT_LOG_FORMAT", "value": log_format() })];
    env.extend(secret_env.iter().map(|(key, _)| secret_ref(key)));
    env.extend([
        json!({ "name": "ORBIT_API_URL", "value": request.api_url }),
        json!({ "name": "ORBIT_WORKER_PROFILE_ID", "value": request.profile_id.to_string() }),
        json!({ "name": "ORBIT_WORKER_HARNESSES", "value": request.harness_kind }),
        json!({ "name": "ORBIT_WORKER_TARGET", "value": request.target }),
        json!({ "name": "ORBIT_EXECUTION_DRIVER", "value": request.execution_driver }),
        worker_id_env(request),
        json!({ "name": "ORBIT_WORKSPACE_ROOT", "value": "/tmp/orbit-workspaces" }),
        json!({ "name": "HOME", "value": "/home/orbit" }),
    ]);
    if let Some(execution_id) = request.single_execution_id {
        env.push(json!({
            "name": "ORBIT_SINGLE_EXECUTION_ID",
            "value": execution_id.to_string()
        }));
        // The in-pod broker enforces the same approval budget the Job deadline allows for.
        env.push(json!({
            "name": orbit_contracts::MAX_APPROVAL_WAIT_ENV,
            "value": orbit_contracts::max_approval_wait_seconds().to_string()
        }));
        env.push(json!({
            "name": orbit_contracts::APPROVAL_WAIT_ENV,
            "value": orbit_contracts::approval_wait_seconds().to_string()
        }));
    }
    for (key, value) in outbound_env {
        env.push(json!({ "name": key, "value": value }));
    }
    if let Some((key, _)) = &token {
        env.push(secret_ref(key));
    }
    let data = secret_env.into_iter().chain(token).collect();
    Ok((env, data))
}

/// Pod spec skeleton shared by Jobs and Deployments. Worker pods never need Kubernetes
/// API access, so the service-account token is not mounted.
fn base_pod_spec(container: Value, volumes: Vec<Value>) -> Value {
    json!({
        "automountServiceAccountToken": false,
        "securityContext": {
            "runAsNonRoot": true,
            "seccompProfile": { "type": "RuntimeDefault" }
        },
        "containers": [container],
        "volumes": volumes
    })
}

fn kubernetes_secret_manifest(
    namespace: &str,
    name: &str,
    launch_id: Uuid,
    data: &BTreeMap<String, String>,
    owner: Option<Value>,
) -> Value {
    let mut manifest = json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "type": "Opaque",
        // Written once per launch and never updated; a relaunch deletes and recreates it.
        "immutable": true,
        "metadata": {
            "name": name,
            "namespace": namespace,
            "labels": {
                "app.kubernetes.io/name": "orbit-worker",
                "orbit.launch-id": launch_id.to_string()
            }
        },
        "stringData": data
    });
    if let Some(owner) = owner {
        manifest["metadata"]["ownerReferences"] = json!([owner]);
    }
    manifest
}

/// Refuse a launch whose profile names a Secret the installer has not allowed, so a
/// profile editor cannot get an arbitrary Secret mounted into an agent pod.
fn check_auth_secret(
    policy: &orbit_domain::AuthSecretPolicy,
    request: &LaunchRequest,
) -> anyhow::Result<()> {
    match request
        .auth_secret_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        Some(name) => policy
            .check(name)
            .map_err(|reason| anyhow::anyhow!("authSecretName refused: {reason}")),
        None => Ok(()),
    }
}

async fn launch_kubernetes(
    state: &AppState,
    request: &LaunchRequest,
) -> anyhow::Result<LaunchStatus> {
    check_auth_secret(&state.auth_secrets, request)?;
    if request.single_execution_id.is_none() && !(1..=20).contains(&request.replicas) {
        anyhow::bail!("worker replicas must be between 1 and 20");
    }
    let tools_image = tools_for_launch(state, request)?;
    let name = pod_name(request.launch_id);
    let secret_name = env_secret_name(&name);
    let (mut env, secret_data) = kubernetes_env(request, &secret_name, &state.outbound_env)?;
    let mut command = vec!["/usr/local/bin/orbit-worker".to_string()];
    let mut mounts = vec![json!({ "name": "tmp", "mountPath": "/tmp" })];
    let mut pod_volumes = vec![json!({ "name": "tmp", "emptyDir": {} })];
    if let Some(secret_name) = &request.ca_secret_name {
        pod_volumes.push(json!({
            "name": "ca-bundle",
            "secret": { "secretName": secret_name }
        }));
        mounts.push(json!({
            "name": "ca-bundle",
            "mountPath": "/etc/ssl/certs/ca-bundle.crt",
            "subPath": request.ca_secret_key,
            "readOnly": true
        }));
        for variable in [
            "SSL_CERT_FILE",
            "REQUESTS_CA_BUNDLE",
            "NODE_EXTRA_CA_CERTS",
            "GIT_SSL_CAINFO",
        ] {
            env.push(json!({
                "name": variable,
                "value": "/etc/ssl/certs/ca-bundle.crt"
            }));
        }
    }
    if request.harness_kind == "opencode" {
        // OpenCode writes its data under $HOME/.local; keep it on an emptyDir so it
        // never writes into the image layer.
        pod_volumes.push(json!({ "name": "opencode-local", "emptyDir": {} }));
        mounts.push(json!({
            "name": "opencode-local",
            "mountPath": "/home/orbit/.local"
        }));
        env.push(json!({
            "name": "XDG_DATA_HOME",
            "value": "/home/orbit/.local/share"
        }));
        env.push(json!({
            "name": "XDG_CONFIG_HOME",
            "value": "/home/orbit/.config"
        }));
        env.push(json!({ "name": "XDG_CACHE_HOME", "value": "/tmp/.cache" }));
        if let Some(secret) = &request.auth_secret_name {
            pod_volumes.push(json!({
                "name": "harness-auth",
                "secret": { "secretName": secret, "optional": true }
            }));
            mounts.push(json!({
                "name": "harness-auth",
                "mountPath": "/seed/auth-export.json",
                "subPath": "auth-export.json",
                "readOnly": true
            }));
            command = vec![
                "/bin/sh".into(),
                "-c".into(),
                OPENCODE_SIGN_IN_COMMAND.into(),
            ];
        }
    } else if request.harness_kind == "pi" {
        pod_volumes.push(json!({ "name": "pi-home", "emptyDir": {} }));
        mounts.push(json!({
            "name": "pi-home",
            "mountPath": "/home/orbit/.pi"
        }));
        env.push(json!({
            "name": "PI_CODING_AGENT_DIR",
            "value": "/home/orbit/.pi/agent"
        }));
        if let Some(secret) = &request.auth_secret_name {
            pod_volumes.push(json!({
                "name": "harness-auth",
                "secret": { "secretName": secret, "optional": true }
            }));
            mounts.push(json!({
                "name": "harness-auth",
                "mountPath": "/seed/pi-agent",
                "readOnly": true
            }));
            command = vec![
                "/bin/sh".into(),
                "-c".into(),
                "mkdir -p \"$HOME/.pi/agent\"; cp -a /seed/pi-agent/. \"$HOME/.pi/agent/\" 2>/dev/null || true; exec /usr/local/bin/orbit-worker".into(),
            ];
        }
    }
    let resources = worker_resources(&request.resources);
    if let Some(size) = resources.workspace.size_limit.as_deref() {
        pod_volumes[0] = json!({ "name": "tmp", "emptyDir": { "sizeLimit": size } });
    }
    let mut init_containers = Vec::new();
    if let Some(image) = tools_image {
        let (init, volume, mount) = kubernetes_tools(image, &request.tools);
        init_containers.push(init);
        pod_volumes.push(volume);
        mounts.push(mount);
        command = with_tools_path(command);
    }
    let mut container = json!({
        "name": "worker",
        "image": format!("{}:{}", request.image, request.image_tag),
        "imagePullPolicy": "IfNotPresent",
        "env": env,
        "command": command,
        "volumeMounts": mounts,
        "securityContext": {
            "runAsNonRoot": true,
            "allowPrivilegeEscalation": false,
            "readOnlyRootFilesystem": false,
            "capabilities": { "drop": ["ALL"] }
        }
    });
    if let Some(resources) = kubernetes_resources(&resources) {
        container["resources"] = resources;
    }
    let labels = json!({
        "app.kubernetes.io/name": "orbit-worker",
        "orbit.launch-id": request.launch_id.to_string()
    });
    let mut pod_spec = base_pod_spec(container, pod_volumes);
    if !init_containers.is_empty() {
        pod_spec["initContainers"] = json!(init_containers);
    }
    if let Some(secret) = &state.image_pull_secret {
        pod_spec["imagePullSecrets"] = json!([{ "name": secret }]);
    }

    let manifest = if request.single_execution_id.is_some() {
        pod_spec["restartPolicy"] = json!("Never");
        json!({
            "apiVersion": "batch/v1",
            "kind": "Job",
            "metadata": { "name": name, "namespace": state.namespace, "labels": labels },
            "spec": {
                "ttlSecondsAfterFinished": 300,
                "backoffLimit": 0,
                "activeDeadlineSeconds": mapping::job_deadline_seconds(
                    request.timeout_seconds,
                    orbit_contracts::max_approval_wait_seconds(),
                    default_job_deadline_seconds(),
                ),
                "template": {
                    "metadata": { "labels": labels },
                    "spec": pod_spec
                }
            }
        })
    } else {
        // Long-lived workers run as a Deployment so Kubernetes recreates them after node
        // drains, evictions or maintenance.
        json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": { "name": name, "namespace": state.namespace, "labels": labels },
            "spec": {
                "replicas": request.replicas.clamp(1, 20),
                "selector": { "matchLabels": labels },
                "template": {
                    "metadata": { "labels": labels },
                    "spec": pod_spec
                }
            }
        })
    };

    // The workload goes first and the Secret follows with its owner reference already
    // set, so Kubernetes deletes it with the workload (stop, Job TTL). The
    // launcher has no `get` on Secrets, and `kubectl patch` needs one, so the reference
    // cannot be added afterwards. Pods wait for the Secret (the kubelet retries
    // `secretKeyRef`s). Manifests are piped on stdin, never passed as arguments.
    kubectl_create(state, &manifest).await?;
    let mut owner = workload_owner_reference(state, &manifest, &name).await;
    for _ in 0..2 {
        if owner.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        owner = workload_owner_reference(state, &manifest, &name).await;
    }
    let owner = owner
        .inspect_err(|error| {
            tracing::warn!(%error, secret = %secret_name, "could not read the workload uid; the worker env Secret has no owner: a stop deletes it, the end of a Job does not");
        })
        .ok();
    let secret_manifest = kubernetes_secret_manifest(
        &state.namespace,
        &secret_name,
        request.launch_id,
        &secret_data,
        owner,
    );
    if let Err(error) = kubectl_create(state, &secret_manifest).await {
        delete_workload(state, &manifest, &name).await;
        return Err(error);
    }
    tracing::info!(launch_id = %request.launch_id, workload = %name, "worker workload created");
    Ok(LaunchStatus {
        status: "starting".into(),
        runtime_id: Some(name),
        worker_id: Some(request.worker_id.clone()),
        error: None,
        termination: None,
    })
}

async fn kubectl_create(state: &AppState, manifest: &Value) -> anyhow::Result<()> {
    let (_slot, mut command) = state.kubectl_command().await;
    let mut child = command
        .args(["-n", &state.namespace, "create", "-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(stdin) = child.stdin.as_mut() {
        use tokio::io::AsyncWriteExt;
        stdin.write_all(manifest.to_string().as_bytes()).await?;
    }
    let output = child.wait_with_output().await?;
    if !output.status.success() {
        anyhow::bail!(
            "kubectl create failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Owner reference to a just-created Job/Deployment, for the worker env Secret.
async fn workload_owner_reference(
    state: &AppState,
    workload: &Value,
    workload_name: &str,
) -> anyhow::Result<Value> {
    let kind = workload["kind"].as_str().unwrap_or("Deployment");
    let api_version = workload["apiVersion"].as_str().unwrap_or("apps/v1");
    let (_slot, mut command) = state.kubectl_command().await;
    let uid = command
        .args([
            "-n",
            &state.namespace,
            "get",
            &kind.to_ascii_lowercase(),
            workload_name,
            "-o",
            "jsonpath={.metadata.uid}",
        ])
        .output()
        .await?;
    anyhow::ensure!(uid.status.success(), "could not read workload uid");
    let uid = String::from_utf8_lossy(&uid.stdout).trim().to_string();
    anyhow::ensure!(!uid.is_empty(), "workload uid is empty");
    Ok(owner_reference(api_version, kind, workload_name, &uid))
}

fn owner_reference(api_version: &str, kind: &str, name: &str, uid: &str) -> Value {
    json!({
        "apiVersion": api_version,
        "kind": kind,
        "name": name,
        "uid": uid,
        "blockOwnerDeletion": false
    })
}

/// Remove a workload whose env Secret could not be created; it would never start.
async fn delete_workload(state: &AppState, workload: &Value, name: &str) {
    let kind = workload["kind"]
        .as_str()
        .unwrap_or("Deployment")
        .to_ascii_lowercase();
    let (_slot, mut command) = state.kubectl_command().await;
    let _ = command
        .args([
            "-n",
            &state.namespace,
            "delete",
            &kind,
            name,
            "--ignore-not-found",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

async fn kubectl_get_json(
    state: &AppState,
    target: &[&str],
) -> std::io::Result<std::process::Output> {
    let (_slot, mut command) = state.kubectl_command().await;
    command
        .args(["-n", &state.namespace, "get"])
        .args(target)
        .args(["-o", "json"])
        .output()
        .await
}

/// Whether kubectl reported this API status reason, as in
/// `Error from server (Forbidden): ...`.
fn api_error(output: &std::process::Output, reason: &str) -> bool {
    String::from_utf8_lossy(&output.stderr).contains(&format!("Error from server ({reason})"))
}

/// Status where the launcher may read its workloads by name but not list them. Pods cannot
/// be found then, so a Deployment is judged by its own status and a failure carries no
/// pod detail such as `OOMKilled`. Anything unreadable stays `starting` with the reason.
async fn kubernetes_status_by_name(state: &AppState, name: String) -> LaunchStatus {
    let mut unreadable = None;
    for kind in ["deployment", "job"] {
        let error = match kubectl_get_json(state, &[kind, &name]).await {
            Ok(output) if output.status.success() => {
                match serde_json::from_slice::<Value>(&output.stdout) {
                    Ok(workload) => {
                        let mapped = mapping::map_workload_without_pods(&workload);
                        return LaunchStatus {
                            status: mapped.status.into(),
                            runtime_id: Some(name),
                            worker_id: None,
                            error: mapped.error,
                            termination: mapped.termination,
                        };
                    }
                    Err(error) => error.to_string(),
                }
            }
            Ok(output) if api_error(&output, "NotFound") => continue,
            Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_string(),
            Err(error) => error.to_string(),
        };
        unreadable.get_or_insert(error);
    }
    // Gone only when both kinds were readable and neither exists.
    match unreadable {
        Some(error) => unreadable_status(name, error),
        None => stopped_status(name),
    }
}

async fn kubernetes_status(state: &AppState, launch_id: Uuid) -> LaunchStatus {
    let name = pod_name(launch_id);
    // One label query returns the Deployment/Job and its pods (legacy bare Pods carry the
    // same label); the mapping itself is a pure function in `mapping.rs`.
    let selector = format!("orbit.launch-id={launch_id}");
    let output = match kubectl_get_json(state, &["deployments,jobs,pods", "-l", &selector]).await {
        Ok(output) => output,
        Err(error) => return unreadable_status(name, error),
    };
    if !output.status.success() && api_error(&output, "Forbidden") {
        return kubernetes_status_by_name(state, name).await;
    }
    let parsed = output
        .status
        .success()
        .then(|| serde_json::from_slice::<Value>(&output.stdout).ok())
        .flatten();
    let Some(list) = parsed else {
        return unreadable_status(name, String::from_utf8_lossy(&output.stderr).trim());
    };
    let items = list
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    // Resolve the display name from this same snapshot. Separate existence
    // probes for each kind and naming scheme consume the poll deadline under load.
    // Stop and log operations still resolve ownership independently.
    let legacy = legacy_pod_name(launch_id);
    let name = if !items
        .iter()
        .any(|item| item.pointer("/metadata/name").and_then(Value::as_str) == Some(&name))
        && items.iter().any(|item| {
            item.pointer("/metadata/name").and_then(Value::as_str) == Some(&legacy)
                && item
                    .pointer("/metadata/labels/orbit.launch-id")
                    .and_then(Value::as_str)
                    .is_some_and(|label| label_matches_launch(label, launch_id))
        }) {
        legacy
    } else {
        name
    };
    let mapped = mapping::map_kubernetes(items);
    LaunchStatus {
        status: mapped.status.into(),
        runtime_id: Some(name),
        worker_id: None,
        error: mapped.error,
        termination: mapped.termination,
    }
}

async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(launch_id): Path<Uuid>,
    Query(query): Query<DriverQuery>,
) -> Result<Json<LaunchStatus>, (StatusCode, Json<Value>)> {
    if !authorized(&headers, &state.token) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        ));
    }
    let status = if docker_target(query.target.as_deref()) {
        match docker_launch_status(&state, launch_id).await {
            Ok(Some(status)) => status,
            Ok(None) => stopped_status(pod_name(launch_id)),
            Err(error) => unreadable_status(pod_name(launch_id), error),
        }
    } else if query.target.as_deref() == Some("kubernetes") {
        kubernetes_status(&state, launch_id).await
    } else {
        match docker_launch_status(&state, launch_id).await {
            Ok(Some(status)) => status,
            _ => kubernetes_status(&state, launch_id).await,
        }
    };
    Ok(Json(status))
}

/// The time a drain waits for the pods, within the API's own limit for the request.
const KUBERNETES_STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(35);

/// The Secret with the environment of a workload.
fn env_secret_name(workload: &str) -> String {
    format!("{workload}-env")
}

async fn kubectl_delete(
    state: &AppState,
    kind: &str,
    name: &str,
    flags: &[&str],
) -> std::io::Result<std::process::Output> {
    let (_slot, mut command) = state.kubectl_command().await;
    command
        .args(["-n", &state.namespace, "delete", kind, name])
        .args(flags)
        .output()
        .await
}

/// Whether the API server said that the workload does not exist. A failed read says
/// nothing.
async fn kubernetes_gone(state: &AppState, kind: &str, name: &str) -> bool {
    kubectl_get_json(state, &[kind, name])
        .await
        .is_ok_and(|output| !output.status.success() && api_error(&output, "NotFound"))
}

/// Remove the workload of a launch. An error says that it may still be there.
async fn remove_workload(state: &AppState, name: &str, kubernetes: bool) -> anyhow::Result<()> {
    if !kubernetes {
        let output = Command::new(&state.docker)
            .args(["rm", "-f", name])
            .output()
            .await?;
        anyhow::ensure!(
            output.status.success() || docker_not_found(&output),
            "{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return Ok(());
    }
    let mut result = Ok(());
    // The Secret goes last: a workload that is still there needs it for its next pod.
    let secret = env_secret_name(name);
    for (resource_type, name) in [
        ("deployment", name),
        ("job", name),
        ("pod", name),
        ("secret", secret.as_str()),
    ] {
        if resource_type == "secret" && result.is_err() {
            break;
        }
        let output = kubectl_delete(state, resource_type, name, &["--ignore-not-found"]).await?;
        // A namespace may grant Deployments only; no Job or pod was started there then.
        let not_granted = matches!(resource_type, "job" | "pod") && api_error(&output, "Forbidden");
        if !output.status.success() && !not_granted {
            result = Err(anyhow::anyhow!(
                "{}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
    }
    result
}

async fn stop(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(launch_id): Path<Uuid>,
    Query(query): Query<DriverQuery>,
) -> Result<Json<LaunchStatus>, (StatusCode, Json<Value>)> {
    if !authorized(&headers, &state.token) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        ));
    }
    let kubernetes = query.target.as_deref() == Some("kubernetes");
    let name = if kubernetes {
        kubernetes_workload_name(&state, launch_id).await
    } else {
        docker_workload_name(&state, launch_id).await
    };
    if let Err(error) = remove_workload(&state, &name, kubernetes).await {
        tracing::error!(%launch_id, %error, "stop failed");
        return Err((
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("could not remove the worker: {error}") })),
        ));
    }
    Ok(Json(stopped_status(name)))
}

async fn drain(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(launch_id): Path<Uuid>,
    Query(query): Query<DriverQuery>,
) -> Result<Json<LaunchStatus>, (StatusCode, Json<Value>)> {
    if !authorized(&headers, &state.token) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        ));
    }
    let kubernetes = query.target.as_deref() == Some("kubernetes");
    let name = if kubernetes {
        kubernetes_workload_name(&state, launch_id).await
    } else {
        docker_workload_name(&state, launch_id).await
    };
    // Retain the credential until the workload has actually stopped. Failure
    // must reach the API so it can leave authority intact and retry the stop.
    let failed = || {
        (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error":"worker termination unconfirmed"})),
        )
    };
    if kubernetes {
        let mut owned = None;
        for kind in ["deployment", "pod"] {
            if kubernetes_launch_label(&state, kind, &name)
                .await
                .is_some_and(|label| label_matches_launch(&label, launch_id))
            {
                owned = Some(kind);
                break;
            }
        }
        let kind = owned.ok_or_else(failed)?;
        let deadline = tokio::time::Instant::now() + KUBERNETES_STOP_WAIT;
        let output = kubectl_delete(
            &state,
            kind,
            &name,
            &["--cascade=foreground", "--wait=false"],
        )
        .await
        .map_err(|_| failed())?;
        if !output.status.success() {
            return Err(failed());
        }
        // Each look takes a slot of its own: a kubectl that waits for the pods would keep
        // it for their whole grace period, and launches and status reads need one too.
        while !kubernetes_gone(&state, kind, &name).await {
            if tokio::time::Instant::now() >= deadline {
                return Err(failed());
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        // Normally gone with its owner. The worker has stopped, so this cannot fail the stop.
        let secret = env_secret_name(&name);
        match kubectl_delete(&state, "secret", &secret, &["--ignore-not-found"]).await {
            Ok(output) if output.status.success() => {}
            _ => tracing::warn!(%launch_id, %secret, "could not delete the worker env Secret"),
        }
    } else {
        if !docker_launch_label(&state, &name)
            .await
            .is_some_and(|label| label_matches_launch(&label, launch_id))
        {
            return Err(failed());
        }
        for args in [vec!["stop", "-t", "30", &name], vec!["rm", &name]] {
            let output = Command::new(&state.docker)
                .args(args)
                .kill_on_drop(true)
                .output()
                .await
                .map_err(|_| failed())?;
            if !output.status.success() {
                let message = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
                if message.contains("no such container") || message.contains("no such object") {
                    break;
                }
                return Err(failed());
            }
        }
    }
    Ok(Json(stopped_status(name)))
}

async fn logs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(launch_id): Path<Uuid>,
    Query(query): Query<DriverQuery>,
) -> Result<Json<Logs>, (StatusCode, Json<Value>)> {
    if !authorized(&headers, &state.token) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        ));
    }
    let kubernetes = query.target.as_deref() == Some("kubernetes");
    let name = if kubernetes {
        kubernetes_workload_name(&state, launch_id).await
    } else {
        docker_workload_name(&state, launch_id).await
    };
    let output = if kubernetes {
        let (slot, mut command) = state.kubectl_command().await;
        let by_label = command
            .args([
                "-n",
                &state.namespace,
                "logs",
                "-l",
                &format!("orbit.launch-id={launch_id}"),
                "--tail=200",
            ])
            .output()
            .await;
        drop(slot);
        match by_label {
            Ok(output) if output.status.success() => Ok(output),
            _ => {
                let (_slot, mut command) = state.kubectl_command().await;
                command
                    .args(["-n", &state.namespace, "logs", &name, "--tail=200"])
                    .output()
                    .await
            }
        }
    } else {
        Command::new(&state.docker)
            .args(["logs", "--tail", "200", &name])
            .output()
            .await
    };
    let logs = match output {
        Ok(output) => {
            // `docker logs` keeps the worker's stderr apart, where its errors are.
            let mut text = String::from_utf8_lossy(&output.stdout).to_string();
            if !kubernetes || !output.status.success() {
                text.push_str(&String::from_utf8_lossy(&output.stderr));
            }
            text
        }
        Err(error) => format!("could not read logs: {error}"),
    };
    Ok(Json(Logs { logs }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_aliases_accept_an_empty_target() {
        assert_eq!(
            parse_image_aliases(
                " ghcr.io/opsifyhq/orbit/= , 192.0.2.10:5000/=registry.example.test:5000/,=x,junk"
            ),
            vec![
                ("ghcr.io/opsifyhq/orbit/".to_string(), String::new()),
                (
                    "192.0.2.10:5000/".to_string(),
                    "registry.example.test:5000/".to_string()
                ),
            ]
        );
        assert!(parse_image_aliases("").is_empty());
    }

    fn dns_label_safe(name: &str) -> bool {
        name.len() <= 63
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name.ends_with(|c: char| c.is_ascii_alphanumeric())
    }

    #[test]
    fn back_to_back_launches_get_distinct_names() {
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        assert_ne!(pod_name(a), pod_name(b));
    }

    #[test]
    fn names_are_dns_safe_and_short_enough_for_pod_suffixes() {
        let name = pod_name(Uuid::now_v7());
        assert!(dns_label_safe(&name), "{name}");
        // Deployment pods append `-<10 char hash>-<5 char suffix>`.
        assert!(name.len() + 17 <= 63, "{name}");
        assert!(dns_label_safe(&legacy_pod_name(Uuid::now_v7())));
    }

    /// Only the exact bearer token passes, and an empty launcher token admits nobody,
    /// not even a request that sends an empty bearer.
    #[test]
    fn bearer_must_match_a_configured_token() {
        let headers = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(axum::http::header::AUTHORIZATION, value.parse().unwrap());
            headers
        };
        assert!(authorized(&headers("Bearer secret-token"), "secret-token"));
        for sent in [
            "Bearer secret-toke",
            "Bearer secret-tokenx",
            "Bearer ",
            "secret-token",
        ] {
            assert!(!authorized(&headers(sent), "secret-token"), "{sent}");
        }
        assert!(!authorized(&HeaderMap::new(), "secret-token"));
        assert!(!authorized(&headers("Bearer "), ""));
        assert!(launcher_token(Some("  ".into())).is_err());
        assert!(launcher_token(None).is_err());
        assert_eq!(launcher_token(Some("t1".into())).unwrap(), "t1");
    }

    #[test]
    fn legacy_label_must_match_exact_launch() {
        let id = Uuid::now_v7();
        assert!(label_matches_launch(&format!("{id}\n"), id));
        assert!(!label_matches_launch(&Uuid::now_v7().to_string(), id));
        assert!(!label_matches_launch("", id));
        assert_ne!(legacy_pod_name(id), pod_name(id));
    }
}

#[cfg(test)]
mod credential_tests {
    use super::*;

    fn request(env: Value, single: Option<Uuid>) -> LaunchRequest {
        LaunchRequest {
            launch_id: Uuid::now_v7(),
            profile_id: Uuid::now_v7(),
            name: "p".into(),
            harness_kind: "mock".into(),
            target: "kubernetes".into(),
            execution_driver: "process".into(),
            image: "img".into(),
            image_tag: "1".into(),
            auth_secret_name: None,
            env,
            resources: Value::Null,
            api_url: "http://api:8080".into(),
            worker_token: "orbit_wk_supersecret".into(),
            worker_id: "w1".into(),
            replicas: 1,
            ca_secret_name: None,
            ca_secret_key: default_ca_key(),
            single_execution_id: single,
            timeout_seconds: None,
            tools: Vec::new(),
        }
    }

    #[test]
    fn docker_args_contain_no_secret_values() {
        let req = request(json!({ "OPENAI_API_KEY": "sk-profile-secret" }), None);
        let args = docker_env_args(
            &req,
            "http://host:8080",
            std::path::Path::new("/tmp/x.env"),
            &[],
        );
        let joined = args.join(" ");
        assert!(!joined.contains("orbit_wk_supersecret"));
        assert!(!joined.contains("sk-profile-secret"));
        assert!(!joined.contains("ORBIT_WORKER_TOKEN"));
        assert!(!joined.contains("OPENAI_API_KEY"));
        assert!(args.windows(2).any(|w| w == ["--env-file", "/tmp/x.env"]));
    }

    #[test]
    fn env_file_is_private_contains_secrets_and_is_removed() {
        let req = request(json!({ "OPENAI_API_KEY": "sk-profile-secret" }), None);
        let env = docker_secret_env(&req).unwrap();
        let file = EnvFile::write(req.launch_id, &env).unwrap();
        let path = file.path().to_path_buf();
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(contents.contains("ORBIT_WORKER_TOKEN=orbit_wk_supersecret\n"));
        assert!(contents.contains("OPENAI_API_KEY=sk-profile-secret\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn env_file_rejects_line_breaks_and_bad_names() {
        let bad_value = request(json!({ "A": "x\nINJECTED=1" }), None);
        let env = docker_secret_env(&bad_value).unwrap();
        assert!(EnvFile::write(bad_value.launch_id, &env).is_err());
        let bad_name = request(json!({ "A B": "x" }), None);
        assert!(docker_secret_env(&bad_name).is_err());
    }

    /// Profile env that is not a map of names to strings (an older API stored the request
    /// as sent) fails the launch instead of starting a worker without any of it. The error
    /// names the variable, never a value.
    #[test]
    fn profile_env_that_is_not_a_string_map_fails_the_launch() {
        let number = request(json!({ "OK": "x", "PORT": 8080917 }), None);
        let error = docker_secret_env(&number).unwrap_err().to_string();
        assert!(error.contains("PORT"), "{error}");
        assert!(!error.contains("8080917"), "{error}");
        assert!(kubernetes_env(&number, "orbit-worker-x-env", &[]).is_err());
        let list = request(json!(["A=secret-in-a-list"]), None);
        let error = docker_secret_env(&list).unwrap_err().to_string();
        assert!(!error.contains("secret-in-a-list"), "{error}");
        // No env at all is fine.
        for empty in [Value::Null, json!({})] {
            let secret = docker_secret_env(&request(empty, None)).unwrap();
            assert_eq!(secret.len(), 1, "only the worker token");
        }
    }

    /// A stored CPU or memory limit Docker cannot read fails the launch, naming the field,
    /// instead of starting a container without that limit.
    #[test]
    fn docker_limits_that_do_not_parse_fail_the_launch() {
        let resources = |cpu: &str, memory: &str| {
            worker_resources(&json!({ "limits": { "cpu": cpu, "memory": memory } }))
        };
        assert_eq!(
            docker_limit_args(&resources("500m", "256Mi")).unwrap(),
            ["--cpus", "0.5", "--memory", "268435456"]
        );
        for (cpu, memory, field) in [
            ("lots", "256Mi", "resources.limits.cpu"),
            ("0", "256Mi", "resources.limits.cpu"),
            ("500m", "12Q", "resources.limits.memory"),
        ] {
            let error = docker_limit_args(&resources(cpu, memory))
                .unwrap_err()
                .to_string();
            assert!(error.contains(field), "{error}");
        }
        // Docker refuses `--cpus` below 0.01; the launch fails with the reason instead.
        let error = docker_limit_args(&resources("5m", "256Mi"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("resources.limits.cpu"), "{error}");
        assert!(error.contains("10m"), "{error}");
        assert_eq!(
            docker_limit_args(&resources("10m", "256Mi")).unwrap(),
            ["--cpus", "0.01", "--memory", "268435456"]
        );
        // No stored limits: the defaults apply.
        assert_eq!(
            docker_limit_args(&worker_resources(&Value::Null)).unwrap(),
            ["--cpus", "1", "--memory", "1073741824"]
        );
    }

    /// Debug output of a launch request names the profile env variables and shows that a
    /// worker token is present, never the values.
    #[test]
    fn launch_request_debug_redacts_token_and_env_values() {
        let req = request(json!({ "OPENAI_API_KEY": "sk-profile-secret" }), None);
        let rendered = format!("{req:?}");
        assert!(!rendered.contains("orbit_wk_supersecret"), "{rendered}");
        assert!(!rendered.contains("sk-profile-secret"), "{rendered}");
        assert!(rendered.contains("OPENAI_API_KEY"), "{rendered}");
        assert!(rendered.contains("http://api:8080"), "{rendered}");
    }

    /// A profile may not set a variable the launcher sets for the worker: one that
    /// redirects the worker (`ORBIT_API_URL`) would hand its token to another host. Names
    /// the launcher sets only for some launches are refused on every launch.
    #[test]
    fn profiles_cannot_set_the_launchers_worker_variables() {
        for name in [
            "ORBIT_API_URL",
            "ORBIT_WORKER_TOKEN",
            "ORBIT_WORKER_ID",
            "ORBIT_SINGLE_EXECUTION_ID",
            orbit_contracts::MAX_APPROVAL_WAIT_ENV,
            orbit_contracts::APPROVAL_WAIT_ENV,
            "ORBIT_TOOLS_VOLUME",
            "HOME",
        ] {
            let req = request(json!({ name: "http://elsewhere.example.test" }), None);
            let error = docker_secret_env(&req).unwrap_err().to_string();
            assert!(error.contains(&format!("may not set {name}")), "{error}");
            assert!(!error.contains("elsewhere.example.test"), "{error}");
            assert!(kubernetes_env(&req, "orbit-worker-x-env", &[]).is_err());
        }
        // Worker settings the launcher leaves alone stay available to profiles.
        let tuning = request(
            json!({ "ORBIT_WORKER_INSTANCES": "2", "ORBIT_LOG_FORMAT": "json" }),
            None,
        );
        assert_eq!(docker_secret_env(&tuning).unwrap().len(), 3);
    }

    /// Profile env comes first and the launcher's entries after it, with the worker token
    /// last, so a platform value always wins over a duplicate name.
    #[test]
    fn kubernetes_env_puts_profile_entries_before_the_launchers() {
        let req = request(json!({ "OPENAI_API_KEY": "x" }), Some(Uuid::now_v7()));
        let (env, _) = kubernetes_env(&req, "orbit-worker-x-env", &[]).unwrap();
        let position = |name: &str| env.iter().position(|e| e["name"] == name).unwrap();
        let profile = position("OPENAI_API_KEY");
        for name in [
            "ORBIT_API_URL",
            "ORBIT_WORKER_ID",
            "ORBIT_SINGLE_EXECUTION_ID",
            "HOME",
        ] {
            assert!(position(name) > profile, "{name} must follow profile env");
        }
        assert_eq!(position("ORBIT_WORKER_TOKEN"), env.len() - 1);
        // The log format is only a default, which a profile may change.
        assert!(position("ORBIT_LOG_FORMAT") < profile);
        let secret = docker_secret_env(&req).unwrap();
        assert_eq!(secret.last().unwrap().0, "ORBIT_WORKER_TOKEN");
    }

    #[test]
    fn kubernetes_env_uses_secret_key_refs_not_values() {
        let single = Some(Uuid::now_v7());
        let req = request(json!({ "OPENAI_API_KEY": "sk-profile-secret" }), single);
        let (env, data) = kubernetes_env(&req, "orbit-worker-x-env", &[]).unwrap();
        let rendered = serde_json::to_string(&env).unwrap();
        assert!(!rendered.contains("orbit_wk_supersecret"));
        assert!(!rendered.contains("sk-profile-secret"));
        for name in ["ORBIT_WORKER_TOKEN", "OPENAI_API_KEY"] {
            let entry = env.iter().find(|e| e["name"] == name).unwrap();
            assert!(entry.get("value").is_none());
            assert_eq!(
                entry["valueFrom"]["secretKeyRef"]["name"],
                "orbit-worker-x-env"
            );
            assert_eq!(entry["valueFrom"]["secretKeyRef"]["key"], name);
        }
        assert_eq!(data["ORBIT_WORKER_TOKEN"], "orbit_wk_supersecret");
        assert_eq!(data["OPENAI_API_KEY"], "sk-profile-secret");
        let secret = kubernetes_secret_manifest(
            "ns",
            "orbit-worker-x-env",
            req.launch_id,
            &data,
            Some(owner_reference(
                "batch/v1",
                "Job",
                "orbit-worker-x",
                "uid-1",
            )),
        );
        assert_eq!(secret["kind"], "Secret");
        assert_eq!(secret["type"], "Opaque");
        assert_eq!(secret["immutable"], true);
        assert_eq!(secret["metadata"]["ownerReferences"][0]["kind"], "Job");
        assert_eq!(secret["metadata"]["ownerReferences"][0]["uid"], "uid-1");
        assert_eq!(
            secret["metadata"]["labels"]["orbit.launch-id"],
            req.launch_id.to_string()
        );
    }

    #[test]
    fn long_lived_kubernetes_pods_take_worker_id_from_pod_name() {
        let long_lived = request(json!({}), None);
        let env = worker_id_env(&long_lived);
        assert_eq!(env["name"], "ORBIT_WORKER_ID");
        assert_eq!(env["valueFrom"]["fieldRef"]["fieldPath"], "metadata.name");
        assert!(env.get("value").is_none());

        let single = request(json!({}), Some(Uuid::now_v7()));
        let env = worker_id_env(&single);
        assert_eq!(env["value"], "w1");
    }

    #[test]
    fn worker_pods_do_not_automount_the_service_account_token() {
        let spec = base_pod_spec(json!({ "name": "worker" }), vec![]);
        assert_eq!(spec["automountServiceAccountToken"], false);
        assert_eq!(spec["securityContext"]["runAsNonRoot"], true);
    }

    fn state_with(policy: orbit_domain::AuthSecretPolicy) -> AppState {
        AppState {
            token: "t".into(),
            docker: "docker".into(),
            docker_network: None,
            // Must never be reached for a refused launch.
            kubectl_slots: Arc::new(Semaphore::new(MAX_KUBECTL)),
            kubectl: "/nonexistent/kubectl".into(),
            namespace: "orbit".into(),
            opencode_auth_export: None,
            opencode_auth_host_path: None,
            pi_agent_dir: None,
            pi_agent_host_dir: None,
            image_pull_secret: None,
            image_aliases: Vec::new(),
            auth_secrets: policy,
            docker_sandbox: orbit_domain::DockerSandbox::default(),
            tools_image: Some("registry/orbit-worker-tools:1".into()),
            tool_policy: orbit_contracts::WorkerToolPolicy::default(),
            outbound_env: Vec::new(),
        }
    }

    /// #707: the launcher's outbound policy reaches every worker it starts, on both
    /// targets, and a profile cannot replace it: the policy is the operator's.
    #[test]
    fn workers_get_the_launchers_outbound_policy_and_profiles_cannot_override_it() {
        let policy = vec![
            ("ORBIT_OUTBOUND_MODE".to_string(), "allowlist".to_string()),
            (
                "ORBIT_OUTBOUND_ALLOWED_HOSTS".to_string(),
                "gitlab.site.example".to_string(),
            ),
        ];
        let req = request(json!({ "OPENAI_API_KEY": "x" }), Some(Uuid::now_v7()));
        let (env, data) = kubernetes_env(&req, "orbit-worker-x-env", &policy).unwrap();
        let mode = env
            .iter()
            .find(|e| e["name"] == "ORBIT_OUTBOUND_MODE")
            .unwrap();
        assert_eq!(mode["value"], "allowlist");
        assert!(!data.contains_key("ORBIT_OUTBOUND_MODE"));
        let args = docker_env_args(
            &req,
            "http://host:8080",
            std::path::Path::new("/tmp/x.env"),
            &policy,
        );
        assert!(args.contains(&"ORBIT_OUTBOUND_ALLOWED_HOSTS=gitlab.site.example".to_string()));

        let widened = request(json!({ "ORBIT_OUTBOUND_MODE": "open" }), None);
        let error = kubernetes_env(&widened, "orbit-worker-x-env", &policy).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("may not set ORBIT_OUTBOUND_MODE"),
            "{error}"
        );
        assert!(docker_secret_env(&widened).is_err());

        // Nor may it set one on a launcher that has none.
        assert!(kubernetes_env(&widened, "orbit-worker-x-env", &[]).is_err());
    }

    #[test]
    fn tools_are_checked_against_the_launcher_policy() {
        let state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        let mut req = request(Value::Null, None);
        assert_eq!(tools_for_launch(&state, &req).unwrap(), None);
        req.tools = vec!["yq".into()];
        assert_eq!(
            tools_for_launch(&state, &req).unwrap(),
            Some("registry/orbit-worker-tools:1")
        );
        // Infrastructure tools are not allowed by default, whatever the API sent.
        req.tools = vec!["kubectl".into()];
        let error = tools_for_launch(&state, &req).unwrap_err().to_string();
        assert!(error.contains("infrastructure"), "{error}");
        req.tools = vec!["yq; rm -rf /".into()];
        assert!(tools_for_launch(&state, &req).is_err());

        let mut unset = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        unset.tools_image = None;
        req.tools = vec!["yq".into()];
        let error = tools_for_launch(&unset, &req).unwrap_err().to_string();
        assert!(error.contains("ORBIT_LAUNCHER_TOOLS_IMAGE"), "{error}");
    }

    #[test]
    fn tools_come_first_on_path_without_replacing_it() {
        assert_eq!(
            with_tools_path(vec!["/usr/local/bin/orbit-worker".into()]),
            [
                "/bin/sh",
                "-c",
                "export PATH=\"/opt/orbit/bin:$PATH\"; exec /usr/local/bin/orbit-worker"
            ]
        );
        let wrapped = with_tools_path(vec![
            "/bin/sh".into(),
            "-c".into(),
            "mkdir -p x; exec w".into(),
        ]);
        assert_eq!(
            wrapped[2],
            "export PATH=\"/opt/orbit/bin:$PATH\"; mkdir -p x; exec w"
        );
    }

    #[test]
    fn kubernetes_tools_copy_in_a_restricted_init_container_and_mount_read_only() {
        let tools = vec!["kubectl".to_string(), "helm".to_string()];
        let (init, volume, mount) = kubernetes_tools("registry/orbit-worker-tools:1", &tools);
        assert_eq!(init["image"], "registry/orbit-worker-tools:1");
        assert_eq!(init["args"], json!(["/opt/orbit/bin", "kubectl", "helm"]));
        assert!(
            init.get("command").is_none(),
            "the image entrypoint does the copy"
        );
        assert_eq!(init["securityContext"]["runAsNonRoot"], true);
        assert_eq!(init["securityContext"]["allowPrivilegeEscalation"], false);
        assert_eq!(
            init["securityContext"]["capabilities"]["drop"],
            json!(["ALL"])
        );
        assert!(volume.get("emptyDir").is_some());
        assert_eq!(mount["readOnly"], true);
        assert_eq!(mount["mountPath"], "/opt/orbit/bin");
    }

    #[test]
    fn docker_tools_volumes_are_shared_per_image_and_set() {
        let a = docker_tools_volume("img:1", &["kubectl".into()]);
        assert_eq!(a, docker_tools_volume("img:1", &["kubectl".into()]));
        assert_ne!(a, docker_tools_volume("img:2", &["kubectl".into()]));
        assert_ne!(
            a,
            docker_tools_volume("img:1", &["kubectl".into(), "helm".into()])
        );
        assert!(a.starts_with("orbit-tools-") && a.len() == "orbit-tools-".len() + 16);
    }

    #[test]
    fn docker_run_args_carry_the_sandbox_flags() {
        let id = Uuid::now_v7();
        let sandbox = orbit_domain::DockerSandbox::default();
        let args = docker_run_base_args(
            &sandbox,
            Some("orbit_workers"),
            "orbit-worker-x",
            id,
            "http://orbit-api:8080",
        );
        let pair = |flag: &str| args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone());
        assert_eq!(args[..2], ["run".to_string(), "-d".to_string()]);
        assert_eq!(pair("--network").as_deref(), Some("orbit_workers"));
        assert_eq!(pair("--cap-drop").as_deref(), Some("ALL"));
        assert_eq!(pair("--security-opt").as_deref(), Some("no-new-privileges"));
        assert!(pair("--pids-limit").is_some());
        assert_eq!(pair("--user").as_deref(), Some("10001:10001"));
        assert_eq!(pair("--label"), Some(format!("orbit.launch-id={id}")));
        // The API is reachable without the host mapping, so it is not added.
        assert!(pair("--add-host").is_none());
        let local = docker_run_base_args(
            &sandbox,
            None,
            "orbit-worker-x",
            id,
            &rewrite_api("http://localhost:8080"),
        );
        assert!(!local.iter().any(|arg| arg == "--network"));
        assert!(local
            .windows(2)
            .any(|w| w == ["--add-host", "host.docker.internal:host-gateway"]));
    }

    #[tokio::test]
    async fn kubectl_capacity_is_shared_by_launches_and_polls() {
        let state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        let poller = state.clone();
        let (first, _) = state.kubectl_command().await;
        let (_second, _) = state.kubectl_command().await;
        let poll = kubernetes_launch_label(&poller, "job", "example");
        tokio::pin!(poll);
        tokio::select! {
            biased;
            _ = &mut poll => panic!("a poll bypassed the launcher capacity"),
            _ = std::future::ready(()) => {}
        }
        drop(first);
        // Missing executable exercises the spawn error path and returns its slot.
        assert!(poll.await.is_none());
        assert_eq!(state.kubectl_slots.available_permits(), 1);
    }

    /// Write an executable script without this process ever holding it open for writing.
    ///
    /// A file this process has open for writing is inherited by every child another test
    /// forks until that child execs, and exec of the file fails with ETXTBSY ("Text file
    /// busy") meanwhile. A short-lived `sh` writes the script instead: forks here never see
    /// that descriptor, and it is closed once `sh` has exited.
    #[cfg(unix)]
    fn write_executable(path: &std::path::Path, contents: &str) {
        use std::io::Write;
        let mut writer = std::process::Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(contents.as_bytes())
            .unwrap();
        assert!(
            writer.wait().unwrap().success(),
            "writing {}",
            path.display()
        );
    }

    /// A `kubectl` that records every manifest piped to `create` and succeeds otherwise.
    #[cfg(unix)]
    fn stub_kubectl() -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("orbit-launcher-test-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("manifests.jsonl");
        let script = dir.join("kubectl");
        write_executable(
            &script,
            &format!(
                "#!/bin/sh\nif [ \"$3\" = delete ]; then echo \"$*\" >> \"$0.deletes\"; exit 0; fi\nfor a in \"$@\"; do [ \"$a\" = create ] && {{ cat >> '{}'; echo >> '{}'; exit 0; }}; [ \"$a\" = get ] && {{ echo uid-1; exit 0; }}; done\nexit 0\n",
                log.display(),
                log.display()
            ),
        );
        (script, log)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_waits_for_the_runtime_before_reporting_success() {
        let (script, _) = stub_kubectl();
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.kubectl = script.display().to_string();
        state.docker = script.display().to_string();
        let id = Uuid::now_v7();
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer t".parse().unwrap(),
        );
        let request = |target: &str| {
            drain(
                State(state.clone()),
                headers.clone(),
                Path(id),
                Query(DriverQuery {
                    target: Some(target.to_owned()),
                }),
            )
        };
        assert!(request("kubernetes").await.is_err(), "foreign label");
        write_executable(
            &script,
            &format!(
                r#"#!/bin/sh
if [ "$3" = delete ]; then echo "$*" >> "$0.deletes"; exit 0; fi
if [ -e "$0.deletes" ]; then echo 'Error from server (NotFound): not found' >&2; exit 1; fi
echo '{id}'
"#
            ),
        );
        assert!(request("kubernetes").await.is_ok());
        let calls = std::fs::read_to_string(script.with_extension("deletes")).unwrap();
        assert!(calls.contains("delete deployment"));
        let calls: Vec<&str> = calls.lines().collect();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[0].ends_with("--cascade=foreground --wait=false"));
        assert!(calls[1].contains(&format!("delete secret {}-env", pod_name(id))));
        write_executable(
            &script,
            &format!(
                r#"#!/bin/sh
echo "$*" >> "$0.calls"
echo '{id}'
"#
            ),
        );
        assert!(request("docker").await.is_ok());
        let calls = std::fs::read_to_string(script.with_extension("calls")).unwrap();
        let name = pod_name(id);
        assert!(calls.ends_with(&format!("stop -t 30 {name}\nrm {name}\n")));
        write_executable(&script, "#!/bin/sh\nexit 1\n");
        assert!(request("docker").await.is_err());
        assert!(request("kubernetes").await.is_err());
        std::fs::remove_dir_all(script.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn status_resolves_legacy_names_in_one_label_query() {
        let (kubectl, _) = stub_kubectl();
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.kubectl = kubectl.display().to_string();
        let id = Uuid::now_v7();
        let legacy = legacy_pod_name(id);
        let list = json!({"items":[{"kind":"Job","metadata":{"name":legacy,"labels":{"orbit.launch-id":id}}}]});
        write_executable(
            &kubectl,
            &format!("#!/bin/sh\necho \"$*\" >> \"$0.calls\"\necho '{list}'\n"),
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            format!("Bearer {}", state.token).parse().unwrap(),
        );
        let Json(result) = status(
            State(state),
            headers,
            Path(id),
            Query(DriverQuery {
                target: Some("kubernetes".into()),
            }),
        )
        .await
        .unwrap();
        let calls = std::fs::read_to_string(kubectl.with_extension("calls")).unwrap();
        std::fs::remove_dir_all(kubectl.parent().unwrap()).unwrap();
        assert_eq!(calls.lines().count(), 1);
        assert!(calls.contains(&format!(
            "get deployments,jobs,pods -l orbit.launch-id={id}"
        )));
        assert_eq!(result.runtime_id, Some(legacy));
    }

    /// Status from a `kubectl` that may not list, with the given shell `case` arms
    /// answering `get <kind> <name>`. Returns the status and the calls made.
    #[cfg(unix)]
    async fn status_without_list(arms: &str) -> (LaunchStatus, String) {
        let (kubectl, _) = stub_kubectl();
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.kubectl = kubectl.display().to_string();
        write_executable(
            &kubectl,
            &format!(
                "#!/bin/sh\necho \"$*\" >> \"$0.calls\"\n\
                 fail() {{ echo \"Error from server ($1): $2\" >&2; exit 1; }}\n\
                 case \"$4\" in\n\
                 deployments,jobs,pods) fail Forbidden 'cannot list resource' ;;\n\
                 {arms}\nesac\n"
            ),
        );
        let result = kubernetes_status(&state, Uuid::now_v7()).await;
        let calls = std::fs::read_to_string(kubectl.with_extension("calls")).unwrap();
        std::fs::remove_dir_all(kubectl.parent().unwrap()).unwrap();
        assert_eq!(state.kubectl_slots.available_permits(), MAX_KUBECTL);
        (result, calls)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn status_without_list_permission_reads_the_deployment_by_name() {
        let deployment = json!({"kind": "Deployment", "status": {"readyReplicas": 1}});
        let (result, calls) =
            status_without_list(&format!("deployment) echo '{deployment}' ;;")).await;
        assert_eq!(result.status, "running");
        assert_eq!(result.error, None);
        let name = result.runtime_id.unwrap();
        assert_eq!(calls.lines().count(), 2, "{calls}");
        assert!(
            calls.contains(&format!("get deployment {name} -o json")),
            "{calls}"
        );
    }

    /// `stopped` ends the launch, so it needs both kinds to be readable and absent.
    #[cfg(unix)]
    #[tokio::test]
    async fn status_without_list_permission_is_stopped_only_when_surely_gone() {
        let gone = "fail NotFound 'not found' ;;";
        let (result, _) = status_without_list(&format!("deployment|job) {gone}")).await;
        assert_eq!((result.status.as_str(), result.error), ("stopped", None));

        let (result, _) = status_without_list(&format!(
            "deployment) {gone}\njob) fail Forbidden 'cannot get jobs' ;;"
        ))
        .await;
        assert_eq!(result.status, "starting");
        assert!(result.error.unwrap().contains("cannot get jobs"));

        let job = json!({"kind": "Job", "status": {"conditions": [{"type": "Complete", "status": "True"}]}});
        let (result, _) =
            status_without_list(&format!("deployment) {gone}\njob) echo '{job}' ;;")).await;
        assert_eq!(result.status, "stopped");
    }

    /// An API error other than a denied list keeps its single query and stays live.
    #[cfg(unix)]
    #[tokio::test]
    async fn status_does_not_fall_back_on_other_errors() {
        let (kubectl, _) = stub_kubectl();
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.kubectl = kubectl.display().to_string();
        write_executable(
            &kubectl,
            "#!/bin/sh\necho \"$*\" >> \"$0.calls\"\necho 'Unable to connect to the server' >&2\nexit 1\n",
        );
        let result = kubernetes_status(&state, Uuid::now_v7()).await;
        let calls = std::fs::read_to_string(kubectl.with_extension("calls")).unwrap();
        std::fs::remove_dir_all(kubectl.parent().unwrap()).unwrap();
        assert_eq!(result.status, "starting");
        assert_eq!(calls.lines().count(), 1, "{calls}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn kubernetes_launch_with_tools_adds_the_init_container_and_path() {
        let (kubectl, log) = stub_kubectl();
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.kubectl = kubectl.display().to_string();
        state.tool_policy = orbit_contracts::WorkerToolPolicy::parse("all");
        let mut req = request(json!({}), Some(Uuid::now_v7()));
        req.tools = vec!["kubectl".into(), "yq".into()];
        launch_kubernetes(&state, &req).await.unwrap();

        // Each launch has an id of its own, so there is nothing to delete before it.
        assert!(!kubectl.with_extension("deletes").exists());
        let manifests: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let job = manifests
            .iter()
            .find(|m| m["kind"] == "Job")
            .expect("a Job");
        let spec = &job["spec"]["template"]["spec"];
        let init = &spec["initContainers"][0];
        assert_eq!(init["image"], "registry/orbit-worker-tools:1");
        assert_eq!(init["args"], json!(["/opt/orbit/bin", "kubectl", "yq"]));
        assert!(spec["volumes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == "orbit-tools" && v.get("emptyDir").is_some()));
        let worker = &spec["containers"][0];
        assert!(worker["volumeMounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["mountPath"] == "/opt/orbit/bin" && m["readOnly"] == true));
        let command = worker["command"].as_array().unwrap();
        assert_eq!(command[0], "/bin/sh");
        assert!(command[2]
            .as_str()
            .unwrap()
            .starts_with("export PATH=\"/opt/orbit/bin:$PATH\"; exec /usr/local/bin/orbit-worker"));
        // No tools, no init container.
        let _ = std::fs::remove_file(&log);
        req.tools.clear();
        launch_kubernetes(&state, &req).await.unwrap();
        let plain: Value = serde_json::from_str(
            std::fs::read_to_string(&log)
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        assert!(plain["spec"]["template"]["spec"]
            .get("initContainers")
            .is_none());
        let _ = std::fs::remove_dir_all(kubectl.parent().unwrap());
    }

    /// #706: images pinned by digest reach the Job as given, worker and tools alike, and
    /// no other image is added.
    #[cfg(unix)]
    #[tokio::test]
    async fn kubernetes_launch_keeps_images_pinned_by_digest() {
        let digest = format!("sha256:{}", "d".repeat(64));
        let (kubectl, log) = stub_kubectl();
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.kubectl = kubectl.display().to_string();
        state.tool_policy = orbit_contracts::WorkerToolPolicy::parse("all");
        let tools = format!("registry.site.example/orbit/orbit-worker-tools:0.41.1@{digest}");
        state.tools_image = Some(tools.clone());
        let mut req = request(json!({}), Some(Uuid::now_v7()));
        req.image = "registry.site.example/orbit/orbit-worker-pi".into();
        req.image_tag = format!("0.41.1@{digest}");
        req.tools = vec!["yq".into()];
        launch_kubernetes(&state, &req).await.unwrap();
        let job: Value = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|m| m["kind"] == "Job")
            .expect("a Job");
        let spec = &job["spec"]["template"]["spec"];
        let images: Vec<&str> = spec["initContainers"]
            .as_array()
            .unwrap()
            .iter()
            .chain(spec["containers"].as_array().unwrap())
            .map(|c| c["image"].as_str().unwrap())
            .collect();
        assert_eq!(
            images,
            [
                tools.as_str(),
                &format!("registry.site.example/orbit/orbit-worker-pi:0.41.1@{digest}")
            ]
        );
        let _ = std::fs::remove_dir_all(kubectl.parent().unwrap());
    }

    #[tokio::test]
    async fn kubernetes_launch_refuses_a_secret_outside_the_allowlist() {
        let state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        for name in ["orbit-orbit", "orbit", "postgres-credentials", "Bad_Name"] {
            let mut req = request(json!({}), None);
            req.harness_kind = "pi".into();
            req.auth_secret_name = Some(name.into());
            let error = launch_kubernetes(&state, &req).await.unwrap_err();
            assert!(
                error.to_string().contains("authSecretName refused"),
                "{name}: {error}"
            );
        }
    }

    #[tokio::test]
    async fn kubernetes_launch_passes_the_check_for_allowed_and_absent_names() {
        let state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        for name in [Some("orbit-pi-auth"), Some("orbit-opencode-auth"), None] {
            let mut req = request(json!({}), None);
            req.auth_secret_name = name.map(str::to_string);
            // Allowed: it gets past the check and only then fails on the missing kubectl.
            let error = launch_kubernetes(&state, &req).await.unwrap_err();
            assert!(
                !error.to_string().contains("authSecretName refused"),
                "{error}"
            );
        }
    }

    /// A stand-in for the Docker CLI: it notes each call in `docker.calls` and answers
    /// with the given `case "$1"` arms.
    #[cfg(unix)]
    fn stub_docker(arms: &str) -> (AppState, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("orbit-launcher-test-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let docker = dir.join("docker");
        write_executable(
            &docker,
            &format!("#!/bin/sh\necho \"$*\" >> \"$0.calls\"\ncase \"$1\" in\n{arms}\nesac\n"),
        );
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.docker = docker.display().to_string();
        (state, dir)
    }

    fn bearer() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer t".parse().unwrap(),
        );
        headers
    }

    fn on(target: &str) -> Query<DriverQuery> {
        Query(DriverQuery {
            target: Some(target.into()),
        })
    }

    /// A runtime that cannot be asked says nothing about the worker, so the launch stays
    /// live; it ends only when the runtime says that the workload does not exist.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unreadable_runtime_never_ends_a_launch() {
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.docker = "/nonexistent/docker".into();
        let docker = |state: AppState| async move {
            let Json(status) = status(State(state), bearer(), Path(Uuid::now_v7()), on("docker"))
                .await
                .unwrap();
            status
        };
        for status in [
            kubernetes_status(&state, Uuid::now_v7()).await,
            docker(state.clone()).await,
        ] {
            assert_eq!(status.status, "starting", "{:?}", status.error);
            assert!(status.error.unwrap().starts_with("could not read"));
        }

        let (state, dir) =
            stub_docker("*) echo 'Cannot connect to the Docker daemon' >&2; exit 1 ;;");
        let status = docker(state).await;
        assert_eq!(status.status, "starting");
        assert!(status.error.unwrap().contains("Cannot connect"));
        std::fs::remove_dir_all(dir).unwrap();

        for gone in ["Error: No such object: x", "error: no such object: x"] {
            let (state, dir) = stub_docker(&format!("*) echo '{gone}' >&2; exit 1 ;;"));
            let status = docker(state).await;
            assert_eq!((status.status.as_str(), status.error), ("stopped", None));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The state is read with one call; the legacy short name is looked for only when the
    /// container does not exist.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_docker_status_reads_the_container_once() {
        let id = Uuid::now_v7();
        let answer = "echo 'running|false|0||0|'";
        let legacy = legacy_pod_name(id);
        for (arms, calls, name) in [
            (format!("*) {answer} ;;"), 1, pod_name(id)),
            (
                format!(
                    "*) case \"$*\" in\n\
                     *launch-id*) echo '{id}' ;;\n\
                     *' {legacy}') {answer} ;;\n\
                     *) echo 'Error: No such object: x' >&2; exit 1 ;;\nesac ;;"
                ),
                3,
                legacy.clone(),
            ),
        ] {
            let (state, dir) = stub_docker(&arms);
            let Json(result) = status(State(state), bearer(), Path(id), on("docker"))
                .await
                .unwrap();
            assert_eq!(result.status, "running", "{:?}", result.error);
            assert_eq!(result.runtime_id, Some(name));
            let made = std::fs::read_to_string(dir.join("docker.calls")).unwrap();
            assert_eq!(made.lines().count(), calls, "{made}");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Two stops that wait for their pods leave the kubectl slots to the other calls.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_launch_gets_a_slot_while_two_stops_wait() {
        let (script, log) = stub_kubectl();
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.kubectl = script.display().to_string();
        let id = Uuid::now_v7();
        write_executable(
            &script,
            &format!(
                "#!/bin/sh\ncase \"$3 $*\" in\n\
                 delete*) echo \"$*\" >> \"$0.deletes\" ;;\n\
                 create*) cat >> '{log}'; echo >> '{log}' ;;\n\
                 get*uid*) echo uid-1 ;;\n\
                 *) echo '{id}' ;;\nesac\n",
                log = log.display()
            ),
        );
        let stop = || drain(State(state.clone()), bearer(), Path(id), on("kubernetes"));
        let stops = async { tokio::join!(stop(), stop()) };
        let launch = async {
            // Until both stops have asked for the deletion and wait for the pods.
            while std::fs::read_to_string(script.with_extension("deletes"))
                .map_or(0, |calls| calls.lines().count())
                < 2
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            let request = request(json!({}), None);
            launch_kubernetes(&state, &request).await.unwrap()
        };
        tokio::select! {
            _ = stops => panic!("the workload was still there"),
            launched = tokio::time::timeout(std::time::Duration::from_secs(15), launch) => {
                assert_eq!(launched.unwrap().status, "starting");
            }
        }
        std::fs::remove_dir_all(script.parent().unwrap()).unwrap();
    }

    /// Without an owner Kubernetes does not remove the Secret with the worker's credentials,
    /// so a stop does. It stays while the workload may still be there.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stop_removes_the_env_secret_after_the_workload() {
        let id = Uuid::now_v7();
        for (fails, removed) in [("none", true), ("deployment", false)] {
            let (kubectl, _) = stub_kubectl();
            write_executable(
                &kubectl,
                &format!(
                    "#!/bin/sh\n[ \"$3\" = delete ] || exit 0\n\
                     echo \"$4 $5\" >> \"$0.deletes\"\n[ \"$4\" != {fails} ]\n"
                ),
            );
            let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
            state.kubectl = kubectl.display().to_string();
            let stopped = stop(State(state), bearer(), Path(id), on("kubernetes")).await;
            assert_eq!(stopped.is_ok(), removed);
            let deletes = std::fs::read_to_string(kubectl.with_extension("deletes")).unwrap();
            let secret = format!("secret {}-env\n", pod_name(id));
            assert_eq!(deletes.ends_with(&secret), removed, "{deletes}");
            assert_eq!(deletes.contains("secret "), removed, "{deletes}");
            std::fs::remove_dir_all(kubectl.parent().unwrap()).unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_reports_a_workload_it_could_not_remove() {
        let stop_on = |state: AppState, target: &'static str| async move {
            stop(State(state), bearer(), Path(Uuid::now_v7()), on(target))
                .await
                .map(|Json(status)| status.status)
                .map_err(|(code, Json(body))| (code, body["error"].as_str().unwrap().to_owned()))
        };
        let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
        state.docker = "/nonexistent/docker".into();
        for target in ["kubernetes", "docker"] {
            let (code, _) = stop_on(state.clone(), target).await.unwrap_err();
            assert_eq!(code, StatusCode::BAD_GATEWAY, "{target}");
        }

        let (state, dir) =
            stub_docker("*) echo 'Cannot connect to the Docker daemon' >&2; exit 1 ;;");
        let (_, error) = stop_on(state, "docker").await.unwrap_err();
        assert!(error.contains("Cannot connect"), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
        // Already gone is what a stop asks for.
        let (state, dir) = stub_docker("*) echo 'Error: No such container: x' >&2; exit 1 ;;");
        assert_eq!(stop_on(state, "docker").await.unwrap(), "stopped");
        std::fs::remove_dir_all(dir).unwrap();

        let kubectl_answers = |arms: &str| {
            let (kubectl, _) = stub_kubectl();
            write_executable(
                &kubectl,
                &format!(
                    "#!/bin/sh\n\
                     fail() {{ echo \"Error from server ($1): $2\" >&2; exit 1; }}\n\
                     [ \"$3\" = delete ] || exit 0\n\
                     case \"$4\" in\n{arms}\nesac\n"
                ),
            );
            let mut state = state_with(orbit_domain::AuthSecretPolicy::default_policy());
            state.kubectl = kubectl.display().to_string();
            (state, kubectl.parent().unwrap().to_path_buf())
        };
        let (state, dir) = kubectl_answers("deployment) fail Timeout 'try again' ;;");
        let (code, error) = stop_on(state, "kubernetes").await.unwrap_err();
        assert_eq!(code, StatusCode::BAD_GATEWAY);
        assert!(error.contains("try again"), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
        // A namespace that grants Deployments only: nothing else was started there.
        let (state, dir) = kubectl_answers("job|pod) fail Forbidden 'cannot delete' ;;");
        assert_eq!(stop_on(state, "kubernetes").await.unwrap(), "stopped");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The worker logs to stderr, and `docker logs` keeps the two streams apart.
    #[cfg(unix)]
    #[tokio::test]
    async fn docker_logs_include_what_the_worker_wrote_to_stderr() {
        let (state, dir) = stub_docker("logs) echo out; echo 'could not start' >&2 ;;");
        let Json(answer) = logs(State(state), bearer(), Path(Uuid::now_v7()), on("docker"))
            .await
            .unwrap();
        assert_eq!(answer.logs, "out\ncould not start\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The API gives up on a launch after 20 seconds. A large image must still arrive for
    /// the next launch, and no container may start for the one that was given up.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_abandoned_docker_launch_finishes_the_pull_and_starts_nothing() {
        let (state, dir) = stub_docker(
            "image) [ -e \"$0.pulled\" ] ;;\n\
             pull) sleep 1; touch \"$0.pulled\" ;;\n\
             run) [ -e \"$0.pulled\" ] || sleep 1; touch \"$0.started\" ;;",
        );
        let docker = dir.join("docker");
        let request = request(json!({}), None);
        let given_up = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            launch_docker(&state, &request),
        )
        .await;
        assert!(given_up.is_err());
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert!(docker.with_extension("pulled").exists());
        assert!(!docker.with_extension("started").exists());

        let launched = launch_docker(&state, &request).await.unwrap();
        assert_eq!(launched.status, "running");
        let calls = std::fs::read_to_string(docker.with_extension("calls")).unwrap();
        assert_eq!(calls.matches("\npull ").count(), 1, "{calls}");
        let run = calls.lines().find(|line| line.starts_with("run ")).unwrap();
        assert!(run.contains(" --pull=never "), "{run}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The retention counts from the end of a container, so a long run keeps its logs and
    /// its out-of-memory flag as long as a short one.
    #[cfg(unix)]
    #[tokio::test]
    async fn only_containers_that_ended_before_the_retention_are_removed() {
        let ago = |minutes| (Utc::now() - chrono::Duration::minutes(minutes)).to_rfc3339();
        let (state, dir) = stub_docker(&format!(
            "ps) printf 'recent\\nold\\nodd\\n' ;;\n\
             inspect) printf 'recent {}\\nold {}\\nodd unknown\\n' ;;",
            ago(5),
            ago(90),
        ));
        remove_expired_containers(&state, chrono::Duration::hours(1)).await;
        let calls = std::fs::read_to_string(dir.join("docker.calls")).unwrap();
        assert!(!calls.contains("prune"), "{calls}");
        let removed: Vec<&str> = calls.lines().filter(|l| l.starts_with("rm ")).collect();
        assert_eq!(removed, ["rm old"], "{calls}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_docker_retention_is_a_duration() {
        for (value, seconds) in [("1h", 3600), ("90m", 5400), ("1h30m", 5400), ("0s", 0)] {
            assert_eq!(
                parse_duration(value).map(|d| d.num_seconds()),
                Some(seconds),
                "{value}"
            );
        }
        for value in ["1", "h", "1d", "-1h", "1.5h", "99999999999999999999h"] {
            assert_eq!(parse_duration(value), None, "{value}");
        }
    }
}
