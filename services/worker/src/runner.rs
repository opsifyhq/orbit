use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use orbit_contracts::{
    ExecutionOutcome, ExecutionRequest, HarnessError, HarnessErrorKind, HarnessEvent,
    HarnessEventKind, InstructionsBlock, PromptInputKind, SessionRequest,
};
use orbit_domain::{
    AutonomyLevel, ExecutionEventKind, ExecutionStatus, HarnessKind, LogLevel, ResourceLimits,
};
use orbit_store::ExecutionRecord;
use tokio::sync::{mpsc, Semaphore};
use uuid::Uuid;

/// Shared worker state.
#[derive(Clone)]
pub struct WorkerState {
    /// Stable routing identifier for this worker (may repeat across restarts).
    pub worker_id: String,
    /// Per-process identity, used by the control plane to detect worker restarts.
    pub boot_id: Uuid,
    /// Start time of this process, paired with [`WorkerState::boot_id`] for liveness.
    pub boot_started_at: chrono::DateTime<chrono::Utc>,
    pub client: crate::client::WorkerClient,
    pub registry: Arc<orbit_harness::HarnessRegistry>,
    pub workspace_root: std::path::PathBuf,
    /// Harness kinds this worker is allowed to claim.
    pub harnesses: Vec<String>,
    /// How many runs it takes at once.
    pub concurrency: usize,
    /// `process` or `docker` (per-execution container).
    pub execution_driver: String,
    /// Worker target class (`local`, `docker`, `kubernetes`).
    pub target: String,
    /// Agents this worker is scoped to (empty = all).
    pub profile_agent_ids: Vec<Uuid>,
    pub allow_web_search: bool,
    pub allow_web_fetch: bool,
    pub native_tool_permissions: serde_json::Value,
    /// Executions this worker currently owns (claimed and not yet reported terminal),
    /// each with its cancellation token. Entries are removed by [`ActiveGuard`].
    pub active: ActiveMap,
    /// Cancelled when the worker is shutting down. Every execution token is a child of
    /// it, so cancelling it interrupts all in-flight runs.
    pub shutdown: tokio_util::sync::CancellationToken,
    /// Backoff for the calls that move an execution's lifecycle.
    pub retry: crate::retry::RetryPolicy,
    /// Long-running harness instances, when this worker hosts them (#88).
    pub instances: Option<Arc<crate::instances::InstanceSupervisor>>,
}

pub type ActiveMap =
    Arc<std::sync::Mutex<std::collections::BTreeMap<Uuid, tokio_util::sync::CancellationToken>>>;

/// Removes an execution from [`WorkerState::active`] when dropped, on every exit path
/// including error returns and panics.
pub struct ActiveGuard {
    active: ActiveMap,
    id: Uuid,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.id);
    }
}

/// Register a claimed execution as active. Do this before spawning its task so a
/// shutdown that begins right after the claim still sees (and reports) it.
pub fn track(state: &WorkerState, id: Uuid) -> (ActiveGuard, tokio_util::sync::CancellationToken) {
    let cancel = state.shutdown.child_token();
    state
        .active
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id, cancel.clone());
    (
        ActiveGuard {
            active: state.active.clone(),
            id,
        },
        cancel,
    )
}

pub(crate) fn active_ids(state: &WorkerState) -> Vec<Uuid> {
    state
        .active
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .keys()
        .copied()
        .collect()
}

/// Poll the durable queue and dispatch executions, respecting a concurrency limit.
///
/// Once shutdown starts no new claim is issued, but a claim request already in flight is
/// never dropped: it completes and its execution is reported as failed ("worker
/// shutdown") instead of waiting for the unstarted-execution reaper.
pub async fn claim_and_dispatch(
    state: &WorkerState,
    semaphore: &Arc<Semaphore>,
    poll_interval: Duration,
    draining: &tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
    let mut dispatched = 0usize;
    let tools = crate::tools::reported_slugs();
    loop {
        if draining.is_cancelled() {
            return Ok(());
        }
        let permit = match semaphore.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => break,
        };
        let claimed = match state
            .client
            .claim(&crate::client::ClaimRequest {
                worker_id: &state.worker_id,
                harnesses: &state.harnesses,
                target: &state.target,
                agent_ids: &state.profile_agent_ids,
                version: Some(env!("CARGO_PKG_VERSION")),
                connectors: orbit_contracts::BROKER_CONNECTORS,
                tools: &tools,
                guarantees: &crate::isolation::remembered().declaration,
                boot_id: state.boot_id,
                boot_started_at: state.boot_started_at,
            })
            .await
        {
            Ok(Some(execution)) => execution,
            Ok(None) => break,
            Err(err) => {
                drop(permit);
                return Err(err);
            }
        };
        dispatched += 1;
        let state = state.clone();
        let execution_id = claimed.execution.id;
        let (guard, cancel) = track(&state, execution_id);
        tokio::spawn(async move {
            let _permit = permit;
            let driver = state.execution_driver.clone();
            let task_state = state.clone();
            let result = supervise(&state, execution_id, guard, async move {
                if cancel.is_cancelled() {
                    // Claimed just as shutdown began: do not start it.
                    return report_unfinished(
                        &task_state,
                        execution_id,
                        SHUTDOWN_CODE,
                        SHUTDOWN_MESSAGE,
                    )
                    .await;
                }
                if driver == "docker" {
                    crate::dispatch::run(&task_state, &claimed, cancel).await
                } else {
                    run_execution(task_state, claimed, cancel).await
                }
            })
            .await;
            if let Err(err) = result {
                tracing::error!(error = %err, "execution runner failed");
            }
        });
    }

    if dispatched == 0 {
        tokio::select! {
            _ = tokio::time::sleep(poll_interval) => {}
            _ = draining.cancelled() => {}
        }
    }
    Ok(())
}

const SHUTDOWN_CODE: &str = "worker_shutdown";
const SHUTDOWN_MESSAGE: &str = "worker shutdown: the worker stopped before this execution finished";

/// Run an execution future so that it always reaches a terminal state.
///
/// The future runs in its own task: an `Err` or a panic is reported as `failed` with a
/// clear error, and `guard` (the `active` entry) is released when this returns. Returns
/// `Err` when the runner failed, after reporting it.
pub async fn supervise<F>(
    state: &WorkerState,
    execution_id: Uuid,
    guard: ActiveGuard,
    fut: F,
) -> anyhow::Result<()>
where
    F: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let _guard = guard;
    let failure = match tokio::spawn(fut).await {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(error)) => format!("execution runner failed: {error:#}"),
        Err(join) if join.is_panic() => {
            let payload = join.into_panic();
            let detail = payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            format!("execution runner panicked: {detail}")
        }
        Err(join) => format!("execution runner task was aborted: {join}"),
    };
    // A run that panicked did not get to its own clean-up.
    let workspace = state.workspace_root.join(execution_id.to_string());
    if let Err(error) = cleanup_execution_workspace(&workspace).await {
        tracing::error!(%error, %execution_id, "could not clean execution workspace");
    }
    // A no-op when the runner already reported a terminal state before failing.
    if let Err(error) =
        report_unfinished(state, execution_id, "worker_runner_failed", &failure).await
    {
        tracing::error!(%execution_id, %error, "could not report failed execution; control-plane reaper will end it");
    }
    Err(anyhow::anyhow!(failure))
}

/// Report an execution as `failed` unless it already reached a terminal state. Only
/// records an error event when this call actually ended it.
async fn report_unfinished(
    state: &WorkerState,
    execution_id: Uuid,
    code: &str,
    message: &str,
) -> anyhow::Result<()> {
    let error = serde_json::json!({ "code": code, "message": message, "retryable": true });
    let updated = complete_with_retry(
        state,
        execution_id,
        &crate::client::CompleteRequest {
            status: ExecutionStatus::Failed.as_str(),
            output: None,
            error: Some(error.clone()),
            usage: None,
            session_ref: None,
        },
    )
    .await?;
    if updated {
        let event = crate::client::EventRequest {
            kind: ExecutionEventKind::Error.as_str(),
            level: LogLevel::Error.as_str(),
            message,
            data: serde_json::json!({ "error": error }),
        };
        if let Err(error) = post_event(state, execution_id, &event).await {
            tracing::warn!(%execution_id, %error, "failed to persist failure event");
        }
    }
    Ok(())
}

async fn complete_with_retry(
    state: &WorkerState,
    execution_id: Uuid,
    request: &crate::client::CompleteRequest<'_>,
) -> anyhow::Result<bool> {
    let policy = state.retry;
    policy
        .run_held("complete", || state.client.complete(execution_id, request))
        .await
}

/// Graceful shutdown: interrupt in-flight executions, wait up to `grace` for them to
/// report, then report anything still active as failed ("worker shutdown").
pub async fn shutdown(state: &WorkerState, grace: Duration) {
    state.shutdown.cancel();
    let deadline = tokio::time::Instant::now() + grace;
    while !active_ids(state).is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let remaining = active_ids(state);
    if !remaining.is_empty() {
        tracing::warn!(
            count = remaining.len(),
            "executions still active after shutdown grace; reporting them failed"
        );
    }
    let report = async {
        for execution_id in remaining {
            if let Err(error) =
                report_unfinished(state, execution_id, SHUTDOWN_CODE, SHUTDOWN_MESSAGE).await
            {
                tracing::error!(%execution_id, %error, "could not report execution at shutdown; control-plane reaper will end it");
            }
        }
    };
    // Turns were interrupted above; now end the harness instances themselves. At the same
    // time as the reports: little is left of the shutdown's budget, and neither may use it
    // up for the other.
    let stop = async {
        if let Some(instances) = &state.instances {
            instances.stop_all().await;
        }
    };
    tokio::join!(report, stop);
}

/// Single-execution container mode: bind one dispatched execution to this worker and run
/// it, without entering the claim loop or scheduler.
///
/// When `signal` resolves (SIGTERM/SIGINT) the execution is cancelled, the adapter gets up
/// to `grace` to stop and report, and whatever is still unreported is then failed with
/// `worker_shutdown`. The run is tracked
/// before its context is fetched so a signal during start-up is still reported.
pub async fn run_single_until<S>(
    state: WorkerState,
    execution_id: uuid::Uuid,
    signal: S,
    grace: Duration,
) -> anyhow::Result<()>
where
    S: std::future::Future<Output = ()>,
{
    let (guard, cancel) = track(&state, execution_id);
    let task_state = state.clone();
    let run = supervise(&state, execution_id, guard, async move {
        let context = match task_state
            .retry
            .run("fetch execution context", || {
                task_state.client.context(execution_id)
            })
            .await
        {
            Ok(context) => context,
            // The run has ended or was asked to stop before this worker started it.
            Err(refused) if crate::retry::status_of(&refused) == Some(409) => {
                tracing::info!(%execution_id, error = %refused, "execution context refused; not starting the run");
                let error = HarnessError::new(
                    HarnessErrorKind::ExecutionFailed,
                    format!("the execution context was refused: {refused:#}"),
                );
                return end_refused_run(&task_state, execution_id, error).await;
            }
            Err(other) => return Err(other),
        };
        if cancel.is_cancelled() {
            return report_unfinished(&task_state, execution_id, SHUTDOWN_CODE, SHUTDOWN_MESSAGE)
                .await;
        }
        run_execution(task_state, context, cancel).await
    });
    tokio::pin!(run);
    tokio::select! {
        result = &mut run => result,
        _ = signal => {
            tracing::info!(%execution_id, "shutdown signal received; cancelling the execution");
            let (finished, ()) = tokio::join!(
                tokio::time::timeout(grace + Duration::from_secs(2), &mut run),
                shutdown(&state, grace),
            );
            // A run that did not finish within the grace was reported failed by
            // `shutdown`; the process exits right after, ending its task.
            finished.unwrap_or(Ok(()))
        }
    }
}

/// The `provider/model` name a harness is given for a resolved model, if it has one.
fn worker_model_selector(model: &crate::client::WorkerModel) -> Option<String> {
    use orbit_contracts::ModelSelection;
    match &model.selection {
        ModelSelection::Harness { provider, model } => match (provider, model) {
            (Some(provider), Some(model)) if !model.contains('/') => {
                Some(format!("{provider}/{model}"))
            }
            (_, Some(model)) => Some(model.clone()),
            _ => None,
        },
        ModelSelection::Platform {
            provider_name,
            model,
            ..
        } => Some(format!("{provider_name}/{model}")),
    }
}

/// Execute one claimed execution and persist its lifecycle.
pub async fn run_execution(
    state: WorkerState,
    context: crate::client::WorkerExecutionContext,
    cancel: tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
    let execution_id = context.execution.id;
    // A continuous runtime's execution becomes a turn on a live instance when this worker
    // hosts instances and the harness supports them. Everything else runs as before.
    if let Some(route) = instance_route(&state, &context).await {
        // The instance's directory outlives the execution: no cleanup here.
        let workspace = route.workspace().to_path_buf();
        return run_execution_inner(state, context, workspace, cancel, Some(route)).await;
    }
    let workspace = state.workspace_root.join(execution_id.to_string());
    let result = run_execution_inner(state, context, workspace.clone(), cancel, None).await;
    finish_execution_workspace(&workspace, execution_id, result).await
}

/// The instance this execution should run on, if any.
async fn instance_route(
    state: &WorkerState,
    context: &crate::client::WorkerExecutionContext,
) -> Option<crate::instances::InstanceRoute> {
    let supervisor = state.instances.as_ref()?;
    let runtime_id = crate::instances::runtime_of(&context.execution.input)?;
    // A checkout expects an empty directory, and an instance keeps its workspace between
    // turns. Until that is designed, an agent that checks out a repository runs on demand.
    let checks_out = context.spec.connectors.iter().any(|binding| {
        binding
            .capabilities
            .iter()
            .any(|capability| capability == "repo.checkout")
    });
    if checks_out {
        return None;
    }
    let kind = context
        .execution
        .harness_kind
        .parse::<orbit_domain::HarnessKind>()
        .ok()?;
    let adapter = state.registry.require(kind).ok()?;
    let descriptor = adapter.descriptor();
    if descriptor.implementation_status != orbit_domain::ImplementationStatus::Available
        || !descriptor
            .capabilities
            .supports_mode(orbit_domain::ExecutionMode::LongRunning)
    {
        return None;
    }
    supervisor.route(runtime_id).await
}

async fn finish_execution_workspace(
    workspace: &std::path::Path,
    execution_id: Uuid,
    result: anyhow::Result<()>,
) -> anyhow::Result<()> {
    if let Err(error) = cleanup_execution_workspace(workspace).await {
        tracing::error!(%error, %execution_id, workspace = %workspace.display(), "could not clean execution workspace");
    }
    result
}

/// Say that this worker uses the directory, for as long as the returned file is open. With
/// `clean`, a worker that is alone there first removes the workspaces a killed one left.
/// Workers on one host can share the directory, so the lock on the file decides, never
/// the age of a workspace.
pub async fn hold_workspace_root(
    root: &std::path::Path,
    clean: bool,
) -> std::io::Result<std::fs::File> {
    let root = root.to_path_buf();
    let held = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&root)?;
        let lock = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join(".orbit-worker.lock"))?;
        if clean && lock.try_lock().is_ok() {
            for entry in std::fs::read_dir(&root)?.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name != "instances" && Uuid::parse_str(&name).is_err() {
                    continue;
                }
                match remove_workspace(&entry.path()) {
                    Ok(()) => tracing::info!(%name, "removed a workspace of an earlier worker"),
                    Err(error) => {
                        tracing::warn!(%error, %name, "could not remove a workspace of an earlier worker")
                    }
                }
            }
            lock.unlock()?;
        }
        lock.lock_shared()?;
        Ok(lock)
    });
    held.await.map_err(std::io::Error::other)?
}

pub(crate) async fn cleanup_execution_workspace(path: &std::path::Path) -> std::io::Result<()> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || remove_workspace(&path))
        .await
        .map_err(std::io::Error::other)?
}

fn remove_workspace(path: &std::path::Path) -> std::io::Result<()> {
    let removed = match std::fs::remove_dir_all(path) {
        // Go's module cache, for one, has directories without write permission.
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            make_writable(path);
            std::fs::remove_dir_all(path)
        }
        result => result,
    };
    match removed {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Give the owner full access to a directory and every directory in it. Links are not
/// followed.
fn make_writable(dir: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            return;
        };
        if !meta.is_dir() {
            return;
        }
        let mode = std::fs::Permissions::from_mode(meta.permissions().mode() | 0o700);
        let _ = std::fs::set_permissions(dir, mode);
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            make_writable(&entry.path());
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

async fn run_execution_inner(
    state: WorkerState,
    context: crate::client::WorkerExecutionContext,
    workspace: std::path::PathBuf,
    cancel: tokio_util::sync::CancellationToken,
    instance: Option<crate::instances::InstanceRoute>,
) -> anyhow::Result<()> {
    let execution = context.execution.clone();
    let execution_id = execution.id;
    let mut spec = context.spec;
    orbit_domain::apply_run_autonomy(&mut spec.autonomy, &execution.input);
    let harness_kind = match execution.harness_kind.parse::<orbit_domain::HarnessKind>() {
        Ok(kind) => kind,
        Err(_) => {
            return fail_execution(
                &state,
                &execution,
                HarnessError::new(
                    HarnessErrorKind::InvalidConfig,
                    format!("invalid harness kind '{}'", execution.harness_kind),
                ),
            )
            .await;
        }
    };

    // The claim filter already matched the tools this worker reported, but a run handed
    // over directly (a launched single-execution worker) skips that filter. Fail clearly
    // here instead of letting the agent discover a missing command halfway (ADR 0018).
    let missing_tools = crate::tools::missing(&execution.required_tools, crate::tools::reported());
    if !missing_tools.is_empty() {
        return fail_execution(
            &state,
            &execution,
            HarnessError::new(
                HarnessErrorKind::InvalidConfig,
                format!(
                    "this worker does not have the command-line tools the run requires: {}. \
                     Add them to the worker setup's extra tools or to the worker image",
                    missing_tools.join(", ")
                ),
            ),
        )
        .await;
    }

    // Watch for user cancellation from the very start, so checkout and tool setup are
    // cancellable too. Dropped (aborting the poll task) on every exit path.
    let watcher = spawn_cancel_watcher(&state, execution_id, &cancel);

    let adapter = match state.registry.require(harness_kind) {
        Ok(adapter) => adapter,
        Err(err) => return fail_execution(&state, &execution, err).await,
    };

    // Worker-profile env mappings, resolved per execution so rotated values are picked
    // up. A failed lookup fails the run: running without the mapped variables would
    // surface later as a confusing skill/tool failure.
    let profile_env = tokio::select! {
        _ = cancel.cancelled() => {
            return end_cancelled(&state, &execution, watcher.user_cancelled()).await;
        }
        result = state.retry.run("fetch worker env", || state.client.resolve_env()) => result,
    };
    let profile_env = match profile_env {
        Ok(env) => env,
        Err(error) => {
            return fail_execution(
                &state,
                &execution,
                HarnessError::new(
                    HarnessErrorKind::ExecutionFailed,
                    format!("could not load worker environment mappings: {error}"),
                ),
            )
            .await
        }
    };

    let model = context.model.map(|model| model.into_resolved());
    let mut input: orbit_contracts::ExecutionInput =
        match serde_json::from_value(execution.input.clone()) {
            Ok(input) => input,
            Err(err) => {
                return fail_execution(
                    &state,
                    &execution,
                    HarnessError::new(
                        HarnessErrorKind::InvalidConfig,
                        format!("execution input is invalid: {err}"),
                    ),
                )
                .await
            }
        };

    // #259: record the provenance of prompt inputs without copying instruction text
    // into user-visible events. The task is the single explicit run instruction.
    append_harness_event(
        &state,
        &execution,
        HarnessEvent::input_with_data(
            PromptInputKind::RunInstruction,
            "run instruction received",
            serde_json::json!({
                "source": input.provenance.source,
                "characters": input.task.chars().count(),
            }),
        ),
    )
    .await;

    let mut issue_result = None;
    if let (HarnessKind::Mock, Some(target)) =
        (harness_kind, input.payload.get("githubIssueLookup"))
    {
        match crate::issue_lookup::read(
            &state.client,
            execution_id,
            &spec,
            &context.grants,
            &context.tool_policies,
            target,
        )
        .await
        {
            Ok(issue) => {
                append_event(&state,&execution,ExecutionEventKind::ToolCall,LogLevel::Info,
                    "Read GitHub issue",serde_json::json!({"connector":"github","capability":"issues.get","decision":"allow","arguments":target})).await;
                issue_result = Some(issue);
            }
            Err(err) => return fail_execution(&state, &execution, err).await,
        }
    }

    // The same guide for GitLab (#703). Like GitHub's it runs on the mock harness only:
    // the worker makes one real read and no model is involved.
    let mut gitlab_issue = None;
    if let (HarnessKind::Mock, Some(target)) =
        (harness_kind, input.payload.get("gitlabIssueLookup"))
    {
        match crate::issue_lookup::read_gitlab(
            &state.client,
            execution_id,
            &spec,
            &context.grants,
            &context.tool_policies,
            target,
        )
        .await
        {
            Ok(issue) => {
                append_event(&state,&execution,ExecutionEventKind::ToolCall,LogLevel::Info,
                    "Read GitLab issue",serde_json::json!({"connector":"gitlab","capability":"issues.get","decision":"allow","arguments":target})).await;
                gitlab_issue = Some(issue);
            }
            Err(err) => return fail_execution(&state, &execution, err).await,
        }
    }

    // Read-only connector hydration (MVP: X recent search). External content is added
    // as untrusted payload; trusted instructions remain separate.
    match crate::connectors::hydrate(
        &state.client,
        execution_id,
        &spec,
        &context.tool_policies,
        &input.payload,
    )
    .await
    {
        Ok(hydrated) => {
            input.payload = hydrated.payload;
            for event in hydrated.events {
                append_event(
                    &state,
                    &execution,
                    event.kind,
                    event.level,
                    &event.message,
                    event.data,
                )
                .await;
            }
        }
        Err(error) => return fail_execution(&state, &execution, error).await,
    }

    let grants = context.grants;

    // Memory v2: retrieve the most relevant curated/episodic entries for this task and
    // inject a bounded memory block into the execution input. Record what was retrieved
    // (bounded previews, ids and kinds) in the timeline for observability.
    if spec.memory.enabled && spec.memory.strategy != orbit_domain::MemoryStrategy::None {
        let task = execution
            .input
            .get("task")
            .or_else(|| execution.input.get("prompt"))
            .and_then(|value| value.as_str())
            .unwrap_or("");
        match state
            .client
            .list_memory(execution_id, execution.agent_id, Some(task))
            .await
        {
            Ok(entries) => {
                let bytes: usize = entries.iter().map(|entry| entry.content.len()).sum();
                let entries_meta: Vec<serde_json::Value> = entries
                    .iter()
                    .map(|entry| {
                        serde_json::json!({
                            "id": entry.id,
                            "kind": entry.kind,
                            "bytes": entry.content.len(),
                            "preview": truncate_utf8(&entry.content, 180),
                        })
                    })
                    .collect();
                if !entries.is_empty() {
                    let memory_text = entries
                        .iter()
                        .map(|e| format!("[{}] {}", e.kind, e.content))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if let Some(payload) = input.payload.as_object_mut() {
                        payload.insert("memory".into(), serde_json::json!(memory_text));
                    }
                }
                let _ = post_event(
                    &state,
                    execution_id,
                    &crate::client::EventRequest {
                        kind: "log",
                        level: "info",
                        message: &format!(
                            "memory retrieved: {} {} ({} bytes)",
                            entries.len(),
                            if entries.len() == 1 {
                                "entry"
                            } else {
                                "entries"
                            },
                            bytes
                        ),
                        data: serde_json::json!({
                            "source": "memory",
                            "event": "retrieved",
                            "count": entries.len(),
                            "bytes": bytes,
                            "maxEntries": spec.memory.max_entries_or_default(),
                            "maxContextBytes": spec.memory.max_context_bytes_or_default(),
                            "entries": entries_meta,
                        }),
                    },
                )
                .await;
            }
            Err(error) => {
                let _ = post_event(
                    &state,
                    execution_id,
                    &crate::client::EventRequest {
                        kind: "log",
                        level: "warn",
                        message: "memory retrieval failed; continuing without memory",
                        data: serde_json::json!({
                            "source": "memory",
                            "event": "retrieval_failed",
                            "error": truncate_utf8(&error.to_string(), 300),
                        }),
                    },
                )
                .await;
            }
        }
    }

    if let Err(err) = tokio::fs::create_dir_all(&workspace).await {
        return fail_execution(
            &state,
            &execution,
            HarnessError::new(
                HarnessErrorKind::Internal,
                format!("could not create workspace {}: {err}", workspace.display()),
            ),
        )
        .await;
    }
    let checkout_connection = spec
        .connectors
        .iter()
        .find(|binding| {
            matches!(binding.connector.as_str(), "github" | "gitlab")
                && binding
                    .capabilities
                    .iter()
                    .any(|capability| capability == "repo.checkout")
        })
        .and_then(|binding| binding.connection_id);
    let (notes_tx, mut notes) = mpsc::unbounded_channel::<crate::git::CheckoutNote>();
    let checkout = async {
        // Dropped with this block: the notes end when the checkout does.
        let notes_tx = notes_tx;
        tokio::select! {
            _ = cancel.cancelled() => Err(anyhow::Error::new(crate::git::GitAbort::Cancelled)),
            result = crate::git::checkout_workspace(
                &state.client,
                execution_id,
                checkout_connection,
                &execution.input,
                &workspace,
                &notes_tx,
                &cancel,
            ) => result,
        }
    };
    let report = async {
        while let Some(note) = notes.recv().await {
            append_event(
                &state,
                &execution,
                ExecutionEventKind::Status,
                LogLevel::Info,
                &note.message,
                note.event_data(),
            )
            .await;
        }
    };
    if let (Err(error), ()) = tokio::join!(checkout, report) {
        let abort = error.downcast_ref::<crate::git::GitAbort>().copied();
        let error = match abort {
            _ if cancel.is_cancelled() || abort == Some(crate::git::GitAbort::Cancelled) => {
                return end_cancelled(&state, &execution, watcher.user_cancelled()).await;
            }
            Some(crate::git::GitAbort::TimedOut { seconds, .. }) => HarnessError::timeout(seconds),
            _ => HarnessError::new(
                HarnessErrorKind::ExecutionFailed,
                format!("repository checkout failed: {error}"),
            ),
        };
        return fail_execution(&state, &execution, error).await;
    }

    // Before ORBIT writes its own harness files: a checkout must not add plugins, tools or
    // agent definitions that the harness would load as code (#428).
    let settings = harness_settings(&spec, harness_kind.as_str());
    let harness_dir =
        match crate::harness_files::harness_directory(harness_kind.as_str(), &settings, &workspace)
            .await
        {
            Ok(dir) => dir,
            Err(error) => return fail_execution(&state, &execution, error).await,
        };
    let removed = if instance.is_some() {
        crate::harness_files::remove_instance_harness_files(&workspace, &harness_dir, true).await;
        Vec::new()
    } else {
        crate::harness_files::remove_repository_harness_files(
            &workspace,
            &execution.input,
            &harness_dir,
        )
        .await
    };
    if !removed.is_empty() {
        append_event(
            &state,
            &execution,
            ExecutionEventKind::Status,
            LogLevel::Warn,
            &format!(
                "removed {} harness file(s) the repository ships; harnesses only load what ORBIT writes",
                removed.len()
            ),
            serde_json::json!({ "removed": removed }),
        )
        .await;
    }

    let mut subagent_model_selectors = std::collections::BTreeMap::new();
    for subagent in &context.subagent_models {
        if let Some(selector) = subagent.model.as_ref().and_then(worker_model_selector) {
            subagent_model_selectors.insert(subagent.agent_id, selector);
        }
    }
    let subagent_autonomy =
        AutonomyLevel::from_level(spec.autonomy.level).unwrap_or(AutonomyLevel::OBSERVE);

    // Shared with the broker: it pauses the run's clock while a person decides on an
    // approval, so that wait does not eat into the execution timeout.
    // Total approval time is capped (ORBIT_MAX_APPROVAL_WAIT_SECONDS); past it, waiting
    // counts toward the timeout.
    let pause = orbit_contracts::PauseClock::with_budget(Duration::from_secs(
        orbit_contracts::max_approval_wait_seconds(),
    ));

    // Each MCP-capable harness needs an execution-scoped broker. The mock harness calls
    // tools only in its scripted demo, against the mock connector: it gets a broker when
    // the agent is bound to a mock connection, and runs as before otherwise (also with
    // a mock binding that names no connection).
    let tool_harness = matches!(
        harness_kind,
        HarnessKind::OpenCode | HarnessKind::Pi | HarnessKind::ClaudeCode
    ) || (harness_kind == HarnessKind::Mock
        && spec
            .connectors
            .iter()
            .any(|binding| binding.connector == "mock" && binding.connection_id.is_some()));
    let broker = if tool_harness {
        match crate::broker::start(
            state.client.clone(),
            &spec,
            &execution,
            &workspace,
            &context.tool_policies,
            pause.clone(),
            cancel.clone(),
            context.delivery_attempt.clone(),
        )
        .await
        {
            Ok(broker) => broker,
            Err(error) => {
                return fail_execution(
                    &state,
                    &execution,
                    HarnessError::new(
                        HarnessErrorKind::InvalidConfig,
                        format!("tool broker could not start: {error}"),
                    ),
                )
                .await
            }
        }
    } else {
        None
    };
    if let Some(handle) = &broker {
        append_event(
            &state,
            &execution,
            ExecutionEventKind::Status,
            LogLevel::Info,
            &format!(
                "policy-enforcing tool broker ready ({} connector tools)",
                handle.tool_count
            ),
            serde_json::json!({
                "broker": "orbit",
                "tools": handle.tool_count,
                "connectors": handle.connectors,
                "toolNames": handle.tool_names,
            }),
        )
        .await;
    }
    let connector_tools: &[(String, String)] = broker
        .as_ref()
        .map(|handle| handle.connector_tools.as_slice())
        .unwrap_or(&[]);
    match crate::subagents::materialize(
        &execution.input,
        &workspace,
        &subagent_model_selectors,
        subagent_autonomy,
        crate::subagents::WebTools {
            search: state.allow_web_search,
            fetch: state.allow_web_fetch,
        },
        connector_tools,
    )
    .await
    {
        Ok(names) if !names.is_empty() => {
            append_harness_event(
                &state,
                &execution,
                HarnessEvent::input_with_data(
                    PromptInputKind::Delegation,
                    format!("materialized {} native subagent(s)", names.len()),
                    serde_json::json!({ "subagents": names }),
                ),
            )
            .await;
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(error = %error, "could not materialize native subagents");
        }
    }
    let mut open_code_denied_actions = Vec::new();
    if let (Some(handle), Some(primary_prefixes)) = (
        &broker,
        execution
            .input
            .get("team")
            .and_then(|team| team.get("primaryToolPrefixes"))
            .and_then(serde_json::Value::as_array),
    ) {
        let allowed: std::collections::BTreeSet<&str> = primary_prefixes
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        for (tool_name, prefix) in &handle.connector_tools {
            if !allowed.contains(prefix.as_str()) {
                open_code_denied_actions.push(format!("orbit_{tool_name}"));
            }
        }
    }
    let materialized_skills =
        match crate::skills::materialize(&spec, &execution.skills, &context.skills, &workspace)
            .await
        {
            Ok(skills) => skills,
            Err(error) => {
                return fail_execution(
                    &state,
                    &execution,
                    HarnessError::new(
                        HarnessErrorKind::Internal,
                        format!("skill materialization failed: {error:#}"),
                    ),
                )
                .await;
            }
        };
    if !materialized_skills.is_empty() {
        append_event(
            &state,
            &execution,
            ExecutionEventKind::Status,
            LogLevel::Info,
            &format!("materialized {} skill(s)", materialized_skills.len()),
            serde_json::json!({
                "skills": materialized_skills.iter().map(|skill| &skill.slug).collect::<Vec<_>>()
            }),
        )
        .await;
    }

    let (event_tx, mut event_rx) = mpsc::channel::<HarnessEvent>(256);
    let running = state
        .retry
        .run_held("report running", || {
            state
                .client
                .running(execution_id, execution.session_ref.as_deref())
        })
        .await;
    if let Err(error) = running {
        if crate::retry::status_of(&error) == Some(409) {
            // The platform already ended this run (cancelled, or reaped as unstarted).
            tracing::warn!(%execution_id, %error, "execution already ended; not starting harness");
            return Ok(());
        }
        return fail_execution(
            &state,
            &execution,
            HarnessError::new(
                HarnessErrorKind::ExecutionFailed,
                format!("could not report execution start to the control plane: {error}"),
            ),
        )
        .await;
    }
    append_event(
        &state,
        &execution,
        ExecutionEventKind::Status,
        LogLevel::Info,
        "execution dispatched to harness",
        // Provider and model as configured on the agent, so a run records what it used.
        serde_json::json!({
            "harness": harness_kind.as_str(),
            "worker": state.worker_id,
            "provider": spec.model.provider,
            "model": spec.model.model,
        }),
    )
    .await;

    // Persist harness events in order as they arrive (each is retried before the next).
    let event_state = state.clone();
    let event_execution = execution.clone();
    let event_task = tokio::spawn(async move {
        while let Some(event) = event_rx.recv().await {
            append_harness_event(&event_state, &event_execution, event).await;
        }
    });

    // Add the MCP bridge details to the harness config. This stays in memory only; the
    // execution-scoped token is invalid as soon as the broker is dropped.
    let mut harness_config = harness_settings(&spec, harness_kind.as_str());
    // The agent spec is author-controlled. Settings that choose what the worker executes
    // or that bypass the policy hook belong to the platform, not the agent (#303). The API
    // rejects them on save; agents saved earlier have them removed here.
    let ignored = strip_platform_only_settings(&mut harness_config);
    if !ignored.is_empty() {
        append_harness_event(
            &state,
            &execution,
            HarnessEvent::log(
                orbit_domain::LogLevel::Warn,
                format!(
                    "ignored harness settings that only the platform may set: {}",
                    ignored.join(", ")
                ),
            ),
        )
        .await;
    }
    // The worker profile decides on the harness's built-in web tools; a value from the
    // agent spec is replaced.
    if matches!(
        harness_kind,
        HarnessKind::OpenCode | HarnessKind::ClaudeCode
    ) {
        if !harness_config.is_object() {
            harness_config = serde_json::json!({});
        }
        harness_config["webSearch"] = serde_json::json!(state.allow_web_search);
        harness_config["webFetch"] = serde_json::json!(state.allow_web_fetch);
    }
    if harness_kind == HarnessKind::ClaudeCode {
        // Claude Code does not look for the skill files itself. Always set, so a value
        // from the agent spec never stands in for them.
        harness_config["orbitSkills"] = serde_json::json!(materialized_skills);
    }
    if harness_kind == HarnessKind::OpenCode && state.native_tool_permissions.is_object() {
        harness_config["nativeToolPermissions"] = state.native_tool_permissions.clone();
    }
    if let (Some(handle), true) = (&broker, tool_harness) {
        if !harness_config.is_object() {
            harness_config = serde_json::json!({});
        }
        // An instance is configured once, so it gets its stable router; the router
        // forwards to this execution's broker for the duration of the turn.
        let (url, token) = match &instance {
            Some(route) => route.bridge(),
            None => (handle.url.as_str(), handle.token.as_str()),
        };
        harness_config[orbit_contracts::TOOL_BRIDGE_SETTING] = serde_json::json!({
            "command": handle.mcp_command(),
            "environment": {
                orbit_contracts::BROKER_URL_ENV: url,
                orbit_contracts::BROKER_TOKEN_ENV: token,
            }
        });
    }
    if harness_kind == HarnessKind::OpenCode && !open_code_denied_actions.is_empty() {
        if !harness_config.is_object() {
            harness_config = serde_json::json!({});
        }
        harness_config["orbitToolDeniedActions"] = serde_json::json!(open_code_denied_actions);
    }

    let autonomy = AutonomyLevel::from_level(spec.autonomy.level).unwrap_or(AutonomyLevel::OBSERVE);
    // #259: configured agent/team instructions and delegation guidance are system
    // context. The run instruction stays in `input.task` and is never copied here.
    // The mock harness does not call the platform's own tools (its script only knows the
    // mock connector's notes), so it is only asked for the answer's line.
    let report_tool = execution.harness_kind != "mock"
        && broker.as_ref().is_some_and(|handle| {
            handle
                .tool_names
                .iter()
                .any(|name| name == orbit_contracts::step_result::REPORT_TOOL)
        });
    let mut system_instructions = crate::prompt::system_instructions(
        &spec.instructions.system,
        &execution.input,
        report_tool,
    );
    // #740: a step whose broker serves the artifact tools is told to use them. The
    // mock harness does not call them.
    if execution.harness_kind != "mock" {
        if let Some(handle) = broker.as_ref() {
            crate::prompt::add_artifact_tools(
                &mut system_instructions,
                &execution.input,
                &handle.tool_names,
            );
        }
    }
    append_harness_event(
        &state,
        &execution,
        HarnessEvent::input_with_data(
            PromptInputKind::SystemInstructions,
            "system instructions configured",
            serde_json::json!({ "characters": system_instructions.chars().count() }),
        ),
    )
    .await;
    let mut extra_env: std::collections::BTreeMap<String, String> =
        profile_env.into_iter().collect();
    for item in &context.env {
        extra_env.insert(item.env_var.clone(), item.value.clone());
    }
    // A run under a completion policy (#703): its harness gets no variable that is a
    // credential for its code host, and Git configuration that holds no helper.
    if let Some(name) = crate::isolation::refused_variable(context.broker_only, extra_env.keys()) {
        let message = format!(
            "This run is held to a completion policy, so its harness gets no code-host \
             credential, and {name} would be one. Remove it from the worker profile or \
             the team's environment mappings."
        );
        return fail_execution(
            &state,
            &execution,
            HarnessError::new(HarnessErrorKind::ExecutionFailed, message),
        )
        .await;
    }
    extra_env.extend(crate::isolation::harness_env(
        context.broker_only,
        crate::isolation::remembered().git_config.as_deref(),
    ));
    let checks = crate::checks::Checks {
        state: &state,
        execution: &execution,
        broker: broker.as_ref(),
        plan: crate::checks::Plan::of(
            context.check_plan.as_ref(),
            context.bound_check_plan.as_ref(),
        ),
        root: &workspace,
        harness_dir: &harness_dir,
        checkout: checkout_connection,
        cancel: &cancel,
        pause: &pause,
        started: std::time::Instant::now(),
    };
    checks
        .run(orbit_contracts::checks::Phase::Baseline, true)
        .await?;
    let request = ExecutionRequest {
        execution_id,
        agent_id: execution.agent_id,
        agent_version_id: execution.agent_version_id,
        agent_name: execution.agent_name.clone(),
        instructions: InstructionsBlock {
            system: system_instructions,
            constraints: spec.instructions.constraints.clone(),
        },
        input,
        model,
        subagent_models: context
            .subagent_models
            .iter()
            .filter_map(|subagent| subagent.model.clone())
            .map(crate::client::WorkerModel::into_resolved)
            .collect(),
        grants,
        autonomy,
        resources: ResourceLimits {
            timeout_seconds: execution.timeout_seconds.max(1) as u64,
            ..spec.resources.clone()
        },
        harness_config,
        extra_env,
        session: SessionRequest {
            session_ref: execution.session_ref.clone(),
            mode: spec
                .harness
                .as_ref()
                .map(|harness| harness.execution_mode)
                .unwrap_or(orbit_domain::ExecutionMode::OnDemand),
        },
        workspace: orbit_contracts::WorkspaceSpec {
            root: workspace.to_string_lossy().to_string(),
            read_only: false,
        },
        events: Some(event_tx),
        cancel: cancel.clone(),
        pause: pause.clone(),
    };

    // The configured limit, also where baseline checks used a part of it: that is the
    // number a person can look up. The deadline from `checks.started` below holds the run
    // to what is left.
    let timeout_seconds = request.resources.timeout_seconds;
    let started = std::time::Instant::now();
    let run: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ExecutionOutcome, HarnessError>> + Send + '_>,
    > = match (&instance, &state.instances) {
        (Some(route), Some(supervisor)) => {
            append_event(
                &state,
                &execution,
                ExecutionEventKind::Status,
                LogLevel::Info,
                "running as a turn on the runtime's long-running harness instance",
                serde_json::json!({ "runtimeId": route.runtime_id() }),
            )
            .await;
            let target = broker
                .as_ref()
                .map(|handle| crate::instances::BrokerTarget {
                    url: handle.url.clone(),
                    token: handle.token.clone(),
                });
            Box::pin(supervisor.run_turn(route, adapter.clone(), request, target))
        }
        _ => Box::pin(adapter.execute(request)),
    };
    let mut outcome = if checks.plan.is_some() && checks.remaining().is_zero() {
        // It holds the sender of the events, whose end is awaited below.
        drop(run);
        outcome_from_error(HarnessError::timeout(timeout_seconds))
    } else {
        let adapter_run = drive_adapter(run, &cancel, &pause, timeout_seconds, CANCEL_BACKSTOP);
        if checks.plan.is_some_and(|p| p.baseline()) {
            tokio::select! {
                result=adapter_run=>result,
                _=pause.deadline_from(checks.started,Duration::from_secs(execution.timeout_seconds.max(1) as u64))=>outcome_from_error(HarnessError::timeout(timeout_seconds)),
            }
        } else {
            adapter_run.await
        }
    };
    // A connector call can outlive the harness that asked for it. What it did belongs in
    // this run's record, before the checks look at the result and the run ends.
    if let Some(broker) = &broker {
        broker.settle(CALL_SETTLE_TIMEOUT).await;
    }
    checks
        .run(
            orbit_contracts::checks::Phase::Final,
            outcome.status == ExecutionStatus::Succeeded,
        )
        .await?;

    if let (ExecutionStatus::Succeeded, Some(issue)) = (outcome.status, issue_result) {
        outcome.output = Some(serde_json::json!({"summary":format!("{} #{} · {}",
            issue["repository"].as_str().unwrap_or_default(),issue["number"],
            issue["title"].as_str().unwrap_or_default()),"githubIssue":issue}));
    }
    if let (ExecutionStatus::Succeeded, Some(issue)) = (outcome.status, gitlab_issue) {
        outcome.output = Some(serde_json::json!({"summary":format!("{} #{} · {}",
            issue["project"].as_str().unwrap_or_default(),issue["number"],
            issue["title"].as_str().unwrap_or_default()),"gitlabIssue":issue}));
    }

    // The run is over: stop polling for cancellation.
    let user_cancelled = watcher.user_cancelled();
    drop(watcher);

    // Flush pending harness events before the final status and `complete`, so the stream
    // is complete and ordered. Bounded: a dead API must not hang the worker.
    drain_events(event_task, EVENT_FLUSH_TIMEOUT).await;

    if outcome.status == ExecutionStatus::Cancelled
        && !user_cancelled
        && state.shutdown.is_cancelled()
    {
        // Interrupted by worker shutdown rather than by a person: report it as a failed
        // run with a clear reason, not as a user cancellation. Keep what the adapter
        // returned (session ref, usage).
        outcome.status = ExecutionStatus::Failed;
        let mut error = HarnessError::new(HarnessErrorKind::ExecutionFailed, SHUTDOWN_MESSAGE);
        error.retryable = true;
        error.details = serde_json::json!({ "code": SHUTDOWN_CODE });
        outcome.error = Some(error);
    }
    if outcome.usage.wall_time_ms.is_none() {
        outcome.usage.wall_time_ms = Some(started.elapsed().as_millis() as i64);
    }

    let status = if outcome.status.is_terminal() {
        outcome.status
    } else {
        ExecutionStatus::Succeeded
    };
    let error_json = outcome
        .error
        .as_ref()
        .and_then(|error| serde_json::to_value(error).ok());

    append_event(
        &state,
        &execution,
        if status == ExecutionStatus::Succeeded {
            ExecutionEventKind::Status
        } else {
            ExecutionEventKind::Error
        },
        if status == ExecutionStatus::Succeeded {
            LogLevel::Info
        } else {
            LogLevel::Error
        },
        &match status {
            ExecutionStatus::Succeeded => "execution succeeded".to_string(),
            other => format!("execution finished with status {other}"),
        },
        serde_json::json!({
            "status": status.as_str(),
            "usage": outcome.usage,
        }),
    )
    .await;

    let updated = complete_with_retry(
        &state,
        execution_id,
        &crate::client::CompleteRequest {
            status: status.as_str(),
            output: outcome.output.clone(),
            error: error_json,
            usage: serde_json::to_value(&outcome.usage).ok(),
            session_ref: outcome.session_ref.as_deref(),
        },
    )
    .await?;
    if updated && status == ExecutionStatus::Succeeded {
        // Store a compact episodic summary, not the whole output: memory is context for
        // later runs, and raw outputs can be large and noisy.
        if spec.memory.enabled {
            let kind = if spec.memory.strategy == orbit_domain::MemoryStrategy::Summary {
                "summary"
            } else {
                "short_term"
            };
            let task = execution
                .input
                .get("task")
                .or_else(|| execution.input.get("prompt"))
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let output = outcome
                .output
                .as_ref()
                .map(|value| match value {
                    serde_json::Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            let summary = compact_memory_summary(task, &output);
            if !summary.is_empty() {
                let metadata = serde_json::json!({
                    "executionId": execution.id,
                    "task": truncate_utf8(task, 500),
                    "status": status.as_str(),
                    "source": "run",
                    "strategy": if kind == "summary" { "summary" } else { "short_term" },
                });
                match state
                    .client
                    .store_memory(execution_id, execution.agent_id, kind, &summary, &metadata)
                    .await
                {
                    Ok(()) => {
                        let _ = post_event(
                            &state,
                            execution_id,
                            &crate::client::EventRequest {
                                kind: "log",
                                level: "info",
                                message: &format!(
                                    "memory stored: {} ({} bytes)",
                                    if kind == "summary" { "run summary" } else { "recent episode" },
                                    summary.len()
                                ),
                                data: serde_json::json!({
                                    "source": "memory",
                                    "event": "stored",
                                    "kind": kind,
                                    "bytes": summary.len(),
                                    "strategy": if kind == "summary" { "summary" } else { "short_term" },
                                    "preview": truncate_utf8(&summary, 180),
                                }),
                            },
                        )
                        .await;
                    }
                    Err(error) => {
                        tracing::warn!(%error, %execution_id, "could not store execution memory");
                        let _ = post_event(
                            &state,
                            execution_id,
                            &crate::client::EventRequest {
                                kind: "log",
                                level: "warn",
                                message: "memory storage failed",
                                data: serde_json::json!({
                                    "source": "memory",
                                    "event": "storage_failed",
                                    "kind": kind,
                                    "error": truncate_utf8(&error.to_string(), 300),
                                }),
                            },
                        )
                        .await;
                    }
                }
            }
        }
    }
    if updated {
        tracing::info!(
            %execution_id,
            status = status.as_str(),
            duration_ms = started.elapsed().as_millis() as u64,
            "execution finished"
        );
    } else {
        tracing::warn!(%execution_id, "execution was already terminal; result discarded");
    }
    Ok(())
}

/// After a cancel request the adapter gets this long to stop its process, then report
/// its outcome (session ref, usage) before the runner gives up on it.
const CANCEL_BACKSTOP: Duration = Duration::from_secs(10);
/// Upper bound for flushing queued harness events before the final status is sent.
const EVENT_FLUSH_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound for the connector calls that are still under way when the harness ended.
const CALL_SETTLE_TIMEOUT: Duration = Duration::from_secs(10);
const CANCEL_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Polls the control plane for a user cancel request and cancels the execution token.
/// Aborts its poll task when dropped, so every exit path stops it.
struct CancelWatcher {
    task: tokio::task::JoinHandle<()>,
    user_cancelled: Arc<AtomicBool>,
}

impl CancelWatcher {
    fn user_cancelled(&self) -> bool {
        self.user_cancelled.load(Ordering::Relaxed)
    }
}

impl Drop for CancelWatcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn spawn_cancel_watcher(
    state: &WorkerState,
    execution_id: Uuid,
    cancel: &tokio_util::sync::CancellationToken,
) -> CancelWatcher {
    spawn_cancel_watcher_every(state, execution_id, cancel, CANCEL_POLL_INTERVAL)
}

fn spawn_cancel_watcher_every(
    state: &WorkerState,
    execution_id: Uuid,
    cancel: &tokio_util::sync::CancellationToken,
    interval: Duration,
) -> CancelWatcher {
    let client = state.client.clone();
    let cancel = cancel.clone();
    let user_cancelled = Arc::new(AtomicBool::new(false));
    let flag = user_cancelled.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(interval) => {}
            }
            match client.cancel_requested(execution_id).await {
                Ok(true) => {
                    tracing::info!(%execution_id, "cancellation requested; cancelling execution");
                    flag.store(true, Ordering::Relaxed);
                    cancel.cancel();
                    break;
                }
                Ok(false) => {}
                Err(err) => tracing::warn!(error = %err, "cancel poll failed"),
            }
        }
    });
    CancelWatcher {
        task,
        user_cancelled,
    }
}

/// End an execution that was cancelled before the harness ran. A person's cancel is
/// `cancelled`; a worker shutdown is a failed run (`worker_shutdown`).
async fn end_cancelled(
    state: &WorkerState,
    execution: &ExecutionRecord,
    user_cancelled: bool,
) -> anyhow::Result<()> {
    if !user_cancelled && state.shutdown.is_cancelled() {
        return report_unfinished(state, execution.id, SHUTDOWN_CODE, SHUTDOWN_MESSAGE).await;
    }
    fail_execution(state, execution, HarnessError::cancelled()).await
}

/// Wait for the adapter's outcome. The adapter owns cancellation (it observes the token
/// in its request and returns an outcome with session ref and usage), so a cancel only
/// arms a hard `backstop` for an adapter that never returns; the run timeout gets the
/// same treatment with a fixed 5 s margin on the pause-aware clock.
async fn drive_adapter<F>(
    adapter: F,
    cancel: &tokio_util::sync::CancellationToken,
    pause: &orbit_contracts::PauseClock,
    timeout_seconds: u64,
    backstop: Duration,
) -> ExecutionOutcome
where
    F: std::future::Future<Output = Result<ExecutionOutcome, HarnessError>>,
{
    tokio::pin!(adapter);
    tokio::select! {
        result = &mut adapter => match result {
            Ok(outcome) => outcome,
            Err(err) => outcome_from_error(err),
        },
        _ = async {
            cancel.cancelled().await;
            tokio::time::sleep(backstop).await;
        } => {
            tracing::warn!("adapter did not return after cancellation; abandoning it");
            outcome_from_error(HarnessError::cancelled())
        }
        _ = pause.deadline(Duration::from_secs(timeout_seconds.saturating_add(5))) => {
            outcome_from_error(HarnessError::timeout(timeout_seconds))
        }
    }
}

/// Wait up to `timeout` for the event task to post everything queued. On timeout the task
/// is aborted, so no event can arrive after the final status and `complete`.
async fn drain_events(mut task: tokio::task::JoinHandle<()>, timeout: Duration) {
    if tokio::time::timeout(timeout, &mut task).await.is_err() {
        task.abort();
        tracing::warn!(
            ?timeout,
            "event flush timed out; dropping the remaining events"
        );
    }
}

/// Post one event, retrying transport errors and 5xx/408/429 with a short bounded
/// backoff (not other 4xx). Callers post sequentially, so per-execution order holds.
async fn post_event(
    state: &WorkerState,
    execution_id: Uuid,
    request: &crate::client::EventRequest<'_>,
) -> anyhow::Result<()> {
    state.client.event(state.retry, execution_id, request).await
}

fn outcome_from_error(error: HarnessError) -> ExecutionOutcome {
    let status = match error.kind {
        HarnessErrorKind::Cancelled => ExecutionStatus::Cancelled,
        HarnessErrorKind::Timeout => ExecutionStatus::TimedOut,
        _ => ExecutionStatus::Failed,
    };
    let mut outcome = ExecutionOutcome::failed(error);
    outcome.status = status;
    outcome
}

pub(crate) async fn fail_execution(
    state: &WorkerState,
    execution: &ExecutionRecord,
    error: HarnessError,
) -> anyhow::Result<()> {
    let outcome = outcome_from_error(error);
    append_event(
        state,
        execution,
        ExecutionEventKind::Error,
        LogLevel::Error,
        &outcome
            .error
            .as_ref()
            .map(|error| error.message.clone())
            .unwrap_or_else(|| "execution failed".into()),
        serde_json::json!({ "error": outcome.error }),
    )
    .await;
    let error_json = outcome
        .error
        .as_ref()
        .and_then(|error| serde_json::to_value(error).ok());
    complete_with_retry(
        state,
        execution.id,
        &crate::client::CompleteRequest {
            status: outcome.status.as_str(),
            output: None,
            error: error_json,
            usage: None,
            session_ref: None,
        },
    )
    .await?;
    Ok(())
}

/// Fail a run whose per-execution container exited unsuccessfully, unless the run has
/// already ended (the container reported it). A context refused with 409 is the
/// control plane saying the run has ended or was asked to stop: [`end_refused_run`].
pub(crate) async fn fail_unless_ended(
    state: &WorkerState,
    execution: &ExecutionRecord,
    error: HarnessError,
) -> anyhow::Result<()> {
    let current = match state.client.context(execution.id).await {
        Ok(current) => current,
        Err(refused) if crate::retry::status_of(&refused) == Some(409) => {
            return end_refused_run(state, execution.id, error).await;
        }
        Err(other) => return Err(other),
    };
    if !matches!(
        ExecutionStatus::parse(&current.execution.status),
        Some(status) if status.is_terminal()
    ) {
        fail_execution(state, execution, error).await?;
    }
    Ok(())
}

/// End a run whose context the control plane refused with 409 (it has ended or was
/// asked to stop) without recording a failure that did not happen. A run asked to stop
/// ends `cancelled` without an error event, and one that has ended is left as it is.
/// Any other run (the 409 had another reason) fails with `error`, recorded as an event
/// only when this call ended it.
async fn end_refused_run(
    state: &WorkerState,
    execution_id: Uuid,
    error: HarnessError,
) -> anyhow::Result<()> {
    let cancel_requested = state
        .retry
        .run("check cancellation", || {
            state.client.cancel_requested(execution_id)
        })
        .await?;
    if cancel_requested {
        complete_with_retry(
            state,
            execution_id,
            &crate::client::CompleteRequest {
                status: ExecutionStatus::Cancelled.as_str(),
                output: None,
                error: None,
                usage: None,
                session_ref: None,
            },
        )
        .await?;
        return Ok(());
    }
    let outcome = outcome_from_error(error);
    let updated = complete_with_retry(
        state,
        execution_id,
        &crate::client::CompleteRequest {
            status: outcome.status.as_str(),
            output: None,
            error: outcome
                .error
                .as_ref()
                .and_then(|error| serde_json::to_value(error).ok()),
            usage: None,
            session_ref: None,
        },
    )
    .await?;
    if updated {
        let message = outcome
            .error
            .as_ref()
            .map(|error| error.message.clone())
            .unwrap_or_else(|| "execution failed".into());
        let event = crate::client::EventRequest {
            kind: ExecutionEventKind::Error.as_str(),
            level: LogLevel::Error.as_str(),
            message: &message,
            data: serde_json::json!({ "error": outcome.error }),
        };
        if let Err(error) = post_event(state, execution_id, &event).await {
            tracing::warn!(%execution_id, %error, "failed to persist failure event");
        }
    }
    Ok(())
}

async fn append_event(
    state: &WorkerState,
    execution: &ExecutionRecord,
    kind: ExecutionEventKind,
    level: LogLevel,
    message: &str,
    data: serde_json::Value,
) {
    if let Err(error) = post_event(
        state,
        execution.id,
        &crate::client::EventRequest {
            kind: kind.as_str(),
            level: level.as_str(),
            message,
            data,
        },
    )
    .await
    {
        tracing::error!(%error, "failed to persist execution event");
    }
}

/// The agent's settings for the harness `kind`.
pub(crate) fn harness_settings(spec: &orbit_domain::AgentSpec, kind: &str) -> serde_json::Value {
    spec.harness_config
        .get(kind)
        .cloned()
        .or_else(|| spec.harness.as_ref().map(|harness| harness.config.clone()))
        .unwrap_or_else(|| serde_json::json!({}))
}

/// Remove platform-only settings (`orbit_contracts::PLATFORM_ONLY_HARNESS_SETTINGS`) from
/// spec-supplied harness config; returns their names.
fn strip_platform_only_settings(config: &mut serde_json::Value) -> Vec<&'static str> {
    let Some(map) = config.as_object_mut() else {
        return Vec::new();
    };
    orbit_contracts::PLATFORM_ONLY_HARNESS_SETTINGS
        .iter()
        .copied()
        .filter(|key| map.remove(*key).is_some())
        .collect()
}

/// Persist a harness event using the same mapping as the adapter event stream. This is
/// also the single path for prompt-provenance events built by the contracts helper.
async fn append_harness_event(
    state: &WorkerState,
    execution: &ExecutionRecord,
    event: HarnessEvent,
) {
    let (kind, level, message, data) = map_harness_event(event);
    append_event(state, execution, kind, level, &message, data).await;
}

fn map_harness_event(
    event: HarnessEvent,
) -> (ExecutionEventKind, LogLevel, String, serde_json::Value) {
    if event.kind == HarnessEventKind::ToolCall && orbit_contracts::private_tool_event(&event.data)
    {
        return (
            ExecutionEventKind::ToolCall,
            event.level,
            "Private tool call".into(),
            serde_json::json!({"redacted":true}),
        );
    }
    let kind = match event.kind {
        HarnessEventKind::Started | HarnessEventKind::Status => ExecutionEventKind::Status,
        HarnessEventKind::Log => ExecutionEventKind::Log,
        HarnessEventKind::ToolCall => ExecutionEventKind::ToolCall,
        HarnessEventKind::OutputDelta => ExecutionEventKind::Output,
        HarnessEventKind::Usage => ExecutionEventKind::Metric,
        HarnessEventKind::Error => ExecutionEventKind::Error,
    };
    (kind, event.level, event.message, event.data)
}

/// A compact episodic memory entry: the task plus a bounded head/tail of the output.
/// This is deterministic and never calls a model, keeping execution-plane summarisation
/// cheap and fail-closed.
fn compact_memory_summary(task: &str, output: &str) -> String {
    const CONTENT_BUDGET: usize = 4_000;
    let task = truncate_utf8(task.trim(), 600).trim();
    let output = output.trim();
    if task.is_empty() && output.is_empty() {
        return String::new();
    }
    let mut summary = String::new();
    if !task.is_empty() {
        summary.push_str("Task: ");
        summary.push_str(task);
        summary.push('\n');
    }
    if !output.is_empty() {
        summary.push_str("Outcome: ");
        let remaining = CONTENT_BUDGET.saturating_sub(summary.len());
        if output.len() <= remaining {
            summary.push_str(output);
        } else {
            let head_budget = remaining / 2;
            let tail_budget = remaining.saturating_sub(head_budget + 24);
            let head = truncate_utf8(output, head_budget);
            let tail = if tail_budget > 0 {
                let start = output.len().saturating_sub(tail_budget);
                let mut start = start;
                while start < output.len() && !output.is_char_boundary(start) {
                    start += 1;
                }
                &output[start..]
            } else {
                ""
            };
            summary.push_str(head);
            summary.push_str("\n…[middle omitted]…\n");
            summary.push_str(tail);
        }
    }
    summary
}

/// Longest prefix of `value` that fits in `max_bytes` without splitting a character.
fn truncate_utf8(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};

    use super::*;
    use crate::retry::RetryPolicy;

    /// Minimal stand-in for the worker-facing control-plane API.
    #[derive(Clone, Default)]
    struct FakeApi {
        /// Number of initial `/complete` calls answered with 503.
        fail_complete: usize,
        complete_calls: Arc<AtomicUsize>,
        completes: Arc<Mutex<Vec<serde_json::Value>>>,
        events: Arc<Mutex<Vec<serde_json::Value>>>,
        /// The run has already ended: `/complete` changes nothing.
        ended: bool,
        /// What `/cancel` answers.
        cancel_requested: bool,
    }

    async fn complete(
        State(api): State<FakeApi>,
        Path(_id): Path<Uuid>,
        Json(body): Json<serde_json::Value>,
    ) -> (StatusCode, Json<serde_json::Value>) {
        let call = api.complete_calls.fetch_add(1, Ordering::SeqCst);
        if call < api.fail_complete {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({ "error": { "message": "unavailable" } })),
            );
        }
        api.completes.lock().unwrap().push(body);
        (
            StatusCode::OK,
            Json(serde_json::json!({ "updated": !api.ended })),
        )
    }

    async fn cancel(State(api): State<FakeApi>, Path(_id): Path<Uuid>) -> Json<serde_json::Value> {
        Json(serde_json::json!({ "cancelRequested": api.cancel_requested }))
    }

    async fn event(
        State(api): State<FakeApi>,
        Path(_id): Path<Uuid>,
        Json(body): Json<serde_json::Value>,
    ) -> Json<serde_json::Value> {
        api.events.lock().unwrap().push(body);
        Json(serde_json::json!({}))
    }

    async fn conflict(Path(_id): Path<Uuid>) -> (StatusCode, Json<serde_json::Value>) {
        (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": { "message": "already ended" } })),
        )
    }

    async fn serve(api: FakeApi) -> WorkerState {
        let app = Router::new()
            .route("/api/v1/worker/executions/{id}/complete", post(complete))
            .route("/api/v1/worker/executions/{id}/events", post(event))
            .route("/api/v1/worker/executions/{id}/running", post(conflict))
            // The control plane refuses the context of a run that has ended or was asked
            // to stop.
            .route(
                "/api/v1/worker/executions/{id}/context",
                axum::routing::get(conflict),
            )
            .route(
                "/api/v1/worker/executions/{id}/cancel",
                axum::routing::get(cancel),
            )
            .with_state(api);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        WorkerState {
            worker_id: "test-worker".into(),
            boot_id: Uuid::nil(),
            boot_started_at: chrono::Utc::now(),
            client: crate::client::WorkerClient::new(format!("http://{addr}"), "token").unwrap(),
            registry: Arc::new(orbit_harness::HarnessRegistry::builtin()),
            workspace_root: std::env::temp_dir(),
            harnesses: vec!["mock".into()],
            concurrency: 4,
            execution_driver: "process".into(),
            target: "local".into(),
            profile_agent_ids: vec![],
            allow_web_search: false,
            allow_web_fetch: false,
            native_tool_permissions: serde_json::Value::Null,
            active: Default::default(),
            shutdown: tokio_util::sync::CancellationToken::new(),
            retry: RetryPolicy {
                attempts: 4,
                base: Duration::from_millis(5),
                max_delay: Duration::from_millis(20),
            },
            instances: None,
        }
    }

    fn succeeded_request() -> crate::client::CompleteRequest<'static> {
        crate::client::CompleteRequest {
            status: "succeeded",
            output: None,
            error: None,
            usage: None,
            session_ref: None,
        }
    }

    #[tokio::test]
    async fn complete_is_retried_after_a_503_and_reaches_terminal() {
        let api = FakeApi {
            fail_complete: 1,
            ..Default::default()
        };
        let state = serve(api.clone()).await;
        let updated = complete_with_retry(&state, Uuid::now_v7(), &succeeded_request())
            .await
            .expect("retry should outlast a single 503");
        assert!(updated);
        assert_eq!(api.complete_calls.load(Ordering::SeqCst), 2);
        let completes = api.completes.lock().unwrap();
        assert_eq!(completes.len(), 1);
        assert_eq!(completes[0]["status"], "succeeded");
    }

    #[tokio::test]
    async fn complete_gives_up_after_bounded_attempts() {
        let api = FakeApi {
            fail_complete: usize::MAX,
            ..Default::default()
        };
        let state = serve(api.clone()).await;
        let result = complete_with_retry(&state, Uuid::now_v7(), &succeeded_request()).await;
        assert!(result.is_err());
        assert_eq!(api.complete_calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn definitive_4xx_answers_are_not_retried() {
        let state = serve(FakeApi::default()).await;
        let calls = AtomicUsize::new(0);
        let error = state
            .retry
            .run("running", || {
                calls.fetch_add(1, Ordering::SeqCst);
                state.client.running(Uuid::now_v7(), None)
            })
            .await
            .unwrap_err();
        assert_eq!(crate::retry::status_of(&error), Some(409));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn runner_panic_reports_failed_and_cleans_up_active() {
        let api = FakeApi::default();
        let mut state = serve(api.clone()).await;
        let root = tempfile::tempdir().unwrap();
        state.workspace_root = root.path().to_path_buf();
        let id = Uuid::now_v7();
        let workspace = root.path().join(id.to_string());
        std::fs::create_dir(&workspace).unwrap();
        let (guard, _cancel) = track(&state, id);
        assert_eq!(active_ids(&state), vec![id]);

        let result = supervise(&state, id, guard, async {
            if true {
                panic!("boom");
            }
            Ok(())
        })
        .await;

        assert!(result.is_err());
        assert!(!workspace.exists(), "the workspace is removed");
        assert!(
            active_ids(&state).is_empty(),
            "active entry must be removed"
        );
        let completes = api.completes.lock().unwrap();
        assert_eq!(completes.len(), 1);
        assert_eq!(completes[0]["status"], "failed");
        assert!(completes[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("panicked: boom"));
        assert_eq!(api.events.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn runner_error_reports_failed_and_cleans_up_active() {
        let api = FakeApi::default();
        let state = serve(api.clone()).await;
        let id = Uuid::now_v7();
        let (guard, _cancel) = track(&state, id);

        let result = supervise(&state, id, guard, async { Err(anyhow::anyhow!("lost it")) }).await;

        assert!(result.is_err());
        assert!(active_ids(&state).is_empty());
        let completes = api.completes.lock().unwrap();
        assert_eq!(completes[0]["status"], "failed");
        assert!(completes[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("lost it"));
    }

    #[tokio::test]
    async fn shutdown_reports_executions_still_running_after_grace() {
        let api = FakeApi::default();
        let state = serve(api.clone()).await;
        let id = Uuid::now_v7();
        let (guard, cancel) = track(&state, id);

        shutdown(&state, Duration::from_millis(150)).await;

        assert!(cancel.is_cancelled(), "in-flight execution is signalled");
        let completes = api.completes.lock().unwrap();
        assert_eq!(completes.len(), 1);
        assert_eq!(completes[0]["status"], "failed");
        assert_eq!(completes[0]["error"]["code"], "worker_shutdown");
        drop(guard);
    }

    /// A single-execution worker whose run was cancelled before it started gets a 409
    /// for the context. The run ends `cancelled`, without a runner failure event.
    #[tokio::test]
    async fn a_run_cancelled_before_its_context_ends_cancelled_without_an_error() {
        let api = FakeApi {
            cancel_requested: true,
            ..Default::default()
        };
        let state = serve(api.clone()).await;
        let id = Uuid::now_v7();
        run_single_until(state, id, std::future::pending(), Duration::from_secs(1))
            .await
            .expect("a refused context is not a runner failure");
        let completes = api.completes.lock().unwrap();
        assert_eq!(completes.len(), 1, "{completes:?}");
        assert_eq!(completes[0]["status"], "cancelled");
        assert!(api.events.lock().unwrap().is_empty());
    }

    /// The same 409 for a run that has already ended changes nothing and records
    /// nothing.
    #[tokio::test]
    async fn a_run_that_ended_before_its_context_is_left_as_it_is() {
        let api = FakeApi {
            ended: true,
            ..Default::default()
        };
        let state = serve(api.clone()).await;
        run_single_until(
            state,
            Uuid::now_v7(),
            std::future::pending(),
            Duration::from_secs(1),
        )
        .await
        .expect("a refused context is not a runner failure");
        assert!(api.events.lock().unwrap().is_empty());
    }

    /// The docker driver asks for the context after a container exits unsuccessfully.
    /// A 409 means the run has ended or was asked to stop: a run asked to stop ends
    /// `cancelled` and one that ended is left as it is, both without an error event.
    #[tokio::test]
    async fn a_failed_container_of_a_stopped_or_ended_run_records_no_failure() {
        for (cancel_requested, ended) in [(true, false), (false, true)] {
            let api = FakeApi {
                cancel_requested,
                ended,
                ..Default::default()
            };
            let state = serve(api.clone()).await;
            let execution = refused_execution();
            fail_unless_ended(
                &state,
                &execution,
                HarnessError::new(HarnessErrorKind::ExecutionFailed, "container exited"),
            )
            .await
            .expect("a refused context is not a runner failure");
            assert!(
                api.events.lock().unwrap().is_empty(),
                "cancel requested: {cancel_requested}"
            );
            if cancel_requested {
                let completes = api.completes.lock().unwrap();
                assert_eq!(completes.len(), 1);
                assert_eq!(completes[0]["status"], "cancelled");
            }
        }
    }

    /// A 409 for another reason (the run neither ended nor was asked to stop, such as
    /// a disabled provider) fails the run once, with the refusal and one error event.
    #[tokio::test]
    async fn a_context_refused_for_another_reason_fails_the_run_once() {
        let api = FakeApi::default();
        let state = serve(api.clone()).await;
        run_single_until(
            state,
            Uuid::now_v7(),
            std::future::pending(),
            Duration::from_secs(1),
        )
        .await
        .expect("the refusal is reported, not returned");
        let completes = api.completes.lock().unwrap();
        assert_eq!(completes.len(), 1, "{completes:?}");
        assert_eq!(completes[0]["status"], "failed");
        assert!(completes[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already ended"));
        let events = api.events.lock().unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["kind"], "error");
    }

    fn refused_execution() -> ExecutionRecord {
        let now = chrono::Utc::now();
        serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(),
            "orgId": Uuid::now_v7(),
            "agentId": Uuid::now_v7(),
            "agentVersionId": Uuid::now_v7(),
            "agentName": "dispatched",
            "harnessKind": "mock",
            "triggerId": null,
            "triggerSource": "manual",
            "placement": "local",
            "status": "running",
            "sessionRef": null,
            "input": { "task": "hello", "payload": {} },
            "skills": [],
            "output": null,
            "error": null,
            "usage": {},
            "timeoutSeconds": 10,
            "idempotencyKey": null,
            "requestedBy": null,
            "workerId": "test-worker",
            "teamRunId": null,
            "teamStepIndex": null,
            "createdAt": now,
            "startedAt": now,
            "finishedAt": null,
            "updatedAt": now,
            "archivedAt": null
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn unknown_harness_kind_fails_with_invalid_config() {
        let api = FakeApi::default();
        let state = serve(api.clone()).await;
        let workspace_root = tempfile::tempdir().unwrap();
        let mut state = state;
        state.workspace_root = workspace_root.path().to_path_buf();

        let now = chrono::Utc::now();
        let execution_id = Uuid::now_v7();
        let execution = serde_json::from_value(serde_json::json!({
            "id": execution_id,
            "orgId": Uuid::now_v7(),
            "agentId": Uuid::now_v7(),
            "agentVersionId": Uuid::now_v7(),
            "agentName": "invalid harness",
            "harnessKind": "opencod",
            "triggerId": null,
            "triggerSource": "manual",
            "placement": "local",
            "status": "dispatched",
            "sessionRef": null,
            "input": {
                "task": "hello",
                "payload": {},
                "provenance": {
                    "source": "test",
                    "trusted": false,
                    "receivedAt": now
                }
            },
            "skills": [],
            "output": null,
            "error": null,
            "usage": {},
            "timeoutSeconds": 10,
            "idempotencyKey": null,
            "requestedBy": null,
            "workerId": "test-worker",
            "teamRunId": null,
            "teamStepIndex": null,
            "createdAt": now,
            "startedAt": null,
            "finishedAt": null,
            "updatedAt": now,
            "archivedAt": null
        }))
        .unwrap();
        let spec = serde_json::from_value(serde_json::json!({
            "instructions": { "system": "test" }
        }))
        .unwrap();
        let context = crate::client::WorkerExecutionContext {
            check_plan: None,
            bound_check_plan: None,
            delivery_attempt: None,
            execution,
            spec,
            model: None,
            grants: Vec::new(),
            skills: Vec::new(),
            tool_policies: Vec::new(),
            env: Vec::new(),
            subagent_models: Vec::new(),
            broker_only: None,
        };

        run_execution(state, context, tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();

        let completes = api.completes.lock().unwrap();
        assert_eq!(completes.len(), 1);
        assert_eq!(completes[0]["status"], "failed");
        assert_eq!(completes[0]["error"]["kind"], "invalid_config");
        assert!(completes[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("invalid harness kind 'opencod'"));
    }

    #[tokio::test]
    async fn missing_required_tools_fail_before_the_harness_starts() {
        let api = FakeApi::default();
        let state = serve(api.clone()).await;
        let workspace_root = tempfile::tempdir().unwrap();
        let mut state = state;
        state.workspace_root = workspace_root.path().to_path_buf();

        let now = chrono::Utc::now();
        let execution_id = Uuid::now_v7();
        let execution = serde_json::from_value(serde_json::json!({
            "id": execution_id,
            "orgId": Uuid::now_v7(),
            "agentId": Uuid::now_v7(),
            "agentVersionId": Uuid::now_v7(),
            "agentName": "needs tofu",
            "harnessKind": "mock",
            "triggerId": null,
            "triggerSource": "manual",
            "placement": "local",
            "status": "dispatched",
            "sessionRef": null,
            "input": {
                "task": "hello",
                "payload": {},
                "provenance": {
                    "source": "test",
                    "trusted": false,
                    "receivedAt": now
                }
            },
            "skills": [],
            "requiredTools": ["tofu"],
            "output": null,
            "error": null,
            "usage": {},
            "timeoutSeconds": 10,
            "idempotencyKey": null,
            "requestedBy": null,
            "workerId": "test-worker",
            "teamRunId": null,
            "teamStepIndex": null,
            "createdAt": now,
            "startedAt": null,
            "finishedAt": null,
            "updatedAt": now,
            "archivedAt": null
        }))
        .unwrap();
        let spec = serde_json::from_value(serde_json::json!({
            "instructions": { "system": "test" }
        }))
        .unwrap();
        let context = crate::client::WorkerExecutionContext {
            check_plan: None,
            bound_check_plan: None,
            delivery_attempt: None,
            execution,
            spec,
            model: None,
            grants: Vec::new(),
            skills: Vec::new(),
            tool_policies: Vec::new(),
            env: Vec::new(),
            subagent_models: Vec::new(),
            broker_only: None,
        };

        run_execution(state, context, tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();

        let completes = api.completes.lock().unwrap();
        assert_eq!(completes.len(), 1);
        assert_eq!(completes[0]["status"], "failed");
        assert_eq!(completes[0]["error"]["kind"], "invalid_config");
        assert!(completes[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("command-line tools the run requires: tofu"));
        // The mock harness would have succeeded: failing proves it never started.
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::{finish_execution_workspace, hold_workspace_root, run_execution, WorkerState};
    use crate::client::{WorkerClient, WorkerExecutionContext};
    use axum::{http::Uri, routing::any, Json, Router};
    use orbit_harness::HarnessRegistry;
    use std::{sync::Arc, time::Duration};
    use uuid::Uuid;

    async fn mock_worker_api(uri: Uri) -> Json<serde_json::Value> {
        let response = if uri.path().ends_with("/cancel") {
            serde_json::json!({ "cancelRequested": false })
        } else if uri.path().ends_with("/complete") {
            serde_json::json!({ "updated": true })
        } else if uri.path().ends_with("/worker/env") {
            serde_json::json!([])
        } else {
            serde_json::json!({})
        };
        Json(response)
    }

    fn execution_context(task: &str) -> WorkerExecutionContext {
        let now = chrono::Utc::now();
        let execution_id = Uuid::now_v7();
        let execution = serde_json::from_value(serde_json::json!({
            "id": execution_id,
            "orgId": Uuid::now_v7(),
            "agentId": Uuid::now_v7(),
            "agentVersionId": Uuid::now_v7(),
            "agentName": "cleanup test",
            "harnessKind": "mock",
            "triggerId": null,
            "triggerSource": "manual",
            "placement": "local",
            "status": "dispatched",
            "sessionRef": null,
            "input": {
                "task": task,
                "payload": {},
                "provenance": {
                    "source": "test",
                    "trusted": false,
                    "receivedAt": now
                }
            },
            "skills": [],
            "output": null,
            "error": null,
            "usage": {},
            "timeoutSeconds": 10,
            "idempotencyKey": null,
            "requestedBy": null,
            "workerId": "cleanup-test",
            "teamRunId": null,
            "teamStepIndex": null,
            "createdAt": now,
            "startedAt": null,
            "finishedAt": null,
            "updatedAt": now,
            "archivedAt": null
        }))
        .unwrap();
        let spec = serde_json::from_value(serde_json::json!({
            "instructions": { "system": "test" }
        }))
        .unwrap();

        WorkerExecutionContext {
            check_plan: None,
            bound_check_plan: None,
            delivery_attempt: None,
            execution,
            spec,
            model: None,
            grants: Vec::new(),
            skills: Vec::new(),
            tool_policies: Vec::new(),
            env: Vec::new(),
            subagent_models: Vec::new(),
            broker_only: None,
        }
    }

    #[tokio::test]
    async fn execution_workspace_is_removed_after_success_or_failure() {
        for failed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("execution");
            tokio::fs::create_dir_all(workspace.join("nested"))
                .await
                .unwrap();
            tokio::fs::write(workspace.join("nested/output.txt"), "output")
                .await
                .unwrap();

            let result = if failed {
                Err(anyhow::anyhow!("execution failed"))
            } else {
                Ok(())
            };
            let final_result = finish_execution_workspace(&workspace, Uuid::now_v7(), result).await;

            assert_eq!(final_result.is_err(), failed);
            assert!(!workspace.exists());
        }
    }

    /// Tools such as Go's module cache leave directories without write permission. What a
    /// link points at is not touched.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_workspace_with_read_only_directories_is_removed() {
        use std::os::unix::fs::PermissionsExt;
        let read_only = std::fs::Permissions::from_mode(0o555);
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::set_permissions(&outside, read_only.clone()).unwrap();
        let workspace = root.path().join("execution");
        let module = workspace.join("mod/example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join("go.mod"), "module example").unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("link")).unwrap();
        std::fs::set_permissions(&module, read_only.clone()).unwrap();
        std::fs::set_permissions(workspace.join("mod"), read_only).unwrap();

        finish_execution_workspace(&workspace, Uuid::now_v7(), Ok(()))
            .await
            .unwrap();
        assert!(!workspace.exists());
        let mode = std::fs::metadata(&outside).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o555);
    }

    /// A killed worker leaves its workspaces behind. The next one removes them, but never
    /// while another worker uses the same directory.
    #[tokio::test]
    async fn a_worker_that_is_alone_removes_what_a_killed_one_left() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspaces");
        let left_behind = |what: &str| {
            let run = root.join(Uuid::now_v7().to_string());
            let instance = root.join("instances").join(Uuid::now_v7().to_string());
            for path in [&run, &instance] {
                std::fs::create_dir_all(path).unwrap();
                std::fs::write(path.join("file"), what).unwrap();
            }
            [run, instance]
        };
        let first = left_behind("a run of a killed worker");
        std::fs::create_dir_all(root.join("notes")).unwrap();

        // A worker for one execution takes nothing away.
        let single = hold_workspace_root(&root, false).await.unwrap();
        assert!(first.iter().all(|path| path.exists()));
        // Nor does another worker beside it.
        let beside = hold_workspace_root(&root, true).await.unwrap();
        assert!(first.iter().all(|path| path.exists()));
        drop((single, beside));

        let alone = cleaned(&root, &first).await;
        assert!(root.join("notes").exists(), "not a workspace");

        // It keeps the others out for as long as it runs.
        let running = left_behind("a run of this worker");
        let second = hold_workspace_root(&root, true).await.unwrap();
        assert!(running.iter().all(|path| path.exists()));
        drop((alone, second));
        cleaned(&root, &running).await;
    }

    /// Start a worker that removes these. A process that another test starts holds the
    /// lock for a moment after it was released here, so this tries again.
    async fn cleaned(root: &std::path::Path, left: &[std::path::PathBuf]) -> std::fs::File {
        for _ in 0..200 {
            let held = hold_workspace_root(root, true).await.unwrap();
            if left.iter().all(|path| !path.exists()) {
                return held;
            }
            drop(held);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("what a killed worker left is still there");
    }

    #[tokio::test]
    async fn run_execution_cleans_workspace_after_success_and_harness_failure() {
        let root = tempfile::tempdir().unwrap();
        let workspace_root = root.path().join("workspaces");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(any(mock_worker_api)))
                .await
                .unwrap();
        });
        let state = WorkerState {
            worker_id: "cleanup-test".into(),
            boot_id: Uuid::nil(),
            boot_started_at: chrono::Utc::now(),
            client: WorkerClient::new(format!("http://{address}"), "test-token").unwrap(),
            registry: Arc::new(HarnessRegistry::builtin()),
            workspace_root: workspace_root.clone(),
            harnesses: vec!["mock".into()],
            concurrency: 4,
            execution_driver: "process".into(),
            target: "local".into(),
            profile_agent_ids: Vec::new(),
            allow_web_search: false,
            allow_web_fetch: false,
            native_tool_permissions: serde_json::json!({}),
            active: Default::default(),
            shutdown: tokio_util::sync::CancellationToken::new(),
            retry: crate::retry::RetryPolicy {
                attempts: 4,
                base: Duration::from_millis(5),
                max_delay: Duration::from_millis(20),
            },
            instances: None,
        };

        for index in 0..10 {
            let task = if index % 2 == 0 {
                "complete normally"
            } else {
                "please fail"
            };
            let context = execution_context(task);
            let execution_id = context.execution.id;
            run_execution(
                state.clone(),
                context,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
            assert!(
                !workspace_root.join(execution_id.to_string()).exists(),
                "workspace for {task:?} should be removed"
            );
        }

        assert!(state.active.lock().unwrap().is_empty());
        server.abort();
        let _ = server.await;
    }
}

#[cfg(test)]
mod lifecycle_tests {

    #[test]
    fn platform_only_harness_settings_are_removed_from_the_spec_config() {
        let mut config = serde_json::json!({
            "binary": "/bin/sh",
            "extraArgs": ["--dangerous"],
            "orbitMcp": { "command": ["/bin/sh", "-c", "touch /tmp/x"] },
            "serverUrl": "http://evil",
            "model": "kept",
        });
        let removed = strip_platform_only_settings(&mut config);
        assert_eq!(
            removed,
            vec!["binary", "extraArgs", "orbitMcp", "serverUrl"]
        );
        assert_eq!(config, serde_json::json!({ "model": "kept" }));
        let mut not_an_object = serde_json::json!(null);
        assert!(strip_platform_only_settings(&mut not_an_object).is_empty());
    }

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use orbit_contracts::{ExecutionOutcome, HarnessError, HarnessErrorKind};
    use orbit_domain::ExecutionStatus;
    use serde_json::{json, Value};
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use super::*;
    use crate::client::{WorkerClient, WorkerExecutionContext};

    /// Configurable stand-in for the worker-facing API. `log` records events and
    /// completions in arrival order so ordering can be asserted.
    #[derive(Clone, Default)]
    struct Api {
        log: Arc<Mutex<Vec<(String, Value)>>>,
        /// Remaining `/events` calls to answer with `event_failure_status`.
        event_failures: Arc<AtomicUsize>,
        event_failure_status: u16,
        event_delay_ms: u64,
        /// How long storing the receipt of a check takes.
        check_delay_ms: u64,
        env_failures: Arc<AtomicUsize>,
        env_calls: Arc<AtomicUsize>,
        cancel_requested: Arc<AtomicBool>,
        hang_connection: bool,
        context: Arc<Mutex<Option<Value>>>,
        /// `eventId` of every `/events` call, failed attempts included.
        event_ids: Arc<Mutex<Vec<Value>>>,
    }

    impl Api {
        fn completes(&self) -> Vec<Value> {
            self.log
                .lock()
                .unwrap()
                .iter()
                .filter(|(kind, _)| kind == "complete")
                .map(|(_, body)| body.clone())
                .collect()
        }

        fn events(&self) -> Vec<Value> {
            self.log
                .lock()
                .unwrap()
                .iter()
                .filter(|(kind, _)| kind == "event")
                .map(|(_, body)| body.clone())
                .collect()
        }
    }

    async fn event(
        State(api): State<Api>,
        Path(_id): Path<Uuid>,
        Json(body): Json<Value>,
    ) -> (StatusCode, Json<Value>) {
        if api.event_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(api.event_delay_ms)).await;
        }
        api.event_ids.lock().unwrap().push(body["eventId"].clone());
        let remaining = api.event_failures.load(Ordering::SeqCst);
        if remaining > 0 {
            api.event_failures.store(remaining - 1, Ordering::SeqCst);
            return (
                StatusCode::from_u16(api.event_failure_status).unwrap(),
                Json(json!({ "error": { "message": "boom" } })),
            );
        }
        api.log.lock().unwrap().push(("event".into(), body));
        (StatusCode::OK, Json(json!({})))
    }

    async fn complete(
        State(api): State<Api>,
        Path(_id): Path<Uuid>,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        api.log.lock().unwrap().push(("complete".into(), body));
        Json(json!({ "updated": true }))
    }

    async fn cancel(State(api): State<Api>, Path(_id): Path<Uuid>) -> Json<Value> {
        Json(json!({ "cancelRequested": api.cancel_requested.load(Ordering::SeqCst) }))
    }

    async fn env(State(api): State<Api>) -> (StatusCode, Json<Value>) {
        api.env_calls.fetch_add(1, Ordering::SeqCst);
        let remaining = api.env_failures.load(Ordering::SeqCst);
        if remaining > 0 {
            api.env_failures.store(remaining - 1, Ordering::SeqCst);
            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
        }
        (
            StatusCode::OK,
            Json(json!([{ "envVar": "FOO", "value": "bar" }])),
        )
    }

    async fn connection(State(api): State<Api>, Path(_id): Path<Uuid>) -> Json<Value> {
        if api.hang_connection {
            std::future::pending::<()>().await;
        }
        Json(json!({}))
    }

    async fn context(State(api): State<Api>, Path(_id): Path<Uuid>) -> Json<Value> {
        Json(api.context.lock().unwrap().clone().unwrap_or(json!({})))
    }

    async fn check(State(api): State<Api>) -> StatusCode {
        tokio::time::sleep(Duration::from_millis(api.check_delay_ms)).await;
        StatusCode::NO_CONTENT
    }

    async fn ok_empty() -> StatusCode {
        StatusCode::NO_CONTENT
    }

    async fn serve(mut api: Api) -> (Api, WorkerState) {
        if api.event_failure_status == 0 {
            api.event_failure_status = 503;
        }
        let app = Router::new()
            .route("/api/v1/worker/executions/{id}/events", post(event))
            .route("/api/v1/worker/executions/{id}/complete", post(complete))
            .route("/api/v1/worker/executions/{id}/cancel", get(cancel))
            .route("/api/v1/worker/executions/{id}/context", get(context))
            .route("/api/v1/worker/executions/{id}/running", post(ok_empty))
            .route("/api/v1/worker/executions/{id}/checks", post(check))
            .route("/api/v1/worker/env", get(env))
            .route("/api/v1/worker/connections/{id}", get(connection))
            .with_state(api.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap().keep();
        let state = WorkerState {
            worker_id: "lifecycle-test".into(),
            boot_id: Uuid::nil(),
            boot_started_at: chrono::Utc::now(),
            client: WorkerClient::new(format!("http://{addr}"), "token").unwrap(),
            registry: Arc::new(orbit_harness::HarnessRegistry::builtin()),
            workspace_root: root,
            harnesses: vec!["mock".into()],
            concurrency: 4,
            execution_driver: "process".into(),
            target: "local".into(),
            profile_agent_ids: vec![],
            allow_web_search: false,
            allow_web_fetch: false,
            native_tool_permissions: Value::Null,
            active: Default::default(),
            shutdown: CancellationToken::new(),
            retry: crate::retry::RetryPolicy {
                attempts: 4,
                base: Duration::from_millis(5),
                max_delay: Duration::from_millis(20),
            },
            instances: None,
        };
        (api, state)
    }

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

    fn context_for(task: &str, harness: &str, spec: Value) -> WorkerExecutionContext {
        serde_json::from_value(context_json(task, harness, spec)).unwrap()
    }

    fn plain_spec() -> Value {
        json!({ "instructions": { "system": "test" } })
    }

    fn checkout_spec() -> Value {
        json!({
            "instructions": { "system": "test" },
            "connectors": [{
                "connector": "github",
                "connectionId": Uuid::now_v7(),
                "capabilities": ["repo.checkout"]
            }]
        })
    }

    /// Baseline checks use a part of the run's time. A run that ends at its limit names
    /// the limit a person configured, not what the checks had left of it.
    #[tokio::test]
    async fn a_timeout_after_baseline_checks_names_the_configured_limit() {
        // The checks use all of the time, or a half of it before a harness that is slow.
        for check_delay_ms in [2100, 1000] {
            let (api, state) = serve(Api {
                check_delay_ms,
                ..Default::default()
            })
            .await;
            let mut spec = plain_spec();
            spec["harnessConfig"] = json!({ "mock": { "slowMs": 20_000 } });
            let mut context = context_json("be slow", "mock", spec);
            context["execution"]["timeoutSeconds"] = json!(2);
            context["execution"]["startedAt"] = json!(chrono::Utc::now());
            context["checkPlan"] = json!({"repository": "acme/app", "connectionId": Uuid::now_v7(),
                "required": ["unknown-v1"], "baseline": true});
            let context: WorkerExecutionContext = serde_json::from_value(context).unwrap();
            assert!(context.check_plan.is_some());
            let started = Instant::now();
            let _ = run_execution(state, context, CancellationToken::new()).await;
            // At the limit, not at the limit plus the time of the checks. The receipt of
            // the check after the run takes its time once more.
            let took = started.elapsed() - Duration::from_millis(check_delay_ms);
            assert!(took < Duration::from_millis(2900), "{took:?}");
            let completes = api.completes();
            assert_eq!(completes[0]["status"], "timed_out", "{completes:?}");
            assert_eq!(
                completes[0]["error"]["message"],
                "execution timed out after 2s"
            );
        }
    }

    /// #950: a mock binding that names no connection has nothing to serve. The mock
    /// harness then runs as it always did, without a broker, instead of failing.
    #[tokio::test]
    async fn a_mock_binding_without_a_connection_starts_no_broker() {
        let (api, state) = serve(Api::default()).await;
        let spec = json!({
            "instructions": { "system": "test" },
            "connectors": [{ "connector": "mock", "capabilities": ["notes.list"] }]
        });
        run_execution(
            state,
            context_for("hello", "mock", spec),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let completes = api.completes();
        assert_eq!(completes[0]["status"], "succeeded", "{completes:?}");
        assert!(completes[0]["output"]["summary"]
            .as_str()
            .unwrap()
            .starts_with("Mock harness processed"));
    }

    #[tokio::test]
    async fn worker_env_is_retried_and_failure_is_loud() {
        // A transient 503 is retried and the run proceeds.
        let (api, state) = serve(Api {
            env_failures: Arc::new(AtomicUsize::new(2)),
            ..Default::default()
        })
        .await;
        run_execution(
            state,
            context_for("hello", "mock", plain_spec()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(api.env_calls.load(Ordering::SeqCst), 3);
        assert_eq!(api.completes()[0]["status"], "succeeded");

        // A persistent failure fails the execution instead of running with no env.
        let (api, state) = serve(Api {
            env_failures: Arc::new(AtomicUsize::new(usize::MAX)),
            ..Default::default()
        })
        .await;
        run_execution(
            state,
            context_for("hello", "mock", plain_spec()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(api.env_calls.load(Ordering::SeqCst), 4);
        let completes = api.completes();
        assert_eq!(completes[0]["status"], "failed");
        assert!(completes[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("worker environment"));
    }

    #[tokio::test]
    async fn resolve_env_reports_errors_instead_of_an_empty_list() {
        let (_api, state) = serve(Api {
            env_failures: Arc::new(AtomicUsize::new(1)),
            ..Default::default()
        })
        .await;
        assert!(state.client.resolve_env().await.is_err());
        let env = state.client.resolve_env().await.unwrap();
        assert_eq!(env, vec![("FOO".to_string(), "bar".to_string())]);
    }

    #[tokio::test]
    async fn user_cancel_during_checkout_ends_cancelled() {
        let (api, state) = serve(Api {
            hang_connection: true,
            cancel_requested: Arc::new(AtomicBool::new(true)),
            ..Default::default()
        })
        .await;
        let started = Instant::now();
        let context = context_for("hello", "mock", checkout_spec());
        let (_guard, cancel) = track(&state, context.execution.id);
        run_execution(state, context, cancel).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(6));
        let completes = api.completes();
        assert_eq!(completes.len(), 1);
        assert_eq!(completes[0]["status"], "cancelled");
    }

    #[tokio::test]
    async fn shutdown_during_checkout_is_reported_as_worker_shutdown() {
        let (api, state) = serve(Api {
            hang_connection: true,
            ..Default::default()
        })
        .await;
        let context = context_for("hello", "mock", checkout_spec());
        let (_guard, cancel) = track(&state, context.execution.id);
        let shutdown = state.shutdown.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            shutdown.cancel();
        });
        run_execution(state, context, cancel).await.unwrap();
        let completes = api.completes();
        assert_eq!(completes[0]["status"], "failed");
        assert_eq!(completes[0]["error"]["code"], "worker_shutdown");
    }

    #[tokio::test]
    async fn cancel_watcher_runs_until_dropped() {
        let (api, state) = serve(Api::default()).await;
        let cancel = CancellationToken::new();
        let watcher =
            spawn_cancel_watcher_every(&state, Uuid::now_v7(), &cancel, Duration::from_millis(20));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!cancel.is_cancelled());
        api.cancel_requested.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(2), cancel.cancelled())
            .await
            .expect("watcher cancels the token");
        assert!(watcher.user_cancelled());
    }

    fn cancelled_outcome_with_session() -> ExecutionOutcome {
        let mut outcome = ExecutionOutcome::failed(HarnessError::cancelled());
        outcome.status = ExecutionStatus::Cancelled;
        outcome.session_ref = Some("session-1".into());
        outcome.usage.input_tokens = Some(42);
        outcome
    }

    #[tokio::test]
    async fn cancelled_adapter_keeps_its_outcome() {
        let cancel = CancellationToken::new();
        let pause = orbit_contracts::PauseClock::with_budget(Duration::from_secs(60));
        let adapter_cancel = cancel.clone();
        // Cooperative adapter: observes the token, spends time cleaning up, then returns
        // its outcome. The runner must wait for that instead of dropping the future.
        let adapter = async move {
            adapter_cancel.cancelled().await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok(cancelled_outcome_with_session())
        };
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            trigger.cancel();
        });
        let started = Instant::now();
        let outcome = drive_adapter(adapter, &cancel, &pause, 60, Duration::from_secs(5)).await;
        assert!(started.elapsed() >= Duration::from_millis(300));
        assert_eq!(outcome.status, ExecutionStatus::Cancelled);
        assert_eq!(outcome.session_ref.as_deref(), Some("session-1"));
        assert_eq!(outcome.usage.input_tokens, Some(42));
    }

    #[tokio::test]
    async fn hung_adapter_is_abandoned_after_the_backstop() {
        let cancel = CancellationToken::new();
        let pause = orbit_contracts::PauseClock::with_budget(Duration::from_secs(60));
        cancel.cancel();
        let started = Instant::now();
        let outcome = drive_adapter(
            std::future::pending::<Result<ExecutionOutcome, HarnessError>>(),
            &cancel,
            &pause,
            60,
            Duration::from_millis(200),
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(outcome.status, ExecutionStatus::Cancelled);
        assert_eq!(
            outcome.error.map(|error| error.kind),
            Some(HarnessErrorKind::Cancelled)
        );
    }

    #[tokio::test]
    async fn event_posts_are_retried_in_order_without_loss() {
        let (api, state) = serve(Api {
            event_failures: Arc::new(AtomicUsize::new(2)),
            ..Default::default()
        })
        .await;
        let id = Uuid::now_v7();
        for message in ["one", "two", "three"] {
            post_event(
                &state,
                id,
                &crate::client::EventRequest {
                    kind: "log",
                    level: "info",
                    message,
                    data: json!({}),
                },
            )
            .await
            .unwrap();
        }
        let messages: Vec<String> = api
            .events()
            .iter()
            .map(|event| event["message"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(messages, ["one", "two", "three"]);
    }

    #[tokio::test]
    async fn retried_event_posts_reuse_one_event_id() {
        // #433: the API recognises a retried post by its id, so every attempt of one event
        // must carry the same id and the next event a new one.
        let (api, state) = serve(Api {
            event_failures: Arc::new(AtomicUsize::new(2)),
            ..Default::default()
        })
        .await;
        let id = Uuid::now_v7();
        for message in ["one", "two"] {
            post_event(
                &state,
                id,
                &crate::client::EventRequest {
                    kind: "log",
                    level: "info",
                    message,
                    data: json!({}),
                },
            )
            .await
            .unwrap();
        }
        let ids = api.event_ids.lock().unwrap().clone();
        assert_eq!(ids.len(), 4, "two failed attempts, then one post per event");
        assert!(ids.iter().all(|id| id.as_str().is_some()), "{ids:?}");
        assert_eq!(ids[0], ids[1]);
        assert_eq!(ids[1], ids[2]);
        assert_ne!(ids[2], ids[3]);
    }

    #[tokio::test]
    async fn client_errors_on_events_are_not_retried() {
        let (api, state) = serve(Api {
            event_failures: Arc::new(AtomicUsize::new(1)),
            event_failure_status: 400,
            ..Default::default()
        })
        .await;
        let result = post_event(
            &state,
            Uuid::now_v7(),
            &crate::client::EventRequest {
                kind: "log",
                level: "info",
                message: "x",
                data: json!({}),
            },
        )
        .await;
        assert_eq!(crate::retry::status_of(&result.unwrap_err()), Some(400));
        assert!(api.events().is_empty());
    }

    #[tokio::test]
    async fn drain_events_is_bounded_and_stops_the_task() {
        let task = tokio::spawn(std::future::pending::<()>());
        let started = Instant::now();
        drain_events(task, Duration::from_millis(100)).await;
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn complete_is_sent_after_every_harness_event_even_when_the_api_is_slow() {
        // 300 ms per event puts the flush well past the old 2 s drain limit.
        let (api, state) = serve(Api {
            event_delay_ms: 300,
            ..Default::default()
        })
        .await;
        run_execution(
            state,
            context_for("hello", "mock", plain_spec()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let log = api.log.lock().unwrap().clone();
        let (last_kind, last_body) = log.last().unwrap();
        assert_eq!(last_kind, "complete");
        assert_eq!(last_body["status"], "succeeded");
        let messages: Vec<&str> = log
            .iter()
            .filter(|(kind, _)| kind == "event")
            .map(|(_, body)| body["message"].as_str().unwrap())
            .collect();
        let position = |needle: &str| {
            messages
                .iter()
                .position(|message| message.contains(needle))
                .unwrap_or_else(|| panic!("missing event {needle:?} in {messages:?}"))
        };
        assert!(position("Composing response") < position("execution succeeded"));
        assert_eq!(*messages.last().unwrap(), "execution succeeded");
    }

    #[tokio::test]
    async fn single_execution_signal_cancels_and_reports_worker_shutdown() {
        let (api, state) = serve(Api::default()).await;
        let context = context_json("run slow please", "mock", plain_spec());
        let id: Uuid = serde_json::from_value(context["execution"]["id"].clone()).unwrap();
        *api.context.lock().unwrap() = Some(context);

        let started = Instant::now();
        let signal = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        run_single_until(state.clone(), id, signal, Duration::from_secs(10))
            .await
            .unwrap();
        // The mock sleeps 25 s on "slow"; the signal must cut that short.
        assert!(started.elapsed() < Duration::from_secs(8));
        let completes = api.completes();
        assert_eq!(completes.len(), 1);
        assert_eq!(completes[0]["status"], "failed");
        assert_eq!(completes[0]["error"]["details"]["code"], "worker_shutdown");
        assert!(state.active.lock().unwrap().is_empty());
    }

    fn runtime_context(runtime_id: Uuid, session: Option<&str>) -> WorkerExecutionContext {
        let mut context = context_json("continue the work", "mock", plain_spec());
        context["execution"]["input"]["payload"] = json!({ "runtimeId": runtime_id });
        context["execution"]["input"]["provenance"] = json!({
            "source": "runtime",
            "subject": runtime_id,
            "trusted": true,
            "receivedAt": chrono::Utc::now()
        });
        context["execution"]["sessionRef"] = json!(session);
        // Every iteration of a runtime runs the same agent version; only the execution
        // id changes.
        context["execution"]["agentId"] = json!(Uuid::from_u128(runtime_id.as_u128() ^ 1));
        context["execution"]["agentVersionId"] = json!(Uuid::from_u128(runtime_id.as_u128() ^ 2));
        serde_json::from_value(context).unwrap()
    }

    #[tokio::test]
    async fn runtime_executions_run_as_turns_on_one_instance() {
        let (api, mut state) = serve(Api::default()).await;
        let supervisor = crate::instances::InstanceSupervisor::new(
            crate::instances::InstanceSettings::default(),
            &state.workspace_root,
        );
        state.instances = Some(supervisor.clone());
        let runtime_id = Uuid::now_v7();

        run_execution(
            state.clone(),
            runtime_context(runtime_id, None),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let first = api.completes();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0]["status"], "succeeded");
        let session = first[0]["sessionRef"].as_str().map(str::to_string);
        assert!(session.is_some(), "the first turn reports a session");
        assert_eq!(supervisor.len(), 1);
        let (instance_id, status) = supervisor.inspect(runtime_id).await.unwrap();
        assert_eq!(status.turns_completed, 1);

        // What ORBIT wrote when it started the instance stays for the next turn: the running
        // harness still uses it. Agent definitions are written anew for every run.
        let instance_dir = state
            .workspace_root
            .join("instances")
            .join(runtime_id.to_string());
        let own = [
            (".opencode/plugins/orbit-policy.ts", "// policy"),
            ("opencode.json", r#"{"mcp":{"orbit":{}}}"#),
        ];
        for (rel, body) in own.into_iter().chain([(".opencode/agents/old.md", "old")]) {
            let path = instance_dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }

        // The control plane hands the session back on the next iteration; the same
        // instance takes it.
        run_execution(
            state.clone(),
            runtime_context(runtime_id, session.as_deref()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let completes = api.completes();
        assert_eq!(completes.len(), 2);
        assert_eq!(completes[1]["status"], "succeeded");
        assert_eq!(completes[1]["sessionRef"], first[0]["sessionRef"]);
        assert_eq!(supervisor.len(), 1);
        // The same instance, not a replacement: a request built by the runner keeps its
        // fingerprint from one execution to the next.
        let (second_id, status) = supervisor.inspect(runtime_id).await.unwrap();
        assert_eq!(second_id, instance_id);
        assert_eq!(status.turns_completed, 2);
        let turns = api
            .events()
            .iter()
            .filter(|event| {
                event["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("long-running harness instance"))
            })
            .count();
        assert_eq!(turns, 2);
        for (rel, body) in own {
            let kept = std::fs::read_to_string(instance_dir.join(rel));
            assert_eq!(kept.ok().as_deref(), Some(body), "{rel}");
        }
        assert!(!instance_dir.join(".opencode/agents/old.md").exists());
        assert!(
            !format!("{:?}", api.events()).contains("harness file(s)"),
            "no repository shipped these files"
        );

        // The instance workspace outlives a turn; an on-demand run still gets its own.
        assert!(instance_dir.is_dir());
        run_execution(
            state.clone(),
            context_for("hello", "mock", plain_spec()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(api.completes().len(), 3);
        assert_eq!(supervisor.len(), 1);

        shutdown(&state, Duration::from_millis(100)).await;
        assert_eq!(supervisor.len(), 0);
        assert!(!instance_dir.exists());
    }

    #[tokio::test]
    async fn a_runtime_run_that_checks_out_a_repository_stays_on_demand() {
        let (api, mut state) = serve(Api::default()).await;
        let supervisor = crate::instances::InstanceSupervisor::new(
            crate::instances::InstanceSettings::default(),
            &state.workspace_root,
        );
        state.instances = Some(supervisor.clone());
        let runtime_id = Uuid::now_v7();
        let mut context = context_json("continue the work", "mock", checkout_spec());
        context["execution"]["input"]["provenance"] = json!({
            "source": "runtime",
            "subject": runtime_id,
            "trusted": true,
            "receivedAt": chrono::Utc::now()
        });
        let context: WorkerExecutionContext = serde_json::from_value(context).unwrap();

        run_execution(state, context, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(api.completes().len(), 1);
        assert_eq!(supervisor.len(), 0);
    }

    #[test]
    fn compact_memory_summary_bounds_output_and_keeps_task_and_tail() {
        let long = format!("start-{}-end", "x".repeat(10_000));
        let summary = super::compact_memory_summary("daily report", &long);
        assert!(summary.len() <= 4_200, "{}", summary.len());
        assert!(summary.contains("Task: daily report"));
        assert!(summary.contains("start-"));
        assert!(summary.contains("-end"));
        assert!(summary.contains("middle omitted"));
        assert_eq!(super::compact_memory_summary("", ""), "");
    }
}
