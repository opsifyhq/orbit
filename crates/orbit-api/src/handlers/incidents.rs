//! Organization-wide review of incident metadata without access to raw observations.
use crate::{error::ApiError, extract::ApiJson, state::AppState};
use axum::{
    extract::{Path, Query, State},
    Extension, Json,
};
use orbit_contracts::incident::{HistoryPage, IncidentPage, ReviewIncident};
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
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct IncidentQuery {
    pub after: Option<Uuid>,
    pub recent: Option<bool>,
    pub before_time: Option<chrono::DateTime<chrono::Utc>>,
    pub before_id: Option<Uuid>,
}
#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HistoryQuery {
    pub after: Option<i64>,
    pub recent: Option<bool>,
    pub before: Option<i64>,
}
#[utoipa::path(get,path="/api/v1/incidents",tag="incidents",params(IncidentQuery),responses((status=200,body=Vec<IncidentSummary>)))]
pub async fn list_incidents(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    query: Result<Query<IncidentQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Vec<IncidentSummary>>, ApiError> {
    require_review(&auth)?;
    let Query(q) = query.map_err(|_| ApiError::bad_request("invalid incident cursor"))?;
    let page = match (
        q.recent.unwrap_or_default(),
        q.after,
        q.before_time,
        q.before_id,
    ) {
        (false, after, None, None) => IncidentPage::After(after),
        (true, None, None, None) => IncidentPage::Recent(None),
        (true, None, Some(time), Some(id)) => IncidentPage::Recent(Some((time, id))),
        _ => {
            return Err(ApiError::bad_request(
                "use after, or recent=true with both beforeTime and beforeId",
            ))
        }
    };
    Ok(Json(state.store.list_incidents(auth.org_id, page).await?))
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
    let (page, first) = match (q.recent.unwrap_or_default(), q.after, q.before) {
        (false, after, None) if after.unwrap_or_default() >= 0 => (
            HistoryPage::After(after.unwrap_or_default()),
            after.unwrap_or_default() == 0,
        ),
        (true, None, before) if before.is_none_or(|v| v > 0) => {
            (HistoryPage::Recent(before), before.is_none())
        }
        _ => {
            return Err(ApiError::bad_request(
                "use nonnegative after, or recent=true with a positive before",
            ))
        }
    };
    let rows = state.store.incident_page(auth.org_id, id, page).await?;
    if rows.is_empty() && first {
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
pub struct ReceiptAssessment {
    pub evaluator: String,
    pub partial: bool,
    pub missing: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosisReceipt {
    pub assessment: Option<ReceiptAssessment>,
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
    pub provenance_verified: bool,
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

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AssessmentQuery {
    pub connection: Uuid,
    pub namespace: String,
    pub name: String,
}

/// Review durable evidence only. No cluster call, execution or new registration.
#[utoipa::path(get,path="/api/v1/incidents/deployments",tag="incidents",params(AssessmentQuery),
responses((status=200,body=orbit_store::deployment_duties::DeploymentAssessment),
(status=404,description="No registered observer"),(status=409,description="Multiple registered UIDs")))]
pub async fn deployment_assessment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    query: Result<Query<AssessmentQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<orbit_store::deployment_duties::DeploymentAssessment>, ApiError> {
    require_review(&auth)?;
    auth.require(Permission::ConnectionsRead)?;
    let Query(q) = query.map_err(|_| ApiError::bad_request("invalid Deployment lookup"))?;
    state
        .store
        .deployment_assessment(auth.org_id, q.connection, &q.namespace, &q.name)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("no registered observer"))
}
