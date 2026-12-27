use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_domain::{HarnessKind, ValidationIssue};
use orbit_security::{issue_worker_token, AuthContext, Permission};
use orbit_store::worker_profiles::{ProfileAttached, ProfileRest};
use orbit_store::WorkerProfile;

use crate::audit;
use crate::dto::WorkerProfileView;
use crate::error::{ApiError, Found};
use crate::paging::{Page, PageQuery};
use crate::patch::{merge_patch, parse_patch, refuse_stale};
use crate::state::AppState;
use crate::worker_tokens::{issue_profile_token, IssuedWorkerToken};

#[derive(Debug, Clone, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorkerProfileRequest {
    pub name: String,
    pub harness_kind: String,
    #[serde(default = "default_target")]
    pub target: String,
    #[serde(default = "default_driver")]
    pub execution_driver: String,
    #[serde(default)]
    pub image: String,
    #[serde(default = "default_tag")]
    pub image_tag: String,
    /// `all` (dynamic) or `selected`; omitted derives from agentIds for compatibility.
    #[serde(default)]
    pub agent_scope: Option<String>,
    #[serde(default)]
    pub agent_ids: Vec<Uuid>,
    #[serde(default)]
    pub auth_secret_name: Option<String>,
    /// Variable name -> value. A string sets or replaces the value; `null` keeps the
    /// stored value (422 when none is stored); a name left out is removed. Responses never
    /// contain values, only `{ "NAME": { "hasValue": bool } }`.
    #[serde(default)]
    #[schema(value_type = std::collections::BTreeMap<String, Option<String>>)]
    pub env: serde_json::Value,
    /// Inline references only: `envVar` plus `connectionId`, `secretKey` or `secretRef`.
    #[serde(default)]
    pub env_mappings: serde_json::Value,
    /// Reusable environment mapping IDs attached to this profile.
    #[serde(default)]
    pub env_mapping_ids: Vec<Uuid>,
    #[serde(default)]
    pub resources: serde_json::Value,
    /// Fixed number of worker pods for a long-lived Kubernetes setup (1..=20, default 1).
    #[serde(default = "default_replicas")]
    pub replicas: i32,
    /// Allow OpenCode's built-in Web Search tool. Default false for headless runs.
    #[serde(default)]
    pub allow_web_search: bool,
    /// Allow OpenCode's built-in WebFetch tool. Default false for headless runs.
    #[serde(default)]
    pub allow_web_fetch: bool,
    #[serde(default)]
    pub allow_glab: bool,
    #[serde(default)]
    pub allow_gh: bool,
    /// Native harness tool name -> allow|ask|deny (OpenCode permission map).
    #[serde(default)]
    pub native_tool_permissions: serde_json::Value,
    /// Catalog tool slugs (`GET /api/v1/worker-tools`) the launcher adds to this profile's
    /// workers. Adding an infrastructure tool takes an Owner.
    #[serde(default)]
    pub tools: Vec<String>,
    /// PATCH only: the item's `updatedAt` as the client read it. When it changed since, the
    /// update is refused with 409 instead of overwriting the other change.
    #[serde(default, skip_serializing)]
    pub expected_updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Validation for the fixed replica count of a worker setup.
pub(crate) fn replicas_issue(target: &str, replicas: i32) -> Option<ValidationIssue> {
    if !(1..=MAX_WORKER_REPLICAS).contains(&replicas) {
        return Some(ValidationIssue::new(
            "replicas",
            format!("replicas must be between 1 and {MAX_WORKER_REPLICAS}"),
        ));
    }
    if replicas > 1 && target != "kubernetes" {
        return Some(ValidationIssue::new(
            "replicas",
            "replicas above 1 requires target kubernetes",
        ));
    }
    None
}

fn default_replicas() -> i32 {
    1
}

pub const MAX_WORKER_REPLICAS: i32 = 20;

async fn require_profile_manage(
    state: &AppState,
    auth: &AuthContext,
    profile_id: Uuid,
) -> Result<WorkerProfile, ApiError> {
    let profile = state
        .store
        .get_worker_profile(auth.org_id, profile_id)
        .await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_manage(
        "worker setup",
        profile.owner_user_id,
        profile.owner_team_id,
        &profile.visibility,
    )?;
    Ok(profile)
}

/// Merge the requested `env` onto what is stored. Strings replace, `null` keeps the stored
/// value, names that are not sent are dropped. A value for a name the launcher sets, and
/// for one of the outbound policy, is refused; one stored before that rule is kept by
/// `null`, so the profile stays editable (it cannot be launched until the name is
/// dropped). Errors name the variable, never a value.
pub(crate) fn merge_profile_env(
    existing: Option<&serde_json::Value>,
    requested: &serde_json::Value,
) -> Result<serde_json::Value, ApiError> {
    let empty = serde_json::Map::new();
    let requested = match requested {
        serde_json::Value::Null => &empty,
        serde_json::Value::Object(map) => map,
        _ => {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "env",
                "must be an object of variable name -> value (or null to keep the stored value)",
            )]))
        }
    };
    let stored = existing.and_then(|value| value.as_object());
    let mut merged = serde_json::Map::new();
    let mut issues = Vec::new();
    for (name, value) in requested {
        let field = format!("env.{name}");
        if name.trim().is_empty() {
            issues.push(ValidationIssue::new(
                "env",
                "variable names must not be empty",
            ));
            continue;
        }
        match value {
            serde_json::Value::String(_)
                if orbit_contracts::RESERVED_WORKER_ENV.contains(&name.as_str())
                    || orbit_domain::is_outbound_policy_env(name) =>
            {
                issues.push(ValidationIssue::new(
                    field,
                    "is set by the worker launcher and cannot be set by a worker setup",
                ));
            }
            serde_json::Value::String(text) => {
                merged.insert(name.clone(), serde_json::Value::String(text.clone()));
            }
            serde_json::Value::Null => match stored.and_then(|map| map.get(name)) {
                // Older releases stored env as sent, so a kept value may not be a string.
                Some(kept @ serde_json::Value::String(_)) => {
                    merged.insert(name.clone(), kept.clone());
                }
                Some(_) => issues.push(ValidationIssue::new(
                    field,
                    "the stored value is not a string; send a string value",
                )),
                None => issues.push(ValidationIssue::new(
                    field,
                    "no stored value to keep; send a string value",
                )),
            },
            _ => issues.push(ValidationIssue::new(
                field,
                "must be a string, or null to keep the stored value",
            )),
        }
    }
    if issues.is_empty() {
        Ok(serde_json::Value::Object(merged))
    } else {
        Err(ApiError::validation(issues))
    }
}

/// Inline profile mappings carry references, never values. Literal values belong in a
/// reusable environment mapping; keeping this path reference-only also means a profile
/// response can be saved back without dropping a hidden value.
pub(crate) fn validate_inline_env_mappings(value: &serde_json::Value) -> Result<(), ApiError> {
    let items = match value {
        serde_json::Value::Null => return Ok(()),
        // Older installs stored `{}` for "none".
        serde_json::Value::Object(map) if map.is_empty() => return Ok(()),
        serde_json::Value::Array(items) => items,
        _ => {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "envMappings",
                "must be a list of mappings",
            )]))
        }
    };
    let mut issues = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(map) = item.as_object() else {
            issues.push(ValidationIssue::new(
                "envMappings",
                format!("mapping {index} must be an object"),
            ));
            continue;
        };
        for (key, field) in map {
            if key == "value" || key == "hasValue" {
                issues.push(ValidationIssue::new(
                    "envMappings",
                    format!(
                        "mapping {index}: inline mappings of a worker setup cannot hold a value; use a reusable environment mapping"
                    ),
                ));
            } else if !orbit_store::INLINE_ENV_MAPPING_KEYS.contains(&key.as_str()) {
                issues.push(ValidationIssue::new(
                    "envMappings",
                    format!(
                        "mapping {index}: unknown field '{key}'; mappings reference a connection or secret"
                    ),
                ));
            } else if !(field.is_null() || field.is_string()) {
                issues.push(ValidationIssue::new(
                    "envMappings",
                    format!("mapping {index}: '{key}' must be a string"),
                ));
            }
        }
        if map
            .get("envVar")
            .and_then(|v| v.as_str())
            .is_none_or(|v| v.trim().is_empty())
        {
            issues.push(ValidationIssue::new(
                "envMappings",
                format!("mapping {index} is missing envVar"),
            ));
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(issues))
    }
}

/// `authSecretName` must be a valid name allowed by the installer's list
/// (`ORBIT_WORKER_AUTH_SECRETS`); the launcher enforces the same rule at launch.
pub(crate) fn validate_auth_secret_name(name: Option<&str>) -> Result<(), ApiError> {
    let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) else {
        return Ok(());
    };
    orbit_domain::AuthSecretPolicy::from_env()
        .check(name)
        .map_err(|message| {
            ApiError::validation(vec![ValidationIssue::new("authSecretName", message)])
        })
}

/// Bind a harness auth Secret to a profile (#325). The name rule above only says which
/// Secrets are harness auth at all; it does not say whose. A profile editor may keep the
/// profile's current Secret or clear it, and may reuse a Secret already bound to another
/// profile they manage (they can mount it through that profile anyway). Binding any
/// other Secret, for example another team's, takes the owner or admin role on top of
/// `settings:write`, so in practice an Owner (the built-in Admin lacks `settings:write`).
pub(crate) async fn require_auth_secret_binding(
    state: &AppState,
    auth: &AuthContext,
    access: &crate::access::AccessScope,
    profile_id: Option<Uuid>,
    previous: Option<&str>,
    next: Option<&str>,
) -> Result<(), ApiError> {
    let normalize = |name: Option<&str>| {
        name.map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    };
    let Some(next) = normalize(next) else {
        return Ok(());
    };
    if normalize(previous).as_deref() == Some(next.as_str()) || access.is_privileged() {
        return Ok(());
    }
    let bound_elsewhere = state
        .store
        .list_worker_profiles(auth.org_id, None)
        .await?
        .into_iter()
        .any(|profile| {
            Some(profile.id) != profile_id
                && profile.auth_secret_name.as_deref().map(str::trim) == Some(next.as_str())
                && access.can_manage(profile.owner_user_id, profile.owner_team_id)
        });
    if bound_elsewhere {
        Ok(())
    } else {
        Err(ApiError::forbidden(format!(
            "authSecretName '{next}' is not bound to a worker setup you manage; an Owner must bind a new harness auth Secret"
        )))
    }
}

/// Catalog tools for a profile: known, allowed by the installer (`ORBIT_WORKER_TOOLS`),
/// each once. Returned in catalog order so comparisons and launches are stable.
pub(crate) fn validate_profile_tools(tools: &[String]) -> Result<Vec<String>, ApiError> {
    orbit_contracts::WorkerToolPolicy::from_env()
        .check(tools)
        .map_err(|problems| {
            ApiError::validation(
                problems
                    .into_iter()
                    .map(|message| ValidationIssue::new("tools", message))
                    .collect(),
            )
        })?;
    Ok(orbit_contracts::WORKER_TOOL_CATALOG
        .iter()
        .filter(|tool| tools.iter().any(|slug| slug == tool.slug))
        .map(|tool| tool.slug.to_string())
        .collect())
}

/// Infrastructure tools act with whatever credential the worker holds, so adding one
/// takes the role that binding a new harness auth Secret takes (in practice an Owner).
/// Keeping or removing one does not.
pub(crate) fn require_tool_grant(
    access: &crate::access::AccessScope,
    previous: &[String],
    next: &[String],
) -> Result<(), ApiError> {
    if access.is_privileged() {
        return Ok(());
    }
    let added: Vec<&str> = next
        .iter()
        .filter(|slug| !previous.contains(slug))
        .filter_map(|slug| orbit_contracts::catalog_worker_tool(slug))
        .filter(|tool| tool.risk == orbit_contracts::WorkerToolRisk::Infrastructure)
        .map(|tool| tool.slug)
        .collect();
    if added.is_empty() {
        Ok(())
    } else {
        Err(ApiError::forbidden(format!(
            "adding infrastructure tools ({}) to a worker setup takes an Owner",
            added.join(", ")
        )))
    }
}

fn default_target() -> String {
    "docker".into()
}
fn default_driver() -> String {
    "process".into()
}
fn default_tag() -> String {
    String::new()
}

fn resolve_agent_scope(requested: Option<&str>, agent_ids: &[Uuid]) -> Result<String, ApiError> {
    match requested.map(str::trim) {
        Some("all") => Ok("all".into()),
        // An allowlist with no agent on it serves no agent; a profile like that is not
        // finished (the editor marks it so), and it used to serve every agent.
        Some("selected") if agent_ids.is_empty() => {
            Err(ApiError::validation(vec![ValidationIssue::new(
                "agentIds",
                "choose at least one agent, or use agentScope 'all'",
            )]))
        }
        Some("selected") => Ok("selected".into()),
        Some("") | None => Ok(if agent_ids.is_empty() {
            "all".into()
        } else {
            "selected".into()
        }),
        Some(other) => Err(ApiError::bad_request(format!(
            "agentScope must be 'all' or 'selected', got '{other}'"
        ))),
    }
}

pub(crate) fn validate_native_tool_permissions(value: &serde_json::Value) -> Result<(), ApiError> {
    let Some(map) = value.as_object() else {
        if value.is_null() {
            return Ok(());
        }
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new(
                "nativeToolPermissions",
                "must be an object of tool -> allow|ask|deny",
            ),
        ]));
    };
    for (tool, decision) in map {
        if tool.trim().is_empty() || !matches!(decision.as_str(), Some("allow" | "ask" | "deny")) {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new(
                    "nativeToolPermissions",
                    format!("invalid permission for tool '{tool}'"),
                ),
            ]));
        }
    }
    Ok(())
}

/// A profile's resources with defaults, checked for a worker on `target` (a docker
/// worker's CPU limit must be one Docker accepts).
pub(crate) fn resolve_worker_resources(
    value: &serde_json::Value,
    target: &str,
) -> Result<serde_json::Value, ApiError> {
    let resources: orbit_domain::WorkerResources =
        if value.is_null() || value.as_object().is_some_and(|object| object.is_empty()) {
            orbit_domain::WorkerResources::defaults()
        } else {
            serde_json::from_value(value.clone()).map_err(|error| {
                ApiError::validation(vec![orbit_domain::ValidationIssue::new(
                    "resources",
                    format!("invalid worker resources: {error}"),
                )])
            })?
        }
        .with_defaults();
    let issues = resources.validate_for_target(target);
    if !issues.is_empty() {
        return Err(ApiError::validation(
            issues
                .into_iter()
                .map(|issue| orbit_domain::ValidationIssue::new("resources", issue))
                .collect(),
        ));
    }
    serde_json::to_value(resources).map_err(|error| ApiError::internal(error.to_string()))
}

#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerBootstrap {
    pub docker: String,
    pub compose: String,
    pub kubernetes: String,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorkerTokenRequest {
    pub name: String,
    #[serde(default)]
    pub harnesses: Vec<String>,
    #[serde(default)]
    pub profile_id: Option<Uuid>,
}

#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerTokenView {
    pub id: Uuid,
    pub name: String,
    pub profile_id: Option<Uuid>,
    pub harnesses: Vec<String>,
    pub token_prefix: String,
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_used_at: Option<chrono::DateTime<chrono::Utc>>,
    pub revoked_at: Option<chrono::DateTime<chrono::Utc>>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[utoipa::path(post, path = "/api/v1/worker-profiles/{profile_id}/token", tag = "workers", responses((status = 200, body = IssuedWorkerToken)))]
pub async fn rotate_token(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(profile_id): Path<Uuid>,
) -> Result<Json<IssuedWorkerToken>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let profile = require_profile_manage(&state, &auth, profile_id).await?;
    let issued = issue_profile_token(&state, auth.org_id, &profile, true).await?;
    audit::record(
        &state,
        &auth,
        "worker_token.rotated",
        Some("worker_token"),
        Some(issued.token_id),
        serde_json::json!({ "profileId": profile.id, "name": issued.name }),
    )
    .await;
    Ok(Json(issued))
}

#[utoipa::path(post, path = "/api/v1/worker-tokens", tag = "workers", request_body = CreateWorkerTokenRequest, responses((status = 201, body = IssuedWorkerToken)))]
pub async fn create_token(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateWorkerTokenRequest>,
) -> Result<(StatusCode, Json<IssuedWorkerToken>), ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let profile = match body.profile_id {
        Some(profile_id) => Some(require_profile_manage(&state, &auth, profile_id).await?),
        None => {
            // An org-wide token (no profile) can claim any team's executions.
            if !crate::access::AccessScope::load(&state, &auth)
                .await?
                .is_privileged()
            {
                return Err(ApiError::forbidden(
                    "only an Owner can create an organization-wide worker token",
                ));
            }
            None
        }
    };
    if body.name.trim().is_empty() {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "name",
            "name must not be empty",
        )]));
    }
    if let Some(issue) = orbit_domain::name_length_issue("name", &body.name) {
        return Err(ApiError::validation(vec![issue]));
    }
    let mut harnesses = body.harnesses;
    if let Some(profile) = &profile {
        harnesses = vec![profile.harness_kind.clone()];
    }
    harnesses.sort();
    harnesses.dedup();
    if harnesses.is_empty() {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "harnesses",
            "at least one harness is required",
        )]));
    }
    // A token for a harness kind that does not exist can never claim anything (#438).
    let unknown: Vec<ValidationIssue> = harnesses
        .iter()
        .filter_map(|kind| crate::preflight::parse_harness_issue("harnesses", kind).err())
        .collect();
    if !unknown.is_empty() {
        return Err(ApiError::validation(unknown));
    }
    let issued = issue_worker_token();
    let record = state
        .store
        .create_worker_token_with_expiry(
            auth.org_id,
            body.profile_id,
            body.name.trim(),
            &issued.prefix,
            &issued.hash,
            &harnesses,
            Some(crate::worker_tokens::worker_token_expiry()),
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "worker_token.created",
        Some("worker_token"),
        Some(record.id),
        serde_json::json!({ "name": record.name, "harnesses": record.harnesses }),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(IssuedWorkerToken {
            token: issued.token,
            token_id: record.id,
            profile_id: record.profile_id,
            harnesses: record.harnesses,
            name: record.name,
        }),
    ))
}

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct WorkerTokenListQuery {
    /// Include revoked tokens. Off by default; revoked tokens can be viewed when needed.
    pub include_revoked: Option<bool>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

impl WorkerTokenListQuery {
    fn page(&self) -> PageQuery {
        PageQuery {
            limit: self.limit,
            cursor: self.cursor.clone(),
        }
    }
}

#[utoipa::path(get, path = "/api/v1/worker-tokens", tag = "workers", params(WorkerTokenListQuery), responses((status = 200, body = Page<WorkerTokenView>)))]
pub async fn list_tokens(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<WorkerTokenListQuery>,
) -> Result<Json<Page<WorkerTokenView>>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    // Tokens follow the visibility of their profile; org-wide tokens are privileged-only.
    let visible_profiles: std::collections::HashSet<Uuid> = state
        .store
        .list_worker_profiles(auth.org_id, Some(&access.store_access()))
        .await?
        .into_iter()
        .map(|profile| profile.id)
        .collect();
    let tokens = state
        .store
        .list_worker_tokens(auth.org_id, query.include_revoked.unwrap_or(false))
        .await?
        .into_iter()
        .filter(|record| match record.profile_id {
            Some(id) => visible_profiles.contains(&id),
            None => access.is_privileged(),
        })
        .map(|record| WorkerTokenView {
            id: record.id,
            name: record.name,
            profile_id: record.profile_id,
            harnesses: record.harnesses,
            token_prefix: record.token_prefix,
            expires_at: record.expires_at,
            last_used_at: record.last_used_at,
            revoked_at: record.revoked_at,
            created_at: record.created_at,
        })
        .collect();
    Ok(Json(Page::from_vec(tokens, &query.page(), 100)?))
}

#[utoipa::path(delete, path = "/api/v1/worker-tokens/{token_id}", tag = "workers", responses((status = 204)))]
pub async fn revoke_token(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(token_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let token = state.store.get_worker_token(auth.org_id, token_id).await?;
    match token.profile_id {
        Some(profile_id) => {
            require_profile_manage(&state, &auth, profile_id).await?;
        }
        None => {
            if !crate::access::AccessScope::load(&state, &auth)
                .await?
                .is_privileged()
            {
                return Err(ApiError::not_found("worker token"));
            }
        }
    }
    state
        .store
        .revoke_worker_token(auth.org_id, token_id)
        .await?;
    audit::record(
        &state,
        &auth,
        "worker_token.revoked",
        Some("worker_token"),
        Some(token_id),
        serde_json::json!({ "profileId": token.profile_id, "name": token.name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/worker-profiles", tag = "workers", params(PageQuery), responses((status = 200, body = Page<WorkerProfileView>)))]
pub async fn list_profiles(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<WorkerProfileView>>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let profiles = state
        .store
        .list_worker_profiles(auth.org_id, Some(&access.store_access()))
        .await?
        .into_iter()
        .map(|profile| WorkerProfileView::for_caller(profile, &access))
        .collect();
    Ok(Json(Page::from_vec(profiles, &query, 100)?))
}

/// Which harness auth Secret names a profile may use, so an editor can offer them
/// instead of asking the user to remember what the installer allowed.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerAuthSecrets {
    /// The installer's allowlist (`ORBIT_WORKER_AUTH_SECRETS`): exact names, or `prefix*`.
    pub patterns: Vec<String>,
    /// Names already bound to worker profiles the caller can see, sorted.
    pub in_use: Vec<String>,
}

#[utoipa::path(get, path = "/api/v1/worker-profiles/auth-secrets", tag = "workers", responses((status = 200, body = WorkerAuthSecrets)))]
pub async fn auth_secrets(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<WorkerAuthSecrets>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let in_use: std::collections::BTreeSet<String> = state
        .store
        .list_worker_profiles(auth.org_id, Some(&access.store_access()))
        .await?
        .into_iter()
        .filter_map(|profile| profile.auth_secret_name)
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    Ok(Json(WorkerAuthSecrets {
        patterns: orbit_domain::AuthSecretPolicy::from_env()
            .patterns()
            .to_vec(),
        in_use: in_use.into_iter().collect(),
    }))
}

/// Env names the launcher would refuse at start (`valid_env_name` in the launcher: a
/// letter or `_`, then letters, digits or `_`), refused when a value is saved for one.
/// A name stored before this rule and kept with `null` stays, so the profile remains
/// editable. Empty names are left to [`merge_profile_env`].
pub(super) fn validate_env_names(requested: &serde_json::Value) -> Result<(), ApiError> {
    let Some(requested) = requested.as_object() else {
        return Ok(());
    };
    let valid = |name: &str| {
        let mut chars = name.chars();
        matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let issues: Vec<ValidationIssue> = requested
        .iter()
        .filter(|(name, value)| value.is_string() && !name.trim().is_empty() && !valid(name))
        .map(|(name, _)| {
            ValidationIssue::new(
                format!("env.{name}"),
                "must start with a letter or _ and contain only letters, digits and _",
            )
        })
        .collect();
    if issues.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(issues))
    }
}

/// What creating and updating a profile store from a request after the same checks:
/// target, execution driver, name, agents the caller can see, and the resolved image,
/// agent scope and resources.
struct ResolvedProfile {
    harness: HarnessKind,
    image: String,
    image_tag: String,
    replicas: i32,
    agent_scope: String,
    resources: serde_json::Value,
}

async fn resolve_profile(
    state: &AppState,
    auth: &AuthContext,
    access: &crate::access::AccessScope,
    body: &CreateWorkerProfileRequest,
) -> Result<ResolvedProfile, ApiError> {
    let harness = HarnessKind::from_str_compat(&body.harness_kind)?;
    if !matches!(body.target.as_str(), "local" | "docker" | "kubernetes") {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "target",
            "must be local, docker or kubernetes",
        )]));
    }
    if !matches!(body.execution_driver.as_str(), "process" | "docker") {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "executionDriver",
            "must be process or docker",
        )]));
    }
    let mut issues = Vec::new();
    if body.name.trim().is_empty() {
        issues.push(ValidationIssue::new("name", "name is required"));
    }
    issues.extend(orbit_domain::name_length_issue("name", &body.name));
    if let Some(issue) = replicas_issue(&body.target, body.replicas) {
        issues.push(issue);
    }
    for agent_id in &body.agent_ids {
        let agent = state.store.get_agent(auth.org_id, *agent_id).await;
        match agent.found()? {
            Some(agent)
                if access.can_view(agent.owner_user_id, agent.owner_team_id, &agent.visibility) => {
            }
            Some(_) => issues.push(ValidationIssue::new(
                "agentIds",
                format!("agent '{agent_id}' is not visible to you"),
            )),
            None => issues.push(ValidationIssue::new(
                "agentIds",
                format!("unknown agent '{agent_id}'"),
            )),
        }
    }
    if !issues.is_empty() {
        return Err(ApiError::validation(issues));
    }
    let image = if body.image.trim().is_empty() {
        crate::images::default_image(harness)
    } else {
        body.image.trim().to_string()
    };
    // Empty tag follows the current platform image tag at launch time.
    let image_tag = body.image_tag.trim().to_string();
    let agent_scope = resolve_agent_scope(body.agent_scope.as_deref(), &body.agent_ids)?;
    let resources = resolve_worker_resources(&body.resources, &body.target)?;
    Ok(ResolvedProfile {
        harness,
        image,
        image_tag,
        replicas: body.replicas,
        agent_scope,
        resources,
    })
}

#[utoipa::path(post, path = "/api/v1/worker-profiles", tag = "workers", params(crate::handlers::sharing::NewItemAccess), request_body = CreateWorkerProfileRequest, responses((status = 201, body = WorkerProfileView)))]
pub async fn create_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    new_access: crate::handlers::sharing::NewItemAccess,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateWorkerProfileRequest>,
) -> Result<(StatusCode, Json<WorkerProfileView>), ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let new_access = new_access.checked(&state, &auth).await?;
    validate_native_tool_permissions(&body.native_tool_permissions)?;
    validate_auth_secret_name(body.auth_secret_name.as_deref())?;
    validate_inline_env_mappings(&body.env_mappings)?;
    let tools = validate_profile_tools(&body.tools)?;
    validate_env_names(&body.env)?;
    let env = merge_profile_env(None, &body.env)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    require_tool_grant(&access, &[], &tools)?;
    require_auth_secret_binding(
        &state,
        &auth,
        &access,
        None,
        None,
        body.auth_secret_name.as_deref(),
    )
    .await?;
    crate::handlers::env_mappings::validate_references(
        &state,
        &auth,
        "envMappings",
        &body.env_mappings,
        &serde_json::Value::Null,
    )
    .await?;
    crate::handlers::env_mappings::validate_profile_mapping_ids(
        &state,
        &auth,
        &body.env_mapping_ids,
    )
    .await?;
    // Worker seats are consumed by running launches, not by enabled profile definitions;
    // launch_profile_internal enforces the limit when a worker is actually started.
    let ResolvedProfile {
        harness,
        image,
        image_tag,
        replicas,
        agent_scope,
        resources,
    } = resolve_profile(&state, &auth, &access, &body).await?;
    let profile = new_access
        .store
        .create_worker_profile(
            auth.org_id,
            Some(auth.user_id),
            body.name.trim(),
            harness.as_str(),
            &body.target,
            &body.execution_driver,
            &image,
            &image_tag,
            &agent_scope,
            &body.agent_ids,
            body.auth_secret_name.as_deref(),
            &env,
            &body.env_mappings,
            &resources,
            body.allow_web_search,
            body.allow_web_fetch,
            body.allow_glab,
            body.allow_gh,
            ProfileRest {
                native_tool_permissions: &body.native_tool_permissions,
                attached: Some(ProfileAttached {
                    replicas,
                    tools: &tools,
                    env_mapping_ids: &body.env_mapping_ids,
                }),
            },
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "worker_profile.created",
        Some("worker_profile"),
        Some(profile.id),
        new_access.audited(serde_json::json!({ "name": profile.name, "harness": profile.harness_kind, "target": profile.target })),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(WorkerProfileView::for_caller(profile, &access)),
    ))
}

/// Stored profile as a request body. Env values are write-only, so each stored name is
/// represented by `null`: with no `env` in the PATCH body every stored value is kept.
fn stored_profile_request(profile: &WorkerProfile, env_mapping_ids: &[Uuid]) -> serde_json::Value {
    let env = profile
        .env
        .as_object()
        .map(|map| {
            map.keys()
                .map(|name| (name.clone(), serde_json::Value::Null))
                .collect::<serde_json::Map<_, _>>()
        })
        .unwrap_or_default();
    serde_json::json!({
        "name": profile.name,
        "harnessKind": profile.harness_kind,
        "target": profile.target,
        "executionDriver": profile.execution_driver,
        "image": profile.image,
        "imageTag": profile.image_tag,
        "agentScope": profile.agent_scope,
        "agentIds": profile.agent_ids,
        "authSecretName": profile.auth_secret_name,
        "env": env,
        "envMappings": profile.env_mappings,
        "envMappingIds": env_mapping_ids,
        "resources": profile.resources,
        "replicas": profile.replicas,
        "allowWebSearch": profile.allow_web_search,
        "allowWebFetch": profile.allow_web_fetch,
        "allowGlab": profile.allow_glab,
        "allowGh": profile.allow_gh,
        "nativeToolPermissions": profile.native_tool_permissions,
        "tools": profile.tools,
    })
}

crate::handlers::partial_body!(
    /// The PATCH body of a worker profile, for the OpenAPI document only: the fields of
    /// [`CreateWorkerProfileRequest`], none required (one left out keeps its stored value).
    UpdateWorkerProfileRequest,
    CreateWorkerProfileRequest
);

#[utoipa::path(patch, path = "/api/v1/worker-profiles/{profile_id}", tag = "workers", request_body(content = inline(UpdateWorkerProfileRequest), description = "Any fields of the profile to change"), responses((status = 200, body = WorkerProfileView)))]
pub async fn update_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(profile_id): Path<Uuid>,
    crate::extract::ApiJson(patch): crate::extract::ApiJson<serde_json::Value>,
) -> Result<Json<WorkerProfileView>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let existing = state
        .store
        .get_worker_profile(auth.org_id, profile_id)
        .await?;
    // Access first: a profile the caller cannot see is not found, whatever the patch.
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "worker setup",
        existing.owner_user_id,
        existing.owner_team_id,
        &existing.visibility,
    )?;
    let mut attached_before: Vec<Uuid> = state
        .store
        .list_worker_profile_env_mappings(profile_id)
        .await?
        .into_iter()
        .map(|mapping| mapping.id)
        .collect();
    attached_before.sort();
    let merged = merge_patch(
        stored_profile_request(&existing, &attached_before),
        patch,
        &["expectedUpdatedAt"],
    )?;
    let body: CreateWorkerProfileRequest = parse_patch(merged)?;
    refuse_stale(
        body.expected_updated_at,
        existing.updated_at,
        "worker setup",
    )?;
    validate_native_tool_permissions(&body.native_tool_permissions)?;
    validate_auth_secret_name(body.auth_secret_name.as_deref())?;
    validate_inline_env_mappings(&body.env_mappings)?;
    let tools = validate_profile_tools(&body.tools)?;
    require_tool_grant(&access, &existing.tools, &tools)?;
    require_auth_secret_binding(
        &state,
        &auth,
        &access,
        Some(profile_id),
        existing.auth_secret_name.as_deref(),
        body.auth_secret_name.as_deref(),
    )
    .await?;
    validate_env_names(&body.env)?;
    let env = merge_profile_env(Some(&existing.env), &body.env)?;
    crate::handlers::env_mappings::validate_references(
        &state,
        &auth,
        "envMappings",
        &body.env_mappings,
        &existing.env_mappings,
    )
    .await?;
    crate::handlers::env_mappings::validate_profile_mapping_ids(
        &state,
        &auth,
        &body.env_mapping_ids,
    )
    .await?;
    // Worker seats are consumed by running launches, not by enabled profile definitions;
    // launch_profile_internal enforces the limit when a worker is actually started.
    let ResolvedProfile {
        harness,
        image,
        image_tag,
        replicas,
        agent_scope,
        resources,
    } = resolve_profile(&state, &auth, &access, &body).await?;
    let profile = state
        .store
        .update_worker_profile(
            auth.org_id,
            profile_id,
            body.name.trim(),
            harness.as_str(),
            &body.target,
            &body.execution_driver,
            &image,
            &image_tag,
            &agent_scope,
            &body.agent_ids,
            body.auth_secret_name.as_deref(),
            &env,
            &body.env_mappings,
            &resources,
            body.allow_web_search,
            body.allow_web_fetch,
            body.allow_glab,
            body.allow_gh,
            ProfileRest {
                native_tool_permissions: &body.native_tool_permissions,
                attached: Some(ProfileAttached {
                    replicas,
                    tools: &tools,
                    env_mapping_ids: &body.env_mapping_ids,
                }),
            },
        )
        .await
        .map_err(|error| {
            if error.is_unique_violation() {
                ApiError::conflict(format!(
                    "worker setup '{}' already exists",
                    body.name.trim()
                ))
            } else {
                error.into()
            }
        })?;
    let mut attached_after: Vec<Uuid> = state
        .store
        .list_worker_profile_env_mappings(profile_id)
        .await?
        .into_iter()
        .map(|mapping| mapping.id)
        .collect();
    attached_after.sort();
    let restart_required = attached_before != attached_after
        || existing.harness_kind != profile.harness_kind
        || existing.target != profile.target
        || existing.execution_driver != profile.execution_driver
        || existing.image != profile.image
        || existing.image_tag != profile.image_tag
        || existing.agent_scope != profile.agent_scope
        || existing.agent_ids != profile.agent_ids
        || existing.auth_secret_name != profile.auth_secret_name
        || existing.env != profile.env
        || existing.env_mappings != profile.env_mappings
        || existing.resources != profile.resources
        || existing.replicas != profile.replicas
        || existing.tools != profile.tools;
    if restart_required {
        let marked = state
            .store
            .mark_profile_launches_relaunch_required(auth.org_id, profile.id)
            .await?;
        if marked > 0 {
            tracing::info!(
                profile_id = %profile.id,
                launches = marked,
                "worker setup changed; relaunch required"
            );
        }
    }
    audit::record(
        &state,
        &auth,
        "worker_profile.updated",
        Some("worker_profile"),
        Some(profile.id),
        serde_json::json!({
            "name": profile.name,
            "harness": profile.harness_kind,
            "target": profile.target,
            "relaunchRequired": restart_required,
        }),
    )
    .await;
    Ok(Json(WorkerProfileView::for_caller(profile, &access)))
}

#[utoipa::path(get, path = "/api/v1/worker-profiles/{profile_id}", tag = "workers", responses((status = 200, body = WorkerProfileView)))]
pub async fn get_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(profile_id): Path<Uuid>,
) -> Result<Json<WorkerProfileView>, ApiError> {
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
    Ok(Json(WorkerProfileView::for_caller(profile, &access)))
}

#[utoipa::path(post, path = "/api/v1/worker-profiles/{profile_id}/enable", tag = "workers", responses((status = 200, body = WorkerProfileView)))]
pub async fn enable_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(profile_id): Path<Uuid>,
) -> Result<Json<WorkerProfileView>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    require_profile_manage(&state, &auth, profile_id).await?;
    let profile = state
        .store
        .set_worker_profile_enabled(auth.org_id, profile_id, true)
        .await?;
    audit::record(
        &state,
        &auth,
        "worker_profile.enabled",
        Some("worker_profile"),
        Some(profile_id),
        serde_json::json!({ "name": profile.name }),
    )
    .await;
    Ok(Json(WorkerProfileView {
        profile,
        can_manage: true,
    }))
}

#[utoipa::path(post, path = "/api/v1/worker-profiles/{profile_id}/disable", tag = "workers", responses((status = 200, body = WorkerProfileView)))]
pub async fn disable_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(profile_id): Path<Uuid>,
) -> Result<Json<WorkerProfileView>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    require_profile_manage(&state, &auth, profile_id).await?;
    let profile = state
        .store
        .set_worker_profile_enabled(auth.org_id, profile_id, false)
        .await?;
    audit::record(
        &state,
        &auth,
        "worker_profile.disabled",
        Some("worker_profile"),
        Some(profile_id),
        serde_json::json!({ "name": profile.name }),
    )
    .await;
    Ok(Json(WorkerProfileView {
        profile,
        can_manage: true,
    }))
}

#[utoipa::path(delete, path = "/api/v1/worker-profiles/{profile_id}", tag = "workers", responses((status = 204), (status = 409)))]
pub async fn delete_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(profile_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let profile = require_profile_manage(&state, &auth, profile_id).await?;
    if profile.enabled {
        return Err(ApiError::conflict(
            "disable the worker setup before deleting it",
        ));
    }
    state
        .store
        .delete_worker_profile(auth.org_id, profile_id)
        .await?;
    audit::record(
        &state,
        &auth,
        "worker_profile.deleted",
        Some("worker_profile"),
        Some(profile_id),
        serde_json::json!({ "name": profile.name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// A profile's resources with defaults, the Docker `--cpus` and `--memory` values, and a
/// note when a limit is left out of the Docker and Compose snippets.
type DockerLimits = (
    orbit_domain::WorkerResources,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// [`DockerLimits`] for the bootstrap snippets of a profile on `target`. A stored limit
/// that does not parse is a validation error naming the field: skipping it would print a
/// command that starts a worker without that limit. The launcher refuses such a launch
/// too. So is a CPU limit below Docker's minimum on a docker profile; another profile
/// keeps it for Kubernetes, and its Docker and Compose snippets leave it out with a note.
fn docker_limits(resources: &serde_json::Value, target: &str) -> Result<DockerLimits, ApiError> {
    let resources = serde_json::from_value::<orbit_domain::WorkerResources>(resources.clone())
        .unwrap_or_default()
        .with_defaults();
    let mut issues = Vec::new();
    let mut note = None;
    let cpu = resources.limits.cpu.as_deref().and_then(|cpu| {
        let millis = orbit_domain::parse_cpu_millis(cpu);
        if millis.is_none() {
            issues.push(ValidationIssue::new(
                "resources.limits.cpu",
                "is not a CPU quantity such as 500m or 1; save the setup with a valid value",
            ));
        }
        match millis {
            Some(millis) if millis >= orbit_domain::DOCKER_MIN_CPU_MILLIS => {
                Some(format!("{}", millis as f64 / 1000.0))
            }
            Some(_) if target == "docker" => {
                issues.push(ValidationIssue::new(
                    "resources.limits.cpu",
                    "is below 10m (0.01 CPU), the least Docker accepts; save the setup with a higher limit",
                ));
                None
            }
            Some(_) => {
                note = Some(format!(
                    "The Docker and Compose snippets set no CPU limit: resources.limits.cpu ({cpu}) is below 10m (0.01 CPU), the least Docker accepts."
                ));
                None
            }
            None => None,
        }
    });
    let memory = resources.limits.memory.as_deref().and_then(|memory| {
        let bytes = orbit_domain::parse_memory_bytes(memory);
        if bytes.is_none() {
            issues.push(ValidationIssue::new(
                "resources.limits.memory",
                "is not a memory quantity such as 256Mi or 1Gi; save the setup with a valid value",
            ));
        }
        bytes.map(|bytes| bytes.to_string())
    });
    if issues.is_empty() {
        Ok((resources, cpu, memory, note))
    } else {
        Err(ApiError::validation(issues))
    }
}

/// The Compose `cpus` and `mem_limit` lines: Docker's values (`0.5`, bytes), not the
/// Kubernetes quantities (`500m`, `256Mi`), which Compose does not read.
fn compose_limits(cpu: Option<&str>, memory: Option<&str>) -> String {
    let mut lines = String::new();
    if let Some(cpu) = cpu {
        lines.push_str(&format!("    cpus: {cpu}\n"));
    }
    if let Some(memory) = memory {
        lines.push_str(&format!("    mem_limit: {memory}\n"));
    }
    lines
}

/// The API addresses the bootstrap snippets hand to a worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BootstrapApiUrls {
    /// `ORBIT_API_URL` in the Docker and Compose snippets.
    pub container: String,
    /// The container address stands in for a loopback public address, so the snippets
    /// must map `host.docker.internal` to the Docker host.
    pub host_gateway: bool,
    /// `ORBIT_API_URL` in the Kubernetes manifest.
    pub kubernetes: String,
}

/// The name Docker gives a container for the machine it runs on.
const DOCKER_HOST_NAME: &str = "host.docker.internal";

/// Added to the bootstrap note when the rewritten address is `https`: the certificate was
/// issued for the loopback name, so the worker refuses it under the Docker host name.
const HTTPS_HOST_GATEWAY_NOTE: &str = " The address uses https and the certificate is for the name in the public address, not for host.docker.internal, so the worker will refuse the connection. Set ORBIT_API_URL to an address the certificate names, or to the plain http port of the API on this machine.";

/// Which API address each bootstrap snippet uses.
///
/// - Docker and Compose: the installation's public address (`ORBIT_PUBLIC_BASE_URL`). When
///   its host is loopback (`localhost`, `*.localhost`, `127.0.0.0/8`, `::1`) a container
///   cannot use it, because loopback inside a container is the container. Only then the
///   host becomes `host.docker.internal` (scheme, port and path are kept), which reaches
///   an API on the same Docker host.
/// - Kubernetes: the in-cluster address launched workers get (`ORBIT_WORKER_API_URL`). The
///   public address of a chart install goes through the web proxy, which refuses the
///   worker routes, and a pod never reaches `host.docker.internal`.
pub(crate) fn bootstrap_api_urls(public_base_url: &str, worker_api_url: &str) -> BootstrapApiUrls {
    let public = public_base_url.trim().trim_end_matches('/');
    let kubernetes = worker_api_url.trim().trim_end_matches('/').to_string();
    let rewritten = reqwest::Url::parse(public).ok().and_then(|mut url| {
        let host = url.host_str()?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let loopback = match host.parse::<std::net::IpAddr>() {
            Ok(address) => address.is_loopback(),
            Err(_) => {
                let name = host.trim_end_matches('.').to_ascii_lowercase();
                name == "localhost" || name.ends_with(".localhost")
            }
        };
        if !loopback {
            return None;
        }
        url.set_host(Some(DOCKER_HOST_NAME)).ok()?;
        Some(url.as_str().trim_end_matches('/').to_string())
    });
    match rewritten {
        Some(container) => BootstrapApiUrls {
            container,
            host_gateway: true,
            kubernetes,
        },
        None => BootstrapApiUrls {
            container: public.to_string(),
            host_gateway: false,
            kubernetes,
        },
    }
}

/// Generate Docker, Compose and Kubernetes snippets for starting a worker by hand.
///
/// Each call issues one new worker token for the profile and leaves the existing ones
/// alone: launched and previously bootstrapped workers keep running (#306). Rotating
/// every token of a profile is the separate, explicit `POST …/token`.
#[utoipa::path(post, path = "/api/v1/worker-profiles/{profile_id}/bootstrap", tag = "workers", responses((status = 200, body = WorkerBootstrap)))]
pub async fn bootstrap(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(profile_id): Path<Uuid>,
) -> Result<Json<WorkerBootstrap>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let profile = state
        .store
        .get_worker_profile(auth.org_id, profile_id)
        .await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "worker setup",
        profile.owner_user_id,
        profile.owner_team_id,
        &profile.visibility,
    )?;
    if !profile.enabled {
        return Err(ApiError::conflict(
            "enable the worker setup before generating bootstrap output",
        ));
    }
    // Before a token is issued: a stored limit Docker cannot read is an error.
    let (resources, docker_cpu, docker_memory, limits_note) =
        docker_limits(&profile.resources, &profile.target)?;
    let issued = issue_profile_token(&state, auth.org_id, &profile, false).await?;
    audit::record(
        &state,
        &auth,
        "worker_token.issued",
        Some("worker_token"),
        Some(issued.token_id),
        serde_json::json!({ "profileId": profile.id, "name": issued.name, "via": "bootstrap" }),
    )
    .await;
    let name = profile_workload_name(&profile.harness_kind, profile.id);
    let image_tag = if profile.image_tag.trim().is_empty() {
        crate::images::image_tag()
    } else {
        profile.image_tag.clone()
    };
    let image = format!("{}:{}", profile.image, image_tag);
    let has_auth = profile.auth_secret_name.is_some();
    let cpu_request = resources.requests.cpu.clone().unwrap_or_default();
    let memory_request = resources.requests.memory.clone().unwrap_or_default();
    let cpu_limit = resources.limits.cpu.clone().unwrap_or_default();
    let memory_limit = resources.limits.memory.clone().unwrap_or_default();
    let api_urls = bootstrap_api_urls(&state.public_base_url, &state.worker_api_url);

    let mut docker_lines = vec![format!("docker run --rm --name {name}")];
    if api_urls.host_gateway {
        // Docker Desktop knows the name already; Docker on Linux needs the mapping.
        docker_lines.push(format!("  --add-host {DOCKER_HOST_NAME}:host-gateway"));
    }
    docker_lines.extend([
        format!("  -e ORBIT_WORKER_PROFILE_ID={}", profile.id),
        format!("  -e ORBIT_WORKER_TOKEN={}", issued.token),
        format!("  -e ORBIT_WORKER_HARNESSES={}", profile.harness_kind),
        format!("  -e ORBIT_WORKER_TARGET={}", profile.target),
        format!("  -e ORBIT_EXECUTION_DRIVER={}", profile.execution_driver),
        format!("  -e ORBIT_API_URL={}", api_urls.container),
    ]);
    if let Some(cpu) = &docker_cpu {
        docker_lines.push(format!("  --cpus {cpu}"));
    }
    if let Some(memory) = &docker_memory {
        docker_lines.push(format!("  --memory {memory}"));
    }
    let mut compose_volumes = String::new();
    let mut compose_command = String::new();
    match profile.harness_kind.as_str() {
        "opencode" if has_auth => {
            docker_lines.push("  -v ./auth-export.json:/seed/auth-export.json:ro".into());
            docker_lines.push("  --entrypoint /bin/sh".into());
            docker_lines.push(format!("  {image}"));
            docker_lines.push(
                "  -c 'mkdir -p /home/orbit/.local/share/opencode; opencode auth import --standalone /seed/auth-export.json; exec /usr/local/bin/orbit-worker'"
                    .into(),
            );
            compose_volumes =
                "    volumes:\n      - ./auth-export.json:/seed/auth-export.json:ro\n".into();
            compose_command = "    entrypoint: [\"/bin/sh\", \"-c\", \"mkdir -p /home/orbit/.local/share/opencode; opencode auth import --standalone /seed/auth-export.json; exec /usr/local/bin/orbit-worker\"]\n".into();
        }
        "pi" if has_auth => {
            docker_lines.push("  -v ./pi-agent:/home/orbit/.pi/agent".into());
            docker_lines.push(format!("  {image}"));
            compose_volumes = "    volumes:\n      - ./pi-agent:/home/orbit/.pi/agent\n".into();
        }
        _ => docker_lines.push(format!("  {image}")),
    }
    let docker = docker_lines.join(" \\\n");

    let compose = format!(
        "services:\n  {name}:\n    image: {image}\n    restart: unless-stopped\n{limits}{extra_hosts}    environment:\n      ORBIT_WORKER_PROFILE_ID: {id}\n      ORBIT_WORKER_TOKEN: {token}\n      ORBIT_WORKER_HARNESSES: {harness}\n      ORBIT_WORKER_TARGET: {target}\n      ORBIT_EXECUTION_DRIVER: {driver}\n      ORBIT_API_URL: {api_url}\n{volumes}{command}",
        name = name,
        image = image,
        id = profile.id,
        token = issued.token,
        harness = profile.harness_kind,
        target = profile.target,
        driver = profile.execution_driver,
        limits = compose_limits(docker_cpu.as_deref(), docker_memory.as_deref()),
        extra_hosts = if api_urls.host_gateway {
            format!("    extra_hosts:\n      - \"{DOCKER_HOST_NAME}:host-gateway\"\n")
        } else {
            String::new()
        },
        api_url = api_urls.container,
        volumes = compose_volumes,
        command = compose_command
    );

    let kubernetes = format!(
        r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: {name}
  namespace: orbit
spec:
  replicas: {replicas}
  selector:
    matchLabels:
      app.kubernetes.io/name: {name}
  template:
    metadata:
      labels:
        app.kubernetes.io/name: {name}
    spec:
      securityContext:
        runAsNonRoot: true
        runAsUser: 10001
        runAsGroup: 10001
        fsGroup: 10001
      containers:
        - name: worker
          image: {image}
          env:
            - name: ORBIT_WORKER_PROFILE_ID
              value: "{id}"
            - name: ORBIT_WORKER_TOKEN
              value: "{token}"
            - name: ORBIT_WORKER_HARNESSES
              value: "{harness}"
            - name: ORBIT_WORKER_TARGET
              value: "{target}"
            - name: ORBIT_EXECUTION_DRIVER
              value: "{driver}"
            - name: ORBIT_API_URL
              value: "{api_url}"
          resources:
            requests: {{ cpu: {cpu_request}, memory: {memory_request} }}
            limits: {{ cpu: "{cpu_limit}", memory: {memory_limit} }}
          # Mount the harness auth Secret at the adapter's expected path:
          #   OpenCode: /seed/auth-export.json (init import)
          #   Pi:       /home/orbit/.pi/agent
"#,
        name = name,
        image = image,
        id = profile.id,
        token = issued.token,
        harness = profile.harness_kind,
        target = profile.target,
        driver = profile.execution_driver,
        api_url = api_urls.kubernetes,
        cpu_request = cpu_request,
        memory_request = memory_request,
        cpu_limit = cpu_limit,
        memory_limit = memory_limit,
        replicas = profile.replicas
    );

    let mut notes = vec![
        "The worker loads its agent allowlist from the setup at startup.".into(),
        "The worker receives only ORBIT_API_URL and a scoped, revocable ORBIT_WORKER_TOKEN; no database, NATS or master key.".into(),
        "Each generation issues a new worker token for this setup and leaves existing workers running; revoke tokens you no longer use.".into(),
        "Credentials are never included here; mount the harness auth Secret/volume.".into(),
        "Pin the image tag to a release and use the generated manifest as a starting point.".into(),
        if api_urls.host_gateway {
            let mut note = format!(
                "The public address of this installation is on this machine, so the Docker and Compose snippets set ORBIT_API_URL to {}. That reaches an API on the same Docker host. For a worker on another machine, use an address that machine can reach.",
                api_urls.container
            );
            if api_urls.container.starts_with("https://") {
                note.push_str(HTTPS_HOST_GATEWAY_NOTE);
            }
            note
        } else {
            format!(
                "The Docker and Compose snippets set ORBIT_API_URL to the public address of this installation ({}). It must reach the API service itself: the web app does not pass worker requests on.",
                api_urls.container
            )
        },
        format!(
            "The Kubernetes manifest sets ORBIT_API_URL to the address workers use inside the cluster ({}).",
            api_urls.kubernetes
        ),
    ];
    if !profile.tools.is_empty() {
        notes.push(format!(
            "Setup tools ({slugs}) are not in the worker image. Copy them from {image}/orbit-worker-tools:{tag} into a volume (`orbit-copy-tools {dir} {slugs_args}`, as an init container on Kubernetes), mount it read-only at {dir} and put {dir} first on PATH. Or build them into your own image.",
            slugs = profile.tools.join(", "),
            slugs_args = profile.tools.join(" "),
            image = crate::images::image_prefix(),
            // The tools image follows the platform release, not the profile's own tag.
            tag = crate::images::image_tag(),
            dir = orbit_contracts::WORKER_TOOLS_DIR,
        ));
    }
    // Their names only: a value may be a secret somebody put there.
    let variables: Vec<&str> = (profile.env.as_object().into_iter())
        .flat_map(|env| env.keys().map(String::as_str))
        .collect();
    if !variables.is_empty() {
        notes.push(format!(
            "The setup's fixed variables are not in these snippets. Add them with their values: {}.",
            variables.join(", ")
        ));
    }
    notes.extend(limits_note);
    if has_auth {
        notes.push(format!(
            "The setup references auth secret '{}'.",
            profile.auth_secret_name.as_deref().unwrap_or_default()
        ));
    }
    Ok(Json(WorkerBootstrap {
        docker,
        compose,
        kubernetes,
        notes,
    }))
}

trait HarnessKindExt {
    fn from_str_compat(value: &str) -> Result<HarnessKind, ApiError>;
}
impl HarnessKindExt for HarnessKind {
    fn from_str_compat(value: &str) -> Result<HarnessKind, ApiError> {
        value
            .parse()
            .map_err(|_| ApiError::bad_request(format!("unknown harness kind '{value}'")))
    }
}

/// Deployment/service name for a profile bootstrap: `orbit-worker-<harness>-<profile id>`.
/// Uses the full UUID (no hyphens) because the first 8 hex chars of a UUIDv7 are shared by
/// profiles created within ~65 s (issue #106). The harness part is sanitised and truncated
/// so the whole name stays a DNS-1123 label of at most 63 chars.
pub(crate) fn profile_workload_name(harness_kind: &str, profile_id: uuid::Uuid) -> String {
    let harness: String = harness_kind
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(16)
        .collect();
    let harness = harness.trim_matches('-');
    format!("orbit-worker-{harness}-{}", profile_id.simple())
}

#[cfg(test)]
mod workload_name_tests {
    use super::profile_workload_name;

    #[test]
    fn same_harness_profiles_get_distinct_names() {
        let a = uuid::Uuid::now_v7();
        let b = uuid::Uuid::now_v7();
        assert_ne!(
            profile_workload_name("opencode", a),
            profile_workload_name("opencode", b)
        );
    }

    #[test]
    fn names_are_dns_safe_for_longest_harness() {
        let long = "x".repeat(80);
        for kind in [
            "claude_code",
            "opencode",
            "pi",
            "generic",
            "mock",
            long.as_str(),
        ] {
            let name = profile_workload_name(kind, uuid::Uuid::now_v7());
            assert!(name.len() <= 63, "{name}");
            assert!(name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
            assert!(name.starts_with("orbit-worker-"));
        }
    }
}

#[cfg(test)]
mod tool_grant_tests {
    use super::require_tool_grant;
    use crate::access::AccessScope;
    use orbit_domain::UserRole;

    fn scope(role: UserRole) -> AccessScope {
        AccessScope {
            user_id: uuid::Uuid::nil(),
            role,
            teams: Default::default(),
            team_isolation: false,
        }
    }

    fn slugs(list: &[&str]) -> Vec<String> {
        list.iter().map(|slug| slug.to_string()).collect()
    }

    #[test]
    fn only_owners_and_admins_add_infrastructure_tools() {
        let operator = scope(UserRole::Operator);
        // Utility tools need no grant.
        assert!(require_tool_grant(&operator, &[], &slugs(&["yq"])).is_ok());
        // Adding kubectl does; the message names it.
        let error =
            require_tool_grant(&operator, &slugs(&["yq"]), &slugs(&["yq", "kubectl"])).unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::FORBIDDEN);
        assert!(error.message.contains("kubectl"), "{}", error.message);
        // Keeping or removing one does not.
        assert!(require_tool_grant(
            &operator,
            &slugs(&["kubectl", "helm"]),
            &slugs(&["kubectl"])
        )
        .is_ok());
        for role in [UserRole::Owner, UserRole::Admin] {
            assert!(require_tool_grant(&scope(role), &[], &slugs(&["kubectl", "tofu"])).is_ok());
        }
    }
}

#[cfg(test)]
mod profile_env_tests {
    use super::merge_profile_env;
    use serde_json::json;

    /// A profile may not set a variable the launcher sets for its workers: one such
    /// as `ORBIT_API_URL` would send the worker and its token to another host. The error
    /// names the variable, never the value. A value stored before this rule is kept by
    /// `null` (an edit sends every stored name so), so the profile can still be edited;
    /// the launcher refuses to launch it until the variable is removed.
    #[test]
    fn refuses_the_launchers_worker_variables() {
        for name in [
            "ORBIT_API_URL",
            "ORBIT_WORKER_TOKEN",
            "ORBIT_WORKER_ID",
            "ORBIT_SINGLE_EXECUTION_ID",
            orbit_contracts::MAX_APPROVAL_WAIT_ENV,
            orbit_contracts::APPROVAL_WAIT_ENV,
            "HOME",
            "ORBIT_OUTBOUND_MODE",
        ] {
            let error = merge_profile_env(None, &json!({ name: "http://elsewhere.example.test" }))
                .unwrap_err();
            let rendered = format!("{error:?}");
            assert!(rendered.contains(&format!("env.{name}")), "{rendered}");
            assert!(!rendered.contains("elsewhere.example.test"), "{rendered}");
            let stored = json!({ name: "x", "OK": "y" });
            assert_eq!(
                merge_profile_env(Some(&stored), &json!({ name: null, "OK": null })).unwrap(),
                stored
            );
            assert!(merge_profile_env(Some(&stored), &json!({ name: "z" })).is_err());
            assert_eq!(
                merge_profile_env(Some(&stored), &json!({ "OK": null })).unwrap(),
                json!({ "OK": "y" })
            );
        }
        let tuning = json!({ "ORBIT_WORKER_INSTANCES": "2", "ORBIT_LOG_FORMAT": "json" });
        assert_eq!(merge_profile_env(None, &tuning).unwrap(), tuning);
    }

    /// An older release stored env as sent. A stored value that is not a string cannot be
    /// kept with `null` (the launcher refuses it); a string replaces it.
    #[test]
    fn a_stored_value_that_is_not_a_string_cannot_be_kept() {
        let stored = json!({ "PORT": 8080917, "OK": "x" });
        let error =
            merge_profile_env(Some(&stored), &json!({ "PORT": null, "OK": null })).unwrap_err();
        let rendered = format!("{error:?}");
        assert!(rendered.contains("env.PORT"), "{rendered}");
        assert!(!rendered.contains("8080917"), "{rendered}");
        let fixed = merge_profile_env(Some(&stored), &json!({ "PORT": "8080", "OK": null }));
        assert_eq!(fixed.unwrap(), json!({ "PORT": "8080", "OK": "x" }));
    }
}

#[cfg(test)]
mod docker_limit_tests {
    use super::{compose_limits, docker_limits};
    use serde_json::json;

    /// A stored limit Docker cannot read is an error naming the field, not a snippet
    /// without `--cpus` or `--memory`.
    #[test]
    fn limits_that_do_not_parse_are_an_error() {
        let limits = |cpu: &str, memory: &str| {
            docker_limits(
                &json!({ "limits": { "cpu": cpu, "memory": memory } }),
                "docker",
            )
            .map(|(_, cpu, memory, _)| (cpu, memory))
        };
        assert_eq!(
            limits("500m", "256Mi").unwrap(),
            (Some("0.5".into()), Some("268435456".into()))
        );
        for (cpu, memory, field) in [
            ("lots", "256Mi", "resources.limits.cpu"),
            ("500m", "12Q", "resources.limits.memory"),
        ] {
            let error = format!("{:?}", limits(cpu, memory).unwrap_err());
            assert!(error.contains(field), "{error}");
        }
    }

    /// A docker worker's CPU limit becomes `--cpus`, which Docker refuses below 0.01: such
    /// a stored limit is refused for a docker profile. A Kubernetes profile keeps it in its
    /// manifest; its Docker and Compose snippets leave the CPU limit out and say why.
    #[test]
    fn a_cpu_limit_below_dockers_minimum_is_not_printed() {
        let tiny = json!({ "limits": { "cpu": "5m", "memory": "256Mi" } });
        let error = format!("{:?}", docker_limits(&tiny, "docker").unwrap_err());
        assert!(error.contains("resources.limits.cpu"), "{error}");
        assert!(error.contains("10m"), "{error}");
        let (resources, cpu, memory, note) = docker_limits(&tiny, "kubernetes").unwrap();
        assert_eq!(resources.limits.cpu.as_deref(), Some("5m"));
        assert_eq!((cpu, memory), (None, Some("268435456".into())));
        assert!(note.unwrap().contains("10m"));
        let (_, cpu, _, note) =
            docker_limits(&json!({ "limits": { "cpu": "10m" } }), "docker").unwrap();
        assert_eq!((cpu.as_deref(), note), (Some("0.01"), None));
    }

    /// Saving a profile applies the same minimum, for a docker target only.
    #[test]
    fn a_docker_profile_cannot_save_a_cpu_limit_below_dockers_minimum() {
        let tiny = json!({ "requests": { "cpu": "5m" }, "limits": { "cpu": "5m" } });
        let error = format!(
            "{:?}",
            super::resolve_worker_resources(&tiny, "docker").unwrap_err()
        );
        assert!(error.contains("10m"), "{error}");
        for target in ["kubernetes", "local"] {
            assert!(super::resolve_worker_resources(&tiny, target).is_ok());
        }
        let least = json!({ "requests": { "cpu": "10m" }, "limits": { "cpu": "10m" } });
        assert!(super::resolve_worker_resources(&least, "docker").is_ok());
    }

    /// The Compose snippet gets the values Docker reads, as the `docker run` command does;
    /// the Kubernetes quantities stay for the Kubernetes snippet.
    #[test]
    fn the_compose_snippet_uses_docker_values() {
        let (resources, cpu, memory, _) = docker_limits(
            &json!({ "limits": { "cpu": "500m", "memory": "256Mi" } }),
            "docker",
        )
        .unwrap();
        assert_eq!(resources.limits.cpu.as_deref(), Some("500m"));
        assert_eq!(
            compose_limits(cpu.as_deref(), memory.as_deref()),
            "    cpus: 0.5\n    mem_limit: 268435456\n"
        );
        assert_eq!(compose_limits(None, None), "");
    }
}

#[cfg(test)]
mod bootstrap_api_url_tests {
    use super::bootstrap_api_urls;

    const CLUSTER: &str = "http://orbit-api:8080";

    #[test]
    fn a_public_address_is_used_as_it_is() {
        for (public, expected) in [
            ("https://orbit.example.com", "https://orbit.example.com"),
            ("https://orbit.example.com/", "https://orbit.example.com"),
            ("http://192.168.1.20:8080", "http://192.168.1.20:8080"),
            ("https://example.com/orbit/", "https://example.com/orbit"),
            // Not loopback, whatever the name contains.
            (
                "http://localhost.example.com",
                "http://localhost.example.com",
            ),
        ] {
            let urls = bootstrap_api_urls(public, CLUSTER);
            assert_eq!(urls.container, expected, "{public}");
            assert!(!urls.host_gateway, "{public}");
            assert_eq!(urls.kubernetes, CLUSTER, "{public}");
        }
    }

    #[test]
    fn a_loopback_public_address_becomes_the_docker_host() {
        for (public, expected) in [
            ("http://localhost:8080", "http://host.docker.internal:8080"),
            ("http://localhost", "http://host.docker.internal"),
            ("http://LOCALHOST:8080/", "http://host.docker.internal:8080"),
            ("http://127.0.0.1:8080", "http://host.docker.internal:8080"),
            ("http://127.1.2.3:9000", "http://host.docker.internal:9000"),
            ("http://[::1]:8080", "http://host.docker.internal:8080"),
            (
                "https://orbit.localhost/base",
                "https://host.docker.internal/base",
            ),
        ] {
            let urls = bootstrap_api_urls(public, CLUSTER);
            assert_eq!(urls.container, expected, "{public}");
            assert!(urls.host_gateway, "{public}");
            // A pod never gets the Docker host name.
            assert_eq!(urls.kubernetes, CLUSTER, "{public}");
        }
    }

    #[test]
    fn an_address_that_does_not_parse_is_left_alone() {
        let urls = bootstrap_api_urls("orbit.example.com", "http://api:8080/");
        assert_eq!(urls.container, "orbit.example.com");
        assert!(!urls.host_gateway);
        assert_eq!(urls.kubernetes, "http://api:8080");
    }
}

#[cfg(test)]
mod replica_tests {
    use super::replicas_issue;

    #[test]
    fn replicas_are_bounded_and_kubernetes_only() {
        assert!(replicas_issue("kubernetes", 1).is_none());
        assert!(replicas_issue("kubernetes", 20).is_none());
        assert_eq!(
            replicas_issue("kubernetes", 0).unwrap().message,
            "replicas must be between 1 and 20"
        );
        assert_eq!(
            replicas_issue("kubernetes", 21).unwrap().message,
            "replicas must be between 1 and 20"
        );
        assert!(replicas_issue("docker", 1).is_none());
        assert!(replicas_issue("docker", 2).is_some());
        assert!(replicas_issue("local", 2).is_some());
    }
}
