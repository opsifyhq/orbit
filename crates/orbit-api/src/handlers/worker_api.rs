//! Worker-facing control-plane API.
//!
//! Every endpoint is authenticated with an `orbit_wk_` worker token and scoped to the
//! token's organization (and profile, when present). The worker never receives database,
//! NATS or master-key credentials.

mod manifest;
use std::collections::BTreeMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_contracts::{
    subjects, DecisionFallback, DecisionOutcome, ModelEndpoint, ModelProtocol, ModelSelection,
    OrbitEvent, ProviderCompat, ProviderKind,
};
use orbit_domain::{
    AgentSpec, CapabilityEffect, ExecutionEventKind, ExecutionStatus, GrantedCapability, LogLevel,
    ModelManagement, ToolPolicyRule, TriggerSpec,
};
use orbit_store::{
    Approval, Connection, ConnectorRecord, ExecutionRecord, Skill, Store, StoreError, WorkerProfile,
};

use crate::access::AccessScope;
use crate::error::ApiError;
use crate::state::AppState;
use crate::worker_auth::WorkerAuth;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSecret {
    pub secret_ref: String,
    pub value: String,
}

/// `Debug` never prints the plaintext value (AGENTS.md rule 4, #451): a future
/// `tracing::debug!(?context)` or error dump must not leak a credential.
impl std::fmt::Debug for WorkerSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerSecret")
            .field("secret_ref", &self.secret_ref)
            .field("value", &"[redacted]")
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerModel {
    pub selection: ModelSelection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<ModelEndpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<WorkerSecret>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSubagentModel {
    pub agent_id: Uuid,
    pub model: Option<WorkerModel>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerExecutionContext {
    #[serde(default)]
    pub check_plan: Option<orbit_contracts::checks::CheckPlan>,
    /// The check plan of a run held to a version 2 binding (#696). A worker that does
    /// not know the field runs no checks for such a run, and nothing is then proven.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_check_plan: Option<orbit_contracts::checks::BoundCheckPlan>,
    /// The attempt of a run held to a version 2 binding (#697): its digest and the
    /// repository it is bound to, for the proposals the worker makes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_attempt: Option<orbit_contracts::binding::AttemptRef>,
    pub execution: ExecutionRecord,
    pub spec: AgentSpec,
    pub model: Option<WorkerModel>,
    /// Resolved models for native subagents, keyed by their agent id.
    #[serde(default)]
    pub subagent_models: Vec<WorkerSubagentModel>,
    pub grants: Vec<GrantedCapability>,
    pub skills: Vec<Skill>,
    /// Effective tool policy rules (org defaults + agent rules), enforced by the worker
    /// broker and exposed to native harness hooks.
    pub tool_policies: Vec<ToolPolicyRule>,
    /// Environment values for the harness: the team's environment mappings and, when the
    /// worker profile allows the `gh` or `glab` CLI, `GH_TOKEN` and `GH_HOST` or
    /// `GITLAB_TOKEN` and `GITLAB_HOST` from the GitHub and GitLab connections of the
    /// team and the agent (`resolve_team_env`).
    #[serde(default)]
    pub env: Vec<ResolvedEnv>,
    /// Set for an attempt held to a completion policy (#703): the code host it is
    /// bound to and how it may touch it. The worker gives such a harness no credential
    /// for that host and isolates its Git configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broker_only: Option<orbit_contracts::BrokerOnly>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSession {
    pub org_id: Uuid,
    pub profile_id: Option<Uuid>,
    pub profile_name: Option<String>,
    pub harnesses: Vec<String>,
    pub target: Option<String>,
    pub execution_driver: Option<String>,
    pub agent_ids: Vec<Uuid>,
    pub allow_web_search: bool,
    pub allow_web_fetch: bool,
    pub native_tool_permissions: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatRequest {
    pub worker_id: String,
    pub harnesses: Vec<String>,
    pub target: String,
    #[serde(default)]
    pub hostname: Option<String>,
    /// Worker build version. Missing on workers that predate capability reporting.
    #[serde(default)]
    pub version: Option<String>,
    /// Broker connector kinds this worker can serve. Empty means unknown/legacy.
    #[serde(default)]
    pub connectors: Vec<String>,
    /// Command-line tools found on the worker's PATH (ADR 0018). Informational only.
    #[serde(default)]
    pub tools: Vec<orbit_contracts::WorkerToolReport>,
    /// Changes when the worker process restarts. Lets the platform fail work left over
    /// from the previous boot instead of waiting for the heartbeat to go stale.
    #[serde(default)]
    pub boot_id: Option<Uuid>,
    #[serde(default, rename = "startedAt")]
    pub boot_started_at: Option<DateTime<Utc>>,
    /// Executions this worker is still actively reporting on in this heartbeat.
    #[serde(default)]
    pub active_execution_ids: Vec<Uuid>,
    /// What the worker guarantees per code host (ADR 0020). Absent on older workers,
    /// which then guarantee nothing.
    #[serde(default)]
    pub guarantees: Option<orbit_domain::guarantees::WorkerGuarantees>,
    /// Where the worker found a code-host credential its harness could reach (#703).
    #[serde(default)]
    pub isolation: Vec<orbit_contracts::IsolationFinding>,
    /// How many runs the worker takes at once (`ORBIT_WORKER_CONCURRENCY`). Absent on
    /// older workers.
    #[serde(default)]
    pub concurrency: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimRequest {
    pub worker_id: String,
    #[serde(default)]
    pub harnesses: Vec<String>,
    pub target: String,
    #[serde(default)]
    pub agent_ids: Vec<Uuid>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub connectors: Vec<String>,
    /// Command-line tools the worker detected (slugs). A worker that sends none claims only
    /// executions that require no tools (ADR 0018).
    #[serde(default)]
    pub tools: Vec<String>,
    /// What the worker guarantees per code host (ADR 0020). A worker that sends none
    /// claims only work without a completion policy (#703).
    #[serde(default)]
    pub guarantees: Option<orbit_domain::guarantees::WorkerGuarantees>,
    /// As in the heartbeat. Absent on older workers, whose run gets it with the first
    /// heartbeat that lists the run.
    #[serde(default)]
    pub boot_id: Option<Uuid>,
    #[serde(default, rename = "startedAt")]
    pub boot_started_at: Option<DateTime<Utc>>,
}

/// The code hosts for which the control plane would itself hand a harness of this
/// profile's workers a credential: the profile gives `gh` or `glab` a token, or one of
/// its environment mappings sets a variable those tools read (#703).
pub(super) async fn profile_hands_out(
    state: &AppState,
    profile: Option<&WorkerProfile>,
) -> Result<Vec<orbit_domain::work::CodeHostKind>, ApiError> {
    use orbit_domain::work::CodeHostKind;
    let Some(profile) = profile else {
        return Ok(Vec::new());
    };
    // By name (a variable `gh`, `glab` or Git reads) and by what it is mapped to (a
    // variable of any name that carries the credential of a connection of that
    // code host). Either way the harness would be handed a credential, so a worker
    // under such a profile is not credited and the work waits for another one,
    // rather than being claimed and then refused.
    let mappings = profile_env_mappings(state, profile).await?;
    let mut carried: Vec<String> = Vec::new();
    for mapping in &mappings {
        let Some(connection_id) = mapping.connection_id else {
            continue;
        };
        match state
            .store
            .get_connection_with_connector(profile.org_id, connection_id)
            .await
        {
            Ok(row) => carried.push(row.connector_slug),
            Err(StoreError::NotFound(_)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(CodeHostKind::ALL
        .into_iter()
        .filter(|host| {
            let cli = match host {
                CodeHostKind::Github => profile.allow_gh,
                CodeHostKind::Gitlab => profile.allow_glab,
            };
            cli || carried.iter().any(|slug| slug == host.as_str())
                || mappings.iter().any(|mapping| {
                    orbit_domain::guarantees::is_ambient_credential_name(*host, &mapping.env_var)
                })
        })
        .collect())
}

/// A profile's reusable mappings first, then its inline ones (inline wins on duplicates).
async fn profile_env_mappings(
    state: &AppState,
    profile: &WorkerProfile,
) -> Result<Vec<EnvMapping>, ApiError> {
    let mut mappings: Vec<EnvMapping> = Vec::new();
    for mapping in state
        .store
        .list_worker_profile_env_mappings(profile.id)
        .await?
    {
        mappings.extend(parse_env_mappings(&mapping.name, mapping.mappings)?);
    }
    mappings.extend(parse_env_mappings(
        &profile.name,
        profile.env_mappings.clone(),
    )?);
    Ok(mappings)
}

/// What the control plane credits of a declaration made under this profile.
pub(crate) async fn credited_declaration(
    state: &AppState,
    profile: Option<&WorkerProfile>,
    declared: Option<&orbit_domain::guarantees::WorkerGuarantees>,
) -> Result<Option<orbit_domain::guarantees::WorkerGuarantees>, ApiError> {
    // A worker that declared nothing is credited with nothing: no need to read the
    // profile's mappings and connections on every claim.
    if declared.is_none() {
        return Ok(None);
    }
    let hands_out = profile_hands_out(state, profile).await?;
    Ok(crate::broker_only::credited(declared, |host| {
        hands_out.contains(&host)
    }))
}

/// Keep only slugs a requirement can name, once each.
fn claim_tools(reported: &[String]) -> Vec<String> {
    let mut tools: Vec<String> = reported
        .iter()
        .filter(|tool| orbit_domain::WORKER_TOOL_SLUGS.contains(&tool.as_str()))
        .cloned()
        .collect();
    tools.sort();
    tools.dedup();
    tools
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimResponse {
    pub execution: Option<WorkerExecutionContext>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningRequest {
    #[serde(default)]
    pub session_ref: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventRequest {
    pub kind: String,
    pub level: String,
    pub message: String,
    #[serde(default)]
    pub data: serde_json::Value,
    /// Per-event id from the worker. A retried post with the same id returns the stored
    /// event instead of adding it twice (#433). Older workers omit it.
    #[serde(default)]
    pub event_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompleteRequest {
    pub status: String,
    #[serde(default)]
    pub output: Option<serde_json::Value>,
    #[serde(default)]
    pub error: Option<serde_json::Value>,
    #[serde(default)]
    pub usage: Option<serde_json::Value>,
    #[serde(default)]
    pub session_ref: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateApprovalRequest {
    pub execution_id: Uuid,
    pub action: serde_json::Value,
    #[serde(default = "default_approval_wait")]
    pub wait_seconds: u64,
}

/// Upper bound for how long an approval request stays decidable (24 h).
const MAX_APPROVAL_WAIT_SECONDS: u64 = 24 * 60 * 60;
/// Cap on simultaneously pending approvals per execution.
const MAX_PENDING_APPROVALS_PER_EXECUTION: i64 = 50;

fn default_approval_wait() -> u64 {
    300
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalQuery {
    pub execution_id: Uuid,
    #[serde(default = "default_approval_wait")]
    pub seconds: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRequest {
    pub execution_id: Uuid,
    pub action: String,
    #[serde(default)]
    pub connection_id: Option<Uuid>,
    #[serde(default)]
    pub metadata: serde_json::Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelResponse {
    pub cancel_requested: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerConnection {
    pub connection: Connection,
    pub connector: ConnectorRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<WorkerSecret>,
}

pub(crate) async fn active_profile(
    state: &AppState,
    auth: &WorkerAuth,
) -> Result<Option<WorkerProfile>, ApiError> {
    let Some(profile_id) = auth.profile_id else {
        return Ok(None);
    };
    let profile = state
        .store
        .get_worker_profile(auth.org_id, profile_id)
        .await?;
    if !profile.enabled {
        return Err(ApiError::forbidden("worker setup is disabled"));
    }
    Ok(Some(profile))
}

fn intersect_harnesses(token: &WorkerAuth, requested: &[String]) -> Vec<String> {
    let mut requested: Vec<String> = requested
        .iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect();
    if !token.harnesses.is_empty() {
        requested.retain(|harness| token.harnesses.contains(harness));
    }
    requested
}

/// The `glab` CLI host (`GITLAB_HOST`) for a GitLab connection's clone or API base, by
/// the shared code host rules (`CodeHost::from_api_base`): `/api/v4` and the scheme's
/// default port are dropped, the host is lower-cased, and a relative URL prefix is kept.
/// A base those rules refuse sets no host.
fn gitlab_host(base: &str) -> Option<String> {
    orbit_domain::work::CodeHost::from_api_base(orbit_domain::work::CodeHostKind::Gitlab, base)
        .ok()
        .map(|host| host.origin)
}

/// The `gh` CLI host for a GitHub connection's API base, by the shared code host rules
/// (`CodeHost::from_api_base`): `https://api.github.com` is github.com, a GitHub
/// Enterprise Server's `/api/v3` is dropped, and so is the scheme's default port. Only
/// the host (and a non-default port) is kept; a base the rules refuse sets no host.
fn gh_host(base: &str) -> Option<String> {
    let host =
        orbit_domain::work::CodeHost::from_api_base(orbit_domain::work::CodeHostKind::Github, base)
            .ok()?;
    let (_, rest) = host.origin.split_once("://")?;
    rest.split('/').next().map(str::to_owned)
}

/// The CLI host for a code host connection: from the first of `fields` that is set and
/// that `derive` accepts, so a clone base the rules refuse falls back to the API base.
/// `Ok(None)` when no field is set: the connector's default host is the CLI's default
/// too. An error, naming the connection but not the URL (which may hold credentials),
/// when every field that is set is refused: without a host the CLI sends the token to
/// its default host, so the token is not handed out.
fn cli_host(
    connection: &Connection,
    fields: &[&str],
    derive: fn(&str) -> Option<String>,
    token: &str,
) -> Result<Option<String>, ApiError> {
    let set: Vec<&str> = fields
        .iter()
        .filter_map(|field| connection.config.get(*field)?.as_str())
        .filter(|value| !value.trim().is_empty())
        .collect();
    if set.is_empty() {
        return Ok(None);
    }
    match set.into_iter().find_map(derive) {
        Some(host) => Ok(Some(host)),
        None => Err(ApiError::conflict(format!(
            "connection '{}' has no {} the code host rules accept (an http(s) URL without \
             credentials, query or fragment), so the run gets no CLI host and its {token} \
             is withheld; fix the connection or turn the CLI off in the worker profile",
            connection.name,
            fields.join(" or "),
        ))),
    }
}

/// A profile scoped to selected agents with none on its list serves no agent. The claim
/// filter reads an empty list as "any agent", so such a profile claims nothing at all.
/// Saving one is refused; this covers rows stored before that.
pub(super) fn profile_serves_no_agent(profile: &WorkerProfile) -> bool {
    profile.agent_scope == "selected" && profile.agent_ids.is_empty()
}

/// Agent IDs a worker profile may claim. `all` stays dynamic (empty filter), so agents
/// created after the profile are included automatically.
pub(super) fn profile_agent_ids(profile: &WorkerProfile) -> Vec<Uuid> {
    if profile.agent_scope == "selected" {
        profile.agent_ids.clone()
    } else {
        Vec::new()
    }
}

pub async fn session(
    State(state): State<AppState>,
    auth: WorkerAuth,
) -> Result<Json<WorkerSession>, ApiError> {
    let profile = active_profile(&state, &auth).await?;
    let (
        harnesses,
        target,
        execution_driver,
        agent_ids,
        profile_name,
        allow_web_search,
        allow_web_fetch,
        native_tool_permissions,
    ) = match &profile {
        Some(profile) => (
            vec![profile.harness_kind.clone()],
            Some(profile.target.clone()),
            Some(profile.execution_driver.clone()),
            profile_agent_ids(profile),
            Some(profile.name.clone()),
            profile.allow_web_search,
            profile.allow_web_fetch,
            profile.native_tool_permissions.clone(),
        ),
        None => (
            auth.harnesses.clone(),
            None,
            None,
            Vec::new(),
            None,
            false,
            false,
            serde_json::json!({}),
        ),
    };
    if harnesses.is_empty() {
        return Err(ApiError::forbidden(
            "worker token has no allowed harnesses; issue a token with a harness list",
        ));
    }
    Ok(Json(WorkerSession {
        org_id: auth.org_id,
        profile_id: auth.profile_id,
        profile_name,
        harnesses,
        target,
        execution_driver,
        agent_ids,
        allow_web_search,
        allow_web_fetch,
        native_tool_permissions,
    }))
}

pub async fn offline(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(worker_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    // Only the token that owns the worker record may remove it; anything else looks
    // like a missing worker.
    let removed = state
        .store
        .delete_worker_heartbeat(auth.org_id, auth.token_id, &worker_id)
        .await?;
    if !removed {
        return Err(ApiError::not_found("worker"));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn heartbeat(
    State(state): State<AppState>,
    auth: WorkerAuth,
    crate::extract::ApiJson(body): crate::extract::ApiJson<HeartbeatRequest>,
) -> Result<StatusCode, ApiError> {
    // Also on a disabled setup: its worker takes nothing new, but what it holds goes on,
    // and without a heartbeat the reaper would end that as lost.
    let harnesses = intersect_harnesses(&auth, &body.harnesses);
    let boot_started_at = body.boot_started_at;
    let outcome = state
        .store
        .upsert_worker_heartbeat_with_metadata(
            auth.org_id,
            auth.token_id,
            &body.worker_id,
            &harnesses,
            &body.target,
            body.hostname.as_deref(),
            body.version.as_deref(),
            &body.connectors,
            // The report comes from the worker: keep only well-formed, bounded entries.
            &orbit_contracts::sanitize_tool_reports(&body.tools),
            body.boot_id,
            boot_started_at,
        )
        .await?;
    if !outcome.accepted {
        return Err(ApiError::conflict(
            "worker id is already registered by another worker token",
        ));
    }
    // Before anything that can fail: only this heartbeat names the runs it ended.
    for execution in &outcome.failed_executions {
        crate::background::report_ended_execution(
            &state,
            execution,
            "worker restarted; execution marked failed",
            &orbit_store::workers::worker_restarted_error(),
        )
        .await;
    }
    // What the worker says of itself (#703): shown to operators, never trusted beyond
    // what the claim credits. Stored as parsed, so an unknown name is already gone.
    state
        .store
        .set_worker_declaration(
            &body.worker_id,
            auth.token_id,
            body.guarantees
                .as_ref()
                .map(|declared| serde_json::json!(declared))
                .as_ref(),
            &serde_json::json!(orbit_contracts::sanitize_isolation(&body.isolation)),
            body.concurrency
                .and_then(|runs| i32::try_from(runs).ok())
                .filter(|runs| *runs > 0),
        )
        .await?;
    // The lease is refreshed on every heartbeat, independently of the boot change. A
    // worker that stops reporting an execution lets the reaper end it as unresponsive.
    let _ = state
        .store
        .touch_execution_leases(
            auth.org_id,
            auth.token_id,
            &body.worker_id,
            body.boot_id,
            boot_started_at,
            &body.active_execution_ids,
            crate::background::EXECUTION_LEASE_SECONDS,
        )
        .await?;
    state.metrics.worker_heartbeat();
    Ok(StatusCode::NO_CONTENT)
}

pub async fn claim(
    State(state): State<AppState>,
    auth: WorkerAuth,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ClaimRequest>,
) -> Result<Json<ClaimResponse>, ApiError> {
    let profile = active_profile(&state, &auth).await?;
    let harnesses = match &profile {
        Some(profile) => vec![profile.harness_kind.clone()],
        None => intersect_harnesses(&auth, &body.harnesses),
    };
    if auth.draining
        || harnesses.is_empty()
        || profile.as_ref().is_some_and(profile_serves_no_agent)
    {
        return Ok(Json(ClaimResponse { execution: None }));
    }
    if !state
        .store
        .has_queued_execution(auth.org_id, &harnesses)
        .await?
    {
        state.metrics.worker_claim("empty");
        return Ok(Json(ClaimResponse { execution: None }));
    }
    let agent_ids = profile
        .as_ref()
        .map(profile_agent_ids)
        .unwrap_or(body.agent_ids);
    let tools = claim_tools(&body.tools);
    // Work under a completion policy goes only to a worker whose credited declaration
    // covers what the policy asks of it; any other worker leaves it queued (#703).
    let credited = credited_declaration(&state, profile.as_ref(), body.guarantees.as_ref()).await?;
    let mut guarantees = orbit_domain::guarantees::WorkerGuarantees::entries(credited.as_ref());
    // This API narrows a run to its work contract where it builds the context
    // (`work_runs::narrow_to_contract`), so it may hand such runs out. An earlier
    // replica does not add this and leaves them queued (#739).
    guarantees.push(orbit_domain::guarantees::CONTROL_PLANE_NARROWS.to_owned());
    // And it narrows a team's step to a contract that names the team.
    guarantees.push(orbit_domain::guarantees::CONTROL_PLANE_NARROWS_TEAM.to_owned());
    let declaration = credited
        .as_ref()
        .map(|credited| serde_json::json!(credited));
    let claimed = state
        .store
        .claim_next_queued_declared(orbit_store::executions::WorkerClaim {
            org_id: auth.org_id,
            worker_id: &body.worker_id,
            harnesses: &harnesses,
            target: &body.target,
            agent_ids: &agent_ids,
            profile_scoped: profile.is_some(),
            team_id: profile.as_ref().and_then(|profile| profile.owner_team_id),
            token_id: Some(auth.token_id),
            connectors: &body.connectors,
            version: body.version.as_deref(),
            tools: &tools,
            guarantees: &guarantees,
            declaration: declaration.as_ref(),
        })
        .await?;
    let execution = match claimed {
        Some(execution) => execution,
        None => {
            state.metrics.worker_claim("empty");
            return Ok(Json(ClaimResponse { execution: None }));
        }
    };
    if let Some(boot_id) = body.boot_id {
        if let Err(error) = state
            .store
            .record_claim_boot(execution.id, boot_id, body.boot_started_at)
            .await
        {
            tracing::warn!(execution_id = %execution.id, %error, "could not note which worker process took a run");
        }
    }
    match build_context(&state, auth.org_id, profile.as_ref(), &execution).await {
        Ok(context) => {
            state.metrics.worker_claim("claimed");
            Ok(Json(ClaimResponse {
                execution: Some(context),
            }))
        }
        Err(error) if error.is_transient() => {
            // A storage blip is not a configuration error: hand the execution back to the
            // queue so a later claim runs it (#436). If even that write fails, the row
            // stays `dispatched` and the dispatch timeout ends it.
            state.metrics.worker_claim("error");
            match state
                .store
                .release_claimed_execution(execution.id, &body.worker_id)
                .await
            {
                Ok(_) => {
                    tracing::warn!(execution_id = %execution.id, error = %error, "claimed execution returned to the queue after a transient error")
                }
                Err(release) => {
                    tracing::warn!(execution_id = %execution.id, error = %release, "could not return a claimed execution to the queue")
                }
            }
            Err(error)
        }
        Err(error) => {
            state.metrics.worker_claim("error");
            let message = error.message.clone();
            fail_claimed(&state, &execution, &message).await;
            Err(error)
        }
    }
}

pub async fn context(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(execution_id): Path<Uuid>,
    headers: axum::http::HeaderMap,
) -> Result<Json<WorkerExecutionContext>, ApiError> {
    let mut execution = ensure_execution(&state, &auth, execution_id).await?;
    refuse_ended_run(&state, &execution).await?;
    let profile = active_profile(&state, &auth).await?;
    // Whoever fetches the context of a run under a policy declares, each time (#703).
    // A worker started for this one execution never sent a claim, so the claim's
    // filter never saw it; with the docker driver the worker that claimed is not the
    // one whose harness runs. One that does not cover the policy gets nothing and
    // the run ends with the reason.
    let declared = headers
        .get(orbit_contracts::WORKER_GUARANTEES_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            serde_json::from_str::<orbit_domain::guarantees::WorkerGuarantees>(value).ok()
        });
    let credited = credited_declaration(&state, profile.as_ref(), declared.as_ref()).await?;
    // What the control plane itself owes is not a worker's to declare.
    let owed_by_worker: Vec<String> = execution
        .required_guarantees
        .iter()
        .filter(|entry| !orbit_domain::guarantees::owed_by_control_plane(entry))
        .cloned()
        .collect();
    let missing = crate::broker_only::missing(&owed_by_worker, credited.as_ref());
    if !missing.is_empty() {
        let message = crate::broker_only::launch_refusal(&missing);
        fail_claimed(&state, &execution, &message).await;
        return Err(ApiError::conflict(message));
    }
    if execution.worker_guarantees.is_none() {
        if let Some(credited) = credited {
            let credited = serde_json::json!(credited);
            state
                .store
                .record_worker_guarantees(execution.id, &credited)
                .await?;
            execution.worker_guarantees = Some(credited);
        }
    }
    Ok(Json(
        build_context(&state, auth.org_id, profile.as_ref(), &execution).await?,
    ))
}

async fn build_context(
    state: &AppState,
    org_id: Uuid,
    profile: Option<&WorkerProfile>,
    execution: &ExecutionRecord,
) -> Result<WorkerExecutionContext, ApiError> {
    let version = state
        .store
        .get_agent_version_by_id(org_id, execution.agent_version_id)
        .await?;
    let mut spec: AgentSpec = super::parse_spec(&version)?;
    // A queued execution may have been accepted by an earlier release.
    crate::preflight::require_supported_limits(&spec)?;
    merge_team_connections(state, org_id, execution, &mut spec).await?;
    // A run from a work contract may do what the contract names and no more (#739).
    // Narrowed here, in the control plane, so it holds for every worker version.
    crate::work_runs::narrow_to_contract(state, execution, &mut spec).await?;
    // Enforced for executions that carry the requirement (#703). One queued before
    // that existed runs as it would have.
    let policy = if execution
        .required_guarantees
        .iter()
        .any(|entry| orbit_domain::guarantees::owed_under_policy(entry))
    {
        run_policy(state, execution).await?
    } else {
        None
    };
    if let Some(policy) = policy.filter(|policy| !policy.profile().may_write()) {
        keep_code_host_reads(state, org_id, &policy, &mut spec).await?;
    }
    omit_fields_workers_ignore(&mut spec);
    if let Some(record) = state
        .store
        .get_harness_by_kind(org_id, &execution.harness_kind)
        .await?
    {
        if !record.enabled {
            return Err(ApiError::conflict(format!(
                "harness '{}' is disabled",
                execution.harness_kind
            )));
        }
    }
    // Defence in depth (#193): the credential is only handed out when the execution's
    // principal can use the provider. Re-evaluated on every context build, so lost
    // access fails the run closed instead of leaking the credential.
    let access = run_principal_access(state, org_id, execution).await?;
    // A team step runs the model its team configured, not only the agent's own (#305).
    // Applied before resolution, so the provider access check covers the model used.
    if let Some(override_model) = execution.input.get("team").and_then(model_override_in) {
        override_model.apply(&mut spec.model);
    }
    let model = resolve_model(
        &state.store,
        &state.outbound,
        org_id,
        &spec,
        access.as_ref(),
    )
    .await?;
    let mut subagent_models = Vec::new();
    let mut subagents = Vec::new();
    let mut subagent_instructions = std::collections::HashMap::new();
    let mut subagent_specs: Vec<(Uuid, String, AgentSpec)> = Vec::new();
    for (agent_id, name, subagent_override) in team_subagents(execution) {
        let agent = state
            .store
            .get_agent(org_id, agent_id)
            .await
            .map_err(|error| match error {
                StoreError::NotFound(_) => {
                    ApiError::conflict(format!("subagent '{name}' no longer exists"))
                }
                other => other.into(),
            })?;
        let version = state
            .store
            .get_current_version(org_id, &agent)
            .await
            .map_err(|error| match error {
                StoreError::NotFound(_) => {
                    ApiError::conflict(format!("subagent '{name}' has no current version"))
                }
                other => other.into(),
            })?;
        let mut sub_spec: AgentSpec = serde_json::from_value(version.spec).map_err(|error| {
            ApiError::internal(format!("subagent '{name}' spec is invalid: {error}"))
        })?;
        crate::preflight::require_supported_limits(&sub_spec)?;
        subagent_instructions.insert(agent_id, crate::team_runs::subagent_instructions(&sub_spec));
        subagent_specs.push((agent_id, name.clone(), sub_spec.clone()));
        if let Some(override_model) = &subagent_override {
            override_model.apply(&mut sub_spec.model);
        }
        let resolved = resolve_model(
            &state.store,
            &state.outbound,
            org_id,
            &sub_spec,
            access.as_ref(),
        )
        .await?;
        subagents.push(orbit_contracts::manifest::SubagentVersion {
            agent_id,
            version_id: version.id,
            model: resolved.as_ref().map(manifest::identity),
        });
        subagent_models.push(WorkerSubagentModel {
            agent_id,
            model: resolved,
        });
    }
    let team_snapshot = execution.input.get("team");
    let native_team = team_snapshot
        .and_then(|team| team.get("mode"))
        .and_then(serde_json::Value::as_str)
        == Some("native");
    let native_connections = native_team
        && team_snapshot
            .and_then(|team| team.get("nativeSubagentConnections"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    let shared_connection_ids = team_ids(execution, "connectionIds");
    let primary_bindings = spec.connectors.clone();
    let mut subagent_allowed_prefixes: std::collections::HashMap<Uuid, Vec<String>> =
        std::collections::HashMap::new();
    let mut primary_allowed_prefixes: Option<Vec<String>> = None;
    if native_team {
        if !native_connections {
            if let Some((_, name, _)) = subagent_specs
                .iter()
                .find(|(_, _, sub_spec)| !sub_spec.connectors.is_empty())
            {
                return Err(ApiError::validation(vec![
                    orbit_domain::ValidationIssue::new(
                        "nativeSubagentConnections",
                        format!(
                            "helper agent '{name}' binds connectors; enable nativeSubagentConnections to give native helpers their own connectors, or remove those bindings"
                        ),
                    ),
                ]));
            }
        } else {
            let shared_prefixes: Vec<String> = primary_bindings
                .iter()
                .filter(|binding| {
                    binding
                        .connection_id
                        .is_some_and(|id| shared_connection_ids.contains(&id))
                })
                .map(|binding| binding.tool_prefix())
                .collect();
            let shared_connectors: std::collections::BTreeSet<&str> = primary_bindings
                .iter()
                .filter(|binding| {
                    binding
                        .connection_id
                        .is_some_and(|id| shared_connection_ids.contains(&id))
                })
                .map(|binding| binding.connector.as_str())
                .collect();
            let mut connector_counts: std::collections::BTreeMap<&str, usize> =
                std::collections::BTreeMap::new();
            for binding in &primary_bindings {
                *connector_counts
                    .entry(binding.connector.as_str())
                    .or_default() += 1;
            }
            for (_, _, sub_spec) in &subagent_specs {
                for binding in &sub_spec.connectors {
                    *connector_counts
                        .entry(binding.connector.as_str())
                        .or_default() += 1;
                }
            }
            let mut prefixes = std::collections::BTreeMap::new();
            for binding in &primary_bindings {
                prefixes.insert(binding.tool_prefix(), "primary agent".to_string());
                if binding.alias.is_none()
                    && connector_counts
                        .get(binding.connector.as_str())
                        .copied()
                        .unwrap_or(0)
                        > 1
                {
                    return Err(ApiError::validation(vec![
                        orbit_domain::ValidationIssue::new(
                            "nativeSubagentConnections",
                            format!(
                                "connector '{}' is bound by more than one agent in this native team; give every binding of that connector a unique alias",
                                binding.connector
                            ),
                        ),
                    ]));
                }
            }
            for (_, name, sub_spec) in &subagent_specs {
                for binding in &sub_spec.connectors {
                    if binding.alias.is_none()
                        && connector_counts
                            .get(binding.connector.as_str())
                            .copied()
                            .unwrap_or(0)
                            > 1
                    {
                        return Err(ApiError::validation(vec![
                            orbit_domain::ValidationIssue::new(
                                "nativeSubagentConnections",
                                format!(
                                    "connector '{}' is bound by more than one agent in this native team; give every binding of that connector a unique alias (agent '{name}')",
                                    binding.connector
                                ),
                            ),
                        ]));
                    }
                    let prefix = binding.tool_prefix();
                    if let Some(other) = prefixes.insert(prefix.clone(), name.clone()) {
                        return Err(ApiError::validation(vec![
                            orbit_domain::ValidationIssue::new(
                                "nativeSubagentConnections",
                                format!(
                                    "agent '{name}' binds connector '{}' with the same tool prefix as {other}; give every binding of that connector a unique alias",
                                    binding.connector
                                ),
                            ),
                        ]));
                    }
                    if shared_connectors.contains(binding.connector.as_str()) {
                        return Err(ApiError::validation(vec![
                            orbit_domain::ValidationIssue::new(
                                "nativeSubagentConnections",
                                format!(
                                    "team connection uses connector '{}' that agent '{name}' also binds; bind it on the agents with aliases or remove it from the team",
                                    binding.connector
                                ),
                            ),
                        ]));
                    }
                }
            }
            for (agent_id, name, sub_spec) in &subagent_specs {
                let mut allowed: Vec<String> = sub_spec
                    .connectors
                    .iter()
                    .map(|binding| binding.tool_prefix())
                    .collect();
                for binding in &sub_spec.connectors {
                    if let Some(connection_id) = binding.connection_id {
                        let row = state
                            .store
                            .get_connection_with_connector(org_id, connection_id)
                            .await?;
                        require_principal_can_use_connection(access.as_ref(), &row.connection)
                            .map_err(|error| {
                                ApiError::forbidden(format!(
                                    "the run's principal cannot use connection '{}' for helper agent '{name}': {}",
                                    row.connection.name, error.message
                                ))
                            })?;
                    }
                }
                allowed.extend(shared_prefixes.iter().cloned());
                allowed.sort();
                allowed.dedup();
                subagent_allowed_prefixes.insert(*agent_id, allowed);
            }
            let mut allowed_primary: Vec<String> = primary_bindings
                .iter()
                .map(|binding| binding.tool_prefix())
                .collect();
            allowed_primary.sort();
            allowed_primary.dedup();
            primary_allowed_prefixes = Some(allowed_primary);
            let helpers = subagent_specs
                .iter()
                .flat_map(|(_, _, sub_spec)| sub_spec.connectors.iter().cloned());
            add_helper_bindings(state, org_id, &mut spec, helpers).await?;
        }
    }
    let grants = resolve_grants(&state.store, org_id, &spec).await?;
    let mut slugs = spec.skills.clone();
    slugs.extend(execution.skills.iter().cloned());
    slugs.sort();
    slugs.dedup();
    let skills = state.store.skills_by_slugs(org_id, &slugs).await?;
    // Skills are referenced by slug, and a slug can name a different skill than the one
    // the agent author chose. The run principal must be able to use every skill the
    // agent or the run asks for (#322).
    if let Some(access) = access.as_ref() {
        if let Some(skill) = skills.iter().find(|skill| {
            !access.can_use(skill.owner_user_id, skill.owner_team_id, &skill.visibility)
        }) {
            return Err(ApiError::forbidden(format!(
                "the run's principal cannot use skill '{}'",
                skill.slug
            )));
        }
    }
    let env = resolve_team_env(
        &state.store,
        org_id,
        execution,
        &spec,
        profile,
        access.as_ref(),
    )
    .await?;
    if let Some(policy) = &policy {
        refuse_code_host_credentials(state, org_id, policy, profile, &env).await?;
    }
    let tool_policies = require_loaded_policies(
        execution.id,
        state
            .store
            .effective_tool_policy_rules(org_id, execution.agent_id)
            .await,
    )?;
    // A run from a work contract has no completion policy: no check plan and no
    // delivery attempt are looked up for it. The readers of a run's policy keep
    // refusing such a run everywhere else, so a receipt, a write intent or a
    // proposal sent for it is refused and never read as a run without a policy.
    let from_contract = execution
        .input
        .get(orbit_contracts::work_contract::RUN_INPUT_KEY)
        .is_some();
    let (check_plan, bound_check_plan, delivery_attempt) = if from_contract {
        (None, None, None)
    } else {
        (
            state.store.check_plan(execution).await?,
            state.store.bound_check_plan(execution).await?,
            match state.store.delivery_binding(execution).await? {
                Some(binding) => Some(binding.attempt_ref().map_err(ApiError::conflict)?),
                None => None,
            },
        )
    };
    let context = WorkerExecutionContext {
        check_plan,
        bound_check_plan,
        delivery_attempt,
        execution: with_subagent_instructions(
            execution,
            &subagent_instructions,
            &subagent_specs,
            &subagent_allowed_prefixes,
            primary_allowed_prefixes.as_deref(),
        ),
        spec,
        model,
        subagent_models,
        grants,
        skills,
        tool_policies,
        env,
        broker_only: policy.map(|policy| policy.broker_only()),
    };
    let snapshot = manifest::project(&context, profile, subagents)
        .map_err(|_| ApiError::internal("could not fingerprint dispatch"))?;
    state.store.record_dispatch(execution, &snapshot).await?;
    Ok(context)
}

/// The access of the identity a run acts for, chosen as the #140 preflight that let the
/// run start chose it, so a run is not refused later what its start was allowed:
///
/// - the requester, when the run has one (manual runs, reruns, runtime ticks, team runs
///   and work somebody asked for, whose contract owner is that requester);
/// - otherwise the owner of the work contract the run carries (responsibility work and
///   its team steps);
/// - otherwise, for a team step, the team's owner;
/// - otherwise, for a triggered run, the trigger's owner, then the agent's owner;
/// - otherwise the agent's owner (also for a step of a team that has no owner).
///
/// Legacy unowned resources keep platform authority (`None`): only when no owner
/// above is set, the agent's included.
async fn run_principal_access(
    state: &AppState,
    org_id: Uuid,
    execution: &ExecutionRecord,
) -> Result<Option<AccessScope>, ApiError> {
    let principal_id = match execution.requested_by {
        Some(user_id) => Some(user_id),
        None => background_principal(state, org_id, execution).await?,
    };
    match principal_id {
        Some(user_id) => Ok(Some(
            AccessScope::load_for_user(state, org_id, user_id).await?,
        )),
        None => Ok(None),
    }
}

/// The owner a run without a requester acts for; see [`run_principal_access`].
async fn background_principal(
    state: &AppState,
    org_id: Uuid,
    execution: &ExecutionRecord,
) -> Result<Option<Uuid>, ApiError> {
    use orbit_contracts::work_contract::{admit, Support, NOT_RUN, RUN_INPUT_KEY};
    if let Some(value) = execution.input.get(RUN_INPUT_KEY) {
        let contract = admit(value, &Support::of_this_build())
            .map_err(|refusal| ApiError::conflict(format!("{NOT_RUN}: {refusal}")))?;
        return Ok(Some(contract.authority.owner));
    }
    if let Some(run_id) = execution.team_run_id {
        let run = state.store.get_team_run(org_id, run_id).await?;
        let team = state.store.get_agent_team(org_id, run.team_id).await?;
        if team.owner_user_id.is_some() {
            return Ok(team.owner_user_id);
        }
    }
    if let Some(trigger_id) = execution.trigger_id {
        match state.store.get_trigger(org_id, trigger_id).await {
            Ok(trigger) if trigger.owner_user_id.is_some() => return Ok(trigger.owner_user_id),
            Ok(_) | Err(orbit_store::StoreError::NotFound(_)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(state
        .store
        .get_agent(org_id, execution.agent_id)
        .await?
        .owner_user_id)
}

/// A run that has ended, or was asked to stop, is handed no more credentials.
async fn refuse_ended_run(state: &AppState, execution: &ExecutionRecord) -> Result<(), ApiError> {
    let ended =
        ExecutionStatus::parse(&execution.status).is_some_and(|status| status.is_terminal());
    if ended || state.store.is_cancel_requested(execution.id).await? {
        return Err(ApiError::conflict(
            "the execution has ended or was asked to stop; it gets no more credentials",
        ));
    }
    Ok(())
}

/// The run's principal must still be able to use a connection whose credential it gets
/// (#322): access removed since the run started fails it closed.
fn require_principal_can_use_connection(
    access: Option<&AccessScope>,
    connection: &orbit_store::Connection,
) -> Result<(), ApiError> {
    match access {
        Some(access)
            if !access.can_use(
                connection.owner_user_id,
                connection.owner_team_id,
                &connection.visibility,
            ) =>
        {
            Err(ApiError::forbidden(format!(
                "the run's principal cannot use connection '{}'",
                connection.name
            )))
        }
        _ => Ok(()),
    }
}

/// The frozen policy of the run an execution belongs to (#703).
async fn run_policy(
    state: &AppState,
    execution: &ExecutionRecord,
) -> Result<Option<crate::broker_only::RunPolicy>, ApiError> {
    let Some(run_id) = execution.team_run_id else {
        return Ok(None);
    };
    let run = state.store.get_team_run(execution.org_id, run_id).await?;
    crate::broker_only::RunPolicy::of_run_input(run.id, &run.input).map_err(ApiError::conflict)
}

/// An issue-only read: the bindings of the run's code host keep their read
/// capabilities and lose every other one, so the broker offers the harness no write
/// to that host at all (#703). A capability the catalog does not know is dropped.
async fn keep_code_host_reads(
    state: &AppState,
    org_id: Uuid,
    policy: &crate::broker_only::RunPolicy,
    spec: &mut AgentSpec,
) -> Result<(), ApiError> {
    let slug = policy.host.as_str();
    if !spec
        .connectors
        .iter()
        .any(|binding| binding.connector == slug)
    {
        return Ok(());
    }
    let catalog = connector_catalog(&state.store, org_id, slug).await?;
    for binding in spec
        .connectors
        .iter_mut()
        .filter(|binding| binding.connector == slug)
    {
        binding.capabilities.retain(|capability| {
            capability_effect(&catalog, capability) == Some(CapabilityEffect::Read)
        });
    }
    Ok(())
}

/// A run under a completion policy is given no credential for its code host: not by
/// a variable its command-line tools read, and not under another name either (#703).
/// Refused with the cause, never dropped silently: a run that expected the variable
/// would otherwise fail later in a way nobody could explain.
async fn refuse_code_host_credentials(
    state: &AppState,
    org_id: Uuid,
    policy: &crate::broker_only::RunPolicy,
    profile: Option<&WorkerProfile>,
    env: &[ResolvedEnv],
) -> Result<(), ApiError> {
    use crate::broker_only::{refuse_names, refuse_values};
    const RUN: &str = "The worker setup or an environment mapping of the team";
    const PROFILE: &str = "The worker setup";
    refuse_names(policy, env.iter().map(|item| item.env_var.as_str()), RUN)?;
    let profile_env = match profile {
        Some(profile) => {
            let mappings = profile_env_mappings(state, profile).await?;
            refuse_names(
                policy,
                mappings.iter().map(|mapping| mapping.env_var.as_str()),
                PROFILE,
            )?;
            let mut resolved = Vec::new();
            for mapping in mappings {
                let value = resolve_mapped_value(&state.store, org_id, &mapping).await?;
                resolved.push((mapping.env_var, value));
            }
            resolved
        }
        None => Vec::new(),
    };
    // Every credential of that code host in the organization, not only the run's
    // own connection: a token of a second GitHub or GitLab connection writes to the
    // same host just as well.
    let mut credentials = Vec::new();
    for (connection_id, reference) in state
        .store
        .connection_credentials(org_id, policy.host.as_str())
        .await?
    {
        match state
            .store
            .get_secret_value_for_org(org_id, &reference)
            .await
        {
            Ok(Some(secret)) => credentials.push(secret.expose().to_string()),
            Ok(None) => {}
            // The run's own connection must be readable: its credential is the one
            // most likely to be carried. A secret of another connection that cannot
            // be read cannot be handed out either, and must not fail this run.
            Err(error) if connection_id == policy.connection_id => return Err(error.into()),
            Err(error) => tracing::warn!(
                %connection_id,
                error = %error,
                "could not read a connection's credential while checking a policy run's environment"
            ),
        }
    }
    refuse_values(
        policy,
        env.iter()
            .map(|item| (item.env_var.as_str(), item.value.as_str())),
        &credentials,
        RUN,
    )?;
    refuse_values(
        policy,
        profile_env
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str())),
        &credentials,
        PROFILE,
    )
}

fn team_ids(execution: &ExecutionRecord, key: &str) -> Vec<Uuid> {
    // What a team shares with its steps is not shared past a work contract (#739):
    // of its connections a step is given those the contract names, and none of its
    // environment mappings, which no contract names.
    let contract = execution
        .input
        .get(orbit_contracts::work_contract::RUN_INPUT_KEY);
    if contract.is_some() && key != "connectionIds" {
        return Vec::new();
    }
    let named = |id: &Uuid| match contract {
        None => true,
        Some(contract) => contract
            .pointer("/authority/connections")
            .and_then(|value| value.as_array())
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.as_str() == Some(id.to_string().as_str()))
            }),
    };
    execution
        .input
        .get("team")
        .and_then(|team| team.get(key))
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().and_then(|id| id.parse().ok()))
                .filter(named)
                .collect()
        })
        .unwrap_or_default()
}

/// The execution as the worker sees it: each native subagent gets its current system
/// prompt, which the stored input deliberately leaves out (#429), and its own autonomy as
/// this run would apply it to a step agent. The worker gives a helper the stricter of that
/// and the run's (#1023).
fn with_subagent_instructions(
    execution: &ExecutionRecord,
    instructions: &std::collections::HashMap<Uuid, String>,
    specs: &[(Uuid, String, AgentSpec)],
    allowed_prefixes: &std::collections::HashMap<Uuid, Vec<String>>,
    primary_prefixes: Option<&[String]>,
) -> ExecutionRecord {
    let mut execution = execution.clone();
    let autonomy: std::collections::HashMap<Uuid, orbit_domain::AutonomyPolicy> = specs
        .iter()
        .map(|(id, _, spec)| {
            let mut own = spec.autonomy.clone();
            orbit_domain::apply_run_autonomy(&mut own, &execution.input);
            (*id, orbit_domain::AutonomyPolicy::of(&own))
        })
        .collect();
    if let Some(team) = execution
        .input
        .get_mut("team")
        .and_then(|team| team.as_object_mut())
    {
        if let Some(prefixes) = primary_prefixes {
            team.insert("primaryToolPrefixes".into(), serde_json::json!(prefixes));
        }
        if let Some(subagents) = team
            .get_mut("subagents")
            .and_then(|value| value.as_array_mut())
        {
            for subagent in subagents {
                let id = subagent
                    .get("agentId")
                    .and_then(|value| value.as_str())
                    .and_then(|value| value.parse::<Uuid>().ok());
                if let Some(object) = subagent.as_object_mut() {
                    if let Some(text) = id.and_then(|id| instructions.get(&id)) {
                        object.insert("instructions".into(), serde_json::json!(text));
                    }
                    if let Some(prefixes) = id.and_then(|id| allowed_prefixes.get(&id)) {
                        object.insert("allowedToolPrefixes".into(), serde_json::json!(prefixes));
                    }
                    if let Some(own) = id.and_then(|id| autonomy.get(&id)) {
                        object.insert("autonomy".into(), serde_json::json!(own));
                    }
                }
            }
        }
    }
    execution
}

type SubagentRef = (Uuid, String, Option<crate::team_runs::TeamModelOverride>);

/// The connector bindings of native helper agents when the team opted in to per-subagent
/// connectors, so the worker may lease their credentials and propose writes with them.
async fn native_helper_bindings(
    state: &AppState,
    org_id: Uuid,
    execution: &ExecutionRecord,
) -> Result<Vec<orbit_domain::ConnectorBinding>, ApiError> {
    let Some(team) = execution.input.get("team") else {
        return Ok(Vec::new());
    };
    if team.get("mode").and_then(serde_json::Value::as_str) != Some("native")
        || !team
            .get("nativeSubagentConnections")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    {
        return Ok(Vec::new());
    }
    let mut bindings = Vec::new();
    for (agent_id, _name, _) in team_subagents(execution) {
        let version = async {
            let agent = state.store.get_agent(org_id, agent_id).await?;
            state.store.get_current_version(org_id, &agent).await
        };
        let version = match version.await {
            Ok(version) => version,
            Err(StoreError::NotFound(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        if let Ok(spec) = serde_json::from_value::<AgentSpec>(version.spec) {
            bindings.extend(spec.connectors);
        }
    }
    Ok(bindings)
}

/// Add the helpers' bindings to the run's, each within what its connection lets agents use.
async fn add_helper_bindings(
    state: &AppState,
    org_id: Uuid,
    spec: &mut AgentSpec,
    helpers: impl IntoIterator<Item = orbit_domain::ConnectorBinding>,
) -> Result<(), ApiError> {
    spec.connectors.extend(helpers);
    limit_to_connections(state, org_id, spec).await
}

fn team_subagents(execution: &ExecutionRecord) -> Vec<SubagentRef> {
    execution
        .input
        .get("team")
        .and_then(|team| team.get("subagents"))
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let agent_id = item.get("agentId")?.as_str()?.parse().ok()?;
                    let name = item
                        .get("name")
                        .and_then(|value| value.as_str())
                        .unwrap_or("subagent")
                        .to_string();
                    Some((agent_id, name, model_override_in(item)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The team or step model override the API recorded with a team execution (#305).
fn model_override_in(value: &serde_json::Value) -> Option<crate::team_runs::TeamModelOverride> {
    value
        .get("modelOverride")
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

async fn merge_team_connections(
    state: &AppState,
    org_id: Uuid,
    execution: &ExecutionRecord,
    spec: &mut AgentSpec,
) -> Result<(), ApiError> {
    merge_connections(state, org_id, team_ids(execution, "connectionIds"), spec).await
}

/// Narrow every binding to what its connection lets agents use (ADR 0031). Done in the
/// control plane, so it holds for every worker version. A connection that is gone keeps
/// its binding: the run is refused where the connection is read. Any other failure fails
/// the request, never a run with a wider list.
pub(super) async fn limit_to_connections(
    state: &AppState,
    org_id: Uuid,
    spec: &mut AgentSpec,
) -> Result<(), ApiError> {
    for binding in &mut spec.connectors {
        let Some(connection_id) = binding.connection_id else {
            continue;
        };
        match state.store.get_connection(org_id, connection_id).await {
            Ok(connection) => {
                orbit_domain::limit_to_connection(&mut binding.capabilities, &connection.scopes)
            }
            Err(StoreError::NotFound(_)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// The capabilities a connector offers, with their effects.
pub(super) async fn connector_catalog(
    store: &orbit_store::Store,
    org_id: Uuid,
    slug: &str,
) -> Result<serde_json::Value, ApiError> {
    Ok(store
        .get_connector_by_slug(org_id, slug)
        .await?
        .map(|connector| connector.capabilities)
        .unwrap_or_default())
}

/// Whether a connection's list lets agents only read. Its credential then stays out of
/// `gh` and `glab`, which could write with it past the broker (ADR 0031).
pub(super) fn allows_only_reading(allowed: &[String], catalog: &serde_json::Value) -> bool {
    !allowed.is_empty()
        && allowed
            .iter()
            .all(|id| capability_effect(catalog, id) == Some(CapabilityEffect::Read))
}

pub(super) async fn merge_connections(
    state: &AppState,
    org_id: Uuid,
    connections: Vec<Uuid>,
    spec: &mut AgentSpec,
) -> Result<(), ApiError> {
    for connection_id in connections {
        if spec
            .connectors
            .iter()
            .any(|binding| binding.connection_id == Some(connection_id))
        {
            continue;
        }
        // A connection that is gone gives no binding; any other failure fails the request,
        // never a run without a connection its team gave it.
        let row = match state
            .store
            .get_connection_with_connector(org_id, connection_id)
            .await
        {
            Ok(row) => row,
            Err(StoreError::NotFound(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        // One binding per connector type was the rule before aliased bindings. Keep a
        // team-wide connection from duplicating an agent's existing binding; a native
        // team that wants both is refused by validation instead of silently skipping.
        if spec
            .connectors
            .iter()
            .any(|binding| binding.connector == row.connector_slug)
        {
            continue;
        }
        let mut capabilities = row.connection.scopes.clone();
        if capabilities.is_empty() {
            let catalog = connector_catalog(&state.store, org_id, &row.connector_slug).await?;
            if let Some(items) = catalog.as_array() {
                capabilities = items
                    .iter()
                    .filter(|item| item.get("effect").and_then(|e| e.as_str()) == Some("read"))
                    .filter_map(|item| item.get("id").and_then(|id| id.as_str()))
                    .map(str::to_string)
                    .collect();
            }
        }
        spec.connectors.push(orbit_domain::ConnectorBinding {
            connector: row.connector_slug,
            connection_id: Some(connection_id),
            alias: None,
            capabilities,
        });
    }
    limit_to_connections(state, org_id, spec).await
}

async fn resolve_team_env(
    store: &Store,
    org_id: Uuid,
    execution: &ExecutionRecord,
    spec: &AgentSpec,
    profile: Option<&WorkerProfile>,
    access: Option<&AccessScope>,
) -> Result<Vec<ResolvedEnv>, ApiError> {
    let mut resolved = Vec::new();
    if let Some(profile) = profile {
        // CLI credentials come from the team's shared connections *and* the agent's own
        // connector bindings. Gh/glab are worker tools, so without the agent bindings a
        // normal (non-team) execution had no GH_TOKEN even though the connection was
        // configured and `allowGh` was on.
        // Each tool takes one token, with the host it belongs to: from the agent's own
        // bindings first, in their order, then from the team's connections. Two GitHub
        // connections would otherwise mix one's token with the other's host.
        let mut served: Vec<String> = Vec::new();
        let connection_ids = (spec.connectors.iter())
            .filter_map(|binding| binding.connection_id)
            .chain(team_ids(execution, "connectionIds"));
        for connection_id in connection_ids {
            // A connection or secret that is gone gives no variable; any other failure
            // fails the request (storage errors stay transient), never a shorter list
            // that starts the run without its token (#436).
            let row = match store
                .get_connection_with_connector(org_id, connection_id)
                .await
            {
                Ok(row) => row,
                Err(StoreError::NotFound(_)) => continue,
                Err(error) => return Err(error.into()),
            };
            // Only a connection that yields a CLI token under this profile is checked and
            // read: any other binding gets its credential through the broker's lease.
            let hands_out = (profile.allow_gh && row.connector_slug == "github")
                || (profile.allow_glab && row.connector_slug == "gitlab");
            // A disabled connection gives nothing here either, as in the broker.
            if !hands_out || served.contains(&row.connector_slug) || !row.connection.is_usable() {
                continue;
            }
            let Some(reference) = row.connection.credential_ref.as_deref() else {
                continue;
            };
            require_principal_can_use_connection(access, &row.connection)?;
            if !row.connection.scopes.is_empty() {
                let catalog = connector_catalog(store, org_id, &row.connector_slug).await?;
                if allows_only_reading(&row.connection.scopes, &catalog) {
                    tracing::info!(%connection_id, "connection allows only reading; its token is not given to the command-line tools");
                    continue;
                }
            }
            let Some(secret) = store.get_secret_value_for_org(org_id, reference).await? else {
                continue;
            };
            let token = secret.expose().to_string();
            served.push(row.connector_slug.clone());
            if profile.allow_glab && row.connector_slug == "gitlab" {
                let host = cli_host(
                    &row.connection,
                    &["cloneBaseUrl", "baseUrl"],
                    gitlab_host,
                    "GITLAB_TOKEN",
                )?;
                resolved.push(ResolvedEnv {
                    env_var: "GITLAB_TOKEN".into(),
                    value: token.clone(),
                });
                if let Some(root) = host {
                    resolved.push(ResolvedEnv {
                        env_var: "GITLAB_HOST".into(),
                        value: root,
                    });
                }
            }
            if profile.allow_gh && row.connector_slug == "github" {
                let host = cli_host(&row.connection, &["baseUrl"], gh_host, "GH_TOKEN")?;
                resolved.push(ResolvedEnv {
                    env_var: "GH_TOKEN".into(),
                    value: token,
                });
                if let Some(host) = host {
                    resolved.push(ResolvedEnv {
                        env_var: "GH_HOST".into(),
                        value: host,
                    });
                }
            }
        }
    }
    for mapping_id in team_ids(execution, "envMappingIds") {
        let mapping = match store.get_env_mapping(org_id, mapping_id).await {
            Ok(mapping) => mapping,
            Err(StoreError::NotFound(_)) => {
                return Err(ApiError::conflict(format!(
                    "environment mapping {mapping_id} no longer exists"
                )))
            }
            Err(error) => return Err(error.into()),
        };
        // Checked when the team was saved, and again here: access removed since then
        // must not keep handing the mapping's secrets to runs (#322).
        if access.is_some_and(|access| {
            !access.can_use(
                mapping.owner_user_id,
                mapping.owner_team_id,
                &mapping.visibility,
            )
        }) {
            return Err(ApiError::forbidden(format!(
                "the run's principal cannot use environment mapping '{}'",
                mapping.name
            )));
        }
        for item in parse_env_mappings(&mapping.name, mapping.mappings)? {
            let value = resolve_mapped_value(store, org_id, &item).await?;
            resolved.push(ResolvedEnv {
                env_var: item.env_var,
                value,
            });
        }
    }
    Ok(resolved)
}

async fn fail_claimed(state: &AppState, execution: &ExecutionRecord, message: &str) {
    let event = state
        .store
        .append_execution_event(
            execution.org_id,
            execution.id,
            ExecutionEventKind::Error.as_str(),
            LogLevel::Error,
            message,
            &serde_json::json!({ "error": message }),
        )
        .await;
    match &event {
        Ok(event) => publish_event(state, execution, event).await,
        Err(err) => {
            tracing::warn!(execution_id = %execution.id, error = %err, "failed to append execution event");
        }
    }
    if let Ok(Some(record)) = state
        .store
        .finish_execution(
            execution.id,
            ExecutionStatus::Failed,
            None,
            Some(&serde_json::json!({ "code": "invalid_config", "message": message })),
            None,
            None,
        )
        .await
    {
        publish_status(state, &record).await;
    }
}

pub async fn running(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(execution_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<RunningRequest>,
) -> Result<StatusCode, ApiError> {
    let execution = ensure_execution(&state, &auth, execution_id).await?;
    let updated = state
        .store
        .mark_execution_running(execution_id, body.session_ref.as_deref())
        .await?;
    // The platform may have ended a run its worker took too long to start (or that was
    // cancelled meanwhile). Refuse, so the worker stops instead of running the harness
    // for an execution everyone else already sees as finished.
    if updated.is_none() {
        let current = state
            .store
            .get_execution(execution.org_id, execution_id)
            .await?;
        if ExecutionStatus::parse(&current.status).is_some_and(|status| status.is_terminal()) {
            return Err(ApiError::conflict(format!(
                "execution already ended with status {}",
                current.status
            )));
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Broker receipt for a GitHub push or pull request. A refused intent must stop
/// the write, so the worker treats any error here as "do not proceed".
pub async fn github_write(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(receipt): crate::extract::ApiJson<
        orbit_contracts::delivery::GithubWriteReceipt,
    >,
) -> Result<StatusCode, ApiError> {
    let execution = ensure_execution(&state, &auth, id).await?;
    state
        .store
        .record_github_write(&execution, auth.token_id, &receipt)
        .await?;
    // The broker writes only after this answers. From here on the queue item must not
    // start again until the write is accounted for (#663); a failure refuses the write.
    if let (orbit_contracts::delivery::GithubWriteReceipt::Intent(_), Some(run)) =
        (&receipt, execution.team_run_id)
    {
        state.store.hold_team_queue_item_for_write(run).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Broker receipt for a write to a repository named by instance and stable id
/// (version 2, #698): a GitLab push or merge request. A refused intent must stop the
/// write, so the worker treats any error here as "do not proceed". The queue item is
/// held from the first intent on, as for GitHub (#702).
pub async fn bound_write(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(receipt): crate::extract::ApiJson<
        orbit_contracts::delivery::BoundWriteReceipt,
    >,
) -> Result<StatusCode, ApiError> {
    let execution = ensure_execution(&state, &auth, id).await?;
    state
        .store
        .record_bound_write(&execution, auth.token_id, &receipt)
        .await?;
    // The broker writes only after this answers. From here on the queue item must not
    // start again until the write is accounted for; a failure refuses the write.
    if let (orbit_contracts::delivery::BoundWriteReceipt::Intent(_), Some(run)) =
        (&receipt, execution.team_run_id)
    {
        state.store.hold_team_queue_item_for_write(run).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn check_receipt(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(report): crate::extract::ApiJson<orbit_contracts::checks::CheckReport>,
) -> Result<StatusCode, ApiError> {
    let execution = ensure_execution(&state, &auth, id).await?;
    state
        .store
        .record_check(&execution, auth.token_id, &report)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A version 2 check receipt (#696): for a run held to a delivery binding, with the
/// digest of its attempt. A version 1 receipt is refused for such a run, and this one
/// for a version 1 run.
pub async fn bound_check_receipt(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(receipt): crate::extract::ApiJson<
        orbit_contracts::checks::BoundCheckReport,
    >,
) -> Result<StatusCode, ApiError> {
    let execution = ensure_execution(&state, &auth, id).await?;
    state
        .store
        .record_bound_check(&execution, auth.token_id, &receipt)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// #659: the diff a reviewer is shown for a proposal. Accepted only from the worker that
/// holds the dispatch, and only when it describes exactly the proposal it names.
pub async fn review_evidence(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(upload): crate::extract::ApiJson<
        orbit_contracts::review::AnyReviewUpload,
    >,
) -> Result<StatusCode, ApiError> {
    let execution = ensure_execution(&state, &auth, id).await?;
    let size = serde_json::to_vec(upload.evidence()).map_or(usize::MAX, |bytes| bytes.len());
    if size > orbit_contracts::review::MAX_EVIDENCE_BYTES {
        return Err(ApiError::payload_too_large("review evidence is too large"));
    }
    state
        .store
        .record_proposal_evidence(
            &execution,
            auth.token_id,
            &upload.proposal(),
            upload.evidence(),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn report_refused(refusal: orbit_contracts::step_result::ReportRefusal) -> ApiError {
    use orbit_contracts::step_result::ReportRefusal;
    let status = match refusal {
        ReportRefusal::UnknownOutcome { .. }
        | ReportRefusal::InvalidCallId
        | ReportRefusal::DataRequired
        | ReportRefusal::DataNotDeclared
        | ReportRefusal::InvalidData { .. } => StatusCode::UNPROCESSABLE_ENTITY,
        _ => StatusCode::CONFLICT,
    };
    ApiError::new(status, refusal.code(), refusal.to_string())
}

/// #610: the outcome a workflow step reports through the broker's `report_outcome`
/// tool. The label is checked against the step as the run froze it, never against
/// anything the worker sends, and the first report stands. It routes the workflow;
/// it is not evidence of anything outside it. The broker records the call as an
/// event of the execution.
///
/// A step that declares an `outputSchema` reports one object with the label. It is
/// checked against that schema, again as the run froze it, and stored with the label
/// by the same statement: a report whose data is refused stores nothing, so it does
/// not use up the one report a step has.
pub async fn step_outcome(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(execution_id): Path<Uuid>,
    crate::extract::ApiJson(report): crate::extract::ApiJson<
        orbit_contracts::step_result::StepOutcomeReport,
    >,
) -> Result<Json<orbit_contracts::step_result::StepOutcomeRecorded>, ApiError> {
    use orbit_contracts::step_result::{
        checked_data, declared_label, valid_call_id, ReportRefusal, StepOutcomeRecorded,
    };
    use orbit_store::agent_teams::StepReportWrite;
    let execution = ensure_execution(&state, &auth, execution_id).await?;
    valid_call_id(&report.call_id).map_err(report_refused)?;
    let step = state
        .store
        .team_step_by_execution(execution.id)
        .await?
        .ok_or_else(|| report_refused(ReportRefusal::NotAStep))?;
    // The labels of the step as the run froze them at its start.
    let run = state.store.get_team_run(auth.org_id, step.run_id).await?;
    let (declared, schema) = crate::team_runs::run_definition(&run)
        .and_then(|definition| definition.workflow)
        .zip(step.node_id.as_deref())
        .and_then(|(workflow, node)| {
            workflow
                .node(node)
                .map(|node| (node.outcomes.clone(), node.output_schema.clone()))
        })
        .ok_or_else(|| report_refused(ReportRefusal::NotAStep))?;
    let outcome = declared_label(&declared, &report.outcome).map_err(report_refused)?;
    let data = checked_data(schema.as_ref(), report.data.as_ref()).map_err(report_refused)?;
    let written = state
        .store
        .report_team_step_outcome(execution.id, &outcome, &report.call_id, data.as_ref())
        .await?;
    let recorded = match written {
        StepReportWrite::Recorded => true,
        StepReportWrite::Repeated => false,
        StepReportWrite::Already(outcome) => {
            return Err(report_refused(ReportRefusal::AlreadyReported { outcome }))
        }
        StepReportWrite::NotRunning => return Err(report_refused(ReportRefusal::NotRunning)),
        StepReportWrite::NotAStep => return Err(report_refused(ReportRefusal::NotAStep)),
    };
    Ok(Json(StepOutcomeRecorded { outcome, recorded }))
}

fn artifact_refused(refusal: orbit_contracts::artifact::Refusal) -> ApiError {
    use orbit_contracts::artifact::Refusal;
    let status = match refusal {
        Refusal::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
        _ => StatusCode::UNPROCESSABLE_ENTITY,
    };
    ApiError::new(status, refusal.code(), refusal.to_string())
}

/// #740 (ADR 0029): a running execution stores a typed artifact. The worker sends a
/// name, a kind, a version and the content. Where the artifact came from is read
/// here from the execution the worker holds: the agent, the team's step and its
/// try, and the work and attempt of a run started from a work contract. Nothing in
/// the request can name another producer.
///
/// The content is checked for shape and size, stored in one fixed form, and
/// identified by the SHA-256 of those bytes. It is not judged and not believed.
pub async fn store_artifact(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(execution_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<
        orbit_contracts::artifact::StoreArtifact,
    >,
) -> Result<Json<orbit_contracts::artifact::ArtifactStored>, ApiError> {
    use orbit_contracts::artifact::{admit, valid_name, ArtifactRef, ArtifactStored, Refusal};
    use orbit_store::ArtifactWrite;
    let execution = ensure_execution(&state, &auth, execution_id).await?;
    if !valid_name(&body.name) {
        return Err(artifact_refused(Refusal::InvalidName));
    }
    let admitted = admit(&body.kind, body.version, &body.content).map_err(artifact_refused)?;
    let step = state.store.team_step_by_execution(execution.id).await?;
    let run = match &step {
        Some(step) => Some(
            state
                .store
                .get_team_run(execution.org_id, step.run_id)
                .await?,
        ),
        None => None,
    };
    // A step of a workflow stores what its node declares, as the run froze it, and
    // nothing else: the name with the kind.
    let node = step.as_ref().and_then(|step| step.node_id.as_deref());
    if let (Some(node), Some(run)) = (node, &run) {
        let declared = crate::team_runs::run_definition(run)
            .and_then(|definition| definition.workflow)
            .and_then(|workflow| workflow.node(node).map(|node| node.artifacts.clone()))
            .unwrap_or_default();
        if !declared
            .iter()
            .any(|d| d.name == body.name && d.kind == admitted.kind.as_str())
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "artifact_not_declared",
                format!(
                    "this step does not declare an artifact '{}' of kind {}",
                    body.name,
                    admitted.kind.as_str()
                ),
            ));
        }
    }
    // A run of one agent whose contract requires an artifact stores that one and no
    // other. What it requires is read from the contract the run carries.
    if step.is_none() {
        let (required, _) = orbit_contracts::artifact::run_artifacts(&execution.input);
        if !required.is_empty()
            && !required
                .iter()
                .any(|d| d.name == body.name && d.kind == admitted.kind.as_str())
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "artifact_not_declared",
                format!(
                    "this run's work contract does not require an artifact '{}' of kind {}",
                    body.name,
                    admitted.kind.as_str()
                ),
            ));
        }
    }
    // The contract's attempt is in the input of the run that was started from it:
    // for a step that is its team's run, which is the one the completion decision
    // reads (ADR 0028); otherwise the execution's own.
    let carried = match &run {
        Some(run) => run
            .input
            .get(orbit_contracts::work_contract::RUN_INPUT_KEY)
            .cloned(),
        None => execution
            .input
            .get(orbit_contracts::work_contract::RUN_INPUT_KEY)
            .cloned(),
    };
    if let Some(contract) = &carried {
        let goal = serde_json::from_value(contract["goal"].clone())
            .map_err(|_| ApiError::conflict("the frozen work goal cannot be verified"))?;
        admitted.check_goal(&goal).map_err(artifact_refused)?;
    }
    let work_attempt = carried
        .as_ref()
        .and_then(|contract| contract.get("attempt"))
        .and_then(|attempt| attempt.as_str())
        .and_then(|attempt| attempt.parse::<Uuid>().ok());
    // Both or neither: an artifact is bound to work only when the ledger and the
    // run agree that there is some.
    let work = match work_attempt {
        Some(attempt) => state
            .store
            .work_of_execution(execution.id)
            .await?
            .map(|work| (work, attempt)),
        None => None,
    };
    let written = state
        .store
        .store_artifact(&orbit_store::NewArtifact {
            org_id: execution.org_id,
            execution_id: execution.id,
            agent_id: execution.agent_id,
            team_run_id: step.as_ref().map(|step| step.run_id),
            step_node: step.as_ref().and_then(|step| step.node_id.as_deref()),
            step_attempt: step.as_ref().map(|step| step.attempt),
            work,
            name: &body.name,
            kind: admitted.kind.as_str(),
            version: i32::from(admitted.version),
            digest: &admitted.digest,
            content: &admitted.content,
        })
        .await?;
    let (stored, recorded) = match written {
        ArtifactWrite::Stored(artifact) => (artifact, true),
        ArtifactWrite::Repeated(artifact) => (artifact, false),
        ArtifactWrite::NameTaken(existing) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "artifact_name_taken",
                format!(
                    "this execution already stored '{}' with other content (digest {})",
                    existing.name, existing.digest
                ),
            ))
        }
        ArtifactWrite::Revoked(existing) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "artifact_revoked",
                format!(
                    "'{}' was revoked; a revoked name is not stored again",
                    existing.name
                ),
            ))
        }
        ArtifactWrite::NotRunning => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "artifact_not_running",
                "only a running execution that was not asked to stop stores artifacts",
            ))
        }
        ArtifactWrite::OverLimit => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "artifact_limit",
                format!(
                    "an execution stores at most {} artifacts and {} bytes in all",
                    orbit_contracts::artifact::MAX_PER_EXECUTION,
                    orbit_contracts::artifact::MAX_BYTES_PER_EXECUTION
                ),
            ))
        }
    };
    Ok(Json(ArtifactStored {
        artifact: ArtifactRef {
            id: stored.id,
            name: stored.name,
            kind: admitted.kind,
            version: admitted.version,
            digest: stored.digest,
            size: stored.size_bytes,
        },
        recorded,
    }))
}

/// #740 (ADR 0029): a running step reads an artifact that a step before it handed
/// over. Which artifacts those are is worked out here, from the run, each time: the
/// artifacts declared and stored by the succeeded steps that this step's own
/// deliveries name. An artifact of another run, of a sibling branch, of an earlier
/// try or of a step further back is not among them, and neither is one that was
/// revoked or whose bytes no longer have their digest. Every such read gets the
/// same answer, which does not say whether the artifact exists.
pub async fn read_artifact(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path((execution_id, artifact_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<orbit_contracts::artifact::ArtifactRead>, ApiError> {
    use orbit_contracts::artifact::{digest_of, ArtifactRead, CONTENT_NOTICE};
    let execution = ensure_execution(&state, &auth, execution_id).await?;
    let unavailable = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "artifact_not_available",
            "no such artifact was handed to this step",
        )
    };
    if execution.status != "running" || state.store.is_cancel_requested(execution.id).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "artifact_not_running",
            "only a running execution that was not asked to stop reads artifacts",
        ));
    }
    let step = state
        .store
        .team_step_by_execution(execution.id)
        .await?
        .ok_or_else(unavailable)?;
    let run = state
        .store
        .get_team_run(execution.org_id, step.run_id)
        .await?;
    let workflow = crate::team_runs::run_definition(&run)
        .and_then(|definition| definition.workflow)
        .ok_or_else(unavailable)?;
    let steps = state.store.list_team_steps(run.id).await?;
    let mut handed = None;
    for source in crate::team_workflow::sources_of(&steps, &step) {
        let found = crate::team_workflow::handed_artifacts(&state, &workflow, source)
            .await
            .map_err(|error| ApiError::internal(error.to_string()))?
            .into_iter()
            .find(|handed| handed.artifact.id == artifact_id);
        if found.is_some() {
            handed = found;
            break;
        }
    }
    let handed = handed.ok_or_else(unavailable)?;
    let content = state
        .store
        .artifact_content(execution.org_id, artifact_id)
        .await?
        .filter(|content| digest_of(content) == handed.artifact.digest)
        .and_then(|content| serde_json::from_str(&content).ok())
        .ok_or_else(unavailable)?;
    Ok(Json(ArtifactRead {
        artifact: handed,
        notice: CONTENT_NOTICE.to_owned(),
        content,
    }))
}

pub async fn event(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(execution_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<EventRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let execution = ensure_execution(&state, &auth, execution_id).await?;
    let level = match body.level.as_str() {
        "debug" => LogLevel::Debug,
        "info" => LogLevel::Info,
        "warn" => LogLevel::Warn,
        "error" => LogLevel::Error,
        other => {
            return Err(ApiError::bad_request(format!(
                "unknown log level '{other}'"
            )))
        }
    };
    // Unknown kinds would otherwise reach the CHECK constraint and surface as a 500.
    let kind = orbit_domain::ExecutionEventKind::parse(&body.kind).ok_or_else(|| {
        ApiError::validation(vec![orbit_domain::ValidationIssue::new(
            "kind",
            format!("unknown event kind '{}'", body.kind),
        )])
    })?;
    // Older workers can still submit a native tool result. Remove it before
    // both persistence and publication, including the free-form title.
    let mut body = body;
    if kind == orbit_domain::ExecutionEventKind::ToolCall {
        if orbit_contracts::private_tool_event(&body.data) {
            body.message = "Private tool call".to_owned();
            body.data = serde_json::json!({"redacted":true});
        } else if body.data["capability"]
            .as_str()
            .is_some_and(orbit_contracts::private_kubernetes_result)
            && body.data.get("result").is_some()
        {
            body.data["result"] = serde_json::json!({"redacted":true});
        }
    }
    let (event, inserted) = state
        .store
        .append_execution_event_once(
            execution.org_id,
            execution.id,
            body.event_id,
            kind.as_str(),
            level,
            &body.message,
            &body.data,
        )
        .await?;
    // A repeat was already published when it was first stored.
    if inserted {
        publish_event(&state, &execution, &event).await;
        if body.data[orbit_contracts::CREDENTIAL_REFUSED] == true {
            if let Err(error) = record_refused_credential(&state, &execution, &body.data).await {
                tracing::warn!(%execution_id, %error, "could not record a refused credential");
            }
        }
    }
    Ok(Json(serde_json::to_value(event).unwrap_or_default()))
}

/// Fail the last check of the connection whose credential a service refused. Not when the
/// connection was changed or checked since the run started: the run may hold an older
/// credential, so its answer says nothing about the current one.
async fn record_refused_credential(
    state: &AppState,
    execution: &ExecutionRecord,
    data: &serde_json::Value,
) -> Result<(), ApiError> {
    let connection_id = data["connectionId"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| ApiError::bad_request("the event names no connection"))?;
    ensure_connection_bound(state, execution, connection_id).await?;
    let connection = state
        .store
        .get_connection(execution.org_id, connection_id)
        .await?;
    if execution
        .started_at
        .is_some_and(|started| connection.updated_at <= started)
    {
        state
            .store
            .set_connection_check(
                &connection,
                false,
                "The service refused the credential (401) during a run.",
            )
            .await?;
    }
    Ok(())
}

pub async fn complete(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(execution_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CompleteRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_execution(&state, &auth, execution_id).await?;
    let status = ExecutionStatus::parse(&body.status)
        .ok_or_else(|| ApiError::bad_request(format!("unknown status '{}'", body.status)))?;
    if !status.is_terminal() {
        return Err(ApiError::bad_request(
            "worker completion requires a terminal status",
        ));
    }
    let updated = state
        .store
        .finish_execution(
            execution_id,
            status,
            body.output.as_ref(),
            body.error.as_ref(),
            body.usage.as_ref(),
            body.session_ref.as_deref(),
        )
        .await?;
    if let Some(record) = &updated {
        publish_status(&state, record).await;
    }
    // The same report again, because the answer to the first was lost: it was taken then.
    let repeated = updated.is_none() && {
        let ended = state.store.get_execution_by_id(execution_id).await?;
        ended.status == status.as_str() && ended.output == body.output && ended.error == body.error
    };
    Ok(Json(serde_json::json!({
        "updated": updated.is_some() || repeated,
        "execution": updated,
    })))
}

pub async fn cancel_requested(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<CancelResponse>, ApiError> {
    // Workers poll this every second per running execution, so the usual case (an
    // execution bound to this token at claim) is one query. Only rows from before token
    // binding take the full `ensure_execution` path.
    if let Some(cancel_requested) = state
        .store
        .cancel_requested_for_worker_token(auth.org_id, execution_id, auth.token_id)
        .await?
    {
        return Ok(Json(CancelResponse { cancel_requested }));
    }
    ensure_execution(&state, &auth, execution_id).await?;
    Ok(Json(CancelResponse {
        cancel_requested: state.store.is_cancel_requested(execution_id).await?,
    }))
}

/// Validate both the current permissions and the frozen queue target.
pub(super) async fn validate_git_proposal(
    state: &AppState,
    execution: &ExecutionRecord,
    action: &serde_json::Value,
) -> Result<Option<orbit_contracts::proposal::Proposal>, ApiError> {
    use orbit_contracts::{
        completion::GithubCompletionSnapshot,
        proposal::{policy_hash, Proposal},
    };
    use orbit_domain::completion::{GithubCompletionPolicy, GithubGoal};
    let Some(proposal) = Proposal::read(action).map_err(ApiError::conflict)? else {
        return Ok(None);
    };
    let connector = proposal.connector();
    let p = proposal.git();
    let stale = || {
        ApiError::conflict(if connector == "gitlab" {
            "GitLab proposal no longer matches the execution, policy or target"
        } else {
            "GitHub proposal no longer matches the execution, policy or target"
        })
    };
    let org = execution.org_id;
    let agent = state.store.get_agent(org, execution.agent_id).await?;
    let version = state.store.get_current_version(org, &agent).await?;
    if version.id != execution.agent_version_id
        || execution.started_at != Some(p.dispatched_at)
        || state.store.is_cancel_requested(execution.id).await?
    {
        return Err(stale());
    }
    let mut spec: AgentSpec = serde_json::from_value(version.spec).map_err(|_| stale())?;
    merge_team_connections(state, org, execution, &mut spec).await?;
    let helpers = native_helper_bindings(state, org, execution).await?;
    add_helper_bindings(state, org, &mut spec, helpers).await?;
    crate::work_runs::narrow_to_contract(state, execution, &mut spec).await?;
    orbit_domain::apply_run_autonomy(&mut spec.autonomy, &execution.input);
    let conn = state
        .store
        .get_connection_with_connector(org, p.connection_id)
        .await?;
    if let Some(access) = run_principal_access(state, org, execution).await? {
        access.require_use(
            "agent",
            agent.owner_user_id,
            agent.owner_team_id,
            &agent.visibility,
        )?;
        access.require_use(
            "connection",
            conn.connection.owner_user_id,
            conn.connection.owner_team_id,
            &conn.connection.visibility,
        )?;
    }
    let rules = state
        .store
        .effective_tool_policy_rules(org, agent.id)
        .await?;
    if conn.connector_slug != connector
        || !conn.connection.is_usable()
        // A combined delivery needs the three capabilities it stands for as well.
        || !spec.connectors.iter().any(|b| {
            b.connection_id == Some(p.connection_id)
                && b.connector == connector
                && proposal
                    .capabilities()
                    .iter()
                    .all(|needed| b.capabilities.iter().any(|held| held == needed))
        })
        || policy_hash(
            version.id,
            spec.autonomy.level,
            spec.autonomy.approval_mode,
            &rules,
            &conn.connection.config,
        ) != p.policy_hash
    {
        return Err(stale());
    }
    if let Proposal::V2(bound) = &proposal {
        // The project is on the instance of the connection the proposal names, and
        // inside that connection's allowlist.
        let base = conn.connection.config["baseUrl"]
            .as_str()
            .unwrap_or("https://gitlab.com/api/v4");
        let instance = orbit_domain::work::CodeHost::from_api_base(
            orbit_domain::work::CodeHostKind::Gitlab,
            base,
        )
        .map_err(|_| stale())?;
        if bound.instance != instance
            || !crate::work_sources::connection_allows_target(
                &conn.connection.config,
                &p.repository,
            )
        {
            return Err(stale());
        }
        // A run held to a delivery binding proposes changes for its own attempt, in
        // the project it is bound to, on the branches of its goal. The digest is
        // computed here from the run; the worker's is only compared.
        let binding = match execution.team_run_id {
            Some(run) => {
                let input = state.store.get_team_run(org, run).await?.input;
                if input.get("completionSnapshot").is_some() {
                    return Err(stale());
                }
                orbit_contracts::binding::DeliveryBinding::from_run_input(run, &input)
                    .map_err(|_| stale())?
            }
            None => None,
        };
        match binding {
            Some(binding) => {
                let orbit_contracts::binding::Goal::TestedChange {
                    base_branch,
                    head_prefix,
                    ..
                } = &binding.goal
                else {
                    return Err(stale());
                };
                let repository = &binding.work.repository;
                if bound.attempt_digest.as_deref() != Some(binding.attempt_digest().as_str())
                    || bound.instance != repository.instance
                    || Some(bound.repository_id) != repository.id
                    || binding.connection_id != p.connection_id
                    || base_branch != &p.base
                    || (p.operation != "repo.commit" && !p.branch.starts_with(head_prefix))
                {
                    return Err(stale());
                }
            }
            None if bound.attempt_digest.is_some() => return Err(stale()),
            None => {}
        }
        return Ok(Some(proposal));
    }
    if let Some(run) = execution.team_run_id {
        let input = state.store.get_team_run(org, run).await?.input;
        // A run bound to another code host (ADR 0020) has no GitHub change of its
        // own to propose. It is not treated as a run without a policy.
        if input.get("deliveryBinding").is_some() {
            return Err(stale());
        }
        if let Some(snapshot) =
            GithubCompletionSnapshot::from_run_input(&input).map_err(ApiError::conflict)?
        {
            let GithubCompletionPolicy::V1 {
                goal:
                    GithubGoal::TestedPullRequest {
                        base_branch,
                        head_prefix,
                        ..
                    },
            } = snapshot.policy
            else {
                return Err(stale());
            };
            if snapshot.connection_id != p.connection_id
                || !p.repository.eq_ignore_ascii_case(&snapshot.repository)
                || base_branch != p.base
                || (p.operation != "repo.commit" && !p.branch.starts_with(&head_prefix))
            {
                return Err(stale());
            }
        }
    }
    Ok(Some(proposal))
}

pub async fn consume_approval(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<
        orbit_contracts::proposal::ConsumeProposal,
    >,
) -> Result<StatusCode, ApiError> {
    let execution = ensure_execution(&state, &auth, body.execution_id).await?;
    let approval = state.store.get_approval(auth.org_id, id).await?;
    if approval.execution_id != execution.id {
        return Err(ApiError::not_found("approval"));
    }
    validate_git_proposal(&state, &execution, &approval.requested_action)
        .await?
        .ok_or_else(|| ApiError::conflict("missing Git proposal"))?;
    state
        .store
        .consume_git_approval(&approval, auth.token_id, &body.digest)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn create_approval(
    State(state): State<AppState>,
    auth: WorkerAuth,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateApprovalRequest>,
) -> Result<Json<Approval>, ApiError> {
    let execution = ensure_execution(&state, &auth, body.execution_id).await?;
    if state
        .store
        .count_pending_approvals(auth.org_id, execution.id)
        .await?
        >= MAX_PENDING_APPROVALS_PER_EXECUTION
    {
        return Err(ApiError::rate_limited(
            "too many pending approvals for this execution",
        ));
    }
    validate_git_proposal(&state, &execution, &body.action).await?;
    let wait_seconds = body.wait_seconds.clamp(1, MAX_APPROVAL_WAIT_SECONDS) as i64;
    let approval = state
        .store
        .create_approval(
            auth.org_id,
            execution.id,
            body.action,
            Some(Utc::now() + chrono::Duration::seconds(wait_seconds)),
        )
        .await?;
    Ok(Json(approval))
}

pub async fn await_approval(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(approval_id): Path<Uuid>,
    Query(query): Query<ApprovalQuery>,
) -> Result<Json<Approval>, ApiError> {
    ensure_execution(&state, &auth, query.execution_id).await?;
    let existing = state.store.get_approval(auth.org_id, approval_id).await?;
    if existing.execution_id != query.execution_id {
        return Err(ApiError::not_found("approval"));
    }
    // An old worker must never resume an unbound GitHub or GitLab grant after an
    // upgrade.
    if existing.status != "rejected" && existing.status != "expired" {
        orbit_contracts::proposal::Proposal::read(&existing.requested_action)
            .map_err(ApiError::conflict)?;
    }
    Ok(Json(
        state
            .store
            .await_approval(
                auth.org_id,
                approval_id,
                std::time::Duration::from_secs(query.seconds.clamp(1, 900)),
            )
            .await?,
    ))
}

pub async fn audit(
    State(state): State<AppState>,
    auth: WorkerAuth,
    crate::extract::ApiJson(mut body): crate::extract::ApiJson<AuditRequest>,
) -> Result<StatusCode, ApiError> {
    ensure_execution(&state, &auth, body.execution_id).await?;
    if !orbit_contracts::WORKER_AUDIT_ACTIONS.contains(&body.action.as_str()) {
        return Err(ApiError::validation(vec![orbit_domain::ValidationIssue {
            path: "action".into(),
            message: format!("unknown worker audit action '{}'", body.action),
        }]));
    }
    // The entry names its run, so the audit log can say which agent acted and link to it.
    // Set here, over whatever the worker sent.
    if let Some(metadata) = body.metadata.as_object_mut() {
        metadata.insert("executionId".into(), serde_json::json!(body.execution_id));
    }
    state
        .store
        .append_audit_log(
            auth.org_id,
            "worker",
            None,
            None,
            &body.action,
            Some("connection"),
            body.connection_id,
            body.metadata,
            None,
            None,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionQuery {
    pub execution_id: Uuid,
}

/// Refuse a connection that this run was not given.
async fn ensure_connection_bound(
    state: &AppState,
    execution: &ExecutionRecord,
    connection_id: Uuid,
) -> Result<(), ApiError> {
    let version = state
        .store
        .get_agent_version_by_id(execution.org_id, execution.agent_version_id)
        .await?;
    let mut spec: AgentSpec = super::parse_spec(&version)?;
    // A run from a work contract is handed credentials only for the connections its
    // contract names (#739), like the bindings in its context.
    crate::work_runs::narrow_to_contract(state, execution, &mut spec).await?;
    let helpers = native_helper_bindings(state, execution.org_id, execution).await?;
    if !spec
        .connectors
        .iter()
        .chain(&helpers)
        .any(|binding| binding.connection_id == Some(connection_id))
        && !team_ids(execution, "connectionIds").contains(&connection_id)
    {
        return Err(ApiError::forbidden(
            "connection is not bound to this execution",
        ));
    }
    Ok(())
}

pub async fn connection(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(connection_id): Path<Uuid>,
    Query(query): Query<ConnectionQuery>,
) -> Result<Json<WorkerConnection>, ApiError> {
    let execution = ensure_execution(&state, &auth, query.execution_id).await?;
    ensure_connection_bound(&state, &execution, connection_id).await?;
    let connection = state
        .store
        .get_connection_with_connector(auth.org_id, connection_id)
        .await?;
    refuse_ended_run(&state, &execution).await?;
    let access = run_principal_access(&state, auth.org_id, &execution).await?;
    require_principal_can_use_connection(access.as_ref(), &connection.connection)?;
    let connector = state
        .store
        .get_connector_by_slug(auth.org_id, &connection.connector_slug)
        .await?
        .ok_or_else(|| ApiError::not_found("connector"))?;
    // A reference whose secret is gone is refused like a provider's (below): the broker
    // must not call the connector without its credential.
    let credential = match &connection.connection.credential_ref {
        Some(reference) => Some(WorkerSecret {
            secret_ref: reference.clone(),
            value: state
                .store
                .get_secret_value(reference)
                .await?
                .ok_or_else(|| {
                    ApiError::conflict(format!(
                        "credential for connection '{}' is missing from the secret store",
                        connection.connection.name
                    ))
                })?
                .expose()
                .to_string(),
        }),
        None => None,
    };
    Ok(Json(WorkerConnection {
        connection: connection.connection,
        connector,
        credential,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionCheckRequest {
    pub tool: String,
    #[serde(default)]
    pub capability: Option<String>,
    #[serde(default)]
    pub effect: Option<String>,
    #[serde(default)]
    pub connection: Option<String>,
    #[serde(default)]
    pub arguments: serde_json::Value,
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionCheckResponse {
    pub decision: DecisionOutcome,
    pub source: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_request_id: Option<String>,
    pub tokens: i64,
}

#[allow(clippy::too_many_arguments)]
async fn record_decision_response(
    state: &AppState,
    auth: &WorkerAuth,
    execution: &ExecutionRecord,
    outcome: DecisionOutcome,
    source: &str,
    reason: String,
    risk: Option<String>,
    model: Option<String>,
    provider_request_id: Option<String>,
    tokens: i64,
    latency_ms: u64,
    provider_id: Option<Uuid>,
    protocol: &str,
) -> Result<DecisionCheckResponse, ApiError> {
    let event = crate::decision::record_decision(
        &state.store,
        auth.org_id,
        execution.id,
        outcome,
        source,
        &reason,
        risk.as_deref(),
        tokens,
        latency_ms,
        provider_id,
        protocol,
        provider_request_id.as_deref(),
        model.as_deref(),
    )
    .await?;
    publish_event(state, execution, &event).await;
    let _ = state
        .store
        .append_audit_log(
            auth.org_id,
            "worker",
            None,
            None,
            "auto_mode.decision",
            Some("execution"),
            Some(execution.id),
            serde_json::json!({
                "decision": outcome.as_str(),
                "source": source,
                "reason": reason,
                "risk": risk,
                "model": model,
                "tokens": tokens,
                "latencyMs": latency_ms,
                "providerId": provider_id,
                "protocol": protocol,
            }),
            Some(&crate::request_id::current()),
            None,
        )
        .await;
    Ok(DecisionCheckResponse {
        decision: outcome,
        source: source.to_string(),
        reason,
        risk,
        model,
        provider_request_id,
        tokens,
    })
}

/// Layer 5 decision endpoint (#19). Called by the worker only for tool calls that landed
/// in the deterministic default-ask band. The model cannot override earlier denies or
/// explicit `require_approval` rules because the worker never sends those calls here.
pub async fn decision(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(execution_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<DecisionCheckRequest>,
) -> Result<Json<DecisionCheckResponse>, ApiError> {
    let execution = ensure_execution(&state, &auth, execution_id).await?;
    let settings = crate::decision::load_auto_mode_settings(&state.store).await?;
    let protocol = crate::decision::protocol_label(settings.protocol);
    if !settings.enabled {
        return Ok(Json(DecisionCheckResponse {
            decision: DecisionOutcome::Ask,
            source: "disabled".into(),
            reason: "auto mode is disabled".into(),
            risk: None,
            model: None,
            provider_request_id: None,
            tokens: 0,
        }));
    }

    let fallback = settings.fallback;
    let fallback_outcome = match fallback {
        DecisionFallback::Deny => DecisionOutcome::Deny,
        DecisionFallback::Ask => DecisionOutcome::Ask,
    };
    let (calls, tokens_used) = state
        .store
        .decision_budget_used(auth.org_id, execution_id)
        .await?;
    if calls >= i64::from(settings.max_calls_per_execution)
        || tokens_used >= i64::from(settings.max_tokens_per_execution)
    {
        let reason = format!(
            "auto mode budget exhausted (calls {calls}/{}, tokens {tokens_used}/{})",
            settings.max_calls_per_execution, settings.max_tokens_per_execution
        );
        return Ok(Json(
            record_decision_response(
                &state,
                &auth,
                &execution,
                fallback_outcome,
                "budget",
                reason,
                None,
                None,
                None,
                0,
                0,
                settings.provider_id,
                protocol,
            )
            .await?,
        ));
    }

    let model = settings.model.clone().unwrap_or_default();
    let Some(provider_id) = settings.provider_id else {
        return Ok(Json(
            record_decision_response(
                &state,
                &auth,
                &execution,
                fallback_outcome,
                "fallback",
                "auto mode has no provider configured".into(),
                None,
                Some(model),
                None,
                0,
                0,
                None,
                protocol,
            )
            .await?,
        ));
    };
    let provider = match state.store.get_provider(auth.org_id, provider_id).await {
        Ok(provider) => provider,
        Err(orbit_store::StoreError::NotFound(_)) => {
            return Ok(Json(
                record_decision_response(
                    &state,
                    &auth,
                    &execution,
                    fallback_outcome,
                    "fallback",
                    "auto mode provider no longer exists".into(),
                    None,
                    Some(model),
                    None,
                    0,
                    0,
                    Some(provider_id),
                    protocol,
                )
                .await?,
            ))
        }
        Err(error) => return Err(error.into()),
    };
    if !provider.enabled
        || ProviderKind::parse(&provider.kind) != Some(ProviderKind::OpenAiCompatible)
    {
        return Ok(Json(
            record_decision_response(
                &state,
                &auth,
                &execution,
                fallback_outcome,
                "fallback",
                "auto mode provider is disabled or not OpenAI-compatible".into(),
                None,
                Some(model),
                None,
                0,
                0,
                Some(provider_id),
                protocol,
            )
            .await?,
        ));
    }
    let credential = match &provider.secret_ref {
        Some(reference) => match state.store.get_secret_value(reference).await? {
            Some(value) => Some(value.expose().to_string()),
            // The reviewer is not asked without its credential: the call takes the
            // fail-closed fallback, like a disabled provider.
            None => {
                return Ok(Json(
                    record_decision_response(
                        &state,
                        &auth,
                        &execution,
                        fallback_outcome,
                        "fallback",
                        "auto mode provider credential is missing from the secret store".into(),
                        None,
                        Some(model),
                        None,
                        0,
                        0,
                        Some(provider_id),
                        protocol,
                    )
                    .await?,
                ));
            }
        },
        None => None,
    };
    let base_url = provider
        .config
        .get("baseUrl")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let headers = provider
        .config
        .get("headers")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let task = execution
        .input
        .get("task")
        .or_else(|| execution.input.get("prompt"))
        .or_else(|| execution.input.get("message"))
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let agent_name = state
        .store
        .get_agent(auth.org_id, execution.agent_id)
        .await
        .ok()
        .map(|agent| agent.name);
    let call = crate::decision::DecisionCall {
        execution_id,
        agent_name: agent_name.as_deref(),
        task,
        tool: &body.tool,
        capability: body.capability.as_deref(),
        effect: body.effect.as_deref(),
        connection: body.connection.as_deref(),
        arguments: &body.arguments,
        cwd: body.cwd.as_deref(),
        base_url,
        credential: credential.as_deref(),
        headers: &headers,
        protocol: settings.protocol,
        model: &model,
        timeout: std::time::Duration::from_secs(u64::from(settings.timeout_seconds)),
        max_output_tokens: settings.max_output_tokens,
        policy: &state.outbound,
    };
    let started = std::time::Instant::now();
    match crate::decision::request_decision(&call).await {
        Ok(result) => Ok(Json(
            record_decision_response(
                &state,
                &auth,
                &execution,
                result.outcome,
                "model",
                result.reason,
                Some(result.risk),
                Some(model),
                result.provider_request_id,
                result.tokens,
                result.latency_ms,
                Some(provider_id),
                protocol,
            )
            .await?,
        )),
        Err(error) => Ok(Json(
            record_decision_response(
                &state,
                &auth,
                &execution,
                fallback_outcome,
                "fallback",
                format!("auto mode model call failed: {error}"),
                None,
                Some(model),
                None,
                0,
                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                Some(provider_id),
                protocol,
            )
            .await?,
        )),
    }
}

async fn ensure_execution(
    state: &AppState,
    auth: &WorkerAuth,
    execution_id: Uuid,
) -> Result<ExecutionRecord, ApiError> {
    let (execution, bound) = state
        .store
        .get_execution_with_worker_token(execution_id)
        .await?;
    if execution.org_id != auth.org_id {
        return Err(ApiError::not_found("execution"));
    }
    // Bind to the claiming worker. The claim records the token that took the execution;
    // any other token (even of the same org/profile team) sees it as nonexistent.
    // Rows claimed before token binding existed (NULL token, worker id set) stay
    // reachable by org/profile scope so in-flight runs survive an upgrade.
    // Only a row bound to this token is held by it: a legacy row is reachable by any
    // token in scope, so it gets the profile check for new work.
    let claim = match bound {
        Some(bound) if bound != auth.token_id => return Err(ApiError::not_found("execution")),
        Some(_) => Claim::Held,
        None if execution.worker_id.is_none() => return Err(ApiError::not_found("execution")),
        None => Claim::New,
    };
    ensure_agent_in_profile(state, auth, execution.agent_id, claim).await?;
    Ok(execution)
}

/// Whether a profile check is for work the worker already holds or for taking new work.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// An execution already claimed by, and bound to, this worker's token.
    Held,
    /// New work, such as an instance lease, or a row claimed before token binding,
    /// which no known token holds.
    New,
}

/// A profile-bound worker only works for the agents its profile covers, and takes nothing
/// new while the profile is disabled. What it holds it may finish and report, also when the
/// profile was disabled or the agent taken off its list since: otherwise the reaper would
/// end the run as lost and its result would be thrown away.
async fn ensure_agent_in_profile(
    state: &AppState,
    auth: &WorkerAuth,
    agent_id: Uuid,
    claim: Claim,
) -> Result<(), ApiError> {
    let profile = match (claim, auth.profile_id) {
        (Claim::New, _) => active_profile(state, auth).await?,
        (Claim::Held, None) => None,
        (Claim::Held, Some(id)) => Some(state.store.get_worker_profile(auth.org_id, id).await?),
    };
    if let Some(profile) = profile {
        if claim == Claim::New
            && profile.agent_scope == "selected"
            && !profile.agent_ids.contains(&agent_id)
        {
            return Err(ApiError::forbidden(
                "execution agent is outside this worker setup",
            ));
        }
        let agent = state.store.get_agent(auth.org_id, agent_id).await?;
        let visible = agent.visibility == "org"
            || (profile.owner_team_id.is_some() && agent.owner_team_id == profile.owner_team_id);
        if !visible {
            return Err(ApiError::forbidden(
                "execution agent is outside this worker setup's team",
            ));
        }
    }
    Ok(())
}

// ---- Long-running instance lease (#88) -------------------------------------------
//
// One worker at a time hosts a continuous runtime's harness instance. The lease lives
// on the runtime row; `fence` is its fencing token (see `orbit_contracts`).

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceLeaseRequest {
    pub worker_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceRenewRequest {
    pub worker_id: String,
    #[serde(flatten)]
    pub renewal: orbit_contracts::InstanceLeaseRenewal,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceReleaseRequest {
    pub worker_id: String,
    #[serde(flatten)]
    pub release: orbit_contracts::InstanceLeaseRelease,
}

pub(crate) fn lease_worker_id(worker_id: &str) -> Result<&str, ApiError> {
    let worker_id = worker_id.trim();
    if worker_id.is_empty() || worker_id.len() > 200 {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new("workerId", "must be 1 to 200 characters"),
        ]));
    }
    Ok(worker_id)
}

/// The runtime a worker asks about: in its organization and, for a profile-bound
/// worker, for an agent its profile covers. Anything else does not exist for it.
async fn worker_runtime(
    state: &AppState,
    auth: &WorkerAuth,
    runtime_id: Uuid,
) -> Result<orbit_store::agent_runtimes::AgentRuntime, ApiError> {
    let runtime = state
        .store
        .get_agent_runtime_by_id(auth.org_id, runtime_id)
        .await?
        .ok_or_else(|| ApiError::not_found("agent runtime"))?;
    ensure_agent_in_profile(state, auth, runtime.agent_id, Claim::New).await?;
    Ok(runtime)
}

/// Ask to host the runtime's instance. 409 when another worker holds it or the runtime
/// is not running: the worker then runs the execution on demand.
pub async fn acquire_instance(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(runtime_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<InstanceLeaseRequest>,
) -> Result<Json<orbit_contracts::InstanceLeaseGrant>, ApiError> {
    let worker_id = lease_worker_id(&body.worker_id)?;
    let runtime = worker_runtime(&state, &auth, runtime_id).await?;
    let granted = state
        .store
        .acquire_runtime_instance(
            auth.org_id,
            runtime.id,
            auth.token_id,
            worker_id,
            orbit_contracts::INSTANCE_LEASE_SECONDS as i64,
        )
        .await?
        .ok_or_else(|| {
            ApiError::conflict(if runtime.status == "running" {
                "another worker holds this runtime's instance"
            } else {
                "the runtime is not running"
            })
        })?;
    tracing::info!(%runtime_id, worker = %worker_id, fence = granted.instance_fence,
        "runtime instance lease granted");
    Ok(Json(orbit_contracts::InstanceLeaseGrant {
        fence: granted.instance_fence,
        lease_seconds: orbit_contracts::INSTANCE_LEASE_SECONDS,
    }))
}

/// Renew the lease and report the instance's state. `held: false` tells the worker to
/// stop its instance: the runtime stopped, or the lease went to a later grant.
pub async fn renew_instance(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(runtime_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<InstanceRenewRequest>,
) -> Result<Json<orbit_contracts::InstanceLeaseStatus>, ApiError> {
    let worker_id = lease_worker_id(&body.worker_id)?;
    let runtime = worker_runtime(&state, &auth, runtime_id).await?;
    let held = state
        .store
        .renew_runtime_instance(
            auth.org_id,
            runtime.id,
            auth.token_id,
            worker_id,
            body.renewal.fence,
            body.renewal.state.as_str(),
            orbit_contracts::INSTANCE_LEASE_SECONDS as i64,
        )
        .await?;
    Ok(Json(orbit_contracts::InstanceLeaseStatus {
        held,
        lease_seconds: orbit_contracts::INSTANCE_LEASE_SECONDS,
    }))
}

/// Give the lease back after stopping the instance. Idempotent; a stale fence releases
/// nothing.
pub async fn release_instance(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(runtime_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<InstanceReleaseRequest>,
) -> Result<StatusCode, ApiError> {
    let worker_id = lease_worker_id(&body.worker_id)?;
    let runtime = worker_runtime(&state, &auth, runtime_id).await?;
    state
        .store
        .release_runtime_instance(
            auth.org_id,
            runtime.id,
            auth.token_id,
            worker_id,
            body.release.fence,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn publish_event(
    state: &AppState,
    execution: &ExecutionRecord,
    event: &orbit_store::ExecutionEventRecord,
) {
    let envelope = OrbitEvent::new(
        subjects::EXECUTION_EVENT,
        "orbit-api-worker",
        serde_json::to_value(event).unwrap_or_default(),
    )
    .with_org(execution.org_id)
    .with_idempotency(format!("event:{}", event.id));
    let _ = state.bus.publish(envelope).await;
}

async fn publish_status(state: &AppState, execution: &ExecutionRecord) {
    let event = OrbitEvent::new(
        subjects::EXECUTION_UPDATED,
        "orbit-api-worker",
        serde_json::json!({
            "executionId": execution.id,
            "agentId": execution.agent_id,
            "status": execution.status,
            "finishedAt": execution.finished_at,
        }),
    )
    .with_org(execution.org_id)
    .with_idempotency(format!("status:{}:{}", execution.id, execution.status));
    let _ = state.bus.publish(event).await;
}

/// Fail closed when the execution's principal may not use the provider.
fn require_principal_can_use(
    access: Option<&AccessScope>,
    provider: &orbit_store::Provider,
) -> Result<(), ApiError> {
    match access {
        Some(access) => access.require_use(
            "provider",
            provider.owner_user_id,
            provider.owner_team_id,
            &provider.visibility,
        ),
        None => Ok(()),
    }
}

async fn resolve_model(
    store: &Store,
    outbound: &orbit_security::OutboundPolicy,
    org_id: Uuid,
    spec: &AgentSpec,
    access: Option<&AccessScope>,
) -> Result<Option<WorkerModel>, ApiError> {
    let provider_name = spec.model.provider.clone();
    let model = spec.model.model.clone();

    if spec.model.management == ModelManagement::Harness {
        let mut resolved = WorkerModel {
            selection: ModelSelection::Harness {
                provider: provider_name.clone(),
                model,
            },
            endpoint: None,
            credential: None,
        };
        if let Some(name) = &provider_name {
            // The name is either an ORBIT provider's name or, as the web app writes it, the
            // harness's own provider id of a harness-managed provider.
            let record = match store.get_provider_by_name(org_id, name).await? {
                Some(provider) => Some(provider),
                // A provider matched only by its harness id is a convenience: one the
                // principal may not use is no match, so the run proceeds as before without
                // its credential instead of failing on someone else's private provider.
                None => store
                    .find_harness_managed_provider(org_id, name)
                    .await?
                    .filter(|provider| require_principal_can_use(access, provider).is_ok()),
            };
            if let Some(provider) = record {
                require_principal_can_use(access, &provider)?;
                // A disabled provider hands out no credential, whatever its kind.
                if !provider.enabled {
                    return Err(ApiError::conflict(format!("provider '{name}' is disabled")));
                }
                if provider.kind == ProviderKind::HarnessManaged.as_str() {
                    // The harness knows its own provider id, not ORBIT's name for it.
                    let config_text = |key: &str| {
                        provider
                            .config
                            .get(key)
                            .and_then(|value| value.as_str())
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string)
                    };
                    if let ModelSelection::Harness { provider, model } = &mut resolved.selection {
                        if let Some(key) = config_text("provider") {
                            *provider = Some(key);
                        }
                        if model.is_none() {
                            *model = config_text("model");
                        }
                    }
                }
                if let Some(reference) = &provider.secret_ref {
                    let value = store.get_secret_value(reference).await?.ok_or_else(|| {
                        ApiError::conflict(format!(
                            "credential for provider '{name}' is missing from the secret store"
                        ))
                    })?;
                    resolved.credential = Some(WorkerSecret {
                        secret_ref: reference.clone(),
                        value: value.expose().to_string(),
                    });
                }
            }
        }
        return Ok(Some(resolved));
    }

    let name = provider_name.ok_or_else(|| {
        ApiError::conflict("model management is 'platform' but no provider is configured")
    })?;
    let provider = store
        .get_provider_by_name(org_id, &name)
        .await?
        .ok_or_else(|| ApiError::conflict(format!("provider '{name}' does not exist")))?;
    require_principal_can_use(access, &provider)?;
    let kind = ProviderKind::parse(&provider.kind)
        .ok_or_else(|| ApiError::internal("provider has an unknown kind"))?;
    let protocol = match kind {
        ProviderKind::OpenAiCompatible => ModelProtocol::OpenAiCompatible,
        ProviderKind::Anthropic => ModelProtocol::AnthropicMessages,
        ProviderKind::HarnessManaged => {
            return Err(ApiError::conflict(format!(
                "provider '{name}' is harness-managed and cannot be used with platform model management"
            )))
        }
    };
    if !provider.enabled {
        return Err(ApiError::conflict(format!("provider '{name}' is disabled")));
    }
    let base_url = match provider
        .config
        .get("baseUrl")
        .and_then(|value| value.as_str())
    {
        Some(value) => value.to_string(),
        None if protocol == ModelProtocol::AnthropicMessages => {
            "https://api.anthropic.com/v1".to_string()
        }
        None => {
            return Err(ApiError::conflict(format!(
                "provider '{name}' is missing baseUrl"
            )))
        }
    };
    // #707: in allowlist mode the endpoint is checked before every run, so a provider saved
    // before the mode was switched on is refused here. The model calls are made by the
    // harness, which the outbound guard does not cover.
    if outbound.is_allowlist_only() {
        if let Err(error) = orbit_security::check_outbound_url(&base_url, outbound).await {
            return Err(ApiError::conflict(format!(
                "provider '{name}' endpoint refused ({})",
                error.category()
            )));
        }
    }
    let model_id = model
        .or_else(|| {
            provider
                .config
                .get("model")
                .and_then(|value| value.as_str())
                .map(str::to_string)
        })
        .ok_or_else(|| ApiError::conflict(format!("provider '{name}' is missing a model id")))?;
    let mut headers = BTreeMap::new();
    if let Some(map) = provider
        .config
        .get("headers")
        .and_then(|value| value.as_object())
    {
        for (key, value) in map {
            if let Some(value) = value.as_str() {
                headers.insert(key.clone(), value.to_string());
            }
        }
    }
    let compat: ProviderCompat = provider
        .config
        .get("compat")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    let request_params = provider
        .config
        .get("requestParams")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let context_window = provider
        .config
        .get("contextWindow")
        .and_then(|value| value.as_u64())
        .map(|value| value as u32);
    let max_output_tokens = provider
        .config
        .get("maxOutputTokens")
        .and_then(|value| value.as_u64())
        .map(|value| value as u32);
    let credential = match &provider.secret_ref {
        Some(reference) => Some(WorkerSecret {
            secret_ref: reference.clone(),
            value: store
                .get_secret_value(reference)
                .await?
                .ok_or_else(|| {
                    ApiError::conflict(format!(
                        "credential for provider '{name}' is missing from the secret store"
                    ))
                })?
                .expose()
                .to_string(),
        }),
        None => None,
    };
    Ok(Some(WorkerModel {
        selection: ModelSelection::Platform {
            provider_id: provider.id,
            provider_name: provider.name,
            model: model_id.clone(),
        },
        endpoint: Some(ModelEndpoint {
            base_url,
            model: model_id,
            protocol,
            headers,
            request_params,
            compat,
            context_window,
            max_output_tokens,
        }),
        credential,
    }))
}

/// Tool policies only ever restrict, so a load failure must stop the run instead of
/// continuing with "no rules" (fail closed).
fn require_loaded_policies(
    execution_id: Uuid,
    loaded: Result<Vec<ToolPolicyRule>, orbit_store::StoreError>,
) -> Result<Vec<ToolPolicyRule>, ApiError> {
    loaded.map_err(|error| {
        tracing::error!(%error, %execution_id, "failed to load tool policies; refusing to build context");
        // Built from the store error so a storage blip stays transient: the claim then
        // hands the run back to the queue instead of failing it for good (#436).
        let mut refused = ApiError::from(error);
        refused.status = StatusCode::INTERNAL_SERVER_ERROR;
        refused.code = "internal";
        refused.message = "failed to load tool policies; run not started".into();
        refused
    })
}

/// Effect of `capability` in a connector catalog, or `None` when it is absent or its effect
/// string does not parse.
fn capability_effect(catalog: &serde_json::Value, capability: &str) -> Option<CapabilityEffect> {
    catalog
        .as_array()?
        .iter()
        .find(|item| item.get("id").and_then(|id| id.as_str()) == Some(capability))?
        .get("effect")?
        .as_str()
        .and_then(CapabilityEffect::parse)
}

pub(super) async fn resolve_grants(
    store: &Store,
    org_id: Uuid,
    spec: &AgentSpec,
) -> Result<Vec<GrantedCapability>, ApiError> {
    let mut grants = Vec::new();
    for binding in &spec.connectors {
        let Some(connector) = store
            .get_connector_by_slug(org_id, &binding.connector)
            .await?
        else {
            continue;
        };
        for capability in &binding.capabilities {
            // An unknown capability or unparseable effect grants nothing (fail closed).
            let Some(effect) = capability_effect(&connector.capabilities, capability) else {
                tracing::warn!(
                    connector = %binding.connector,
                    %capability,
                    "capability missing from the connector catalog or has an unparseable effect; no grant issued"
                );
                continue;
            };
            grants.push(GrantedCapability {
                connection_id: binding.connection_id.unwrap_or(Uuid::nil()),
                connector: binding.connector.clone(),
                capability: capability.clone(),
                effect,
            });
        }
    }
    Ok(grants)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntry {
    pub id: uuid::Uuid,
    pub kind: String,
    pub content: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Largest memory entry a worker may store.
pub const MAX_MEMORY_CONTENT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListMemoryRequest {
    pub execution_id: uuid::Uuid,
    /// Accepted for backward compatibility; must match the execution's agent if sent.
    #[serde(default)]
    pub agent_id: Option<uuid::Uuid>,
    /// Task text used to rank the most relevant memory entries.
    #[serde(default)]
    pub query: Option<String>,
    /// Ignored: retention comes from the execution's agent version, not the caller.
    #[serde(default)]
    pub retention_days: Option<u32>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreMemoryRequest {
    pub execution_id: uuid::Uuid,
    /// Accepted for backward compatibility; must match the execution's agent if sent.
    #[serde(default)]
    pub agent_id: Option<uuid::Uuid>,
    pub kind: String,
    pub content: String,
    #[serde(default)]
    pub metadata: serde_json::Value,
}

/// Memory is always the claimed execution's own agent memory, never a caller-chosen one.
/// Returns the agent and the retention window (`spec.memory.retentionDays`) of the
/// version the execution runs, so retention is platform-enforced rather than worker-sent.
async fn memory_agent(
    state: &AppState,
    auth: &WorkerAuth,
    execution_id: Uuid,
    claimed_agent: Option<Uuid>,
) -> Result<(Uuid, crate::memory::MemoryConfig), ApiError> {
    let execution = ensure_execution(state, auth, execution_id).await?;
    if claimed_agent.is_some_and(|agent_id| agent_id != execution.agent_id) {
        return Err(ApiError::forbidden(
            "agentId does not match the execution's agent",
        ));
    }
    let version = state
        .store
        .get_agent_version_by_id(auth.org_id, execution.agent_version_id)
        .await?;
    let config = crate::memory::MemoryConfig::from_spec_value(&version.spec);
    Ok((execution.agent_id, config))
}

pub async fn list_memory(
    State(state): State<AppState>,
    auth: WorkerAuth,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ListMemoryRequest>,
) -> Result<Json<Vec<MemoryEntry>>, ApiError> {
    let (agent_id, config) = memory_agent(&state, &auth, body.execution_id, body.agent_id).await?;
    let mut entries = state
        .store
        .list_memory(auth.org_id, agent_id, None, 500)
        .await?;
    if let Some(days) = config.retention_days {
        let cutoff = Utc::now() - chrono::Duration::days(days);
        entries.retain(|entry| entry.created_at >= cutoff);
    }
    let entries = crate::memory::select_memory(
        entries,
        body.query.as_deref(),
        config.max_entries,
        config.max_context_bytes,
    );
    Ok(Json(
        entries
            .into_iter()
            .map(|e| MemoryEntry {
                id: e.id,
                kind: e.kind,
                content: e.content,
                created_at: e.created_at,
            })
            .collect(),
    ))
}

pub async fn store_memory(
    State(state): State<AppState>,
    auth: WorkerAuth,
    crate::extract::ApiJson(body): crate::extract::ApiJson<StoreMemoryRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if body.content.len() > MAX_MEMORY_CONTENT_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            format!("memory content exceeds {MAX_MEMORY_CONTENT_BYTES} bytes"),
        ));
    }
    let (agent_id, config) = memory_agent(&state, &auth, body.execution_id, body.agent_id).await?;
    // After the ownership check, so an unbound execution is a 404 whatever the body says.
    if !crate::memory::is_memory_kind(&body.kind) {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new(
                "kind",
                format!(
                    "memory kind must be one of {}",
                    crate::memory::MEMORY_KINDS.join(", ")
                ),
            ),
        ]));
    }
    let expires_at = config
        .retention_days
        .map(|days| Utc::now() + chrono::Duration::days(days));
    state
        .store
        .store_memory(
            auth.org_id,
            agent_id,
            &body.kind,
            &body.content,
            &body.metadata,
            expires_at,
        )
        .await?;
    Ok(Json(serde_json::json!({ "stored": true })))
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvMapping {
    pub env_var: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub connection_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub secret_key: Option<String>,
    #[serde(default)]
    pub secret_ref: Option<String>,
}

/// `Debug` never prints a literal value (AGENTS.md rule 4, #451): `value` is the
/// write-only literal of an environment mapping, in plaintext.
impl std::fmt::Debug for EnvMapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvMapping")
            .field("env_var", &self.env_var)
            .field("value", &self.value.as_ref().map(|_| "[redacted]"))
            .field("connection_id", &self.connection_id)
            .field("secret_key", &self.secret_key)
            .field("secret_ref", &self.secret_ref)
            .finish()
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedEnv {
    pub env_var: String,
    pub value: String,
}

/// `Debug` never prints the plaintext value (AGENTS.md rule 4, #451): a future
/// `tracing::debug!(?context)` or error dump must not leak a credential.
impl std::fmt::Debug for ResolvedEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedEnv")
            .field("env_var", &self.env_var)
            .field("value", &"[redacted]")
            .finish()
    }
}

#[cfg(test)]
mod redaction_tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_secret_values() {
        let secret = WorkerSecret {
            secret_ref: "secret://provider/1".into(),
            value: "sk-plaintext".into(),
        };
        let env = ResolvedEnv {
            env_var: "GH_TOKEN".into(),
            value: "ghp-plaintext".into(),
        };
        let model = WorkerModel {
            selection: serde_json::from_value(serde_json::json!({
                "management": "harness", "provider": "p", "model": "m"
            }))
            .unwrap(),
            endpoint: None,
            credential: Some(secret.clone()),
        };
        for text in [
            format!("{secret:?}"),
            format!("{env:?}"),
            format!("{model:?}"),
        ] {
            assert!(!text.contains("plaintext"), "{text}");
            assert!(text.contains("[redacted]"), "{text}");
        }
        assert!(format!("{env:?}").contains("GH_TOKEN"));
    }

    #[test]
    fn debug_output_never_contains_a_literal_mapping_value() {
        let literal = EnvMapping {
            env_var: "API_TOKEN".into(),
            value: Some("literal-plaintext".into()),
            connection_id: None,
            secret_key: None,
            secret_ref: None,
        };
        let text = format!("{literal:?}");
        assert!(!text.contains("literal-plaintext"), "{text}");
        assert!(
            text.contains("API_TOKEN") && text.contains("[redacted]"),
            "{text}"
        );
        let reference = EnvMapping {
            value: None,
            secret_ref: Some("secret://env/1".into()),
            ..literal
        };
        let text = format!("{reference:?}");
        assert!(
            text.contains("secret://env/1") && !text.contains("[redacted]"),
            "{text}"
        );
    }
}

pub async fn resolve_env(
    State(state): State<AppState>,
    auth: WorkerAuth,
) -> Result<Json<Vec<ResolvedEnv>>, ApiError> {
    // A failed lookup is an error, never a shorter list (#436): the worker retries a
    // storage error and fails the run on a mapping that cannot be resolved, instead of
    // starting it without the variable. A disabled or deleted profile gets nothing, as
    // on every other worker route.
    let profile = active_profile(&state, &auth).await?;
    let mappings = match &profile {
        Some(profile) => profile_env_mappings(&state, profile).await?,
        None => Vec::new(),
    };

    let mut resolved = Vec::new();
    for mapping in mappings {
        let value = resolve_mapped_value(&state.store, auth.org_id, &mapping).await?;
        resolved.push(ResolvedEnv {
            env_var: mapping.env_var,
            value,
        });
    }
    Ok(Json(resolved))
}

/// The variable names a team's environment mappings set, for the check at start (#703).
pub(crate) async fn team_env_names(
    state: &AppState,
    org_id: Uuid,
    mapping_ids: &[Uuid],
) -> Result<Vec<String>, ApiError> {
    let mut names = Vec::new();
    for id in mapping_ids {
        let mapping = match state.store.get_env_mapping(org_id, *id).await {
            Ok(mapping) => mapping,
            // A mapping that is gone is reported when the run's context is built.
            Err(StoreError::NotFound(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        names.extend(
            parse_env_mappings(&mapping.name, mapping.mappings)?
                .into_iter()
                .map(|item| item.env_var),
        );
    }
    Ok(names)
}

/// The first variable of a team's mappings that is mapped to a connection of the
/// given connector, so that it would carry that connection's credential.
pub(crate) async fn team_env_connection_variable(
    state: &AppState,
    org_id: Uuid,
    mapping_ids: &[Uuid],
    connector: &str,
) -> Result<Option<String>, ApiError> {
    for id in mapping_ids {
        let mapping = match state.store.get_env_mapping(org_id, *id).await {
            Ok(mapping) => mapping,
            Err(StoreError::NotFound(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        for item in parse_env_mappings(&mapping.name, mapping.mappings)? {
            let Some(connection_id) = item.connection_id else {
                continue;
            };
            match state
                .store
                .get_connection_with_connector(org_id, connection_id)
                .await
            {
                Ok(row) if row.connector_slug == connector => return Ok(Some(item.env_var)),
                Ok(_) | Err(StoreError::NotFound(_)) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(None)
}

fn parse_env_mappings(owner: &str, value: serde_json::Value) -> Result<Vec<EnvMapping>, ApiError> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(value).map_err(|error| {
        ApiError::conflict(format!(
            "environment mappings of '{owner}' are invalid: {error}"
        ))
    })
}

/// The value one environment mapping points at. A connection, credential or secret that
/// no longer exists is a conflict naming the variable, so the run fails with a clear
/// message; storage errors pass through so the worker retries them.
async fn resolve_mapped_value(
    store: &Store,
    org_id: Uuid,
    mapping: &EnvMapping,
) -> Result<String, ApiError> {
    let env_var = &mapping.env_var;
    if let Some(value) = &mapping.value {
        return Ok(value.clone());
    }
    let reference = if let Some(connection_id) = mapping.connection_id {
        let connection = match store.get_connection(org_id, connection_id).await {
            Ok(connection) => connection,
            Err(StoreError::NotFound(_)) => {
                return Err(ApiError::conflict(format!(
                    "environment variable {env_var}: connection {connection_id} no longer exists"
                )))
            }
            Err(error) => return Err(error.into()),
        };
        if !connection.is_usable() {
            return Err(ApiError::conflict(format!(
                "environment variable {env_var}: connection '{}' is {}",
                connection.name, connection.status
            )));
        }
        connection.credential_ref.ok_or_else(|| {
            ApiError::conflict(format!(
                "environment variable {env_var}: connection '{}' has no credential",
                connection.name
            ))
        })?
    } else if let Some(reference) = mapping.secret_ref.as_ref().or(mapping.secret_key.as_ref()) {
        reference.clone()
    } else {
        return Err(ApiError::conflict(format!(
            "environment variable {env_var}: the mapping names no connection or secret"
        )));
    };
    if store.is_kubernetes_credential(org_id, &reference).await? {
        return Err(ApiError::forbidden(
            "Kubernetes connection credentials are available only through the broker",
        ));
    }
    match store.get_secret_value_for_org(org_id, &reference).await? {
        Some(value) => Ok(value.expose().to_string()),
        None => Err(ApiError::conflict(format!(
            "environment variable {env_var}: its secret no longer exists"
        ))),
    }
}

/// Workers never read triggers, and workers older than the schedule `task` field refuse
/// it (`TriggerSpec` denies unknown fields). Leaving it out keeps those workers able to
/// claim runs of a scheduled agent while a platform upgrade rolls out.
fn omit_fields_workers_ignore(spec: &mut AgentSpec) {
    for trigger in &mut spec.triggers {
        if let TriggerSpec::Schedule { task, .. } = trigger {
            *task = None;
        }
    }
}

#[cfg(test)]
mod worker_payload_tests {
    use super::*;

    #[test]
    fn schedule_task_is_left_out_of_worker_payloads() {
        let mut spec: AgentSpec = serde_json::from_value(serde_json::json!({
            "instructions": { "system": "Help." },
            "triggers": [
                { "type": "manual" },
                { "type": "schedule", "cron": "0 8 * * 1-5", "task": "Summarise new issues" }
            ]
        }))
        .expect("valid spec");
        omit_fields_workers_ignore(&mut spec);
        let json = serde_json::to_value(&spec).unwrap();
        assert_eq!(
            json["triggers"][1],
            serde_json::json!({ "type": "schedule", "cron": "0 8 * * 1-5" })
        );
    }
}

#[cfg(test)]
mod fail_closed_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_or_unparseable_capabilities_grant_nothing() {
        let catalog = json!([
            { "id": "issues.list", "effect": "read" },
            { "id": "issues.create", "effect": "write" },
            { "id": "broken", "effect": "sideways" },
            { "id": "no-effect" }
        ]);
        assert_eq!(
            capability_effect(&catalog, "issues.list"),
            Some(CapabilityEffect::Read)
        );
        assert_eq!(
            capability_effect(&catalog, "issues.create"),
            Some(CapabilityEffect::Write)
        );
        assert_eq!(capability_effect(&catalog, "missing"), None);
        assert_eq!(capability_effect(&catalog, "broken"), None);
        assert_eq!(capability_effect(&catalog, "no-effect"), None);
        assert_eq!(capability_effect(&json!({}), "issues.list"), None);
    }

    #[test]
    fn policy_load_failure_fails_the_context_request() {
        let error = require_loaded_policies(
            Uuid::nil(),
            Err(orbit_store::StoreError::Internal("boom".into())),
        )
        .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!error.is_transient());
        assert!(!error.message.contains("boom"), "{}", error.message);
        assert!(require_loaded_policies(Uuid::nil(), Ok(Vec::new())).is_ok());
    }

    /// `gh` wants the instance's host name: github.com for the public API, the server
    /// for GitHub Enterprise, without the scheme's default port.
    #[test]
    fn gh_host_follows_the_code_host_rules() {
        assert_eq!(
            gh_host("https://api.github.com").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            gh_host("https://api.github.com/").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            gh_host("https://ghe.example.test/api/v3").as_deref(),
            Some("ghe.example.test")
        );
        assert_eq!(
            gh_host("https://GHE.example.test:443/api/v3/").as_deref(),
            Some("ghe.example.test")
        );
        assert_eq!(
            gh_host("https://ghe.example.test:8443/api/v3").as_deref(),
            Some("ghe.example.test:8443")
        );
        assert_eq!(gh_host("ftp://ghe.example.test"), None);
    }

    /// `glab` wants the instance's base URL: scheme, host, a port only when it is not the
    /// scheme's default, and the path prefix of a GitLab served under a relative URL.
    #[test]
    fn gitlab_host_follows_the_code_host_rules() {
        assert_eq!(
            gitlab_host("https://gitlab.example.test/api/v4").as_deref(),
            Some("https://gitlab.example.test")
        );
        assert_eq!(
            gitlab_host("https://GitLab.example.test:443/api/v4/").as_deref(),
            Some("https://gitlab.example.test")
        );
        assert_eq!(
            gitlab_host("http://gitlab.example.test:8080/api/v4").as_deref(),
            Some("http://gitlab.example.test:8080")
        );
        assert_eq!(
            gitlab_host("https://example.test/gitlab/api/v4").as_deref(),
            Some("https://example.test/gitlab")
        );
        assert_eq!(
            gitlab_host("https://gitlab.example.test").as_deref(),
            Some("https://gitlab.example.test")
        );
        assert_eq!(gitlab_host("ftp://gitlab.example.test"), None);
    }

    /// A storage blip stays transient, so the claim hands the run back to the queue
    /// instead of failing it for good (#436).
    #[test]
    fn a_transient_policy_load_failure_stays_transient() {
        let error = require_loaded_policies(
            Uuid::nil(),
            Err(orbit_store::StoreError::Database(sqlx::Error::PoolTimedOut)),
        )
        .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(error.is_transient());
    }
}
