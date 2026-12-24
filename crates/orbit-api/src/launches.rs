//! Worker launch lifecycle: calls to the optional `orbit-launcher` service, launch status
//! refresh and the executions a terminated launch leaves behind.
//!
//! The API stores launch intent and status, but never receives Docker socket or
//! Kubernetes privileges. The launcher exposes a small internal HTTP surface.

use crate::error::ApiError;
use crate::state::AppState;
use axum::http::StatusCode;
use futures::StreamExt;
use orbit_security::AuthContext;
use orbit_store::WorkerLaunch;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LauncherRequest {
    launch_id: Uuid,
    profile_id: Uuid,
    name: String,
    harness_kind: String,
    target: String,
    execution_driver: String,
    image: String,
    image_tag: String,
    auth_secret_name: Option<String>,
    env: serde_json::Value,
    resources: serde_json::Value,
    api_url: String,
    worker_token: String,
    worker_id: String,
    /// Fixed replica count for a long-lived Kubernetes Deployment; 1 for Jobs/Docker.
    replicas: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    ca_secret_name: Option<String>,
    ca_secret_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    single_execution_id: Option<Uuid>,
    /// Execution timeout; the launcher derives the Job `activeDeadlineSeconds` from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_seconds: Option<u64>,
    /// Catalog tools to deliver. The launcher picks the tools image and checks the slugs
    /// against its own policy.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LauncherStatus {
    status: String,
    #[serde(default)]
    runtime_id: Option<String>,
    #[serde(default)]
    worker_id: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    termination: Option<orbit_contracts::WorkerTermination>,
}

fn launcher(state: &AppState) -> Result<(&str, &str), ApiError> {
    match (&state.launcher_url, &state.launcher_token) {
        (Some(url), Some(token)) => Ok((url.trim_end_matches('/'), token)),
        _ => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "launcher_unavailable",
            "no worker launcher is configured for this deployment",
        )),
    }
}

pub(crate) async fn call_launcher<T: for<'de> Deserialize<'de>>(
    state: &AppState,
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<T, ApiError> {
    let (url, token) = launcher(state)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(if path.contains("/drain?") {
            45
        } else {
            20
        }))
        .build()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let mut request = client
        .request(method, format!("{url}{path}"))
        .bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.map_err(|error| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "launcher_error",
            format!("worker launcher request failed: {error}"),
        )
    })?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "launcher_error",
            format!("worker launcher returned {status}: {body}"),
        ));
    }
    response.json().await.map_err(|error| {
        ApiError::new(StatusCode::BAD_GATEWAY, "launcher_error", error.to_string())
    })
}

/// Kubernetes can briefly report `CreateContainerConfigError` while the per-launch env
/// Secret is being created right after its workload. Do not treat that startup window as
/// a terminal failure; real failures still fail after this grace period.
const LAUNCH_START_GRACE_SECONDS: i64 = 60;

fn in_launch_start_grace(launch: &WorkerLaunch, status: &LauncherStatus) -> bool {
    if chrono::Utc::now() - launch.created_at
        >= chrono::Duration::seconds(LAUNCH_START_GRACE_SECONDS)
    {
        return false;
    }
    // The row exists before the launcher has created the workload, and `started_at` is set
    // once the launcher has answered. A status read in between finds nothing and says
    // "stopped" about a worker that is about to run (#950).
    if status.status == "stopped" {
        return launch.started_at.is_none();
    }
    let transient = status.termination.as_ref().is_some_and(|termination| {
        termination.reason == orbit_contracts::WorkerTerminationReason::WorkerDidNotStart
    }) || status
        .error
        .as_deref()
        .is_some_and(|error| error.contains("CreateContainerConfigError"));
    status.status == "failed" && transient
}

/// Remove the workload of an ended launch and revoke its token. A launcher outage must not
/// keep the token active; a workload that was not removed stays due for a later pass.
/// Returns whether it is gone.
async fn cleanup_ended_launch(state: &AppState, launch: &WorkerLaunch) -> bool {
    if let Some(token_id) = launch.worker_token_id {
        match state
            .store
            .revoke_worker_token(launch.org_id, token_id)
            .await
        {
            // Not found: revoked before.
            Ok(()) | Err(orbit_store::StoreError::NotFound(_)) => {}
            Err(error) => {
                tracing::warn!(launch_id = %launch.id, %error, "could not revoke ended launch token");
            }
        }
    }
    let stopped = call_launcher::<serde_json::Value>(
        state,
        reqwest::Method::POST,
        &format!("/launches/{}/stop?target={}", launch.id, launch.target),
        Some(serde_json::json!({})),
    )
    .await;
    if let Err(error) = &stopped {
        tracing::warn!(launch_id = %launch.id, %error, "could not remove ended worker workload");
    }
    if let Err(error) = state
        .store
        .record_worker_launch_removal(launch.id, stopped.is_ok())
        .await
    {
        tracing::warn!(launch_id = %launch.id, %error, "could not note the removal of a worker workload");
    }
    stopped.is_ok()
}

pub(crate) async fn refresh(state: &AppState, launch: WorkerLaunch) -> WorkerLaunch {
    if !matches!(launch.status.as_str(), "pending" | "starting" | "running") {
        return launch;
    }
    let (url, token) = match (&state.launcher_url, &state.launcher_token) {
        (Some(url), Some(token)) => (url.trim_end_matches('/'), token),
        _ => return launch,
    };
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
    {
        Ok(client) => client,
        Err(_) => return launch,
    };
    let response = client
        .get(format!(
            "{url}/launches/{}?target={}",
            launch.id, launch.target
        ))
        .bearer_auth(token)
        .send()
        .await;
    let Ok(response) = response else {
        return launch;
    };
    let Ok(status) = response.json::<LauncherStatus>().await else {
        return launch;
    };
    if in_launch_start_grace(&launch, &status) {
        return launch;
    }
    let stopped = matches!(status.status.as_str(), "stopped" | "failed");
    let updated = state
        .store
        .update_worker_launch(
            launch.org_id,
            launch.id,
            &status.status,
            status.runtime_id.as_deref(),
            status.worker_id.as_deref(),
            status.error.as_deref(),
            status.status == "running",
            stopped,
        )
        .await
        .unwrap_or(launch);
    if updated.status == "failed" {
        if let Some(termination) = launch_termination(&status, &updated) {
            fail_worker_executions(state, &updated, &termination).await;
        }
        cleanup_ended_launch(state, &updated).await;
    }
    updated
}

/// Structured termination from the launcher, with a legacy OOM-message fallback for older
/// launchers that only report a human-readable error.
fn launch_termination(
    status: &LauncherStatus,
    launch: &WorkerLaunch,
) -> Option<orbit_contracts::WorkerTermination> {
    if let Some(termination) = status.termination.clone() {
        return Some(termination);
    }
    let oom = status.error.as_deref().is_some_and(mentions_oom);
    if !oom {
        return None;
    }
    let name = status
        .runtime_id
        .clone()
        .or_else(|| launch.runtime_id.clone())
        .or_else(|| launch.worker_id.clone())
        .unwrap_or_else(|| "unknown-worker".into());
    Some(orbit_contracts::WorkerTermination::new(
        orbit_contracts::WorkerTerminationReason::WorkerOom,
        name,
    ))
}

/// True when a launcher error names an OOM kill as a word ("OOM", "OOMKilled"), not as part
/// of another word such as "room" or "zoom".
fn mentions_oom(error: &str) -> bool {
    error
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("oom") || word.eq_ignore_ascii_case("oomkilled"))
}

/// A worker terminated by the runtime (OOM, eviction, exit or node loss) cannot report its
/// own execution failure. Fail every in-flight execution on that worker with the structured
/// reason, terminate the team step/run/queue without auto-retry, and audit the cause. A
/// container that never started (`worker_did_not_start`) only fails runs still `dispatched`
/// to it, marked retryable, so the team poller keeps its normal queue retry.
async fn fail_worker_executions(
    state: &AppState,
    launch: &WorkerLaunch,
    termination: &orbit_contracts::WorkerTermination,
) {
    // A Kubernetes Deployment gives every pod its own worker id (the pod name), while
    // the launch records the launch-wide id. Look up both so existing runs of a replica
    // (and launches from before per-pod ids) are found.
    let kubernetes_deployment =
        launch.target == "kubernetes" && launch.single_execution_id.is_none();
    let mut worker_ids: Vec<&str> = Vec::new();
    if let Some(id) = launch.worker_id.as_deref() {
        worker_ids.push(id);
    }
    if kubernetes_deployment && !worker_ids.contains(&termination.worker_name.as_str()) {
        worker_ids.push(termination.worker_name.as_str());
    }
    let Some(worker_id) = worker_ids.first().copied() else {
        return;
    };
    let mut executions = Vec::new();
    let mut seen_executions = std::collections::HashSet::new();
    for candidate in &worker_ids {
        match state
            .store
            .active_executions_for_worker(launch.org_id, candidate)
            .await
        {
            Ok(found) => {
                for execution in found {
                    if seen_executions.insert(execution.id) {
                        executions.push(execution);
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, launch_id = %launch.id, worker_id = %candidate, "could not load executions for terminated launch");
                return;
            }
        }
    }
    // A container that never started ran nothing: only runs still waiting for it end, and
    // they keep their retry. A run already running on this worker id is left to the
    // liveness reaper, since some other container must have started it.
    let never_started = !termination.reason.ends_without_retry();
    let executions: Vec<_> = executions
        .into_iter()
        .filter(|execution| {
            !never_started || execution.status == orbit_domain::ExecutionStatus::Dispatched.as_str()
        })
        .collect();
    let message = launch
        .error
        .clone()
        .unwrap_or_else(|| termination.message());
    let mut data = serde_json::to_value(termination).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(object) = data.as_object_mut() {
        object.insert(
            "code".into(),
            serde_json::json!(termination.reason.as_str()),
        );
        object.insert("message".into(), serde_json::json!(message));
        object.insert("workerId".into(), serde_json::json!(worker_id));
        object.insert("profileId".into(), serde_json::json!(launch.profile_id));
        object.insert("launchId".into(), serde_json::json!(launch.id));
        // Side effects may already have happened; an operator must decide to rerun. A
        // container that never started ran nothing, so its runs may be retried.
        object.insert("retryable".into(), serde_json::json!(never_started));
    }
    for execution in executions {
        let finished = state
            .store
            .finish_execution(
                execution.id,
                orbit_domain::ExecutionStatus::Failed,
                None,
                Some(&data),
                None,
                execution.session_ref.as_deref(),
            )
            .await;
        let ended = match finished {
            Ok(Some(ended)) => ended,
            // Another path already ended it (the worker reported its result, the reaper
            // or a concurrent refresh of this launch failed it). Report nothing: this call
            // did not fail it, and the execution may have succeeded. A run it belongs to
            // is still closed without retry by the team poller, which reads the stored
            // error code (#394).
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(execution_id = %execution.id, %error, "could not fail execution for terminated worker");
                continue;
            }
        };
        crate::background::report_ended_execution(state, &ended, &message, &data).await;
        if let Err(error) = state
            .store
            .append_audit_log(
                launch.org_id,
                "system",
                None,
                None,
                termination.reason.audit_action(),
                Some("execution"),
                Some(execution.id),
                data.clone(),
                None,
                None,
            )
            .await
        {
            tracing::warn!(execution_id = %execution.id, %error, "failed to audit worker termination");
        }
    }
}

const LAUNCH_PAGE: i64 = 200;

/// Background termination poller: refresh live launches so an OOM/eviction/exit is surfaced
/// even when nobody has the Workers page open. Returns false only when the store read fails.
pub async fn refresh_active_launches(state: &AppState) -> bool {
    refresh_active_launches_in(state, None).await
}

/// The same pass over the live launches of one organization, or of all. Tests share a
/// database and each has its own launcher, so they refresh their own organization.
pub async fn refresh_active_launches_in(state: &AppState, org_id: Option<Uuid>) -> bool {
    if state.launcher_url.is_none() {
        return true;
    }
    let mut after = None;
    loop {
        let launches = match state
            .store
            .list_active_worker_launches_installation(org_id, after, LAUNCH_PAGE)
            .await
        {
            Ok(launches) => launches,
            Err(error) => {
                tracing::warn!(%error, "could not list live worker launches for termination polling");
                return false;
            }
        };
        let last_page = (launches.len() as i64) < LAUNCH_PAGE;
        after = launches.last().map(|launch| (launch.created_at, launch.id));
        // The launcher runs two kubectl calls at a time, so more reads at once only time out.
        futures::stream::iter(launches)
            .for_each_concurrent(4, |launch| async move {
                refresh(state, launch).await;
            })
            .await;
        if last_page {
            break;
        }
    }
    // What a failed launch left behind, and what could not be removed before.
    match state.store.worker_launches_to_remove(org_id, 20).await {
        Ok(ended) => {
            for launch in ended {
                tracing::warn!(launch_id = %launch.id, profile_id = %launch.profile_id, "removing the workload of an ended worker launch");
                // One launcher serves all: when it cannot remove this one, wait for the next pass.
                if !cleanup_ended_launch(state, &launch).await {
                    break;
                }
            }
            true
        }
        Err(error) => {
            tracing::warn!(%error, "could not list worker workloads to remove");
            false
        }
    }
}

pub(crate) async fn launch_profile_internal(
    state: &AppState,
    auth: &AuthContext,
    profile_id: Uuid,
    single_execution_id: Option<Uuid>,
) -> Result<WorkerLaunch, ApiError> {
    launcher(state)?;
    let profile = state
        .store
        .get_worker_profile(auth.org_id, profile_id)
        .await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_view(
        "worker setup",
        profile.owner_user_id,
        profile.owner_team_id,
        &profile.visibility,
    )?;
    if !profile.enabled {
        return Err(ApiError::conflict(
            "enable the worker setup before launching it",
        ));
    }
    // Reuse an existing live launch for this profile instead of creating a new worker
    // for every TeamRun. Single-execution launches are always isolated.
    if single_execution_id.is_none() {
        if let Some(existing) = state
            .store
            .find_live_launch_for_profile(auth.org_id, profile.id)
            .await?
        {
            return Ok(existing);
        }
    }
    let replicas = if single_execution_id.is_some() {
        1
    } else {
        profile
            .replicas
            .clamp(1, crate::handlers::worker_profiles::MAX_WORKER_REPLICAS)
    };
    // Count running workers installation-wide, including each replica. Held through the
    // launch insert so two concurrent launches (manual, team run or dispatcher) cannot
    // exceed the seat count.
    let worker_limit = state.worker_limit_guard(replicas as i64).await?;
    let issued =
        crate::worker_tokens::issue_profile_token(state, auth.org_id, &profile, false).await?;
    let image_tag = if profile.image_tag.trim().is_empty() {
        crate::images::image_tag()
    } else {
        profile.image_tag.clone()
    };
    let image = format!("{}:{}", profile.image, image_tag);
    let launch = match state
        .store
        .create_worker_launch_with_replicas(
            auth.org_id,
            profile.id,
            &profile.name,
            &profile.target,
            &image,
            Some(issued.token_id),
            Some(auth.user_id),
            single_execution_id.is_some(),
            replicas,
        )
        .await
    {
        Ok(launch) => launch,
        Err(error) => {
            let _ = state
                .store
                .revoke_worker_token(auth.org_id, issued.token_id)
                .await;
            // Lost the race against a concurrent launch of the same profile: reuse the winner.
            if error.is_unique_violation() && single_execution_id.is_none() {
                if let Some(existing) = state
                    .store
                    .find_live_launch_for_profile(auth.org_id, profile.id)
                    .await?
                {
                    return Ok(existing);
                }
            }
            return Err(error.into());
        }
    };
    drop(worker_limit);
    let worker_id = launch_worker_id(launch.id);
    let mut timeout_seconds = None;
    if let Some(execution_id) = single_execution_id {
        // Lets the background reaper revoke this launch's token when the execution ends.
        state
            .store
            .set_worker_launch_single_execution(launch.id, execution_id)
            .await?;
        // Claim and token binding are one statement: a failure between them would leave a
        // dispatched execution with a NULL token, which `ensure_execution` treats as a
        // legacy claim that any profile-scoped token can access.
        let claimed = state
            .store
            .claim_execution_for_launch(execution_id, &worker_id, issued.token_id)
            .await;
        let claimed = match claimed {
            Ok(Some(claimed)) => claimed,
            other => {
                // Do not leave a phantom pending launch or an active token behind.
                let _ = state
                    .store
                    .revoke_worker_token(auth.org_id, issued.token_id)
                    .await;
                let _ = state
                    .store
                    .update_worker_launch(
                        auth.org_id,
                        launch.id,
                        "failed",
                        None,
                        None,
                        Some("execution was no longer queued for this launch"),
                        false,
                        true,
                    )
                    .await;
                other?;
                return Err(ApiError::conflict(
                    "execution is no longer queued for this launch",
                ));
            }
        };
        timeout_seconds = Some(claimed.timeout_seconds.max(1) as u64);
    }
    let request = LauncherRequest {
        launch_id: launch.id,
        profile_id: profile.id,
        name: profile.name.clone(),
        harness_kind: profile.harness_kind.clone(),
        target: profile.target.clone(),
        execution_driver: profile.execution_driver.clone(),
        image: profile.image.clone(),
        image_tag,
        auth_secret_name: profile.auth_secret_name.clone(),
        env: profile.env.clone(),
        resources: profile.resources.clone(),
        api_url: state.worker_api_url.clone(),
        worker_token: issued.token,
        worker_id: worker_id.clone(),
        replicas,
        ca_secret_name: state.ca_secret_name.clone(),
        ca_secret_key: state.ca_secret_key.clone(),
        single_execution_id,
        timeout_seconds,
        tools: profile.tools.clone(),
    };
    let launch_started = std::time::Instant::now();
    let launched = call_launcher(
        state,
        reqwest::Method::POST,
        "/launches",
        Some(serde_json::to_value(&request).unwrap_or_default()),
    )
    .await;
    state
        .metrics
        .worker_launch_request(launched.is_ok(), launch_started.elapsed());
    let result: LauncherStatus = match launched {
        Ok(result) => result,
        Err(error) => {
            let _ = state
                .store
                .revoke_worker_token(auth.org_id, issued.token_id)
                .await;
            let _ = state
                .store
                .update_worker_launch(
                    auth.org_id,
                    launch.id,
                    "failed",
                    None,
                    None,
                    Some(&error.message),
                    false,
                    true,
                )
                .await;
            if let Some(execution_id) = single_execution_id {
                let _ = state
                    .store
                    .finish_execution(
                        execution_id,
                        orbit_domain::ExecutionStatus::Failed,
                        None,
                        Some(&serde_json::json!({
                            "code": "launch_failed",
                            "message": error.message
                        })),
                        None,
                        None,
                    )
                    .await;
            }
            return Err(error);
        }
    };
    let updated = state
        .store
        .update_worker_launch(
            auth.org_id,
            launch.id,
            &result.status,
            result.runtime_id.as_deref(),
            Some(result.worker_id.as_deref().unwrap_or(&worker_id)),
            result.error.as_deref(),
            true,
            false,
        )
        .await?;
    // Stopped while the launcher was still creating it: that stop found no workload to
    // remove, so remove the one that exists now.
    if matches!(updated.status.as_str(), "stopped" | "failed") && updated.status != result.status {
        cleanup_ended_launch(state, &updated).await;
    }
    Ok(updated)
}

pub(crate) async fn stop_launch_internal(
    state: &AppState,
    auth: &AuthContext,
    launch: WorkerLaunch,
) -> Result<WorkerLaunch, ApiError> {
    // A single-execution stop is an explicit interruption. Polling workers
    // must finish their drain before we revoke the launch credential.
    let action = if launch.single_execution_id.is_none()
        && matches!(launch.status.as_str(), "starting" | "running")
        && launch.runtime_id.is_some()
    {
        "drain"
    } else {
        "stop"
    };
    let response: serde_json::Value = call_launcher(
        state,
        reqwest::Method::POST,
        &format!("/launches/{}/{action}?target={}", launch.id, launch.target),
        Some(serde_json::json!({})),
    )
    .await?;
    if action == "drain" && response["status"] != "stopped" {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "launcher_error",
            "worker termination was not confirmed",
        ));
    }
    if let Some(token_id) = launch.worker_token_id {
        let _ = state.store.revoke_worker_token(auth.org_id, token_id).await;
    }
    Ok(state
        .store
        .update_worker_launch(
            auth.org_id,
            launch.id,
            "stopped",
            None,
            None,
            None,
            false,
            true,
        )
        .await?)
}

/// Worker id for a launch: `worker-` plus the full UUID without hyphens. The first 8 hex
/// chars of a UUIDv7 are timestamp bits shared by every launch within ~65 s (issue #106).
pub(crate) fn launch_worker_id(launch_id: uuid::Uuid) -> String {
    format!("worker-{}", launch_id.simple())
}

#[cfg(test)]
mod worker_id_tests {
    use super::launch_worker_id;

    #[test]
    fn back_to_back_launches_get_distinct_worker_ids() {
        let a = uuid::Uuid::now_v7();
        let b = uuid::Uuid::now_v7();
        assert_ne!(launch_worker_id(a), launch_worker_id(b));
        assert!(launch_worker_id(a).len() <= 63);
    }
}
