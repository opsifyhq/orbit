//! Organization-wide review of incident metadata without access to raw observations.
use crate::{error::ApiError, extract::ApiJson, state::AppState};
use axum::{
    extract::{Path, Query, State},
    Extension, Json,
};
use orbit_contracts::incident::ReviewIncident;
use orbit_domain::UserRole;
use orbit_security::{AuthContext, Permission};
use orbit_store::incidents::{IncidentSummary, Transition};
use uuid::Uuid;

fn require_review(auth: &AuthContext) -> Result<(), ApiError> {
    auth.require(Permission::AuditRead)?;
    if !matches!(auth.role, UserRole::Admin | UserRole::Owner) {
        return Err(ApiError::forbidden(
            "incident review requires organization administration",
        ));
    }
    Ok(())
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct IncidentQuery {
    pub after: Option<Uuid>,
}
#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HistoryQuery {
    pub after: Option<i64>,
}
#[utoipa::path(get,path="/api/v1/incidents",tag="incidents",params(IncidentQuery),responses((status=200,body=Vec<IncidentSummary>)))]
pub async fn list_incidents(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    query: Result<Query<IncidentQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Vec<IncidentSummary>>, ApiError> {
    require_review(&auth)?;
    let Query(q) = query.map_err(|_| ApiError::bad_request("invalid incident cursor"))?;
    Ok(Json(
        state.store.list_incidents(auth.org_id, q.after).await?,
    ))
}
#[utoipa::path(get,path="/api/v1/incidents/{id}/history",tag="incidents",params(HistoryQuery),responses((status=200,body=Vec<Transition>)))]
pub async fn incident_history(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    query: Result<Query<HistoryQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Vec<Transition>>, ApiError> {
    require_review(&auth)?;
    let Query(q) = query.map_err(|_| ApiError::bad_request("invalid history cursor"))?;
    let after = q.after.unwrap_or_default();
    if after < 0 {
        return Err(ApiError::bad_request("negative history cursor"));
    }
    let rows = state.store.incident_page(auth.org_id, id, after).await?;
    if rows.is_empty() && after == 0 {
        return Err(ApiError::not_found("incident"));
    }
    Ok(Json(rows))
}
#[utoipa::path(post,path="/api/v1/incidents/{id}/history",tag="incidents",request_body=ReviewIncident,responses((status=200,body=i64),(status=409,description="Review is stale or transition refused")))]
pub async fn review_incident(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    ApiJson(body): ApiJson<ReviewIncident>,
) -> Result<Json<i64>, ApiError> {
    require_review(&auth)?;
    auth.require(Permission::ExecutionsCreate)?;
    let version = state
        .store
        .advance_incident(auth.org_id, id, &body.by(auth.user_id))
        .await?;
    Ok(Json(version))
}

#[derive(serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObserveDeployment {
    pub version: i32,
    pub profile_id: Uuid,
}

#[utoipa::path(post,path="/api/v1/responsibilities/{responsibility_id}/observe-deployment",tag="incidents",request_body=ObserveDeployment,responses((status=200,body=Uuid)))]
pub async fn observe_deployment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    ApiJson(body): ApiJson<ObserveDeployment>,
) -> Result<Json<Uuid>, ApiError> {
    require_review(&auth)?;
    auth.require(Permission::TriggersWrite)?;
    auth.require(Permission::ExecutionsCreate)?;
    auth.require(Permission::SettingsWrite)?;
    let (_, spec) =
        crate::responsibilities::occurrence_decision(&state, auth.org_id, id, body.version).await?;
    if spec.is_none_or(|s| s.owner != auth.user_id) {
        return Err(ApiError::forbidden(
            "only the authorized duty owner can bind the source",
        ));
    }
    let source = state
        .store
        .bind_deployment(auth.org_id, id, body.version, body.profile_id)
        .await?;
    crate::audit::record(
        &state,
        &auth,
        "responsibility.observation_bound",
        Some("responsibility"),
        Some(id),
        serde_json::json!({"version":body.version,"source":source,"profile":body.profile_id}),
    )
    .await;
    Ok(Json(source))
}

#[utoipa::path(get,path="/api/v1/incidents/deployments/{source}",tag="incidents",responses((status=200,body=Object)))]
pub async fn deployment_progress(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(source): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_review(&auth)?;
    Ok(Json(
        state.store.deployment_progress(auth.org_id, source).await?,
    ))
}

#[derive(serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosisReceipt {
    pub run_id: Uuid,
    pub attempt_id: Uuid,
    pub source: Uuid,
    pub target_uid: String,
    pub collector: String,
    pub worker: String,
    pub declared_build: serde_json::Value,
    pub observation: serde_json::Value,
    pub receipt_id: Uuid,
    pub recipient_id: Uuid,
    pub accepted_at: chrono::DateTime<chrono::Utc>,
    pub digest: String,
    pub evidence: serde_json::Value,
    pub report: orbit_contracts::artifact::Report,
}

#[utoipa::path(get,path="/api/v1/incidents/{id}/report",tag="incidents",responses((status=200,body=DiagnosisReceipt),(status=404,description="No confirmed report")))]
pub async fn diagnosis_receipt(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<DiagnosisReceipt>, ApiError> {
    require_review(&auth)?;
    let value = state.store.diagnosis_receipt(auth.org_id, id).await?;
    serde_json::from_value(value)
        .map(Json)
        .map_err(|_| ApiError::internal("invalid stored receipt"))
}
