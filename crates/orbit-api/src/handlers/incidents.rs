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
pub struct IncidentQuery {
    pub after: Option<Uuid>,
}
#[derive(serde::Deserialize, utoipa::IntoParams)]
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
