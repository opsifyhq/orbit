use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Extension;
use axum::Json;
use futures::Stream;
use uuid::Uuid;

use orbit_contracts::{subjects, OrbitEvent};
use orbit_domain::{ExecutionStatus, TriggerSource};
use orbit_security::{AuthContext, Permission};
use orbit_store::executions::EventFilter;
use orbit_store::ExecutionRecord;

use crate::access::AccessScope;
use crate::audit;
use crate::dto::{
    CreateExecutionRequest, EventListQuery, EventStreamQuery, ExecutionEventPage,
    ExecutionListQuery, ExecutionPage, ExecutionView,
};
use crate::error::ApiError;
use crate::handlers::{limit, parse_spec};
use crate::state::AppState;

/// An execution with the agent that ran and the caller's access. Not yet a permission.
async fn load_execution(
    state: &AppState,
    auth: &AuthContext,
    execution_id: Uuid,
) -> Result<(ExecutionRecord, orbit_store::Agent, AccessScope), ApiError> {
    let execution = state.store.get_execution(auth.org_id, execution_id).await?;
    let agent = state
        .store
        .get_agent(auth.org_id, execution.agent_id)
        .await?;
    let access = AccessScope::load(state, auth).await?;
    Ok((execution, agent, access))
}

fn check_execution_view(access: &AccessScope, agent: &orbit_store::Agent) -> Result<(), ApiError> {
    access.require_view(
        "execution",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )
}

/// Controlling an execution (cancel) needs use rights on its agent, not just view.
fn check_execution_use(access: &AccessScope, agent: &orbit_store::Agent) -> Result<(), ApiError> {
    access.require_use(
        "execution",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )
}

pub(super) async fn require_execution_view(
    state: &AppState,
    auth: &AuthContext,
    execution_id: Uuid,
) -> Result<ExecutionRecord, ApiError> {
    let (execution, agent, access) = load_execution(state, auth, execution_id).await?;
    check_execution_view(&access, &agent)?;
    Ok(execution)
}

pub(super) async fn require_execution_use(
    state: &AppState,
    auth: &AuthContext,
    execution_id: Uuid,
) -> Result<ExecutionRecord, ApiError> {
    let (execution, agent, access) = load_execution(state, auth, execution_id).await?;
    check_execution_use(&access, &agent)?;
    Ok(execution)
}

const EVENT_KINDS: &[&str] = &["status", "log", "tool_call", "output", "error", "metric"];

fn bounded_event_term(value: Option<&str>, field: &str) -> Result<Option<String>, ApiError> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > 200 {
        return Err(ApiError::bad_request(format!(
            "{field} must be <= 200 characters"
        )));
    }
    Ok(Some(value.to_string()))
}

/// Query parameters are validated here so bad filters fail loudly instead of
/// quietly returning an empty timeline. The store applies them before `limit`.
fn event_filter(query: &EventListQuery) -> Result<EventFilter, ApiError> {
    let mut kinds = Vec::new();
    if let Some(raw) = &query.kind {
        for kind in raw
            .split(',')
            .map(str::trim)
            .filter(|kind| !kind.is_empty())
        {
            if !EVENT_KINDS.contains(&kind) {
                return Err(ApiError::bad_request(format!(
                    "unknown event kind '{kind}'"
                )));
            }
            let kind = kind.to_string();
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    Ok(EventFilter {
        kinds,
        tool: bounded_event_term(query.tool.as_deref(), "tool")?,
        q: bounded_event_term(query.q.as_deref(), "q")?,
    })
}

/// One status, or several separated by commas ("failed,timed_out"): the groups people
/// think in (in flight, failed) span more than one status. An unknown status is a 400;
/// an empty filter is none.
fn status_filter(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(raw) => {
            let mut statuses = Vec::new();
            for part in raw
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
            {
                let parsed = ExecutionStatus::parse(part)
                    .ok_or_else(|| ApiError::bad_request(format!("unknown status '{part}'")))?;
                statuses.push(parsed.as_str());
            }
            Ok((!statuses.is_empty()).then(|| statuses.join(",")))
        }
    }
}

/// The `provenance` of a run that a person starts. Only the platform writes it: a worker
/// tells from it which runs belong to a live instance.
fn started_by(auth: &AuthContext) -> serde_json::Value {
    serde_json::json!({
        "source": format!("user:{}", auth.email),
        "trusted": true,
        "subject": null,
        "receivedAt": chrono::Utc::now(),
    })
}

/// A run names who started it only to someone who may see the organization's people: a
/// custom role can read runs without that. The input of a run started by hand names them too.
pub(super) fn hide_starter(auth: &AuthContext, runs: &mut [ExecutionRecord]) {
    if !auth.can(Permission::MembersRead) {
        for run in runs {
            run.requested_by_email = None;
            if let Some(source) = run.input.pointer_mut("/provenance/source") {
                if source
                    .as_str()
                    .is_some_and(|source| source.starts_with("user:"))
                {
                    *source = "user".into();
                }
            }
        }
    }
}

#[utoipa::path(get, path = "/api/v1/executions", tag = "executions", params(ExecutionListQuery), responses((status = 200, body = ExecutionPage)))]
pub async fn list_executions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<ExecutionListQuery>,
) -> Result<Json<ExecutionPage>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    let status = status_filter(query.status.as_deref())?;
    let q = bounded_event_term(query.q.as_deref(), "q")?;
    let access = AccessScope::load(&state, &auth).await?;
    let store_access = access.store_access();
    let (mut items, next_cursor, total) = state
        .store
        .list_executions_matching(
            auth.org_id,
            limit(query.limit)?,
            query.cursor.as_deref(),
            &orbit_store::executions::ExecutionFilter {
                status: status.as_deref(),
                agent_id: query.agent_id,
                archived: query.archived,
                q: q.as_deref(),
                since: query.since,
                until: query.until,
                waiting: query.waiting,
            },
            Some(&store_access),
        )
        .await?;
    hide_starter(&auth, &mut items);
    Ok(Json(ExecutionPage {
        items,
        next_cursor,
        total,
    }))
}

#[utoipa::path(get,path="/api/v1/executions/{execution_id}/manifests",tag="executions",responses((status=200,body=Vec<orbit_store::executions::RecordedDispatch>)))]
pub async fn manifests(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<Vec<orbit_store::executions::RecordedDispatch>>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    require_execution_view(&state, &auth, execution_id).await?;
    Ok(Json(
        state.store.dispatches(auth.org_id, execution_id).await?,
    ))
}

#[utoipa::path(get, path = "/api/v1/executions/{execution_id}", tag = "executions", responses((status = 200, body = ExecutionView)))]
pub async fn get_execution(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<ExecutionView>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    let (mut execution, agent, access) = load_execution(&state, &auth, execution_id).await?;
    check_execution_view(&access, &agent)?;
    hide_starter(&auth, std::slice::from_mut(&mut execution));
    Ok(Json(ExecutionView {
        execution,
        can_use: check_execution_use(&access, &agent).is_ok(),
    }))
}

#[utoipa::path(get, path = "/api/v1/executions/{execution_id}/events", tag = "executions", params(EventListQuery), responses((status = 200, body = ExecutionEventPage)))]
pub async fn list_execution_events(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(execution_id): Path<Uuid>,
    Query(query): Query<EventListQuery>,
) -> Result<Json<ExecutionEventPage>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    require_execution_view(&state, &auth, execution_id).await?;
    let items = state
        .store
        .list_execution_events_filtered(
            auth.org_id,
            execution_id,
            query.after_seq.unwrap_or(0),
            super::limit_i64(query.limit.map(i64::from), 200)?,
            &event_filter(&query)?,
        )
        .await?;
    Ok(Json(ExecutionEventPage { items }))
}

#[utoipa::path(get, path = "/api/v1/agents/{agent_id}/executions", tag = "executions", params(ExecutionListQuery), responses((status = 200, body = ExecutionPage)))]
pub async fn list_agent_executions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    Query(query): Query<ExecutionListQuery>,
) -> Result<Json<ExecutionPage>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    let status = status_filter(query.status.as_deref())?;
    let q = bounded_event_term(query.q.as_deref(), "q")?;
    super::load_visible_agent(&state, &auth, agent_id).await?;
    let (mut items, next_cursor, total) = state
        .store
        .list_executions_matching(
            auth.org_id,
            limit(query.limit)?,
            query.cursor.as_deref(),
            &orbit_store::executions::ExecutionFilter {
                status: status.as_deref(),
                agent_id: Some(agent_id),
                archived: query.archived,
                q: q.as_deref(),
                since: query.since,
                until: query.until,
                waiting: query.waiting,
            },
            None,
        )
        .await?;
    hide_starter(&auth, &mut items);
    Ok(Json(ExecutionPage {
        items,
        next_cursor,
        total,
    }))
}

/// Manually start an execution. Returns 202 with the queued execution.
#[utoipa::path(post, path = "/api/v1/agents/{agent_id}/executions", tag = "executions",
    params(("Idempotency-Key" = Option<String>, Header, description = "Client-generated key for this execution, at most 200 bytes (a longer key is a 422). Takes precedence over the `idempotencyKey` body field. A repeated key replays the execution created by the first request; reusing it for a different agent is a 409. Keys starting with `team:`, `trigger:`, `runtime:`, `rerun:` or `work:` are reserved and return 422.")),
    request_body = CreateExecutionRequest,
    responses((status = 202, body = ExecutionRecord, description = "The execution was queued, or an execution with this idempotency key already exists and is replayed"), (status = 429, description = "Concurrency or rate limit reached"))
)]
pub async fn execute_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    headers: HeaderMap,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateExecutionRequest>,
) -> Result<(StatusCode, Json<ExecutionRecord>), ApiError> {
    auth.require(Permission::ExecutionsCreate)?;

    let agent = state.store.get_agent(auth.org_id, agent_id).await?;
    let access = AccessScope::load(&state, &auth).await?;
    access.require_use(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    // Only after the access check: someone who cannot see the agent learns nothing
    // about it, archived or not.
    if agent.status == "archived" {
        return Err(ApiError::bad_request("archived agents cannot be executed"));
    }
    let version = state.store.get_current_version(auth.org_id, &agent).await?;
    let spec = parse_spec(&version)?;
    let task = if body.task.trim().is_empty() {
        spec.run_defaults
            .task
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("")
            .to_string()
    } else {
        body.task.trim().to_string()
    };
    if task.is_empty() {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new("task", "task must not be empty"),
        ]));
    }
    // The harness receives the task through argv. Leave headroom below its 100 KiB
    // prompt limit for headings and injected memory/connector context, and reject the
    // request here instead of accepting a run that cannot be delivered.
    if task.len() > 96 * 1024 {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new(
                "task",
                "task must be <= 98304 bytes (96 KiB) so it fits the harness prompt limit",
            ),
        ]));
    }
    let mut skills = body.skills.clone();
    skills.sort();
    skills.dedup();
    crate::preflight::require_skills_use(&state, auth.org_id, &access, &skills, "skills", false)
        .await?;

    // Harness resolution: explicit request -> legacy agent version -> org default.
    let requested_harness = body.harness.as_deref().or(body.harness_override.as_deref());
    let harness_kind = state
        .resolve_harness(requested_harness, &spec)
        .await?
        .ok_or_else(|| {
            ApiError::validation(vec![orbit_domain::ValidationIssue::new(
                "harness",
                "agent has no legacy harness and no default harness is configured",
            )])
        })?;
    // Shared preflight (#140): agent + connection/provider use and harness availability.
    // The per-hour quota is checked below, after the idempotent replay.
    let preflight = crate::preflight::Preflight {
        state: &state,
        org_id: auth.org_id,
        access: &access,
        agent: &agent,
        spec: &spec,
        harness: harness_kind,
        extra_connection_ids: &[],
    };
    preflight.authorize_access().await?;
    preflight.check_harness().await?;
    // Placement: the run's own choice, else the agent's, else any matching worker.
    let placement = match body.placement.as_deref().map(str::trim) {
        None | Some("") => spec
            .harness
            .as_ref()
            .map(|harness| harness.placement)
            .unwrap_or_default(),
        Some(value) => orbit_domain::PlacementTarget::parse(value).ok_or_else(|| {
            ApiError::validation(vec![orbit_domain::ValidationIssue::new(
                "placement",
                "unknown placement; expected auto, local, docker or kubernetes",
            )])
        })?,
    };
    let placement = placement.as_str();

    let idempotency_key = super::idempotency_key(&headers, body.idempotency_key.clone())?;

    // Keys the platform generates for its own executions share the per-organization
    // namespace. A caller must not be able to claim one, which would both replay another
    // agent's execution and make the platform's own insert look like a replay (#322).
    refuse_reserved_idempotency_key(idempotency_key.as_deref())?;

    // Idempotent replay returns the existing execution before any quota/concurrency
    // checks so retried client requests never observe a spurious 429. It only replays an
    // execution of this agent: the caller's access was checked for this agent, not for
    // whichever execution happens to carry the key (#322).
    if let Some(key) = &idempotency_key {
        if let Some(mut existing) = state
            .store
            .get_execution_by_idempotency_key(auth.org_id, key)
            .await?
        {
            if existing.agent_id != agent_id {
                return Err(ApiError::conflict(
                    "this idempotency key was already used for another execution",
                ));
            }
            hide_starter(&auth, std::slice::from_mut(&mut existing));
            return Ok((StatusCode::ACCEPTED, Json(existing)));
        }
    }

    if let Some(earlier) = body.continues {
        let same_agent = match state.store.get_execution(auth.org_id, earlier).await {
            Ok(earlier) => earlier.agent_id == agent_id,
            Err(orbit_store::StoreError::NotFound(_)) => false,
            Err(error) => return Err(error.into()),
        };
        if !same_agent {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new(
                    "continues",
                    "this is not an earlier execution of this agent",
                ),
            ]));
        }
    }
    let mut input = serde_json::json!({
        "task": task,
        "name": body.name,
        "payload": body.payload,
        "provenance": started_by(&auth),
        "agentVersion": version.version,
    });
    if let Some(earlier) = body.continues {
        input["continues"] = serde_json::json!(earlier);
    }

    // maxConcurrentExecutions and the hourly quota are checked under the agent's lock
    // together with the insert, so parallel requests cannot all pass the count (#433).
    let mut execution = crate::preflight::create_execution_within_agent_limits(
        &state,
        orbit_store::executions::NewExecution {
            org_id: auth.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind,
            trigger_source: TriggerSource::Manual,
            placement,
            trigger_id: None,
            input,
            session_ref: body.session_ref.as_deref(),
            skills: &skills,
            timeout_seconds: spec.resources.timeout_seconds,
            requested_by: Some(auth.user_id),
            idempotency_key: idempotency_key.as_deref(),
            team_run_id: None,
            team_step_index: None,
        },
        &spec,
        crate::preflight::AgentLimits::ConcurrencyAndQuota,
    )
    .await?;

    // Publish only for newly created executions; a replayed idempotent request returns
    // the existing row and must not enqueue a second run.
    if execution.status == "queued" {
        let event = OrbitEvent::new(
            subjects::EXECUTION_REQUESTED,
            "orbit-api",
            serde_json::json!({
                "executionId": execution.id,
                "agentId": agent.id,
                "harness": harness_kind.as_str(),
            }),
        )
        .with_org(auth.org_id)
        .with_idempotency(format!("exec:{}", execution.id));
        if let Err(err) = state.bus.publish(event).await {
            tracing::warn!(error = %err, execution_id = %execution.id, "event publish failed; worker polling will pick up the execution");
        }
    }

    // Make the queued state observable even before a worker claims the execution.
    if let Err(err) = state
        .store
        .append_execution_event(
            auth.org_id,
            execution.id,
            "status",
            orbit_domain::LogLevel::Info,
            &format!(
                "execution queued; waiting for a {} worker (placement: {})",
                harness_kind, placement
            ),
            &serde_json::json!({
                "harness": harness_kind.as_str(),
                "placement": placement,
            }),
        )
        .await
    {
        tracing::warn!(execution_id = %execution.id, error = %err, "failed to append execution event");
    }

    audit::record(
        &state,
        &auth,
        "execution.requested",
        Some("execution"),
        Some(execution.id),
        serde_json::json!({
            "agentId": agent.id,
            "agentVersion": version.version,
            "idempotencyKey": idempotency_key,
        }),
    )
    .await;

    hide_starter(&auth, std::slice::from_mut(&mut execution));
    Ok((StatusCode::ACCEPTED, Json(execution)))
}

/// Prefixes of idempotency keys the platform generates (team steps, scheduled triggers,
/// continuous runtimes, reruns and work runs).
const RESERVED_IDEMPOTENCY_PREFIXES: [&str; 5] =
    ["team:", "trigger:", "runtime:", "rerun:", "work:"];

pub(super) fn refuse_reserved_idempotency_key(key: Option<&str>) -> Result<(), ApiError> {
    let key = key.unwrap_or_default().trim_start().to_ascii_lowercase();
    if RESERVED_IDEMPOTENCY_PREFIXES
        .iter()
        .any(|prefix| key.starts_with(prefix))
    {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new(
                "idempotencyKey",
                "keys starting with team:, trigger:, runtime:, rerun: or work: are reserved for ORBIT",
            ),
        ]));
    }
    Ok(())
}

#[utoipa::path(post, path = "/api/v1/executions/{execution_id}/cancel", tag = "executions", responses((status = 200, body = ExecutionRecord)))]
pub async fn cancel_execution(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<ExecutionRecord>, ApiError> {
    auth.require(Permission::ExecutionsCancel)?;
    require_execution_use(&state, &auth, execution_id).await?;
    let mut execution = state
        .store
        .request_execution_cancel(auth.org_id, execution_id)
        .await?;

    let event = OrbitEvent::new(
        subjects::EXECUTION_CANCEL,
        "orbit-api",
        serde_json::json!({ "executionId": execution.id }),
    )
    .with_org(auth.org_id);
    if let Err(err) = state.bus.publish(event).await {
        tracing::warn!(error = %err, "cancel event publish failed; worker polls the cancel flag");
    }
    audit::record(
        &state,
        &auth,
        "execution.cancel_requested",
        Some("execution"),
        Some(execution.id),
        serde_json::json!({}),
    )
    .await;
    hide_starter(&auth, std::slice::from_mut(&mut execution));
    Ok(Json(execution))
}

/// Server-Sent Events stream: snapshot, replay of persisted events, then tail.
#[utoipa::path(get, path = "/api/v1/executions/{execution_id}/events/stream", tag = "executions", params(EventStreamQuery), responses((status = 200, description = "SSE stream of execution events")))]
pub async fn stream_execution_events(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(execution_id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<EventStreamQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    require_execution_view(&state, &auth, execution_id).await?;

    let last_event_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<i64>().ok());
    let after_seq = query.after_seq.or(last_event_id).unwrap_or(0);

    let org_id = auth.org_id;
    let store = state.store.clone();
    let shutdown = state.shutdown.clone();
    let reader = auth.clone();
    let as_json = move |mut execution: ExecutionRecord| {
        hide_starter(&auth, std::slice::from_mut(&mut execution));
        serde_json::to_string(&execution).unwrap_or_default()
    };
    let stream = async_stream::stream! {
        let mut last = after_seq;
        let mut snapshot_sent = false;
        let mut checked = tokio::time::Instant::now();
        loop {
            if shutdown.is_cancelled() {
                yield Ok(Event::default().event("shutdown").data("{}"));
                break;
            }
            // A stream can outlive the access it was opened with.
            if checked.elapsed() >= state.access_recheck {
                checked = tokio::time::Instant::now();
                let held = match crate::access::require_sign_in(&state, &reader).await {
                    Ok(()) => require_execution_view(&state, &reader, execution_id)
                        .await
                        .map(|_| ()),
                    Err(err) => Err(err),
                };
                if let Err(err) = held {
                    yield Ok(Event::default().event("error").data(
                        serde_json::json!({ "message": err.message }).to_string(),
                    ));
                    break;
                }
            }
            // The status is read before the events, so a run that ends in between has its
            // last events sent by the next turn.
            let read = if snapshot_sent {
                store.execution_progress(org_id, execution_id).await
            } else {
                match store.get_execution(org_id, execution_id).await {
                    Ok(execution) => {
                        let status = ExecutionStatus::parse(&execution.status);
                        yield Ok(Event::default().event("snapshot").data(as_json(execution)));
                        snapshot_sent = true;
                        Ok((status, i64::MAX))
                    }
                    Err(err) => Err(err),
                }
            };
            let (status, last_seq) = match read {
                Ok(progress) => progress,
                Err(err) => {
                    // The envelope's message: a storage error's own text is not sent.
                    yield Ok(Event::default().event("error").data(
                        serde_json::json!({ "message": ApiError::from(err).message }).to_string(),
                    ));
                    break;
                }
            };

            // Most turns of a run at work find nothing new, and that takes no second read.
            let events = if last_seq > last {
                store
                    .list_execution_events(org_id, execution_id, last, 100)
                    .await
            } else {
                Ok(Vec::new())
            };
            match events {
                Ok(events) if !events.is_empty() => {
                    for event in events {
                        last = event.seq;
                        yield Ok(Event::default()
                            .event("execution.event")
                            .id(event.seq.to_string())
                            .data(serde_json::to_string(&event).unwrap_or_default()));
                    }
                    continue;
                }
                Ok(_) => {}
                Err(err) => {
                    // The envelope's message: a storage error's own text is not sent.
                    yield Ok(Event::default().event("error").data(
                        serde_json::json!({ "message": ApiError::from(err).message }).to_string(),
                    ));
                    break;
                }
            }

            if status.is_some_and(|status| status.is_terminal()) {
                yield Ok(match store.get_execution(org_id, execution_id).await {
                    Ok(execution) => Event::default().event("done").data(as_json(execution)),
                    Err(err) => Event::default().event("error").data(
                        serde_json::json!({ "message": ApiError::from(err).message }).to_string(),
                    ),
                });
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(700)) => {}
                _ = shutdown.cancelled() => {}
            }
        }
    };

    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}

#[utoipa::path(post, path = "/api/v1/executions/{execution_id}/rerun", tag = "executions", params(("Idempotency-Key" = Option<String>, Header, description = "Client-generated key for this rerun, at most 200 bytes (a longer key is a 422). A repeated key returns the run the first request created.")), responses((status = 202, body = ExecutionRecord)))]
pub async fn rerun_execution(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(execution_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<ExecutionRecord>), ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    let original = require_execution_view(&state, &auth, execution_id).await?;
    if !matches!(
        ExecutionStatus::parse(&original.status),
        Some(status) if status.is_terminal()
    ) {
        return Err(ApiError::conflict("only terminal executions can be rerun"));
    }
    let agent = state
        .store
        .get_agent(auth.org_id, original.agent_id)
        .await?;
    // A team step carries the team's connections, env mappings and subagents in its input.
    // Replaying that without re-running the team authorization would hand them to whoever
    // can merely view the execution, so team steps can only be re-run through the team.
    if original.team_run_id.is_some() || original.input.get("team").is_some() {
        return Err(ApiError::conflict(
            "this execution is a team step and cannot be rerun on its own; re-run the team instead",
        ));
    }
    let access = AccessScope::load(&state, &auth).await?;
    crate::preflight::require_skills_use(
        &state,
        auth.org_id,
        &access,
        &original.skills,
        "skills",
        false,
    )
    .await?;
    let version = state
        .store
        .get_agent_version_by_id(auth.org_id, original.agent_version_id)
        .await?;
    let spec = super::parse_spec(&version)?;
    let harness_kind = original
        .harness_kind
        .parse::<orbit_domain::HarnessKind>()
        .map_err(|_| ApiError::internal("stored execution has an unknown harness"))?;
    // Same preflight as a fresh execution (#140): the rerun replays the original version's
    // spec, so its connections/provider must still be usable by the caller.
    let preflight = crate::preflight::Preflight {
        state: &state,
        org_id: auth.org_id,
        access: &access,
        agent: &agent,
        spec: &spec,
        harness: harness_kind,
        extra_connection_ids: &[],
    };
    preflight.authorize_access().await?;
    let key = super::idempotency_key(&headers, None)?;
    let idempotency_key = super::rerun_key(original.id, key.as_deref());
    // A repeated request gets its run before the quota, which that run may have used up.
    if key.is_some() {
        if let Some(mut existing) = state
            .store
            .get_execution_by_idempotency_key(auth.org_id, &idempotency_key)
            .await?
        {
            hide_starter(&auth, std::slice::from_mut(&mut existing));
            return Ok((StatusCode::ACCEPTED, Json(existing)));
        }
    }
    preflight.check_harness().await?;
    preflight.check_quota().await?;
    let mut input = original.input.clone();
    // #194: an approval override only survives a rerun by someone who may decide approvals.
    if !auth.can(Permission::ApprovalsDecide) {
        orbit_domain::strip_approval_overrides(&mut input);
    } else if let Some(object) = input.as_object_mut() {
        object.remove(orbit_domain::LEGACY_AUTONOMY_OVERRIDE_KEY);
    }
    if let Some(object) = input.as_object_mut() {
        object.insert("rerunOf".into(), serde_json::json!(original.id));
        // Started by this person, whatever started the original, and in a new conversation.
        object.insert("provenance".into(), started_by(&auth));
        object.remove("continues");
    }
    let mut execution = crate::preflight::create_execution_within_agent_limits(
        &state,
        orbit_store::executions::NewExecution {
            org_id: auth.org_id,
            agent_id: original.agent_id,
            agent_version_id: original.agent_version_id,
            agent_name: &original.agent_name,
            harness_kind,
            trigger_source: TriggerSource::Manual,
            placement: &original.placement,
            trigger_id: None,
            input,
            session_ref: None,
            skills: &original.skills,
            timeout_seconds: original.timeout_seconds.max(1) as u64,
            requested_by: Some(auth.user_id),
            idempotency_key: Some(&idempotency_key),
            team_run_id: None,
            team_step_index: None,
        },
        &spec,
        crate::preflight::AgentLimits::ConcurrencyAndQuota,
    )
    .await?;
    let event = OrbitEvent::new(
        subjects::EXECUTION_REQUESTED,
        "orbit-api",
        serde_json::json!({
            "executionId": execution.id,
            "agentId": execution.agent_id,
            "harness": execution.harness_kind,
            "rerunOf": original.id,
        }),
    )
    .with_org(auth.org_id)
    .with_idempotency(format!("exec:{}", execution.id));
    if let Err(err) = state.bus.publish(event).await {
        tracing::warn!(error = %err, "rerun event publish failed; worker polling will pick up the execution");
    }
    if let Err(err) = state
        .store
        .append_execution_event(
            auth.org_id,
            execution.id,
            "status",
            orbit_domain::LogLevel::Info,
            &format!(
                "execution queued as rerun of {}; waiting for a {} worker",
                original.id, execution.harness_kind
            ),
            &serde_json::json!({ "rerunOf": original.id, "harness": execution.harness_kind }),
        )
        .await
    {
        tracing::warn!(execution_id = %execution.id, error = %err, "failed to append execution event");
    }
    audit::record(
        &state,
        &auth,
        "execution.rerun",
        Some("execution"),
        Some(execution.id),
        serde_json::json!({ "rerunOf": original.id }),
    )
    .await;
    hide_starter(&auth, std::slice::from_mut(&mut execution));
    Ok((StatusCode::ACCEPTED, Json(execution)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_without_a_status_is_no_filter() {
        for raw in [None, Some(""), Some(","), Some(" , ")] {
            assert_eq!(status_filter(raw).unwrap(), None, "{raw:?}");
        }
        assert_eq!(
            status_filter(Some("failed, ,running")).unwrap().as_deref(),
            Some("failed,running")
        );
    }
}
