//! Reusable environment mappings shared across worker profiles.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use uuid::Uuid;

use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use orbit_store::EnvMapping;

use crate::audit;
use crate::dto::EnvMappingView;
use crate::error::{ApiError, Found};
use crate::paging::{Page, PageQuery};
use crate::patch::{merge_patch, parse_patch, refuse_stale};
use crate::state::AppState;

#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnvMappingRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub mappings: serde_json::Value,
    /// PATCH only: the item's `updatedAt` as the client read it. When it changed since, the
    /// update is refused with 409 instead of overwriting the other change.
    #[serde(default)]
    pub expected_updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

fn validated(body: &EnvMappingRequest) -> Result<(String, String, serde_json::Value), ApiError> {
    let name = body.name.trim().to_string();
    let mut issues = Vec::new();
    if name.is_empty() {
        issues.push(ValidationIssue::new("name", "name is required"));
    }
    issues.extend(orbit_domain::name_length_issue("name", &name));
    let array = body.mappings.as_array().cloned().unwrap_or_default();
    if array.is_empty() {
        issues.push(ValidationIssue::new(
            "mappings",
            "at least one mapping is required",
        ));
    }
    for (index, item) in array.iter().enumerate() {
        // References only: an extra key (say `value`) would be stored and returned.
        if let Some(map) = item.as_object() {
            for key in map.keys() {
                if !orbit_store::INLINE_ENV_MAPPING_KEYS.contains(&key.as_str()) {
                    issues.push(ValidationIssue::new(
                        "mappings",
                        format!(
                            "mapping {index}: unknown field '{key}'; use envVar with connectionId, secretKey/secretRef or value"
                        ),
                    ));
                }
            }
        }
        let env_var = item.get("envVar").and_then(|v| v.as_str()).unwrap_or("");
        if env_var.trim().is_empty() {
            issues.push(ValidationIssue::new(
                "mappings",
                format!("mapping {index} is missing envVar"),
            ));
        }
        let has_connection = item.get("connectionId").and_then(|v| v.as_str()).is_some();
        let has_secret = item.get("secretKey").and_then(|v| v.as_str()).is_some()
            || item.get("secretRef").and_then(|v| v.as_str()).is_some();
        let has_value = item.get("value").is_some_and(|value| value.is_string());
        if !has_connection && !has_secret && !has_value {
            issues.push(ValidationIssue::new(
                "mappings",
                format!("mapping {index} needs connectionId, secretKey or value"),
            ));
        }
    }
    if !issues.is_empty() {
        return Err(ApiError::validation(issues));
    }
    Ok((
        name,
        body.description.trim().to_string(),
        normalize_mappings(&body.mappings),
    ))
}

/// Drop response-only markers and clear values before they are stored. The raw value is
/// written only to `env_mappings.mappings`; responses expose `hasValue` instead.
fn normalize_mappings(mappings: &serde_json::Value) -> serde_json::Value {
    let mut array = mappings.as_array().cloned().unwrap_or_default();
    for item in &mut array {
        if let Some(map) = item.as_object_mut() {
            map.remove("hasValue");
            if map.get("value").is_some_and(serde_json::Value::is_null) {
                map.remove("value");
            }
        }
    }
    serde_json::Value::Array(array)
}

/// A value is never returned, so an editor that sends an entry back without a source but
/// with `hasValue` keeps the value stored for the same variable name.
fn preserve_values(existing: &serde_json::Value, incoming: &mut serde_json::Value) {
    let old: std::collections::BTreeMap<String, serde_json::Value> = existing
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let name = item.get("envVar").and_then(|v| v.as_str())?.to_string();
            Some((name, item.clone()))
        })
        .collect();
    for item in incoming.as_array_mut().into_iter().flatten() {
        let Some(map) = item.as_object_mut() else {
            continue;
        };
        let has_source = map.get("connectionId").and_then(|v| v.as_str()).is_some()
            || map.get("secretKey").and_then(|v| v.as_str()).is_some()
            || map.get("secretRef").and_then(|v| v.as_str()).is_some()
            || map.get("value").is_some_and(|v| v.is_string());
        if has_source || map.get("hasValue").and_then(|v| v.as_bool()) != Some(true) {
            continue;
        }
        let Some(name) = map
            .get("envVar")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        else {
            continue;
        };
        if let Some(value) = old.get(&name).and_then(|old| old.get("value")) {
            map.insert("value".into(), value.clone());
        }
    }
}

/// Every secret and connection a mapping routes into worker env must belong to the
/// caller's org and be usable by the caller. Foreign and unknown references are reported
/// identically so the response never confirms that a secret exists elsewhere, and
/// nothing about secret values is ever included. Mappings that are in `kept` are not
/// checked: they were there before this change.
pub(super) async fn validate_references(
    state: &AppState,
    auth: &AuthContext,
    path: &str,
    mappings: &serde_json::Value,
    kept: &serde_json::Value,
) -> Result<(), ApiError> {
    let access = crate::access::AccessScope::load(state, auth).await?;
    let mut issues = Vec::new();
    for (index, item) in mappings
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        if kept.as_array().is_some_and(|kept| kept.contains(item)) {
            continue;
        }
        if let Some(value) = item.get("connectionId").and_then(|v| v.as_str()) {
            let usable = match Uuid::parse_str(value) {
                Ok(id) => {
                    let connection = state.store.get_connection(auth.org_id, id).await;
                    connection.found()?.is_some_and(|connection| {
                        access.can_use(
                            connection.owner_user_id,
                            connection.owner_team_id,
                            &connection.visibility,
                        )
                    })
                }
                Err(_) => false,
            };
            if !usable {
                issues.push(ValidationIssue::new(
                    path,
                    format!("mapping {index}: connection not found or not usable"),
                ));
            }
        }
        for field in ["secretRef", "secretKey"] {
            let Some(reference) = item.get(field).and_then(|v| v.as_str()) else {
                continue;
            };
            let usable = match state.store.secret_owner(auth.org_id, reference).await? {
                Some(owner) if owner.kind != "output" => access
                    .require_use(
                        "secret",
                        owner.owner_user_id,
                        owner.owner_team_id,
                        &owner.visibility,
                    )
                    .is_ok(),
                _ => false,
            };
            if !usable {
                issues.push(ValidationIssue::new(
                    path,
                    format!(
                        "mapping {index}: {field} does not reference a secret you can use in this organization"
                    ),
                ));
            }
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(issues))
    }
}

#[utoipa::path(get, path = "/api/v1/env-mappings", tag = "env-mappings", params(PageQuery), responses((status = 200, body = Page<EnvMappingView>)))]
pub async fn list(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<EnvMappingView>>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let mappings = state
        .store
        .list_env_mappings(auth.org_id, Some(&access.store_access()))
        .await?
        .into_iter()
        .map(|mapping| EnvMappingView::for_caller(mapping, &access))
        .collect();
    Ok(Json(Page::from_vec(mappings, &query, 100)?))
}

#[utoipa::path(post, path = "/api/v1/env-mappings", tag = "env-mappings", params(crate::handlers::sharing::NewItemAccess), request_body = EnvMappingRequest, responses((status = 201, body = EnvMappingView)))]
pub async fn create(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    new_access: crate::handlers::sharing::NewItemAccess,
    crate::extract::ApiJson(body): crate::extract::ApiJson<EnvMappingRequest>,
) -> Result<(StatusCode, Json<EnvMappingView>), ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let new_access = new_access.checked(&state, &auth).await?;
    let (name, description, mappings) = validated(&body)?;
    validate_references(
        &state,
        &auth,
        "mappings",
        &mappings,
        &serde_json::Value::Null,
    )
    .await?;
    let mapping = new_access
        .store
        .create_env_mapping(
            auth.org_id,
            Some(auth.user_id),
            &name,
            &description,
            &mappings,
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "env_mapping.created",
        Some("env_mapping"),
        Some(mapping.id),
        new_access.audited(serde_json::json!({ "name": mapping.name })),
    )
    .await;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    Ok((
        StatusCode::CREATED,
        Json(EnvMappingView::for_caller(mapping, &access)),
    ))
}

crate::handlers::partial_body!(
    /// The PATCH body of a variable set, for the OpenAPI document only: the fields of
    /// [`EnvMappingRequest`], none required (one left out keeps its stored value).
    UpdateEnvMappingRequest,
    EnvMappingRequest
);

#[utoipa::path(patch, path = "/api/v1/env-mappings/{mapping_id}", tag = "env-mappings", request_body(content = inline(UpdateEnvMappingRequest), description = "Any fields of the variable set to change"), responses((status = 200, body = EnvMappingView)))]
pub async fn update(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(mapping_id): Path<Uuid>,
    crate::extract::ApiJson(patch): crate::extract::ApiJson<serde_json::Value>,
) -> Result<Json<EnvMappingView>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let existing = state.store.get_env_mapping(auth.org_id, mapping_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "environment mapping",
        existing.owner_user_id,
        existing.owner_team_id,
        &existing.visibility,
    )?;
    let merged = merge_patch(
        serde_json::json!({
            "name": existing.name,
            "description": existing.description,
            "mappings": existing.mappings,
        }),
        patch,
        &["expectedUpdatedAt"],
    )?;
    let mut body: EnvMappingRequest = parse_patch(merged)?;
    refuse_stale(
        body.expected_updated_at,
        existing.updated_at,
        "variable set",
    )?;
    preserve_values(&existing.mappings, &mut body.mappings);
    let (name, description, mappings) = validated(&body)?;
    validate_references(&state, &auth, "mappings", &mappings, &existing.mappings).await?;
    let mapping = state
        .store
        .update_env_mapping(auth.org_id, mapping_id, &name, &description, &mappings)
        .await?;
    audit::record(
        &state,
        &auth,
        "env_mapping.updated",
        Some("env_mapping"),
        Some(mapping.id),
        serde_json::json!({ "name": mapping.name }),
    )
    .await;
    Ok(Json(EnvMappingView::for_caller(mapping, &access)))
}

#[utoipa::path(delete, path = "/api/v1/env-mappings/{mapping_id}", tag = "env-mappings", responses((status = 204), (status = 409, description = "Refused while agent teams or worker setups use the mapping; `details` lists them (path `usedBy`)", body = crate::error::ErrorEnvelope)))]
pub async fn delete(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(mapping_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let existing = state.store.get_env_mapping(auth.org_id, mapping_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "environment mapping",
        existing.owner_user_id,
        existing.owner_team_id,
        &existing.visibility,
    )?;
    state
        .store
        .delete_env_mapping(auth.org_id, mapping_id)
        .await?;
    audit::record(
        &state,
        &auth,
        "env_mapping.deleted",
        Some("env_mapping"),
        Some(mapping_id),
        serde_json::json!({}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/worker-profiles/{profile_id}/env-mappings", tag = "workers", params(PageQuery), responses((status = 200, body = Page<EnvMapping>)))]
pub async fn profile_mappings(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(profile_id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<EnvMapping>>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let profile = state
        .store
        .get_worker_profile(auth.org_id, profile_id)
        .await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_view(
        "worker setup",
        profile.owner_user_id,
        profile.owner_team_id,
        &profile.visibility,
    )?;
    let mut mappings = state
        .store
        .list_worker_profile_env_mappings(profile_id)
        .await?;
    mappings.retain(|mapping| {
        access.can_view(
            mapping.owner_user_id,
            mapping.owner_team_id,
            &mapping.visibility,
        )
    });
    Ok(Json(Page::from_vec(mappings, &query, 100)?))
}

/// Every mapping attached to a worker profile must be visible and usable by the caller.
/// Enforced before the profile write so an access change cannot expose a secret through
/// an existing attachment.
pub(crate) async fn validate_profile_mapping_ids(
    state: &AppState,
    auth: &AuthContext,
    ids: &[Uuid],
) -> Result<(), ApiError> {
    let access = crate::access::AccessScope::load(state, auth).await?;
    for id in ids {
        let mapping = state.store.get_env_mapping(auth.org_id, *id).await?;
        access.require_use(
            "environment mapping",
            mapping.owner_user_id,
            mapping.owner_team_id,
            &mapping.visibility,
        )?;
    }
    Ok(())
}
