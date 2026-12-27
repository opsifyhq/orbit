pub mod a2a;
pub mod access_teams;
pub mod account;
pub mod agents;
pub mod approvals;
pub mod artifacts;
pub mod auth_oidc;
pub mod auto_mode;
pub mod bulk_lifecycle;
pub mod catalog;
pub mod changes;
pub mod composer;
pub mod dashboard;
pub mod demo;
pub mod docs;
pub mod env_mappings;
pub mod executions;
pub mod export;
pub mod github_preview;
pub mod health;
pub mod import;
pub mod import_portable;
pub mod incidents;
pub mod license;
pub mod measures;
pub mod memory;
pub mod outputs;
pub mod readiness;
pub mod responsibilities;
pub mod roles;
pub mod runtime;
pub mod self_learning;
pub mod settings;
pub mod sharing;
pub mod skills;
pub mod team_queue;
pub mod teams;
pub mod tool_policies;
pub mod triggers;
pub mod work;
pub mod worker_api;
pub mod worker_intake;
pub mod worker_launches;
pub mod worker_profiles;

use uuid::Uuid;

use orbit_domain::AgentSpec;
use orbit_security::AuthContext;
use orbit_store::AgentVersion;

use crate::dto::AgentDetail;
use crate::error::ApiError;
use crate::state::AppState;

/// Declares a PATCH body for the OpenAPI document only: the fields of `$create`, none
/// required, since one left out keeps its stored value. Handlers merge the raw JSON onto
/// the stored resource (`crate::patch::merge_patch`), so the schema is derived from the
/// create request rather than kept as a second copy.
macro_rules! partial_body {
    ($(#[$meta:meta])* $name:ident, $create:ty) => {
        $(#[$meta])*
        pub struct $name;

        impl utoipa::PartialSchema for $name {
            fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
                let mut schema = <$create as utoipa::PartialSchema>::schema();
                if let utoipa::openapi::RefOr::T(utoipa::openapi::schema::Schema::Object(
                    object,
                )) = &mut schema
                {
                    object.required.clear();
                }
                schema
            }
        }

        impl utoipa::ToSchema for $name {
            fn schemas(
                schemas: &mut Vec<(
                    String,
                    utoipa::openapi::RefOr<utoipa::openapi::schema::Schema>,
                )>,
            ) {
                <$create as utoipa::ToSchema>::schemas(schemas);
            }
        }
    };
}
pub(crate) use partial_body;

/// The longest idempotency key a client may send.
pub(crate) const MAX_IDEMPOTENCY_KEY_BYTES: usize = 200;

/// The key a client gave its request: the `Idempotency-Key` header, else the body's field.
/// A key that is too long or cannot be read is refused. Dropped silently, it would let a retry start a
/// second run.
pub(crate) fn idempotency_key(
    headers: &axum::http::HeaderMap,
    body: Option<String>,
) -> Result<Option<String>, ApiError> {
    let header = match headers.get("idempotency-key") {
        Some(value) => Some(value.to_str().map(str::to_string).map_err(|_| {
            ApiError::validation(vec![orbit_domain::ValidationIssue::new(
                "idempotencyKey",
                "the Idempotency-Key header must be plain ASCII text",
            )])
        })?),
        None => None,
    };
    let given = |key: &String| !key.trim().is_empty();
    let key = header.filter(given).or(body.filter(given));
    if key
        .as_ref()
        .is_some_and(|key| key.len() > MAX_IDEMPOTENCY_KEY_BYTES)
    {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new(
                "idempotencyKey",
                format!("an idempotency key is at most {MAX_IDEMPOTENCY_KEY_BYTES} bytes"),
            ),
        ]));
    }
    Ok(key)
}

/// The stored key of a rerun of `original`: the client's, or one of its own.
pub(crate) fn rerun_key(original: Uuid, key: Option<&str>) -> String {
    match key {
        Some(key) => format!("rerun:{original}:{key}"),
        None => format!("rerun:{original}:{}", Uuid::now_v7()),
    }
}

pub(crate) fn parse_spec(version: &AgentVersion) -> Result<AgentSpec, ApiError> {
    serde_json::from_value(version.spec.clone()).map_err(|err| {
        tracing::error!(error = %err, agent_version = %version.id, "stored agent spec is invalid");
        ApiError::internal("stored agent configuration is invalid")
    })
}

/// Read a stored credential that a request is about to send. A reference whose secret
/// is gone is an error, not a reason to send the request without its credential.
pub(crate) async fn stored_credential(
    state: &AppState,
    reference: Option<&str>,
    what: &str,
) -> Result<Option<String>, ApiError> {
    let Some(reference) = reference else {
        return Ok(None);
    };
    match state.store.get_secret_value(reference).await? {
        Some(value) => Ok(Some(value.expose().to_string())),
        None => Err(ApiError::conflict(format!(
            "the credential of {what} is missing from the secret store; enter it again"
        ))),
    }
}

/// A failed delivery or recovery read, without its text, which can carry storage
/// details. A storage error keeps its status and transient flag; anything else is
/// logged in full and answered with a generic message.
pub(crate) fn read_failed(error: anyhow::Error, what: &str) -> ApiError {
    match error.downcast::<orbit_store::StoreError>() {
        Ok(error) => error.into(),
        Err(error) => {
            tracing::error!(error = %error, "{what} failed");
            ApiError::internal(format!("{what} failed"))
        }
    }
}

/// Keyed-list endpoints use the same limit range as `PageQuery`: an out-of-range `limit` is
/// a bad request, never silently clamped (#443).
pub(crate) fn limit(value: Option<u32>) -> Result<i64, ApiError> {
    let limit = value.unwrap_or(25);
    if !(1..=crate::paging::MAX_PAGE_LIMIT as u32).contains(&limit) {
        return Err(ApiError::bad_request(format!(
            "limit must be 1 to {}",
            crate::paging::MAX_PAGE_LIMIT
        )));
    }
    Ok(limit as i64)
}

/// Validate an existing `i64` limit without clamping it.
pub(crate) fn limit_i64(value: Option<i64>, default: i64) -> Result<i64, ApiError> {
    let limit = value.unwrap_or(default);
    if !(1..=crate::paging::MAX_PAGE_LIMIT).contains(&limit) {
        return Err(ApiError::bad_request(format!(
            "limit must be 1 to {}",
            crate::paging::MAX_PAGE_LIMIT
        )));
    }
    Ok(limit)
}

/// The provider a settings form names. A provider other than the stored one needs use
/// rights, because the platform then spends its credential on the caller's say-so; one
/// the caller cannot see reads as not found. Failures are validation issues at
/// `providerId`.
pub(crate) async fn settings_provider(
    state: &AppState,
    auth: &AuthContext,
    provider_id: Uuid,
    stored: Option<Uuid>,
) -> Result<orbit_store::Provider, ApiError> {
    let issue = |message: &str| {
        ApiError::validation(vec![orbit_domain::ValidationIssue::new(
            "providerId",
            message,
        )])
    };
    let provider = state
        .store
        .get_provider(auth.org_id, provider_id)
        .await
        .map_err(|error| match error {
            orbit_store::StoreError::NotFound(_) => issue("provider not found"),
            // A storage outage is not the caller's mistake.
            error => error.into(),
        })?;
    if stored != Some(provider_id) {
        crate::access::AccessScope::load(state, auth)
            .await?
            .require_use(
                "provider",
                provider.owner_user_id,
                provider.owner_team_id,
                &provider.visibility,
            )
            .map_err(|error| match error.status() {
                axum::http::StatusCode::NOT_FOUND => issue("provider not found"),
                _ => issue(&error.message),
            })?;
    }
    Ok(provider)
}

/// Load an agent the caller may view; invisible agents are indistinguishable from missing (404).
pub(crate) async fn load_visible_agent(
    state: &AppState,
    auth: &AuthContext,
    agent_id: Uuid,
) -> Result<orbit_store::Agent, ApiError> {
    let agent = state.store.get_agent(auth.org_id, agent_id).await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_view(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    Ok(agent)
}

pub(crate) async fn load_agent_detail(
    state: &AppState,
    auth: &AuthContext,
    agent_id: Uuid,
) -> Result<AgentDetail, ApiError> {
    let agent = state.store.get_agent(auth.org_id, agent_id).await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_view(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    let can_manage = access.can_manage(agent.owner_user_id, agent.owner_team_id);
    let can_use = access.can_use(agent.owner_user_id, agent.owner_team_id, &agent.visibility);
    let version = state.store.get_current_version(auth.org_id, &agent).await?;
    let spec = parse_spec(&version)?;
    let triggers = state
        .store
        .list_triggers(
            auth.org_id,
            Some(agent.id),
            None,
            Some(&access.store_access()),
        )
        .await?;
    let triggers = triggers::trigger_views(state, auth.org_id, &access, triggers).await?;
    let mut executions = Vec::new();
    if auth.can(orbit_security::Permission::ExecutionsRead) {
        (executions, _, _) = state
            .store
            .list_executions(auth.org_id, 5, None, None, Some(agent.id), None, None)
            .await?;
        executions::hide_starter(auth, &mut executions);
    }

    Ok(AgentDetail {
        id: agent.id,
        slug: agent.slug,
        name: agent.name,
        description: agent.description,
        status: agent.status,
        current_version: agent.current_version,
        labels: agent.labels,
        spec,
        definition_yaml: version.definition_yaml,
        version_id: version.id,
        version_created_at: version.created_at,
        triggers,
        a2a_enabled: agent.a2a_enabled,
        recent_executions: executions,
        can_manage,
        can_use,
        created_at: agent.created_at,
        updated_at: agent.updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_key_is_refused_and_a_blank_one_does_not_hide_the_body() {
        let given = |value: &[u8], body: Option<&str>| {
            let mut headers = axum::http::HeaderMap::new();
            let value = axum::http::HeaderValue::from_bytes(value).unwrap();
            headers.insert("idempotency-key", value);
            idempotency_key(&headers, body.map(String::from))
        };
        assert!(given(b"caf\xe9", Some("body")).is_err());
        assert_eq!(given(b" ", Some("body")).unwrap().as_deref(), Some("body"));
        assert_eq!(given(b"one", Some("body")).unwrap().as_deref(), Some("one"));
        assert_eq!(given(b" ", Some(" ")).unwrap(), None);
    }
}
