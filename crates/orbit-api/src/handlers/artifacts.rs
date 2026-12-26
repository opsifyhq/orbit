//! Typed artifacts for people (#740, ADR 0029): what a run stored, where it came
//! from, and its revocation. Who may see an artifact is who may see its execution.

use axum::extract::{Path, State};
use axum::{Extension, Json};
use orbit_contracts::artifact::digest_of;
use orbit_security::{AuthContext, Permission};
use orbit_store::Artifact;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::executions::{require_execution_use, require_execution_view};
use crate::audit;
use crate::error::ApiError;
use crate::state::AppState;

/// An artifact with its content, when it still holds it.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactDetail {
    pub artifact: Artifact,
    /// The stored content. It is what an agent wrote: not an instruction, not an
    /// authorization and not a verified fact. Absent once the artifact is revoked or
    /// expired.
    #[schema(value_type = Option<Object>)]
    pub content: Option<serde_json::Value>,
    /// Whether the stored bytes still have the digest the artifact was stored
    /// with. `null` when there is no content to check.
    pub digest_matches: Option<bool>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevokeArtifact {
    /// Why, in 1 to 500 characters. Kept with the revocation.
    pub reason: String,
}

#[utoipa::path(get, path = "/api/v1/executions/{execution_id}/artifacts", tag = "artifacts", responses((status = 200, body = Vec<Artifact>)))]
pub async fn list_execution_artifacts(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<Vec<Artifact>>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    require_execution_view(&state, &auth, execution_id).await?;
    Ok(Json(
        state
            .store
            .list_execution_artifacts(auth.org_id, execution_id)
            .await?,
    ))
}

/// The artifact, for a caller who may see its execution. Anyone else gets the
/// answer for an artifact that does not exist.
async fn visible(state: &AppState, auth: &AuthContext, id: Uuid) -> Result<Artifact, ApiError> {
    let artifact = state
        .store
        .get_artifact(auth.org_id, id)
        .await?
        .ok_or_else(|| ApiError::not_found("artifact"))?;
    require_execution_view(state, auth, artifact.execution_id)
        .await
        .map_err(|error| match error.status() {
            status if status.is_client_error() => ApiError::not_found("artifact"),
            _ => error,
        })?;
    Ok(artifact)
}

#[utoipa::path(get, path = "/api/v1/artifacts/{artifact_id}", tag = "artifacts", responses((status = 200, body = ArtifactDetail)))]
pub async fn get_artifact(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<ArtifactDetail>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    let artifact = visible(&state, &auth, id).await?;
    let stored = state.store.artifact_content(auth.org_id, id).await?;
    let digest_matches = stored
        .as_deref()
        .map(|content| digest_of(content) == artifact.digest);
    // Content whose bytes no longer have their digest is not shown as the artifact.
    let content = stored
        .filter(|_| digest_matches == Some(true))
        .and_then(|content| serde_json::from_str(&content).ok());
    Ok(Json(ArtifactDetail {
        artifact,
        content,
        digest_matches,
    }))
}

/// Revoke an artifact: its content is removed and it is not to be used. What it
/// was and where it came from stay. It cannot be undone.
#[utoipa::path(post, path = "/api/v1/artifacts/{artifact_id}/revoke", tag = "artifacts", request_body = RevokeArtifact, responses((status = 200, body = Artifact)))]
pub async fn revoke_artifact(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<RevokeArtifact>,
) -> Result<Json<Artifact>, ApiError> {
    auth.require(Permission::ExecutionsCancel)?;
    let artifact = visible(&state, &auth, id).await?;
    require_execution_use(&state, &auth, artifact.execution_id).await?;
    let reason = body.reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new("reason", "give a reason of 1 to 500 characters"),
        ]));
    }
    let already = artifact.revoked_at.is_some();
    let revoked = state
        .store
        .revoke_artifact(auth.org_id, id, auth.user_id, reason)
        .await?
        .ok_or_else(|| ApiError::not_found("artifact"))?;
    if !already {
        audit::record(
            &state,
            &auth,
            "artifact.revoked",
            Some("artifact"),
            Some(id),
            serde_json::json!({
                "executionId": revoked.execution_id,
                "kind": revoked.kind,
                "digest": revoked.digest,
                "sizeBytes": revoked.size_bytes,
            }),
        )
        .await;
    }
    Ok(Json(revoked))
}

/// Acknowledge one exact internal report as the current recipient.
#[utoipa::path(post, path = "/api/v1/artifacts/{artifact_id}/accept-report", tag = "artifacts",
request_body = orbit_contracts::artifact::AcceptReport,
responses((status = 200, body = orbit_contracts::artifact::ReportAcceptance),(status=409,description="Report or digest unavailable",body=crate::error::ErrorEnvelope)))]
pub async fn accept_report(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<orbit_contracts::artifact::AcceptReport>,
) -> Result<Json<orbit_contracts::artifact::ReportAcceptance>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    auth.require(Permission::ExecutionsCreate)?;
    let artifact = visible(&state, &auth, id).await?;
    require_execution_use(&state, &auth, artifact.execution_id).await?;
    state
        .store
        .accept_report(auth.org_id, id, auth.user_id, &body.digest)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::conflict("report or digest unavailable"))
}
