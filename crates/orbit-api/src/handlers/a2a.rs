//! Inbound A2A facade (#424).
//!
//! A2A requests are ordinary ORBIT calls: bearer auth resolves the caller, the published
//! agent/team is access-checked, and execution/team-run creation goes through the same
//! handlers as the UI. Task ids carry their resource kind, so polling and cancellation
//! cannot cross into another resource.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use orbit_store::{Agent, AgentTeam, ExecutionRecord, TeamRun};

use crate::dto::CreateExecutionRequest;
use crate::error::ApiError;
use crate::extract::ApiJson;
use crate::handlers::teams::CreateTeamRunRequest;
use crate::state::AppState;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct A2aPublishRequest {
    pub enabled: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct A2aPublication {
    pub enabled: bool,
    /// Where other systems read what the agent or team offers.
    pub card_url: String,
}

#[utoipa::path(post, path = "/api/v1/agents/{agent_id}/a2a", tag = "a2a", request_body = A2aPublishRequest, responses((status = 200, body = A2aPublication)))]
pub async fn publish_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    ApiJson(body): ApiJson<A2aPublishRequest>,
) -> Result<Json<A2aPublication>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let agent = state.store.get_agent(auth.org_id, agent_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    let agent = state
        .store
        .set_agent_a2a_enabled(auth.org_id, agent_id, body.enabled)
        .await?;
    crate::audit::record(
        &state,
        &auth,
        if body.enabled {
            "agent.a2a_enabled"
        } else {
            "agent.a2a_disabled"
        },
        Some("agent"),
        Some(agent.id),
        json!({ "enabled": body.enabled }),
    )
    .await;
    Ok(Json(A2aPublication {
        enabled: agent.a2a_enabled,
        card_url: agent_card_url(&state, "agents", agent.id),
    }))
}

#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/a2a", tag = "a2a", request_body = A2aPublishRequest, responses((status = 200, body = A2aPublication)))]
pub async fn publish_team(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
    ApiJson(body): ApiJson<A2aPublishRequest>,
) -> Result<Json<A2aPublication>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let team = state.store.get_agent_team(auth.org_id, team_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "agent team",
        team.owner_user_id,
        team.owner_team_id,
        &team.visibility,
    )?;
    let team = state
        .store
        .set_team_a2a_enabled(auth.org_id, team_id, body.enabled)
        .await?;
    crate::audit::record(
        &state,
        &auth,
        if body.enabled {
            "team.a2a_enabled"
        } else {
            "team.a2a_disabled"
        },
        Some("agent_team"),
        Some(team.id),
        json!({ "enabled": body.enabled }),
    )
    .await;
    Ok(Json(A2aPublication {
        enabled: team.a2a_enabled,
        card_url: agent_card_url(&state, "teams", team.id),
    }))
}

#[utoipa::path(get, path = "/a2a/agents/{agent_id}/.well-known/agent-card.json", tag = "a2a", responses((status = 200)))]
pub async fn agent_card(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let version = negotiated_version(&headers)?;
    let agent = published_agent(&state, &auth, agent_id).await?;
    Ok(versioned(
        Json(card(
            &state,
            "agents",
            agent.id,
            &agent.name,
            &agent.description,
            version,
        ))
        .into_response(),
        version,
    ))
}

#[utoipa::path(get, path = "/a2a/teams/{team_id}/.well-known/agent-card.json", tag = "a2a", responses((status = 200)))]
pub async fn team_card(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let version = negotiated_version(&headers)?;
    let team = published_team(&state, &auth, team_id).await?;
    Ok(versioned(
        Json(card(
            &state,
            "teams",
            team.id,
            &team.name,
            &team.description,
            version,
        ))
        .into_response(),
        version,
    ))
}

#[utoipa::path(get, path = "/a2a/agents/{agent_id}/.well-known/agent.json", tag = "a2a", responses((status = 200)))]
pub async fn agent_card_legacy(
    state: State<AppState>,
    auth: Extension<AuthContext>,
    agent_id: Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    agent_card(state, auth, agent_id, headers).await
}

#[utoipa::path(get, path = "/a2a/agents/{agent_id}/invoke/.well-known/agent.json", tag = "a2a", responses((status = 200)))]
pub async fn agent_card_invoke_legacy(
    state: State<AppState>,
    auth: Extension<AuthContext>,
    agent_id: Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    agent_card(state, auth, agent_id, headers).await
}

#[utoipa::path(get, path = "/a2a/teams/{team_id}/.well-known/agent.json", tag = "a2a", responses((status = 200)))]
pub async fn team_card_legacy(
    state: State<AppState>,
    auth: Extension<AuthContext>,
    team_id: Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    team_card(state, auth, team_id, headers).await
}

#[utoipa::path(get, path = "/a2a/teams/{team_id}/invoke/.well-known/agent.json", tag = "a2a", responses((status = 200)))]
pub async fn team_card_invoke_legacy(
    state: State<AppState>,
    auth: Extension<AuthContext>,
    team_id: Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    team_card(state, auth, team_id, headers).await
}

#[utoipa::path(post, path = "/a2a/agents/{agent_id}", tag = "a2a", request_body = Value, responses((status = 200)))]
pub async fn agent_rpc(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<Value>,
) -> Result<Response, ApiError> {
    let version = negotiated_version(&headers)?;
    let agent = published_agent(&state, &auth, agent_id).await?;
    rpc(&state, &auth, "agent", agent.id, body, version).await
}

#[utoipa::path(post, path = "/a2a/teams/{team_id}", tag = "a2a", request_body = Value, responses((status = 200)))]
pub async fn team_rpc(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<Value>,
) -> Result<Response, ApiError> {
    let version = negotiated_version(&headers)?;
    let team = published_team(&state, &auth, team_id).await?;
    rpc(&state, &auth, "team", team.id, body, version).await
}

#[utoipa::path(get, path = "/a2a/agents/{agent_id}/invoke/.well-known/agent-card.json", tag = "a2a", responses((status = 200)))]
pub async fn agent_card_invoke(
    state: State<AppState>,
    auth: Extension<AuthContext>,
    agent_id: Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    agent_card(state, auth, agent_id, headers).await
}

#[utoipa::path(get, path = "/a2a/teams/{team_id}/invoke/.well-known/agent-card.json", tag = "a2a", responses((status = 200)))]
pub async fn team_card_invoke(
    state: State<AppState>,
    auth: Extension<AuthContext>,
    team_id: Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    team_card(state, auth, team_id, headers).await
}

#[utoipa::path(post, path = "/a2a/agents/{agent_id}/invoke", tag = "a2a", request_body = Value, responses((status = 200)))]
pub async fn agent_rpc_invoke(
    state: State<AppState>,
    auth: Extension<AuthContext>,
    agent_id: Path<Uuid>,
    headers: HeaderMap,
    body: ApiJson<Value>,
) -> Result<Response, ApiError> {
    agent_rpc(state, auth, agent_id, headers, body).await
}

#[utoipa::path(post, path = "/a2a/teams/{team_id}/invoke", tag = "a2a", request_body = Value, responses((status = 200)))]
pub async fn team_rpc_invoke(
    state: State<AppState>,
    auth: Extension<AuthContext>,
    team_id: Path<Uuid>,
    headers: HeaderMap,
    body: ApiJson<Value>,
) -> Result<Response, ApiError> {
    team_rpc(state, auth, team_id, headers, body).await
}

async fn rpc(
    state: &AppState,
    auth: &AuthContext,
    kind: &str,
    resource_id: Uuid,
    body: Value,
    version: Version,
) -> Result<Response, ApiError> {
    // Every method answers with the task, so the caller needs the permission that reads
    // the run through the REST API.
    auth.require(if kind == "agent" {
        Permission::ExecutionsRead
    } else {
        Permission::HarnessesRead
    })?;
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let name = body.get("method").and_then(Value::as_str).unwrap_or("");
    let params = body.get("params").cloned().unwrap_or(Value::Null);
    let Some(method) = Method::named(version, name) else {
        return Ok(json_response(
            id.clone(),
            not_served(id, version, name),
            version,
        ));
    };
    match method {
        Method::Send => {
            let task_id = send(state, auth, kind, resource_id, &params).await?;
            let task = task(state, auth, kind, &task_id).await?;
            Ok(json_response(id, task.sent(version), version))
        }
        Method::Stream => {
            let task_id = send(state, auth, kind, resource_id, &params).await?;
            Ok(stream_task(
                state.clone(),
                auth.clone(),
                kind.to_string(),
                task_id,
                id,
                version,
            ))
        }
        Method::Get => {
            let task_id = endpoint_task_id(&params, kind, resource_id)?;
            let task = task(state, auth, kind, &task_id).await?;
            Ok(json_response(id, task.json(version), version))
        }
        Method::Cancel => {
            let task_id = endpoint_task_id(&params, kind, resource_id)?;
            cancel(state, auth, kind, &task_id).await?;
            let task = task(state, auth, kind, &task_id).await?;
            Ok(json_response(id, task.json(version), version))
        }
        Method::Subscribe => {
            let task_id = endpoint_task_id(&params, kind, resource_id)?;
            let task = task(state, auth, kind, &task_id).await?;
            // 1.0 has nothing to follow on a task that has ended; 0.3 answers its last state.
            if version == Version::V10 && task.state.is_terminal() {
                return Ok(json_response(
                    id.clone(),
                    rpc_error(id, -32004, "the task has ended; read it with GetTask"),
                    version,
                ));
            }
            Ok(stream_task(
                state.clone(),
                auth.clone(),
                kind.to_string(),
                task_id,
                id,
                version,
            ))
        }
    }
}

/// The answer to a method name that is not served in this version.
fn not_served(id: Value, version: Version, name: &str) -> Value {
    let (code, message) = match (version, name) {
        // A2A 1.0 names an error for an operation an agent knows but does not offer.
        (Version::V10, "ListTasks" | "GetExtendedAgentCard") => {
            (-32004, format!("{name} is not supported"))
        }
        (
            Version::V10,
            "CreateTaskPushNotificationConfig"
            | "GetTaskPushNotificationConfig"
            | "ListTaskPushNotificationConfigs"
            | "DeleteTaskPushNotificationConfig",
        ) => (-32003, "push notifications are not supported".to_string()),
        _ => (
            -32601,
            format!(
                "method not found: {name} is not an A2A {} method",
                version.header()
            ),
        ),
    };
    rpc_error(id, code, &message)
}

fn json_response(id: Value, result: Value, version: Version) -> Response {
    let body = if result.get("error").is_some() || result.get("jsonrpc").is_some() {
        result
    } else {
        rpc_ok(id, result)
    };
    versioned(Json(body).into_response(), version)
}

/// A task as server-sent events: the task as it is, then each change of its status and
/// the output of a completed run, until the run ends. Each event is a JSON-RPC response to
/// the request that opened the stream, in the shape of its version.
fn stream_task(
    state: AppState,
    auth: AuthContext,
    kind: String,
    task_id: String,
    id: Value,
    version: Version,
) -> Response {
    let stream = async_stream::stream! {
        let mut seen: Option<Task> = None;
        let mut status = None;
        let mut checked = tokio::time::Instant::now();
        loop {
            // The task's text comes with a new status, so only that is read each turn.
            // Now and then the whole lookup runs again: it ends the stream of somebody
            // who lost access.
            let now = run_status(&state, &auth, &task_id).await;
            if seen.is_some()
                && now.as_ref().is_ok_and(|now| Some(now) == status.as_ref())
                && checked.elapsed() < state.access_recheck
            {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            status = now.ok();
            checked = tokio::time::Instant::now();
            let read = match crate::access::require_sign_in(&state, &auth).await {
                Ok(()) => task(&state, &auth, &kind, &task_id).await,
                Err(error) => Err(error),
            };
            match read {
                Ok(task) => {
                    for result in task.events_after(seen.as_ref(), version) {
                        yield Ok::<_, std::convert::Infallible>(
                            Event::default().data(rpc_ok(id.clone(), result).to_string())
                        );
                    }
                    if task.state.is_terminal() {
                        break;
                    }
                    seen = Some(task);
                }
                Err(error) => {
                    // The task is gone for this caller, or it cannot be read right now.
                    let code = if error.status == StatusCode::NOT_FOUND { -32001 } else { -32603 };
                    yield Ok::<_, std::convert::Infallible>(
                        Event::default().data(rpc_error(id.clone(), code, &error.message).to_string())
                    );
                    break;
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response();
    response
        .headers_mut()
        .insert("a2a-version", HeaderValue::from_static(version.header()));
    response
}

/// A protocol version this server speaks. Each has its own method names and JSON shapes,
/// taken from the A2A specification 0.3.0 and 1.0.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Version {
    V03,
    V10,
}

impl Version {
    /// The value of the `a2a-version` response header.
    fn header(self) -> &'static str {
        match self {
            Self::V03 => "0.3.0",
            Self::V10 => "1.0.0",
        }
    }
}

/// What a JSON-RPC method asks for.
enum Method {
    Send,
    Stream,
    Get,
    Cancel,
    Subscribe,
}

impl Method {
    /// The operation `name` stands for in `version`. A name of the other version is not
    /// a method here: a request is read and answered in the version it names.
    fn named(version: Version, name: &str) -> Option<Self> {
        Some(match (version, name) {
            (Version::V03, "message/send" | "tasks/send") | (Version::V10, "SendMessage") => {
                Self::Send
            }
            (Version::V03, "message/stream") | (Version::V10, "SendStreamingMessage") => {
                Self::Stream
            }
            (Version::V03, "tasks/get") | (Version::V10, "GetTask") => Self::Get,
            (Version::V03, "tasks/cancel") | (Version::V10, "CancelTask") => Self::Cancel,
            (Version::V03, "tasks/resubscribe") | (Version::V10, "SubscribeToTask") => {
                Self::Subscribe
            }
            _ => return None,
        })
    }
}

/// The version a request names. None is 0.3, as A2A 1.0 requires of a server.
fn negotiated_version(headers: &HeaderMap) -> Result<Version, ApiError> {
    let Some(raw) = headers
        .get("a2a-version")
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(Version::V03);
    };
    let version = match raw.trim() {
        "0.3" | "0.3.0" | "" => Version::V03,
        "1.0" | "1.0.0" => Version::V10,
        other => {
            return Err(ApiError::bad_request(format!(
                "unsupported A2A-Version '{other}'; supported: 0.3.0, 1.0.0"
            )))
        }
    };
    Ok(version)
}

fn versioned(mut response: Response, version: Version) -> Response {
    response
        .headers_mut()
        .insert("a2a-version", HeaderValue::from_static(version.header()));
    response
}

async fn send(
    state: &AppState,
    auth: &AuthContext,
    kind: &str,
    resource_id: Uuid,
    params: &Value,
) -> Result<String, ApiError> {
    let message = params
        .get("message")
        .cloned()
        .unwrap_or_else(|| params.clone());
    let message_id = message
        .get("messageId")
        .or_else(|| message.get("message_id"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| Uuid::now_v7().to_string());
    let named_context = message
        .get("contextId")
        .or_else(|| message.get("context_id"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty());
    let context_id = named_context.map_or_else(|| Uuid::now_v7().to_string(), str::to_string);
    let text = message_text(&message);
    if text.trim().is_empty() {
        return Err(ApiError::bad_request("A2A message needs a text part"));
    }
    let payload = json!({
        "a2a": {
            "messageId": message_id,
            "contextId": context_id,
            "parts": message.get("parts").cloned().unwrap_or(Value::Null),
        }
    });
    let prefix = format!("a2a:{kind}:{resource_id}:");
    let longest = super::MAX_IDEMPOTENCY_KEY_BYTES - prefix.len();
    if message_id.len() > longest {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "messageId",
            format!("a message id is at most {longest} bytes"),
        )]));
    }
    let idempotency_key = format!("{prefix}{message_id}");
    // Only a context the client names can have an earlier run.
    let session_ref = match named_context {
        Some(context_id) if kind == "agent" => {
            state
                .store
                .find_a2a_context_session(auth.org_id, resource_id, context_id)
                .await?
        }
        _ => None,
    };
    if kind == "agent" {
        let (_, Json(execution)) = crate::handlers::executions::execute_agent(
            State(state.clone()),
            Extension(auth.clone()),
            Path(resource_id),
            HeaderMap::new(),
            ApiJson(CreateExecutionRequest {
                task: text,
                name: None,
                payload,
                idempotency_key: Some(idempotency_key),
                skills: Vec::new(),
                harness: None,
                harness_override: None,
                placement: None,
                session_ref,
                continues: None,
            }),
        )
        .await?;
        Ok(format!("agent:{resource_id}:{}", execution.id))
    } else {
        let (_, Json(detail)) = crate::handlers::teams::create_run(
            State(state.clone()),
            Extension(auth.clone()),
            Path(resource_id),
            HeaderMap::new(),
            ApiJson(CreateTeamRunRequest {
                task: text,
                payload,
                auto_approve: false,
                harness: None,
                harness_override: None,
                idempotency_key: Some(idempotency_key),
            }),
        )
        .await?;
        Ok(format!("team:{resource_id}:{}", detail.run.id))
    }
}

async fn cancel(
    state: &AppState,
    auth: &AuthContext,
    kind: &str,
    task_id: &str,
) -> Result<(), ApiError> {
    let (task_kind, resource_id, run_id) = parse_task_id(task_id)?;
    if task_kind != kind {
        return Err(ApiError::not_found("task"));
    }
    if task_kind == "agent" {
        let _ = published_agent(state, auth, resource_id).await?;
        let _ = agent_task_execution(state, auth, resource_id, run_id).await?;
        let _ = crate::handlers::executions::cancel_execution(
            State(state.clone()),
            Extension(auth.clone()),
            Path(run_id),
        )
        .await?;
    } else {
        let _ = published_team(state, auth, resource_id).await?;
        let _ = team_task_run(state, auth, resource_id, run_id).await?;
        let _ = crate::handlers::teams::cancel_run(
            State(state.clone()),
            Extension(auth.clone()),
            Path(run_id),
        )
        .await?;
    }
    Ok(())
}

/// Only the status of the run a task id names, in the caller's organization.
async fn run_status(
    state: &AppState,
    auth: &AuthContext,
    task_id: &str,
) -> Result<String, ApiError> {
    let (kind, _, run_id) = parse_task_id(task_id)?;
    Ok(if kind == "agent" {
        let status = state
            .store
            .execution_status(Some(auth.org_id), run_id)
            .await?;
        format!("{status:?}")
    } else {
        state.store.team_run_status(auth.org_id, run_id).await?
    })
}

async fn task(
    state: &AppState,
    auth: &AuthContext,
    kind: &str,
    task_id: &str,
) -> Result<Task, ApiError> {
    let (task_kind, resource_id, run_id) = parse_task_id(task_id)?;
    if task_kind != kind {
        return Err(ApiError::not_found("task"));
    }
    if task_kind == "agent" {
        let _ = published_agent(state, auth, resource_id).await?;
        let execution = agent_task_execution(state, auth, resource_id, run_id).await?;
        Ok(execution_task(&execution, task_id))
    } else {
        let _ = published_team(state, auth, resource_id).await?;
        let run = team_task_run(state, auth, resource_id, run_id).await?;
        Ok(team_task(&run, task_id))
    }
}

/// The execution an agent task id names, if it is a run of that agent. Any other run,
/// whether it exists or not, is not found: the caller may not be allowed to see it.
async fn agent_task_execution(
    state: &AppState,
    auth: &AuthContext,
    agent_id: Uuid,
    run_id: Uuid,
) -> Result<ExecutionRecord, ApiError> {
    match state.store.get_execution(auth.org_id, run_id).await {
        Ok(execution) if execution.agent_id == agent_id => Ok(execution),
        Ok(_) | Err(orbit_store::StoreError::NotFound(_)) => Err(ApiError::not_found("task")),
        Err(error) => Err(error.into()),
    }
}

/// The run a team task id names, if it is a run of that team.
async fn team_task_run(
    state: &AppState,
    auth: &AuthContext,
    team_id: Uuid,
    run_id: Uuid,
) -> Result<TeamRun, ApiError> {
    match state.store.get_team_run(auth.org_id, run_id).await {
        Ok(run) if run.team_id == team_id => Ok(run),
        Ok(_) | Err(orbit_store::StoreError::NotFound(_)) => Err(ApiError::not_found("task")),
        Err(error) => Err(error.into()),
    }
}

async fn published_agent(
    state: &AppState,
    auth: &AuthContext,
    agent_id: Uuid,
) -> Result<Agent, ApiError> {
    let agent = state.store.get_agent(auth.org_id, agent_id).await?;
    if !agent.a2a_enabled {
        return Err(ApiError::not_found("agent"));
    }
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_view(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    Ok(agent)
}

async fn published_team(
    state: &AppState,
    auth: &AuthContext,
    team_id: Uuid,
) -> Result<AgentTeam, ApiError> {
    let team = state.store.get_agent_team(auth.org_id, team_id).await?;
    if !team.a2a_enabled {
        return Err(ApiError::not_found("agent team"));
    }
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_view(
        "agent team",
        team.owner_user_id,
        team.owner_team_id,
        &team.visibility,
    )?;
    Ok(team)
}

fn card(
    state: &AppState,
    kind: &str,
    id: Uuid,
    name: &str,
    description: &str,
    version: Version,
) -> Value {
    let url = agent_card_url(state, kind, id).replace("/.well-known/agent-card.json", "/invoke");
    let interface = |protocol: &str| json!({ "url": url, "protocolBinding": "JSONRPC", "protocolVersion": protocol });
    // Both versions answer at one address. A 1.0 client takes the first entry it can
    // use, so the version asked for comes first. A 0.3 client reads `url` instead.
    let interfaces = match version {
        Version::V03 => [interface("0.3"), interface("1.0")],
        Version::V10 => [interface("1.0"), interface("0.3")],
    };
    let mut card = json!({
        "name": name,
        "description": description,
        "version": env!("CARGO_PKG_VERSION"),
        "supportedInterfaces": interfaces,
        "capabilities": {
            "streaming": true,
            "pushNotifications": false
        },
        "defaultInputModes": ["text/plain", "application/json"],
        "defaultOutputModes": ["text/plain", "application/json"],
        "skills": []
    });
    match version {
        Version::V03 => {
            card["url"] = json!(url);
            card["protocolVersion"] = json!(version.header());
            card["preferredTransport"] = json!("JSONRPC");
            card["capabilities"]["stateTransitionHistory"] = json!(false);
            card["securitySchemes"] = json!({ "bearer": { "type": "http", "scheme": "bearer" } });
            card["security"] = json!([{ "bearer": [] }]);
        }
        Version::V10 => {
            card["securitySchemes"] =
                json!({ "bearer": { "httpAuthSecurityScheme": { "scheme": "bearer" } } });
            card["securityRequirements"] = json!([{ "schemes": { "bearer": { "list": [] } } }]);
        }
    }
    card
}

fn agent_card_url(state: &AppState, kind: &str, id: Uuid) -> String {
    format!(
        "{}/a2a/{kind}/{id}/.well-known/agent-card.json",
        state.public_base_url.trim_end_matches('/')
    )
}

fn task_id_param(params: &Value) -> Result<String, ApiError> {
    params
        .get("id")
        .or_else(|| params.get("taskId"))
        .or_else(|| params.get("task_id"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| ApiError::bad_request("task id is required"))
}

/// The task id in `params`, if it names a run of this endpoint's agent or team. A task
/// of another resource is not found here, even one the caller may read through its own
/// endpoint: an endpoint answers only for runs of its resource.
fn endpoint_task_id(params: &Value, kind: &str, resource_id: Uuid) -> Result<String, ApiError> {
    let task_id = task_id_param(params)?;
    let (task_kind, task_resource, _) = parse_task_id(&task_id)?;
    if task_kind != kind || task_resource != resource_id {
        return Err(ApiError::not_found("task"));
    }
    Ok(task_id)
}

fn parse_task_id(value: &str) -> Result<(&str, Uuid, Uuid), ApiError> {
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() != 3 || (parts[0] != "agent" && parts[0] != "team") {
        return Err(ApiError::bad_request(
            "task id must be agent:<resource-id>:<task-id> or team:<resource-id>:<task-id>",
        ));
    }
    let resource_id = Uuid::parse_str(parts[1])
        .map_err(|_| ApiError::bad_request("task resource id is invalid"))?;
    let run_id =
        Uuid::parse_str(parts[2]).map_err(|_| ApiError::bad_request("task id is invalid"))?;
    Ok((parts[0], resource_id, run_id))
}

fn message_text(message: &Value) -> String {
    message
        .get("parts")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| {
                    part.get("text")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| {
                            part.get("data")
                                .filter(|value| !value.is_null())
                                .map(Value::to_string)
                        })
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Where a run stands, in A2A's terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskState {
    Submitted,
    Working,
    InputRequired,
    Completed,
    Failed,
    Canceled,
    Rejected,
    Unknown,
}

impl TaskState {
    fn name(self, version: Version) -> &'static str {
        match (version, self) {
            (Version::V03, Self::Submitted) => "submitted",
            (Version::V03, Self::Working) => "working",
            (Version::V03, Self::InputRequired) => "input-required",
            (Version::V03, Self::Completed) => "completed",
            (Version::V03, Self::Failed) => "failed",
            (Version::V03, Self::Canceled) => "canceled",
            (Version::V03, Self::Rejected) => "rejected",
            (Version::V03, Self::Unknown) => "unknown",
            (Version::V10, Self::Submitted) => "TASK_STATE_SUBMITTED",
            (Version::V10, Self::Working) => "TASK_STATE_WORKING",
            (Version::V10, Self::InputRequired) => "TASK_STATE_INPUT_REQUIRED",
            (Version::V10, Self::Completed) => "TASK_STATE_COMPLETED",
            (Version::V10, Self::Failed) => "TASK_STATE_FAILED",
            (Version::V10, Self::Canceled) => "TASK_STATE_CANCELED",
            (Version::V10, Self::Rejected) => "TASK_STATE_REJECTED",
            // 1.0 has no "unknown".
            (Version::V10, Self::Unknown) => "TASK_STATE_UNSPECIFIED",
        }
    }

    /// No further change follows; a stream ends here.
    fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Canceled | Self::Rejected
        )
    }
}

/// A run as an A2A task, before a version gives it a shape.
struct Task {
    id: String,
    context_id: String,
    state: TaskState,
    /// The run's output, or its error. Empty while there is neither.
    text: String,
}

impl Task {
    fn new(
        task_id: &str,
        context_id: Option<&str>,
        state: TaskState,
        output: Option<&Value>,
        error: Option<&str>,
    ) -> Self {
        let text = output
            .and_then(|value| {
                value
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| value.as_str())
            })
            .or(error)
            .unwrap_or("");
        Self {
            id: task_id.to_string(),
            context_id: context_id.unwrap_or("").to_string(),
            state,
            text: text.to_string(),
        }
    }

    /// The run this task is, the last part of its id. A run has one result, so it names
    /// that too.
    fn run_id(&self) -> &str {
        self.id.rsplit(':').next().unwrap_or(&self.id)
    }

    fn text_part(&self, version: Version) -> Value {
        match version {
            Version::V03 => json!({ "kind": "text", "text": self.text }),
            Version::V10 => json!({ "text": self.text }),
        }
    }

    fn status(&self, version: Version) -> Value {
        let mut status = json!({ "state": self.state.name(version) });
        if !self.text.is_empty() {
            // The same at every read, so a client that keeps messages by id keeps one.
            let message_id = format!("{}-{}", self.run_id(), self.state.name(Version::V03));
            status["message"] = match version {
                Version::V03 => json!({
                    "kind": "message",
                    "role": "agent",
                    "messageId": message_id,
                    "parts": [self.text_part(version)]
                }),
                Version::V10 => json!({
                    "role": "ROLE_AGENT",
                    "messageId": message_id,
                    "parts": [self.text_part(version)]
                }),
            };
        }
        status
    }

    /// The output of a completed run.
    fn artifact(&self, version: Version) -> Option<Value> {
        (self.state == TaskState::Completed && !self.text.is_empty()).then(|| {
            json!({
                "artifactId": self.run_id(),
                "name": "result",
                "parts": [self.text_part(version)]
            })
        })
    }

    fn json(&self, version: Version) -> Value {
        let mut task = json!({
            "id": self.id,
            "contextId": self.context_id,
            "status": self.status(version),
            "artifacts": self.artifact(version).into_iter().collect::<Vec<_>>(),
            "history": [],
            "metadata": { "source": "orbit" }
        });
        if version == Version::V03 {
            task["kind"] = json!("task");
        }
        task
    }

    /// The answer to a sent message, and the first event of a stream: 0.3 answers the
    /// task itself, 1.0 names what it holds.
    fn sent(&self, version: Version) -> Value {
        match version {
            Version::V03 => self.json(version),
            Version::V10 => json!({ "task": self.json(version) }),
        }
    }

    /// What a stream says after it last showed `seen`: the task itself at first, then
    /// nothing until the status changes, then the output of a completed run and the new
    /// status. A client is given the task once and updates after it, as both versions ask.
    fn events_after(&self, seen: Option<&Task>, version: Version) -> Vec<Value> {
        let Some(seen) = seen else {
            return vec![self.sent(version)];
        };
        if seen.state == self.state && seen.text == self.text {
            return Vec::new();
        }
        let mut events = Vec::new();
        if let Some(artifact) = self.artifact(version) {
            events.push(self.update(
                version,
                "artifact-update",
                "artifactUpdate",
                json!({ "artifact": artifact, "lastChunk": true }),
            ));
        }
        let mut status = json!({ "status": self.status(version) });
        if version == Version::V03 {
            // 0.3 marks the last event of a stream; 1.0 ends it on a terminal state.
            status["final"] = json!(self.state.is_terminal());
        }
        events.push(self.update(version, "status-update", "statusUpdate", status));
        events
    }

    /// An update event about this task: 0.3 tells its type in `kind`, 1.0 in the name
    /// of the member that holds it.
    fn update(&self, version: Version, kind: &str, member: &str, mut event: Value) -> Value {
        event["taskId"] = json!(self.id);
        event["contextId"] = json!(self.context_id);
        match version {
            Version::V03 => {
                event["kind"] = json!(kind);
                event
            }
            Version::V10 => json!({ member: event }),
        }
    }
}

fn execution_task(execution: &ExecutionRecord, task_id: &str) -> Task {
    let state = match execution.status.as_str() {
        "queued" | "dispatched" => TaskState::Submitted,
        "running" => TaskState::Working,
        "awaiting_approval" => TaskState::InputRequired,
        "succeeded" => TaskState::Completed,
        "failed" | "timed_out" => TaskState::Failed,
        "cancelled" => TaskState::Canceled,
        "rejected" => TaskState::Rejected,
        _ => TaskState::Unknown,
    };
    Task::new(
        task_id,
        execution
            .input
            .pointer("/payload/a2a/contextId")
            .and_then(Value::as_str),
        state,
        execution.output.as_ref(),
        execution.error.as_ref().and_then(error_text).as_deref(),
    )
}

fn team_task(run: &TeamRun, task_id: &str) -> Task {
    let state = match run.status.as_str() {
        "queued" => TaskState::Submitted,
        "running" => TaskState::Working,
        "succeeded" => TaskState::Completed,
        "failed" => TaskState::Failed,
        "cancelled" => TaskState::Canceled,
        _ => TaskState::Unknown,
    };
    Task::new(
        task_id,
        run.input
            .pointer("/payload/a2a/contextId")
            .and_then(Value::as_str),
        state,
        run.output.as_ref(),
        run.error.as_deref(),
    )
}

fn error_text(value: &Value) -> Option<String> {
    value
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| value.as_str())
        .map(str::to_string)
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}
