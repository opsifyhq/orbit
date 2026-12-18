//! Self-learning settings, proposal review and manual analysis (#820).

use axum::extract::{Path, Query, State};
use axum::Extension;
use axum::Json;
use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::audit;
use crate::error::ApiError;
use crate::extract::{ApiJson, OptionalJson};
use crate::handlers::changes::DecideChangeRequest;
use crate::self_learning::{load_settings, SELF_LEARNING_SETTING_KEY};
use crate::state::AppState;

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSelfLearningRequest {
    #[schema(value_type = crate::self_learning::SelfLearningSettings)]
    pub settings: Value,
}

#[derive(Debug, Clone, Deserialize, utoipa::IntoParams, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelfLearningListQuery {
    pub resource_type: Option<String>,
    pub resource_id: Option<Uuid>,
    pub execution_id: Option<Uuid>,
    pub status: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecideSelfLearningRequest {
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeExecutionResponse {
    pub status: String,
}

#[utoipa::path(get, path = "/api/v1/settings/self-learning", tag = "settings", responses((status = 200, body = crate::self_learning::SelfLearningSettings)))]
pub async fn get_settings(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<crate::self_learning::SelfLearningSettings>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    Ok(Json(load_settings(&state.store).await?))
}

#[utoipa::path(put, path = "/api/v1/settings/self-learning", tag = "settings", request_body = UpdateSelfLearningRequest, responses((status = 200, body = crate::self_learning::SelfLearningSettings)))]
pub async fn update_settings(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiJson(body): ApiJson<UpdateSelfLearningRequest>,
) -> Result<Json<crate::self_learning::SelfLearningSettings>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let stored = state
        .store
        .get_platform_setting(SELF_LEARNING_SETTING_KEY)
        .await?
        .unwrap_or_else(|| serde_json::json!({}));
    let mut merged = stored.as_object().cloned().unwrap_or_default();
    let patch = body.settings.as_object().ok_or_else(|| {
        ApiError::validation(vec![ValidationIssue::new("settings", "must be an object")])
    })?;
    for (key, value) in patch {
        merged.insert(key.clone(), value.clone());
    }
    let before = load_settings(&state.store).await?;
    let mut settings: crate::self_learning::SelfLearningSettings =
        serde_json::from_value(Value::Object(merged)).map_err(|error| {
            ApiError::validation(vec![ValidationIssue::new("settings", error.to_string())])
        })?;
    settings.model = settings
        .model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    if settings.enabled {
        settings.enabled_at = if !before.enabled || before.enabled_at.is_none() {
            Some(chrono::Utc::now())
        } else {
            before.enabled_at
        };
    } else {
        settings.enabled_at = None;
    }
    let issues = settings.validate();
    if !issues.is_empty() {
        return Err(ApiError::validation(
            issues
                .into_iter()
                .map(|message| ValidationIssue::new("settings", message))
                .collect(),
        ));
    }
    if let Some(provider_id) = settings.provider_id {
        let provider = state
            .store
            .get_provider(auth.org_id, provider_id)
            .await
            .map_err(|_| {
                ApiError::validation(vec![ValidationIssue::new(
                    "providerId",
                    "provider not found",
                )])
            })?;
        if !provider.enabled
            || orbit_contracts::ProviderKind::parse(&provider.kind)
                == Some(orbit_contracts::ProviderKind::HarnessManaged)
        {
            return Err(ApiError::validation(vec![ValidationIssue::new("providerId", "choose an enabled API-callable provider (OpenAI-compatible or Anthropic), not a harness-managed provider")]));
        }
    }
    let value =
        serde_json::to_value(&settings).map_err(|error| ApiError::internal(error.to_string()))?;
    state
        .store
        .set_platform_setting(SELF_LEARNING_SETTING_KEY, &value, Some(auth.user_id))
        .await?;
    audit::record(
        &state,
        &auth,
        "platform_setting.update",
        Some("platform_setting"),
        None,
        serde_json::json!({ "key": SELF_LEARNING_SETTING_KEY, "after": value }),
    )
    .await;
    Ok(Json(settings))
}

async fn can_view(
    state: &AppState,
    auth: &AuthContext,
    resource_type: &str,
    resource_id: Uuid,
) -> Result<bool, ApiError> {
    let access = crate::access::AccessScope::load(state, auth).await?;
    match resource_type {
        "agent" => Ok(
            match state.store.get_agent(auth.org_id, resource_id).await {
                Ok(row) => access.can_view(row.owner_user_id, row.owner_team_id, &row.visibility),
                Err(_) => false,
            },
        ),
        "skill" => Ok(
            match state.store.get_skill(auth.org_id, resource_id).await {
                Ok(row) => access.can_view(row.owner_user_id, row.owner_team_id, &row.visibility),
                Err(_) => false,
            },
        ),
        _ => Ok(false),
    }
}

#[utoipa::path(get, path = "/api/v1/self-learning/proposals", tag = "self-learning", params(SelfLearningListQuery), responses((status = 200, body = Vec<orbit_store::self_learning::SelfLearningProposal>)))]
pub async fn list_proposals(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<SelfLearningListQuery>,
) -> Result<Json<Vec<orbit_store::self_learning::SelfLearningProposal>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let limit = i64::from(query.limit.unwrap_or(50).clamp(1, 200));
    let rows = state
        .store
        .list_self_learning_proposals(
            auth.org_id,
            query.resource_type.as_deref(),
            query.resource_id,
            query.execution_id,
            query.status.as_deref(),
            limit,
        )
        .await?;
    let mut visible = Vec::new();
    for row in rows {
        if can_view(&state, &auth, &row.resource_type, row.resource_id).await? {
            visible.push(row);
        }
    }
    Ok(Json(visible))
}

#[utoipa::path(get, path = "/api/v1/self-learning/proposals/{proposal_id}", tag = "self-learning", responses((status = 200, body = orbit_store::self_learning::SelfLearningProposal)))]
pub async fn get_proposal(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(proposal_id): Path<Uuid>,
) -> Result<Json<orbit_store::self_learning::SelfLearningProposal>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let row = state
        .store
        .get_self_learning_proposal(auth.org_id, proposal_id)
        .await?;
    if !can_view(&state, &auth, &row.resource_type, row.resource_id).await? {
        return Err(ApiError::not_found("self-learning proposal"));
    }
    Ok(Json(row))
}

async fn decide(
    state: AppState,
    auth: AuthContext,
    proposal_id: Uuid,
    body: DecideSelfLearningRequest,
    approve: bool,
) -> Result<Json<orbit_store::self_learning::SelfLearningProposal>, ApiError> {
    let proposal = state
        .store
        .get_self_learning_proposal(auth.org_id, proposal_id)
        .await?;
    let change_id = proposal
        .change_proposal_id
        .ok_or_else(|| ApiError::conflict("this proposal has no linked change proposal"))?;
    let decision = DecideChangeRequest { note: body.note };
    if approve {
        let _ = crate::handlers::changes::approve_change_proposal(
            State(state.clone()),
            Extension(auth.clone()),
            Path(change_id),
            OptionalJson(decision),
        )
        .await?;
    } else {
        let _ = crate::handlers::changes::reject_change_proposal(
            State(state.clone()),
            Extension(auth.clone()),
            Path(change_id),
            OptionalJson(decision),
        )
        .await?;
    }
    state
        .store
        .sync_self_learning_from_changes(auth.org_id)
        .await?;
    Ok(Json(
        state
            .store
            .get_self_learning_proposal(auth.org_id, proposal_id)
            .await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/self-learning/proposals/{proposal_id}/approve", tag = "self-learning", request_body = DecideSelfLearningRequest, responses((status = 200, body = orbit_store::self_learning::SelfLearningProposal)))]
pub async fn approve_proposal(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(proposal_id): Path<Uuid>,
    OptionalJson(body): OptionalJson<DecideSelfLearningRequest>,
) -> Result<Json<orbit_store::self_learning::SelfLearningProposal>, ApiError> {
    decide(state, auth, proposal_id, body, true).await
}

#[utoipa::path(post, path = "/api/v1/self-learning/proposals/{proposal_id}/apply", tag = "self-learning", request_body = DecideSelfLearningRequest, responses((status = 200, body = orbit_store::self_learning::SelfLearningProposal)))]
pub async fn apply_proposal(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(proposal_id): Path<Uuid>,
    OptionalJson(body): OptionalJson<DecideSelfLearningRequest>,
) -> Result<Json<orbit_store::self_learning::SelfLearningProposal>, ApiError> {
    decide(state, auth, proposal_id, body, true).await
}

#[utoipa::path(post, path = "/api/v1/self-learning/proposals/{proposal_id}/reject", tag = "self-learning", request_body = DecideSelfLearningRequest, responses((status = 200, body = orbit_store::self_learning::SelfLearningProposal)))]
pub async fn reject_proposal(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(proposal_id): Path<Uuid>,
    OptionalJson(body): OptionalJson<DecideSelfLearningRequest>,
) -> Result<Json<orbit_store::self_learning::SelfLearningProposal>, ApiError> {
    decide(state, auth, proposal_id, body, false).await
}

#[utoipa::path(post, path = "/api/v1/self-learning/analyze/{execution_id}", tag = "self-learning", responses((status = 200, body = AnalyzeExecutionResponse)))]
pub async fn analyze_execution(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<AnalyzeExecutionResponse>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let execution = state.store.get_execution(auth.org_id, execution_id).await?;
    if !can_view(&state, &auth, "agent", execution.agent_id).await? {
        return Err(ApiError::not_found("execution"));
    }
    if !matches!(
        execution.status.as_str(),
        "succeeded" | "failed" | "timed_out" | "cancelled" | "rejected"
    ) {
        return Err(ApiError::conflict(
            "only a terminal execution can be analyzed",
        ));
    }
    let status = crate::self_learning::analyze_execution_now(&state, &execution)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(AnalyzeExecutionResponse {
        status: status.to_string(),
    }))
}
