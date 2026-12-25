mod body;
mod broker;
mod checks;
mod claude_hook;
mod client;
mod connectors;
#[cfg(test)]
mod demo_e2e;
mod deployment;
mod dispatch;
mod git;
mod github;
mod gitlab;
mod harness_files;
mod instances;
mod intake;
mod isolation;
mod issue_lookup;
mod liveness;
mod mcp_broker;
mod mock_notes;
mod prompt;
mod retry;
mod runner;
mod s3;
mod skills;
mod subagents;
#[cfg(test)]
mod test_api;
mod tools;
mod x;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use orbit_harness::HarnessRegistry;
use tokio::sync::Semaphore;

use crate::client::WorkerClient;

#[derive(Clone)]
pub struct WorkerConfig {
    pub worker_id: String,
    pub api_url: String,
    pub worker_token: String,
    pub poll_interval: Duration,
    pub concurrency: usize,
    pub workspace_root: String,
    /// Harness kinds this worker may claim. Enables separate harness images/workers.
    pub harnesses: Vec<String>,
    pub heartbeat_interval: Duration,
    pub execution_driver: String,
    pub target: String,
}

/// `Debug` never prints the worker token (AGENTS.md rule 4, #451).
impl std::fmt::Debug for WorkerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerConfig")
            .field("worker_id", &self.worker_id)
            .field("api_url", &self.api_url)
            .field("worker_token", &"[redacted]")
            .field("poll_interval", &self.poll_interval)
            .field("concurrency", &self.concurrency)
            .field("workspace_root", &self.workspace_root)
            .field("harnesses", &self.harnesses)
            .field("heartbeat_interval", &self.heartbeat_interval)
            .field("execution_driver", &self.execution_driver)
            .field("target", &self.target)
            .finish()
    }
}

impl WorkerConfig {
    fn from_env() -> anyhow::Result<Self> {
        let worker_id = std::env::var("ORBIT_WORKER_ID").unwrap_or_else(|_| {
            format!(
                "worker-{}",
                std::env::var("HOSTNAME").unwrap_or_else(|_| uuid::Uuid::now_v7().to_string())
            )
        });
        Ok(Self {
            worker_id,
            api_url: std::env::var("ORBIT_API_URL")
                .unwrap_or_else(|_| "http://localhost:8080".into()),
            worker_token: std::env::var("ORBIT_WORKER_TOKEN")
                .context("ORBIT_WORKER_TOKEN is required (generate it from a worker setup)")?,
            poll_interval: Duration::from_millis(
                std::env::var("ORBIT_WORKER_POLL_MS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1000),
            ),
            concurrency: std::env::var("ORBIT_WORKER_CONCURRENCY")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(4)
                .max(1),
            workspace_root: std::env::var("ORBIT_WORKSPACE_ROOT")
                .unwrap_or_else(|_| "/tmp/orbit-workspaces".into()),
            harnesses: std::env::var("ORBIT_WORKER_HARNESSES")
                // The default leaves out claude_code, whose CLI only the worker-claude
                // image ships, and the planned generic harness: a worker that claimed a
                // harness it cannot run could only fail those runs (#452).
                .unwrap_or_else(|_| "mock,opencode,pi".into())
                .split(',')
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .collect(),
            heartbeat_interval: Duration::from_secs(
                std::env::var("ORBIT_WORKER_HEARTBEAT_SECONDS")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(10)
                    .max(2),
            ),
            execution_driver: std::env::var("ORBIT_EXECUTION_DRIVER")
                .unwrap_or_else(|_| "process".into()),
            target: std::env::var("ORBIT_WORKER_TARGET").unwrap_or_else(|_| "local".into()),
        })
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Subcommand dispatch: `orbit-worker mcp-broker` runs the MCP stdio bridge
    // so a single binary can be shipped in custom worker images. It runs before
    // `.env` is loaded: the bridge's working directory is the agent workspace, and a
    // repository's `.env` must not set the proxy, CA or broker URL for a client that
    // carries the broker token (#325).
    match std::env::args().nth(1).as_deref() {
        Some("mcp-broker") => return mcp_broker::run().await,
        Some("claude-hook") => return claude_hook::run().await,
        _ => {}
    }

    let env_file = dotenvy::dotenv();

    orbit_api::telemetry::init("orbit-worker");
    // Without the error itself: it quotes the line, which can hold a secret.
    if env_file.is_err_and(|error| !error.not_found()) {
        tracing::warn!("the .env file could not be read, or not to its end: the settings from the first line with an error on are missing");
    }

    let config = WorkerConfig::from_env().context("invalid worker configuration")?;
    let client = WorkerClient::new(&config.api_url, &config.worker_token)
        .context("invalid worker API configuration")?;

    if std::env::args().nth(1).as_deref() == Some("observe-deployment") {
        return deployment::run(client, config.worker_id).await;
    }
    // Worker-profile connection mappings are resolved per execution (with retry) so a
    // rotated value is picked up and an API outage never yields a silently empty env.
    let registry = Arc::new(HarnessRegistry::builtin());

    // The API may still be migrating/seeding while a worker starts. Retry session
    // discovery instead of crash-looping the container.
    let mut session = None;
    for attempt in 1..=45 {
        match client.session().await {
            Ok(found) => {
                session = Some(found);
                break;
            }
            Err(error) => {
                tracing::warn!(%error, attempt, "waiting for orbit-api worker session");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
    let session = session.context(
        "could not establish a worker session after 90s; check ORBIT_API_URL and ORBIT_WORKER_TOKEN",
    )?;

    let mut harnesses = session.harnesses.clone();
    if harnesses.is_empty() {
        harnesses = config.harnesses.clone();
    }
    let target = session
        .target
        .clone()
        .unwrap_or_else(|| config.target.clone());
    let execution_driver = session
        .execution_driver
        .clone()
        .unwrap_or_else(|| config.execution_driver.clone());

    let boot_id = uuid::Uuid::now_v7();
    let boot_started_at = chrono::Utc::now();

    let single_execution = std::env::var("ORBIT_SINGLE_EXECUTION_ID").is_ok();

    // Held until the process ends. Before the first claim, so nothing of this worker is there.
    let workspace_root = std::path::Path::new(&config.workspace_root);
    let _workspaces = runner::hold_workspace_root(workspace_root, !single_execution)
        .await
        .inspect_err(|error| {
            tracing::warn!(%error, "could not lock the workspace directory; not cleaning it")
        });

    // Long-running instances live in this process, so only a long-lived worker that runs
    // harnesses itself can host them: not a single-execution container, and not a worker
    // that hands each execution to a container.
    let instances = match instances::InstanceSettings::from_env() {
        Some(_) if single_execution || execution_driver != "process" => {
            tracing::warn!(
                driver = %execution_driver,
                single_execution,
                "ORBIT_WORKER_INSTANCES is set but this worker cannot host instances; ignoring it"
            );
            None
        }
        Some(settings) => {
            tracing::info!(?settings, "hosting long-running harness instances");
            Some(instances::InstanceSupervisor::with_leases(
                settings,
                std::path::Path::new(&config.workspace_root),
                Arc::new(client::ClientLeases {
                    client: client.clone(),
                    worker_id: config.worker_id.clone(),
                }),
            ))
        }
        None => None,
    };

    // The tools on PATH do not change while the process runs; every heartbeat reports them.
    tools::detect_and_remember().await;
    // Nor do the places a harness could find a code-host credential (#703).
    isolation::inspect_and_remember(instances.is_some());

    let state = runner::WorkerState {
        worker_id: config.worker_id.clone(),
        boot_id,
        boot_started_at,
        client: client.clone(),
        registry: registry.clone(),
        workspace_root: std::path::PathBuf::from(&config.workspace_root),
        harnesses,
        // A worker started for one execution takes no other.
        concurrency: if std::env::var_os("ORBIT_SINGLE_EXECUTION_ID").is_some() {
            1
        } else {
            config.concurrency
        },
        execution_driver,
        target,
        profile_agent_ids: session.agent_ids.clone(),
        allow_web_search: session.allow_web_search,
        allow_web_fetch: session.allow_web_fetch,
        native_tool_permissions: session.native_tool_permissions,
        active: Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
        shutdown: tokio_util::sync::CancellationToken::new(),
        retry: retry::RetryPolicy::lifecycle(),
        instances,
    };

    tracing::info!(
        worker_id = %config.worker_id,
        concurrency = config.concurrency,
        harnesses = ?state.harnesses,
        profile = ?session.profile_name,
        "ORBIT worker started"
    );

    // Per-execution container mode: run exactly the assigned execution and exit.
    if let Ok(execution_id) = std::env::var("ORBIT_SINGLE_EXECUTION_ID") {
        let execution_id = uuid::Uuid::parse_str(&execution_id)
            .context("ORBIT_SINGLE_EXECUTION_ID must be a UUID")?;
        tracing::info!(%execution_id, worker_id = %state.worker_id, "single-execution worker starting");
        // Report in before the run starts, then keep the heartbeat fresh for the whole run:
        // the API fails executions whose worker has been silent for 90 seconds (#298).
        liveness::beat(&state).await;
        let heartbeat = liveness::spawn_at(
            state.clone(),
            config.heartbeat_interval,
            tokio::time::Instant::now() + config.heartbeat_interval,
        );
        // This process is PID 1 in its container, which ignores an unhandled SIGTERM:
        // handle it like the long-running path (cancel, let the adapter stop, report).
        let result = runner::run_single_until(
            state.clone(),
            execution_id,
            shutdown_signal(),
            shutdown_grace(),
        )
        .await;
        heartbeat.abort();
        let _ = state.client.offline(&state.worker_id).await;
        result?;
        tracing::info!(%execution_id, "single-execution worker finished");
        return Ok(());
    }

    let semaphore = Arc::new(Semaphore::new(config.concurrency));
    let heartbeat = liveness::spawn(state.clone(), config.heartbeat_interval);
    if let Some(instances) = &state.instances {
        instances.spawn_reaper(state.shutdown.clone());
    }

    // Stop taking work independently of the cancellation tree for active runs.
    let draining = tokio_util::sync::CancellationToken::new();
    let poll = async {
        while !draining.is_cancelled() {
            if let Err(err) =
                runner::claim_and_dispatch(&state, &semaphore, config.poll_interval, &draining)
                    .await
            {
                tracing::error!(error = %err, "dispatch loop error");
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    _ = draining.cancelled() => {}
                }
            }
        }
    };
    tokio::pin!(poll);
    tokio::select! {
        biased;
        _ = shutdown_signal() => {}
        _ = &mut poll => unreachable!("only the signal handler stops polling"),
    }
    draining.cancel();
    let seconds = std::env::var("ORBIT_WORKER_DRAIN_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(8);
    tracing::info!(seconds, "stopped claims, draining active executions");
    let drain = async {
        // Settle a claim already sent before inspecting the active set.
        poll.await;
        while !runner::active_ids(&state).is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    if tokio::time::timeout(Duration::from_secs(seconds.into()), drain)
        .await
        .is_err()
    {
        tracing::warn!("drain expired, interrupting outstanding work");
    }
    let grace = shutdown_grace();
    let budget = grace.saturating_add(Duration::from_secs(2));
    if tokio::time::timeout(budget, runner::shutdown(&state, grace))
        .await
        .is_err()
    {
        tracing::warn!("final reporting timed out, outstanding work requires reconciliation");
    }
    heartbeat.abort();
    let _ = heartbeat.await;
    if !matches!(
        tokio::time::timeout(
            Duration::from_secs(2),
            state.client.offline(&state.worker_id)
        )
        .await,
        Ok(Ok(_))
    ) {
        tracing::warn!("failed to remove worker heartbeat");
    }
    tracing::info!("ORBIT worker stopped");
    Ok(())
}

fn shutdown_grace() -> Duration {
    Duration::from_secs(
        std::env::var("ORBIT_WORKER_SHUTDOWN_GRACE_SECONDS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(15),
    )
}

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
}

#[cfg(test)]
mod config_redaction_tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_the_worker_token() {
        let config = WorkerConfig {
            worker_id: "worker-1".into(),
            api_url: "http://localhost:8080".into(),
            worker_token: "orbw_plaintext-token".into(),
            poll_interval: Duration::from_secs(1),
            concurrency: 1,
            workspace_root: "/tmp/w".into(),
            harnesses: vec!["mock".into()],
            heartbeat_interval: Duration::from_secs(10),
            execution_driver: "process".into(),
            target: "local".into(),
        };
        let text = format!("{config:?}");
        assert!(!text.contains("orbw_plaintext-token"), "{text}");
        assert!(
            text.contains("worker-1") && text.contains("[redacted]"),
            "{text}"
        );
    }
}
