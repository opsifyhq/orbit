//! Launch/stop worker instances through the optional `orb-launcher` service.
//!
//! The API stores launch intent and status, but never receives Docker socket or
//! Kubernetes privileges. The launcher exposes a small internal HTTP surface.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_security::{AuthContext, Permission};
use orbit_store::WorkerLaunch;

use crate::error::ApiError;
use crate::launches::{call_launcher, launch_profile_internal, refresh, stop_launch_internal};
use crate::paging::{Page, PageQuery};
use crate::state::AppState;

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaunchLogs {
    pub logs: String,
}

/// The launch, if the caller sees it, with the caller's access and the launch's profile. A
/// launch is exactly as visible as the profile it was launched from, and goes with it. The
/// launch list applies the same rule in SQL (`list_visible_worker_launches`).
async fn visible_launch(
    state: &AppState,
    auth: &AuthContext,
    launch_id: Uuid,
) -> Result<
    (
        WorkerLaunch,
        crate::access::AccessScope,
        orbit_store::WorkerProfile,
    ),
    ApiError,
> {
    let launch = state
        .store
        .get_worker_launch(auth.org_id, launch_id)
        .await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    let profile = state
        .store
        .get_worker_profile(auth.org_id, launch.profile_id)
        .await?;
    if !access.can_view(
        profile.owner_user_id,
        profile.owner_team_id,
        &profile.visibility,
    ) {
        return Err(ApiError::not_found("worker launch"));
    }
    Ok((launch, access, profile))
}

async fn load_visible_launch(
    state: &AppState,
    auth: &AuthContext,
    launch_id: Uuid,
) -> Result<WorkerLaunch, ApiError> {
    Ok(visible_launch(state, auth, launch_id).await?.0)
}

/// Like [`load_visible_launch`], but the caller must also be allowed to manage the
/// launch's worker profile (stop, delete, archive).
async fn load_managed_launch(
    state: &AppState,
    auth: &AuthContext,
    launch_id: Uuid,
) -> Result<WorkerLaunch, ApiError> {
    let (launch, access, profile) = visible_launch(state, auth, launch_id).await?;
    access.require_manage(
        "worker launch",
        profile.owner_user_id,
        profile.owner_team_id,
        &profile.visibility,
    )?;
    Ok(launch)
}

/// The audit entry of a worker somebody started, stopped or removed by hand. The workers
/// ORBIT starts itself for a run go through the internal functions, without one.
async fn record(state: &AppState, auth: &AuthContext, action: &str, launch: &WorkerLaunch) {
    crate::audit::record(
        state,
        auth,
        action,
        Some("worker_launch"),
        Some(launch.id),
        serde_json::json!({ "profileId": launch.profile_id, "target": launch.target }),
    )
    .await;
}

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct WorkerLaunchesQuery {
    #[serde(default)]
    pub include_inactive: bool,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

impl WorkerLaunchesQuery {
    fn page(&self) -> PageQuery {
        PageQuery {
            limit: self.limit,
            cursor: self.cursor.clone(),
        }
    }
}

#[utoipa::path(get, path = "/api/v1/worker-launches", tag = "workers", params(WorkerLaunchesQuery), responses((status = 200, body = Page<WorkerLaunch>)))]
pub async fn list_launches(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<WorkerLaunchesQuery>,
) -> Result<Json<Page<WorkerLaunch>>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let page = query.page();
    let limit = page.limit(100)?;
    let offset = page.offset()?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    // Paged in the database over the launches the caller may see, so older launches
    // and a team's own launches are reachable however many others exist.
    let (launches, total) = state
        .store
        .list_visible_worker_launches(
            auth.org_id,
            Some(&access.store_access()),
            query.include_inactive,
            i64::try_from(limit).unwrap_or(i64::MAX),
            i64::try_from(offset).unwrap_or(i64::MAX),
        )
        .await?;
    // The background pass, other tabs and other replicas read the same state: one that was
    // written a moment ago is shown as it is.
    let fresh = chrono::Utc::now() - chrono::Duration::seconds(10);
    // Each refresh is a launcher call with its own timeout; run them together so a slow or
    // unreachable launcher costs one timeout, not one per launch (#306).
    let items = futures::future::join_all(launches.into_iter().map(|launch| async {
        if launch.updated_at > fresh {
            launch
        } else {
            refresh(&state, launch).await
        }
    }))
    .await;
    let next = offset + items.len();
    Ok(Json(Page {
        next_cursor: (i64::try_from(next).unwrap_or(i64::MAX) < total)
            .then(|| crate::paging::encode_cursor(next)),
        items,
        total,
    }))
}

#[utoipa::path(get, path = "/api/v1/worker-launches/{launch_id}", tag = "workers", responses((status = 200, body = WorkerLaunch)))]
pub async fn get_launch(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(launch_id): Path<Uuid>,
) -> Result<Json<WorkerLaunch>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let launch = load_visible_launch(&state, &auth, launch_id).await?;
    Ok(Json(refresh(&state, launch).await))
}

#[utoipa::path(post, path = "/api/v1/worker-profiles/{profile_id}/launch", tag = "workers", responses((status = 201, body = WorkerLaunch)))]
pub async fn launch_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(profile_id): Path<Uuid>,
) -> Result<(StatusCode, Json<WorkerLaunch>), ApiError> {
    auth.require(Permission::SettingsWrite)?;
    // Starting a worker by hand takes manage rights on its profile, like stopping or
    // archiving its launches. `launch_profile_internal` itself checks view only: a team
    // run's single-execution launch and the dispatcher's auto-launch use profiles their
    // run may see.
    let profile = state
        .store
        .get_worker_profile(auth.org_id, profile_id)
        .await?;
    crate::access::AccessScope::load(&state, &auth)
        .await?
        .require_manage(
            "worker setup",
            profile.owner_user_id,
            profile.owner_team_id,
            &profile.visibility,
        )?;
    let launch = launch_profile_internal(&state, &auth, profile_id, None).await?;
    record(&state, &auth, "worker_launch.started", &launch).await;
    Ok((StatusCode::CREATED, Json(launch)))
}

#[utoipa::path(post, path = "/api/v1/worker-launches/{launch_id}/stop", tag = "workers", responses((status = 200, body = WorkerLaunch)))]
pub async fn stop_launch(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(launch_id): Path<Uuid>,
) -> Result<Json<WorkerLaunch>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let launch = load_managed_launch(&state, &auth, launch_id).await?;
    let launch = stop_launch_internal(&state, &auth, launch).await?;
    record(&state, &auth, "worker_launch.stopped", &launch).await;
    Ok(Json(launch))
}

#[utoipa::path(get, path = "/api/v1/worker-launches/{launch_id}/logs", tag = "workers", responses((status = 200, body = LaunchLogs)))]
pub async fn launch_logs(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(launch_id): Path<Uuid>,
) -> Result<Json<LaunchLogs>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let launch = load_visible_launch(&state, &auth, launch_id).await?;
    let logs: LaunchLogs = call_launcher(
        &state,
        reqwest::Method::GET,
        &format!("/launches/{launch_id}/logs?target={}", launch.target),
        None,
    )
    .await?;
    Ok(Json(logs))
}

#[utoipa::path(delete, path = "/api/v1/worker-launches/{launch_id}", tag = "workers", responses((status = 204)))]
pub async fn delete_launch(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(launch_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let launch = load_managed_launch(&state, &auth, launch_id).await?;
    state
        .store
        .delete_worker_launch(auth.org_id, launch_id)
        .await?;
    record(&state, &auth, "worker_launch.deleted", &launch).await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/api/v1/worker-launches/{launch_id}/archive", tag = "workers", responses((status = 200, body = WorkerLaunch)))]
pub async fn archive_launch(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(launch_id): Path<Uuid>,
) -> Result<Json<WorkerLaunch>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    load_managed_launch(&state, &auth, launch_id).await?;
    Ok(Json(
        state
            .store
            .archive_worker_launch(auth.org_id, launch_id)
            .await?,
    ))
}

/// Put an archived launch back into the launch history.
#[utoipa::path(post, path = "/api/v1/worker-launches/{launch_id}/unarchive", tag = "workers", responses((status = 200, body = WorkerLaunch)))]
pub async fn unarchive_launch(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(launch_id): Path<Uuid>,
) -> Result<Json<WorkerLaunch>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    load_managed_launch(&state, &auth, launch_id).await?;
    Ok(Json(
        state
            .store
            .unarchive_worker_launch(auth.org_id, launch_id)
            .await?,
    ))
}
