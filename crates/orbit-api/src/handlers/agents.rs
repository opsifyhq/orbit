use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use uuid::Uuid;

use orbit_domain::{AgentDefinition, AgentSpec, AgentStatus};
use orbit_security::{AuthContext, Permission};

use orbit_store::Agent;

use crate::audit;
use crate::dto::{
    AgentCountsQuery, AgentDetail, AgentListQuery, AgentPage, AgentSummary, AgentVersionView,
    UpdateAgentRequest,
};
use crate::error::ApiError;
use crate::handlers::{limit, load_agent_detail, load_visible_agent};
use crate::paging::{Page, PageQuery};
use crate::state::AppState;

async fn require_agent_manage(
    state: &AppState,
    auth: &AuthContext,
    agent_id: Uuid,
) -> Result<Agent, ApiError> {
    let agent = state.store.get_agent(auth.org_id, agent_id).await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_manage(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    Ok(agent)
}

#[utoipa::path(get, path = "/api/v1/agents", tag = "agents", params(AgentListQuery), responses((status = 200, body = AgentPage)))]
pub async fn list_agents(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<AgentListQuery>,
) -> Result<Json<AgentPage>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    if let Some(status) = &query.status {
        if status != "current" && AgentStatus::parse(status).is_none() {
            return Err(ApiError::bad_request(format!(
                "unknown status '{status}'; expected draft, active, paused, archived, or current (everything not archived)"
            )));
        }
    }
    let team = parse_team_filter(query.team.as_deref())?;
    let visibility = parse_visibility_filter(query.visibility.as_deref())?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let filter = orbit_store::AgentListFilter {
        status: query.status.as_deref(),
        query: query.q.as_deref(),
        team,
        visibility,
        attention: query.attention.unwrap_or(false),
    };
    let (rows, next_cursor, total) = state
        .store
        .list_agents(
            auth.org_id,
            limit(query.limit)?,
            query.cursor.as_deref(),
            &filter,
            Some(&access.store_access()),
        )
        .await?;

    let ids: Vec<Uuid> = rows.iter().map(|row| row.agent.id).collect();
    let activity: std::collections::HashMap<Uuid, orbit_store::AgentActivity> = state
        .store
        .agent_activity(auth.org_id, &ids)
        .await?
        .into_iter()
        .map(|row| (row.agent_id, row))
        .collect();
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let spec = row
            .spec
            .as_ref()
            .and_then(|value| serde_json::from_value::<AgentSpec>(value.clone()).ok());
        let mut summary = AgentSummary::from_parts(&row.agent, spec.as_ref(), &access);
        summary.activity = activity.get(&row.agent.id).map(Into::into);
        items.push(summary);
    }
    Ok(Json(AgentPage {
        items,
        next_cursor,
        total,
    }))
}

/// `none` or an access team id.
fn parse_team_filter(team: Option<&str>) -> Result<orbit_store::TeamFilter, ApiError> {
    match team {
        None | Some("") | Some("all") => Ok(orbit_store::TeamFilter::Any),
        Some("none") => Ok(orbit_store::TeamFilter::None),
        Some(raw) => raw
            .parse::<Uuid>()
            .map(orbit_store::TeamFilter::Team)
            .map_err(|_| {
                ApiError::bad_request(format!(
                    "unknown team '{raw}'; expected an access team id or none"
                ))
            }),
    }
}

fn parse_visibility_filter(visibility: Option<&str>) -> Result<Option<&str>, ApiError> {
    match visibility {
        None | Some("") | Some("all") => Ok(None),
        Some(value @ ("private" | "team" | "org")) => Ok(Some(value)),
        Some(raw) => Err(ApiError::bad_request(format!(
            "unknown visibility '{raw}'; expected private, team or org"
        ))),
    }
}

/// How many agents each status filter of the Agents list shows, under its search, team
/// and visibility filters, and how many need attention.
#[utoipa::path(get, path = "/api/v1/agents/counts", tag = "agents", params(AgentCountsQuery), responses((status = 200, body = orbit_store::AgentCounts)))]
pub async fn count_agents(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<AgentCountsQuery>,
) -> Result<Json<orbit_store::AgentCounts>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let team = parse_team_filter(query.team.as_deref())?;
    let visibility = parse_visibility_filter(query.visibility.as_deref())?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let filter = orbit_store::AgentListFilter {
        query: query.q.as_deref(),
        team,
        visibility,
        ..Default::default()
    };
    Ok(Json(
        state
            .store
            .count_agents(auth.org_id, &filter, Some(&access.store_access()))
            .await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/agents", tag = "agents", params(crate::handlers::sharing::NewItemAccess), request_body = AgentDefinition, responses((status = 201, body = AgentDetail)))]
pub async fn create_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    new_access: crate::handlers::sharing::NewItemAccess,
    crate::extract::ApiJson(definition): crate::extract::ApiJson<AgentDefinition>,
) -> Result<(StatusCode, Json<AgentDetail>), ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let new_access = new_access.checked(&state, &auth).await?;
    let mut report = state
        .store
        .validate_agent_references(auth.org_id, &definition)
        .await?;
    report
        .issues
        .extend(validate_harness_config(&state, &definition.spec).await);
    if !report.is_valid() {
        return Err(ApiError::validation(report.issues));
    }
    // The author must be able to use every connection/provider the spec binds (#140).
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    crate::preflight::require_spec_use(&state, auth.org_id, &access, &definition.spec).await?;

    // Narrow lock: only the installation-wide count and the insert are serialised.
    let _agent_limit = state.agent_limit_guard().await?;
    let (agent, _version) = new_access
        .store
        .create_agent(auth.org_id, Some(auth.user_id), &definition)
        .await?;
    drop(_agent_limit);
    state.metrics.inc_agents();
    audit::record(
        &state,
        &auth,
        "agent.created",
        Some("agent"),
        Some(agent.id),
        new_access.audited(serde_json::json!({ "name": agent.name, "harness": definition.spec.harness.as_ref().map(|harness| harness.kind.as_str()).unwrap_or("execution-selected") })),
    )
    .await;

    let detail = load_agent_detail(&state, &auth, agent.id).await?;
    Ok((StatusCode::CREATED, Json(detail)))
}

/// Validate an agent's harness settings with the adapter that will run them (#303).
///
/// Settings that choose what the worker executes (`binary`, `extraArgs`), carry the
/// policy hook (`orbitMcp`) or point at a shared server are the platform's, not the agent
/// author's, and are rejected. Everything else goes through the adapter's own
/// `validate_config`, so the contract's promise that harness config is validated holds.
/// A fixed harness that cannot take a platform provider also refuses platform model
/// management.
pub(crate) async fn validate_harness_config(
    state: &AppState,
    spec: &orbit_domain::AgentSpec,
) -> Vec<orbit_domain::ValidationIssue> {
    let mut issues = Vec::new();
    let mut configs: Vec<(String, orbit_domain::HarnessKind, serde_json::Value)> = Vec::new();
    for (key, value) in &spec.harness_config {
        let path = format!("spec.harnessConfig.{key}");
        match crate::preflight::parse_harness_issue(&path, key) {
            Ok(kind) => configs.push((path, kind, value.clone())),
            Err(issue) => issues.push(issue),
        }
    }
    if let Some(harness) = &spec.harness {
        issues.extend(crate::preflight::unsupported_model_issue(
            &state.registry,
            harness.kind,
            spec,
        ));
        if !harness.config.is_null() {
            configs.push((
                "spec.harness.config".into(),
                harness.kind,
                harness.config.clone(),
            ));
        }
    }
    for (path, kind, value) in configs {
        if let Some(map) = value.as_object() {
            for key in orbit_contracts::PLATFORM_ONLY_HARNESS_SETTINGS {
                if map.contains_key(*key) {
                    issues.push(orbit_domain::ValidationIssue::new(
                        format!("{path}.{key}"),
                        "set by the platform, not by the agent",
                    ));
                }
            }
        }
        let Some(adapter) = state.registry.get(kind) else {
            continue;
        };
        let report = adapter
            .validate_config(&orbit_contracts::HarnessConfig {
                kind,
                settings: value,
            })
            .await;
        for issue in report.issues {
            issues.push(orbit_domain::ValidationIssue::new(
                format!("{path}.{}", issue.path),
                issue.message,
            ));
        }
    }
    issues
}

#[utoipa::path(get, path = "/api/v1/agents/{agent_id}", tag = "agents", responses((status = 200, body = AgentDetail)))]
pub async fn get_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
) -> Result<Json<AgentDetail>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    Ok(Json(load_agent_detail(&state, &auth, agent_id).await?))
}

/// The checks every write of an agent definition runs: references, harness settings
/// and the caller's right to use what the spec binds (#140). Direct saves, proposals,
/// approvals and restores all go through it.
pub(crate) async fn check_agent_definition(
    state: &AppState,
    auth: &AuthContext,
    definition: &AgentDefinition,
) -> Result<(), ApiError> {
    let mut report = state
        .store
        .validate_agent_references(auth.org_id, definition)
        .await?;
    report
        .issues
        .extend(validate_harness_config(state, &definition.spec).await);
    if !report.is_valid() {
        return Err(ApiError::validation(report.issues));
    }
    let access = crate::access::AccessScope::load(state, auth).await?;
    crate::preflight::require_spec_use(state, auth.org_id, &access, &definition.spec).await?;
    Ok(())
}

#[utoipa::path(patch, path = "/api/v1/agents/{agent_id}", tag = "agents", request_body = UpdateAgentRequest, responses((status = 200, body = AgentDetail)))]
pub async fn update_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<UpdateAgentRequest>,
) -> Result<Json<AgentDetail>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let existing = require_agent_manage(&state, &auth, agent_id).await?;
    crate::patch::refuse_stale(body.expected_updated_at, existing.updated_at, "agent")?;
    if let Some(definition) = &body.definition {
        check_agent_definition(&state, &auth, definition).await?;
        let agent = state.store.get_agent(auth.org_id, agent_id).await?;
        // Someone else saved a newer version since this edit was opened: refuse rather
        // than silently overwrite their work (the version write re-checks under a lock).
        if let Some(expected) = body.expected_version {
            if expected != agent.current_version {
                return Err(ApiError::conflict(
                    orbit_store::agents::stale_version_message(expected, agent.current_version),
                ));
            }
        }
        let current = state.store.get_current_version(auth.org_id, &agent).await?;
        let candidate_spec = serde_json::to_value(&definition.spec)
            .map_err(|error| ApiError::internal(error.to_string()))?;
        if current.spec == candidate_spec {
            // Metadata-only edit (name/description/labels) must not create a duplicate
            // spec version.
            state
                .store
                .update_agent_metadata(
                    auth.org_id,
                    agent_id,
                    Some(definition.metadata.name.trim()),
                    Some(definition.metadata.description.as_str()),
                    Some(&serde_json::to_value(&definition.metadata.labels).unwrap_or_default()),
                )
                .await?;
            audit::record(
                &state,
                &auth,
                "agent.updated",
                Some("agent"),
                Some(agent_id),
                serde_json::json!({ "name": definition.metadata.name.trim(), "fields": ["metadata"] }),
            )
            .await;
        } else {
            // A new spec changes what the agent does; under a review policy it must be
            // proposed instead (#86). Name, description and labels stay directly editable.
            crate::changes::require_direct_change(&state, &auth, "agent definitions").await?;
            let (_, version) = state
                .store
                .add_agent_version_expecting(
                    auth.org_id,
                    agent_id,
                    Some(auth.user_id),
                    definition,
                    body.expected_version,
                )
                .await?;
            audit::record(
                &state,
                &auth,
                "agent.version_created",
                Some("agent"),
                Some(agent_id),
                serde_json::json!({ "name": agent.name, "version": version.version }),
            )
            .await;
        }
    } else {
        let name = body
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if body.name.is_some() && name.is_none() {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new("name", "name must not be empty"),
            ]));
        }
        // The rules a full definition is saved under.
        let mut issues: Vec<orbit_domain::ValidationIssue> = name
            .and_then(|name| orbit_domain::name_length_issue("name", name))
            .into_iter()
            .collect();
        if (body.description.as_deref()).is_some_and(|text| text.chars().count() > 2000) {
            issues.push(orbit_domain::ValidationIssue::new(
                "description",
                "description must be <= 2000 characters",
            ));
        }
        let labels = body.labels.as_ref().filter(|labels| !labels.is_null());
        if labels.is_some_and(|labels| {
            serde_json::from_value::<std::collections::BTreeMap<String, String>>(labels.clone())
                .is_err()
        }) {
            issues.push(orbit_domain::ValidationIssue::new(
                "labels",
                "labels must be an object of text values",
            ));
        }
        if !issues.is_empty() {
            return Err(ApiError::validation(issues));
        }
        state
            .store
            .update_agent_metadata(
                auth.org_id,
                agent_id,
                name,
                body.description.as_deref(),
                labels,
            )
            .await?;
        audit::record(
            &state,
            &auth,
            "agent.updated",
            Some("agent"),
            Some(agent_id),
            serde_json::json!({ "name": name.unwrap_or(&existing.name), "fields": ["metadata"] }),
        )
        .await;
    }
    Ok(Json(load_agent_detail(&state, &auth, agent_id).await?))
}

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
pub struct DeleteAgentQuery {
    /// Permanently delete the agent and its execution history (default: archive).
    pub hard: Option<bool>,
}

#[utoipa::path(delete, path = "/api/v1/agents/{agent_id}", tag = "agents", params(DeleteAgentQuery), responses((status = 200, body = AgentDetail), (status = 204), (status = 409, description = "A permanent delete is refused while agent teams, worker setups or responsibilities use the agent, or one of its executions is active; `details` lists them (path `usedBy`)", body = crate::error::ErrorEnvelope)))]
pub async fn delete_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    Query(query): Query<DeleteAgentQuery>,
) -> Result<Response, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    require_agent_manage(&state, &auth, agent_id).await?;
    if query.hard.unwrap_or(false) {
        let agent = state.store.get_agent(auth.org_id, agent_id).await?;
        let removed = state.store.delete_agent(auth.org_id, agent_id).await?;
        audit::record(
            &state,
            &auth,
            "agent.deleted",
            Some("agent"),
            Some(agent_id),
            serde_json::json!({ "hard": true, "name": agent.name, "removed": removed }),
        )
        .await;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let agent = state
        .store
        .set_agent_status(auth.org_id, agent_id, AgentStatus::Archived)
        .await?;
    audit::record(
        &state,
        &auth,
        "agent.archived",
        Some("agent"),
        Some(agent_id),
        serde_json::json!({ "name": agent.name }),
    )
    .await;
    Ok(Json(load_agent_detail(&state, &auth, agent_id).await?).into_response())
}

/// What a permanent delete of the agent would be refused for (`usedBy`) and what it would
/// remove with it (`removes`), for the confirmation dialog (#434).
#[utoipa::path(get, path = "/api/v1/agents/{agent_id}/delete-impact", tag = "agents", responses((status = 200, body = orbit_store::in_use::AgentDeleteImpact)))]
pub async fn agent_delete_impact(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
) -> Result<Json<orbit_store::in_use::AgentDeleteImpact>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    require_agent_manage(&state, &auth, agent_id).await?;
    Ok(Json(
        state
            .store
            .agent_delete_impact(auth.org_id, agent_id)
            .await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/agents/{agent_id}/activate", tag = "agents", responses((status = 200, body = AgentDetail)))]
pub async fn activate_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
) -> Result<Json<AgentDetail>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let agent = require_agent_manage(&state, &auth, agent_id).await?;
    // Draft and paused agents already count as non-archived. Restoring an archived one
    // adds a seat to the installation-wide agent count, so it needs the same guard as
    // creating a new agent. The status is read under the lock: an agent archived
    // concurrently after `require_agent_manage` must still be counted (#396).
    let agent_limit = state.license_limit_lock("agents").await?;
    if agent_limit.is_some() {
        let current = state.store.get_agent(auth.org_id, agent.id).await?;
        if current.status == AgentStatus::Archived.as_str() {
            state.enforce_agent_limit().await?;
        }
    }
    state
        .store
        .set_agent_status(auth.org_id, agent_id, AgentStatus::Active)
        .await?;
    drop(agent_limit);
    audit::record(
        &state,
        &auth,
        "agent.activated",
        Some("agent"),
        Some(agent_id),
        serde_json::json!({ "name": agent.name }),
    )
    .await;
    Ok(Json(load_agent_detail(&state, &auth, agent_id).await?))
}

#[utoipa::path(post, path = "/api/v1/agents/{agent_id}/pause", tag = "agents", responses((status = 200, body = AgentDetail)))]
pub async fn pause_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
) -> Result<Json<AgentDetail>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let agent = require_agent_manage(&state, &auth, agent_id).await?;
    state
        .store
        .set_agent_status(auth.org_id, agent_id, AgentStatus::Paused)
        .await?;
    audit::record(
        &state,
        &auth,
        "agent.paused",
        Some("agent"),
        Some(agent_id),
        serde_json::json!({ "name": agent.name }),
    )
    .await;
    Ok(Json(load_agent_detail(&state, &auth, agent_id).await?))
}

#[utoipa::path(get, path = "/api/v1/agents/{agent_id}/versions", tag = "agents", params(PageQuery), responses((status = 200, body = Page<AgentVersionView>)))]
pub async fn list_versions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<AgentVersionView>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    load_visible_agent(&state, &auth, agent_id).await?;
    let versions = state
        .store
        .list_agent_versions(auth.org_id, agent_id)
        .await?;
    let versions: Vec<AgentVersionView> = versions.into_iter().map(Into::into).collect();
    Ok(Json(Page::from_vec(versions, &query, 100)?))
}

/// Body of a version restore.
#[derive(Debug, Clone, Default, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RestoreVersionRequest {
    /// The current version the caller saw. When the resource has moved on, the restore
    /// is refused with 409.
    #[serde(default)]
    pub expected_version: Option<i32>,
}

#[utoipa::path(
    post,
    path = "/api/v1/agents/{agent_id}/versions/{version}/restore",
    tag = "agents",
    request_body = RestoreVersionRequest,
    responses(
        (status = 200, body = AgentDetail, description = "The earlier configuration is now the newest version"),
        (status = 403, description = "The review policy requires a proposal (`review_required`)", body = crate::error::ErrorEnvelope),
        (status = 409, description = "Nothing to restore, or the agent moved on since `expectedVersion`", body = crate::error::ErrorEnvelope)
    )
)]
pub async fn restore_version(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((agent_id, version)): Path<(Uuid, i32)>,
    crate::extract::OptionalJson(body): crate::extract::OptionalJson<RestoreVersionRequest>,
) -> Result<Json<AgentDetail>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let agent = require_agent_manage(&state, &auth, agent_id).await?;
    crate::changes::require_direct_change(&state, &auth, "agent definitions").await?;
    let expected = body.expected_version;
    let earlier = state
        .store
        .get_agent_version(auth.org_id, agent_id, version)
        .await?;
    let mut definition = crate::changes::agent_version_definition(&agent, &earlier)?;
    // Name, description and labels are not versioned: a restore brings back the
    // configuration and keeps them as they are now.
    definition.metadata = crate::changes::current_metadata(&agent);
    let current = state.store.get_current_version(auth.org_id, &agent).await?;
    let spec = serde_json::to_value(&definition.spec)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if current.spec == spec {
        return Err(ApiError::conflict(
            "nothing to restore: this version's configuration is already the current version",
        ));
    }
    // An old version can name providers, connections or skills that are gone, or that
    // this caller may not use: it is checked like a new save.
    check_agent_definition(&state, &auth, &definition).await?;
    let (_, created) = state
        .store
        .add_agent_version_expecting(
            auth.org_id,
            agent_id,
            Some(auth.user_id),
            &definition,
            expected,
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "agent.version_restored",
        Some("agent"),
        Some(agent_id),
        serde_json::json!({ "fromVersion": version, "version": created.version }),
    )
    .await;
    Ok(Json(load_agent_detail(&state, &auth, agent_id).await?))
}

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct CompareQuery {
    /// Left side: a version number.
    pub from: i32,
    /// Right side: a version number (default: the current version).
    pub to: Option<i32>,
}

#[utoipa::path(
    get,
    path = "/api/v1/agents/{agent_id}/versions/compare",
    tag = "agents",
    params(CompareQuery),
    responses((status = 200, body = crate::changes::ChangeDiff))
)]
pub async fn compare_versions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    Query(query): Query<CompareQuery>,
) -> Result<Json<crate::changes::ChangeDiff>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let agent = load_visible_agent(&state, &auth, agent_id).await?;
    let to = query.to.unwrap_or(agent.current_version);
    let left = state
        .store
        .get_agent_version(auth.org_id, agent_id, query.from)
        .await?;
    let right = state
        .store
        .get_agent_version(auth.org_id, agent_id, to)
        .await?;
    let left = crate::changes::agent_version_definition(&agent, &left)?;
    let right = crate::changes::agent_version_definition(&agent, &right)?;
    Ok(Json(crate::changes::diff_snapshots(
        &format!("version {}", query.from),
        &crate::changes::agent_snapshot(&left),
        &format!("version {to}"),
        &crate::changes::agent_snapshot(&right),
    )))
}

#[utoipa::path(get, path = "/api/v1/agents/{agent_id}/export", tag = "agents", responses((status = 200, description = "Agent definition YAML")))]
pub async fn export_agent(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let agent = state.store.get_agent(auth.org_id, agent_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_view(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    // Same secret-free, name-referenced document as `/export/agents/{id}?format=yaml`.
    let yaml = crate::handlers::export::build_document(
        &state,
        auth.org_id,
        &access,
        orbit_contracts::portable::PortableKind::Agent,
        agent_id,
    )
    .await?
    .to_yaml()
    .map_err(ApiError::internal)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/yaml; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"agent.yaml\"",
            ),
        ],
        yaml,
    )
        .into_response())
}
