//! Generic visibility sharing for shareable resources.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

use orbit_domain::ValidationIssue;
use orbit_security::license::FEATURE_RESOURCE_PERMISSIONS;
use orbit_security::{AuthContext, Permission};

use crate::audit;
use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Clone, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShareRequest {
    pub visibility: String,
    #[serde(default)]
    pub owner_team_id: Option<Uuid>,
}

fn may_target_team(access: &crate::access::AccessScope, team_id: Uuid) -> bool {
    access.is_privileged() || access.teams.contains_key(&team_id)
}

/// A resource may only be handed to an access team the caller belongs to (owners and
/// admins, who bypass access checks, may pick any team). A team the caller is not in is
/// reported exactly like a missing one.
async fn require_target_team(
    state: &AppState,
    auth: &AuthContext,
    access: &crate::access::AccessScope,
    team_id: Uuid,
) -> Result<(), ApiError> {
    match state.store.get_access_team(auth.org_id, team_id).await {
        Ok(_) if may_target_team(access, team_id) => Ok(()),
        Ok(_) | Err(orbit_store::StoreError::NotFound(_)) => {
            Err(ApiError::not_found("access team"))
        }
        Err(err) => Err(err.into()),
    }
}

/// The visibility is one of the three, and `team` names its team.
fn validate(body: &ShareRequest) -> Result<(), ApiError> {
    if !matches!(body.visibility.as_str(), "private" | "team" | "org") {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "visibility",
            "must be private, team or org",
        )]));
    }
    if body.visibility == "team" && body.owner_team_id.is_none() {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "ownerTeamId",
            "ownerTeamId is required for team visibility",
        )]));
    }
    Ok(())
}

/// The access of a new item, given with its create request as query parameters (#1021):
/// `POST /api/v1/agents?visibility=private`. The item is created with it, so nobody else
/// sees it first. Left out, the item is visible to the organization, as before.
///
/// They are query parameters because the bodies of the create requests are also the
/// export format (agents) or the shape of the PATCH body (teams, worker setups,
/// environment mappings), where access does not belong. Any other parameter is refused:
/// a misspelt one would otherwise create the item visible to everybody.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct NewItemAccess {
    /// `private`, `team` or `org`. Needs `settings:write` and the resource permissions
    /// feature, like the sharing endpoint.
    pub visibility: Option<String>,
    /// The access team that owns the item: one the caller belongs to. Required for `team`.
    pub owner_team_id: Option<Uuid>,
}

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for NewItemAccess {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        axum::extract::Query::<Self>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Query(access)| access)
            .map_err(|_| {
                ApiError::validation(vec![ValidationIssue::new(
                    "query",
                    "the only parameters are visibility (private, team or org) and ownerTeamId (the id of an access team), each once",
                )])
            })
    }
}

/// A create request's access after the checks of [`NewItemAccess::checked`].
pub(crate) struct NewAccess {
    /// Create the item through this handle: it writes the access with the item.
    pub store: orbit_store::Store,
    asked: Option<ShareRequest>,
}

impl NewItemAccess {
    /// Check what the request asks for by the rules of [`share`], before anything is
    /// stored. Without the parameters nothing is checked and nothing changes.
    pub(crate) async fn checked(
        self,
        state: &AppState,
        auth: &AuthContext,
    ) -> Result<NewAccess, ApiError> {
        let Some(visibility) = self.visibility else {
            if self.owner_team_id.is_some() {
                return Err(ApiError::validation(vec![ValidationIssue::new(
                    "visibility",
                    "visibility is required with ownerTeamId",
                )]));
            }
            return Ok(NewAccess {
                store: state.store.clone(),
                asked: None,
            });
        };
        let asked = ShareRequest {
            visibility,
            owner_team_id: self.owner_team_id,
        };
        auth.require(Permission::SettingsWrite)?;
        state.require_feature(FEATURE_RESOURCE_PERMISSIONS)?;
        validate(&asked)?;
        if let Some(team_id) = asked.owner_team_id {
            let access = crate::access::AccessScope::load(state, auth).await?;
            require_target_team(state, auth, &access, team_id).await?;
        }
        Ok(NewAccess {
            store: state
                .store
                .creating_with_access(&asked.visibility, asked.owner_team_id)?,
            asked: Some(asked),
        })
    }
}

impl NewAccess {
    /// The data of the item's `created` audit record, with the access it was created with.
    pub(crate) fn audited(&self, mut data: serde_json::Value) -> serde_json::Value {
        if let (Some(asked), Some(data)) = (&self.asked, data.as_object_mut()) {
            data.insert("visibility".into(), asked.visibility.clone().into());
            data.insert("ownerTeamId".into(), serde_json::json!(asked.owner_team_id));
        }
        data
    }
}

#[utoipa::path(patch, path = "/api/v1/sharing/{resource}/{resource_id}", tag = "sharing", request_body = ShareRequest, responses((status = 204)))]
pub async fn share(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((resource, resource_id)): Path<(String, Uuid)>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ShareRequest>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    state.require_feature(FEATURE_RESOURCE_PERMISSIONS)?;
    validate(&body)?;
    let (owner_user, owner_team, visibility) = state
        .store
        .resource_ownership(auth.org_id, &resource, resource_id)
        .await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(&resource, owner_user, owner_team, &visibility)?;
    if let Some(team_id) = body.owner_team_id {
        require_target_team(&state, &auth, &access, team_id).await?;
    }
    state
        .store
        .set_resource_visibility(
            auth.org_id,
            &resource,
            resource_id,
            &body.visibility,
            body.owner_team_id,
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "resource.shared",
        Some(&resource),
        Some(resource_id),
        serde_json::json!({
            "visibility": body.visibility,
            "ownerTeamId": body.owner_team_id,
        }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/sharing/{resource}/{resource_id}", tag = "sharing", responses((status = 200, body = ShareRequest)))]
pub async fn get(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((resource, resource_id)): Path<(String, Uuid)>,
) -> Result<Json<ShareRequest>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    let (owner_user, owner_team, visibility) = state
        .store
        .resource_ownership(auth.org_id, &resource, resource_id)
        .await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_view(&resource, owner_user, owner_team, &visibility)?;
    if resource == "triggers" {
        super::triggers::require_target_view(&state, auth.org_id, &access, resource_id).await?;
    }
    Ok(Json(ShareRequest {
        visibility,
        owner_team_id: owner_team,
    }))
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkShareRequest {
    pub ids: Vec<Uuid>,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub owner_team_id: Option<Uuid>,
    /// Explicitly clear the owning team when no ownerTeamId is sent.
    #[serde(default)]
    pub clear_owner_team: bool,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkShareFailure {
    pub id: Uuid,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkShareResponse {
    pub updated: Vec<Uuid>,
    pub failed: Vec<BulkShareFailure>,
}

/// Bulk visibility/ownership update for agents, skills and other shareable resources.
///
/// Partial success is intentional: one resource the caller cannot manage must not block
/// the rest, and the response says exactly which ids failed.
#[utoipa::path(patch, path = "/api/v1/sharing/{resource}/bulk", tag = "sharing", request_body = BulkShareRequest, responses((status = 200, body = BulkShareResponse)))]
pub async fn bulk_share(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(resource): Path<String>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<BulkShareRequest>,
) -> Result<Json<BulkShareResponse>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    state.require_feature(FEATURE_RESOURCE_PERMISSIONS)?;
    let ids: Vec<Uuid> = body
        .ids
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if ids.is_empty() || ids.len() > 500 {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "ids",
            "select between 1 and 500 resources",
        )]));
    }
    if let Some(visibility) = &body.visibility {
        if !matches!(visibility.as_str(), "private" | "team" | "org") {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "visibility",
                "must be private, team or org",
            )]));
        }
    }
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    if let Some(team_id) = body.owner_team_id {
        require_target_team(&state, &auth, &access, team_id).await?;
    }
    let mut updated = Vec::new();
    let mut failed = Vec::new();
    for id in ids {
        let result: Result<(), ApiError> = async {
            let (owner_user, owner_team, current_visibility) = state
                .store
                .resource_ownership(auth.org_id, &resource, id)
                .await?;
            access.require_manage(&resource, owner_user, owner_team, &current_visibility)?;
            let visibility = body
                .visibility
                .clone()
                .unwrap_or_else(|| current_visibility.clone());
            let owner_team_id = if body.clear_owner_team {
                None
            } else {
                body.owner_team_id.or(owner_team)
            };
            if visibility == "team" && owner_team_id.is_none() {
                return Err(ApiError::validation(vec![ValidationIssue::new(
                    "ownerTeamId",
                    "ownerTeamId is required for team visibility",
                )]));
            }
            state
                .store
                .set_resource_visibility(auth.org_id, &resource, id, &visibility, owner_team_id)
                .await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => updated.push(id),
            Err(error) => failed.push(BulkShareFailure {
                id,
                message: error.message,
            }),
        }
    }
    audit::record(
        &state,
        &auth,
        "resource.bulk_shared",
        Some(&resource),
        None,
        serde_json::json!({
            "updated": updated.len(),
            "failed": failed.len(),
            "visibility": body.visibility,
            "ownerTeamId": body.owner_team_id,
            "clearOwnerTeam": body.clear_owner_team,
        }),
    )
    .await;
    Ok(Json(BulkShareResponse { updated, failed }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::AccessScope;
    use orbit_domain::UserRole;

    fn scope(role: UserRole, teams: &[Uuid]) -> AccessScope {
        AccessScope {
            user_id: Uuid::now_v7(),
            role,
            teams: teams.iter().map(|id| (*id, "member".to_string())).collect(),
            team_isolation: true,
        }
    }

    #[test]
    fn owner_team_must_be_one_the_caller_belongs_to_unless_privileged() {
        let mine = Uuid::now_v7();
        let other = Uuid::now_v7();
        let member = scope(UserRole::Viewer, &[mine]);
        assert!(may_target_team(&member, mine));
        assert!(!may_target_team(&member, other));
        assert!(may_target_team(&scope(UserRole::Owner, &[]), other));
        assert!(may_target_team(&scope(UserRole::Admin, &[]), other));
    }
}
