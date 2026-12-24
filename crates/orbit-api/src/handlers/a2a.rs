//! Inbound A2A facade (#424).
//!
//! A2A requests are ordinary ORBIT calls: bearer auth resolves the caller, the published
//! agent/team is access-checked, and execution/team-run creation goes through the same
//! handlers as the UI. Task ids carry their resource kind, so polling and cancellation
//! cannot cross into another resource.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use serde::Deserialize;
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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aPublishRequest {
    pub enabled: bool,
}

#[utoipa::path(post, path = "/api/v1/agents/{agent_id}/a2a", tag = "a2a", responses((status = 200)))]
pub async fn publish_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    ApiJson(body): ApiJson<A2aPublishRequest>,
) -> Result<Json<Value>, ApiError> {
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
    Ok(Json(json!({
        "enabled": agent.a2a_enabled,
        "cardUrl": agent_card_url(&state, "agents", agent.id),
    })))
}

#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/a2a", tag = "a2a", responses((status = 200)))]
pub async fn publish_team(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
    ApiJson(body): ApiJson<A2aPublishRequest>,
) -> Result<Json<Value>, ApiError> {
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
    Ok(Json(json!({
        "enabled": team.a2a_enabled,
        "cardUrl": agent_card_url(&state, "teams", team.id),
    })))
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
    version: &'static str,
) -> Result<Response, ApiError> {
    // Every method answers with the task, so the caller needs the permission that reads
    // the run through the REST API.
    auth.require(if kind == "agent" {
        Permission::ExecutionsRead
    } else {
        Permission::HarnessesRead
    })?;
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    let params = body.get("params").cloned().unwrap_or(Value::Null);
    match method {
        "message/send" | "tasks/send" => {
            let task_id = send(state, auth, kind, resource_id, &params).await?;
            Ok(json_response(
                id,
                task(state, auth, kind, &task_id).await?,
                version,
            ))
        }
        "message/stream" => {
            let task_id = send(state, auth, kind, resource_id, &params).await?;
            Ok(stream_task(
                state.clone(),
                auth.clone(),
                kind.to_string(),
                task_id,
                version,
            ))
        }
        "tasks/get" => {
            let task_id = endpoint_task_id(&params, kind, resource_id)?;
            Ok(json_response(
                id,
                task(state, auth, kind, &task_id).await?,
                version,
            ))
        }
        "tasks/cancel" => {
            let task_id = endpoint_task_id(&params, kind, resource_id)?;
            cancel(state, auth, kind, &task_id).await?;
            Ok(json_response(
                id,
                task(state, auth, kind, &task_id).await?,
                version,
            ))
        }
        "tasks/resubscribe" => {
            let task_id = endpoint_task_id(&params, kind, resource_id)?;
            let _ = task(state, auth, kind, &task_id).await?;
            Ok(stream_task(
                state.clone(),
                auth.clone(),
                kind.to_string(),
                task_id,
                version,
            ))
        }
        other => Ok(json_response(
            id.clone(),
            rpc_error(id, -32601, &format!("method not found: {other}")),
            version,
        )),
    }
}

fn json_response(id: Value, result: Value, version: &'static str) -> Response {
    let body = if result.get("error").is_some() || result.get("jsonrpc").is_some() {
        result
    } else {
        rpc_ok(id, result)
    };
    versioned(Json(body).into_response(), version)
}

fn stream_task(
    state: AppState,
    auth: AuthContext,
    kind: String,
    task_id: String,
    version: &'static str,
) -> Response {
    let stream = async_stream::stream! {
        loop {
            match task(&state, &auth, &kind, &task_id).await {
                Ok(value) => {
                    let terminal = matches!(
                        value.pointer("/status/state").and_then(Value::as_str),
                        Some("completed" | "failed" | "canceled" | "rejected")
                    );
                    yield Ok::<_, std::convert::Infallible>(
                        Event::default().event("task").data(value.to_string())
                    );
                    if terminal {
                        break;
                    }
                }
                Err(error) => {
                    yield Ok::<_, std::convert::Infallible>(
                        Event::default().event("error").data(
                            json!({ "error": { "code": error.code, "message": error.message } })
                                .to_string()
                        )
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
        .insert("a2a-version", HeaderValue::from_static(version));
    response
}

fn negotiated_version(headers: &HeaderMap) -> Result<&'static str, ApiError> {
    let Some(raw) = headers
        .get("a2a-version")
        .and_then(|value| value.to_str().ok())
    else {
        return Ok("0.3.0");
    };
    let version = match raw.trim() {
        "0.3" | "0.3.0" => "0.3.0",
        "1.0" | "1.0.0" => "1.0.0",
        "" => "0.3.0",
        other => {
            return Err(ApiError::bad_request(format!(
                "unsupported A2A-Version '{other}'; supported: 0.3.0, 1.0.0"
            )))
        }
    };
    Ok(version)
}

fn versioned(mut response: Response, version: &'static str) -> Response {
    response
        .headers_mut()
        .insert("a2a-version", HeaderValue::from_static(version));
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

async fn task(
    state: &AppState,
    auth: &AuthContext,
    kind: &str,
    task_id: &str,
) -> Result<Value, ApiError> {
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
    version: &str,
) -> Value {
    json!({
        "name": name,
        "description": description,
        "url": agent_card_url(state, kind, id).replace("/.well-known/agent-card.json", "/invoke"),
        "version": env!("CARGO_PKG_VERSION"),
        "protocolVersion": version,
        "preferredTransport": "JSONRPC",
        "capabilities": {
            "streaming": false,
            "pushNotifications": false,
            "stateTransitionHistory": false
        },
        "defaultInputModes": ["text/plain", "application/json"],
        "defaultOutputModes": ["text/plain", "application/json"],
        "securitySchemes": {
            "bearer": { "type": "http", "scheme": "bearer" }
        },
        "security": [{ "bearer": [] }],
        "skills": []
    })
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

fn execution_task(execution: &ExecutionRecord, task_id: &str) -> Value {
    let state = match execution.status.as_str() {
        "queued" | "dispatched" => "submitted",
        "running" => "working",
        "awaiting_approval" => "input-required",
        "succeeded" => "completed",
        "failed" | "timed_out" => "failed",
        "cancelled" => "canceled",
        "rejected" => "rejected",
        _ => "unknown",
    };
    task_json(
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

fn team_task(run: &TeamRun, task_id: &str) -> Value {
    let state = match run.status.as_str() {
        "queued" => "submitted",
        "running" => "working",
        "succeeded" => "completed",
        "failed" => "failed",
        "cancelled" => "canceled",
        _ => "unknown",
    };
    task_json(
        task_id,
        run.input
            .pointer("/payload/a2a/contextId")
            .and_then(Value::as_str),
        state,
        run.output.as_ref(),
        run.error.as_deref(),
    )
}

fn task_json(
    task_id: &str,
    context_id: Option<&str>,
    state: &str,
    output: Option<&Value>,
    error: Option<&str>,
) -> Value {
    let text = output
        .and_then(|value| {
            value
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| value.as_str())
        })
        .or(error)
        .unwrap_or("");
    let mut task = json!({
        "kind": "task",
        "id": task_id,
        "contextId": context_id.unwrap_or(""),
        "status": { "state": state },
        "artifacts": [],
        "history": [],
        "metadata": { "source": "orbit" }
    });
    if !text.is_empty() {
        task["status"]["message"] = json!({
            "kind": "message",
            "role": "agent",
            "messageId": Uuid::now_v7(),
            "parts": [{ "kind": "text", "text": text }]
        });
        if state == "completed" {
            task["artifacts"] = json!([{
                "artifactId": Uuid::now_v7(),
                "name": "result",
                "parts": [{ "kind": "text", "text": text }]
            }]);
        }
    }
    task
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
