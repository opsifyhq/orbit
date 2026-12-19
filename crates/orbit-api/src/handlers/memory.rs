//! Agent memory management API: inspect, curate, edit, delete and clear memory.
//!
//! Worker-facing retrieval/storage stays under `/api/v1/worker/memory/*`; these endpoints
//! are for people managing an agent's durable memory from the control plane.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::audit;
use crate::error::ApiError;
use crate::memory::{is_memory_kind, select_memory, MemoryConfig, MEMORY_KINDS};
use crate::state::AppState;

const MAX_MANUAL_MEMORY_BYTES: usize = 64 * 1024;
const MAX_MEMORY_METADATA_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntryView {
    pub id: Uuid,
    pub kind: String,
    pub content: String,
    pub metadata: Value,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl From<orbit_store::agent_memory::AgentMemoryEntry> for MemoryEntryView {
    fn from(entry: orbit_store::agent_memory::AgentMemoryEntry) -> Self {
        Self {
            id: entry.id,
            kind: entry.kind,
            content: entry.content,
            metadata: entry.metadata,
            created_at: entry.created_at,
            expires_at: entry.expires_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentMemoryConfigView {
    pub enabled: bool,
    pub strategy: String,
    pub retention_days: Option<i64>,
    pub max_entries: usize,
    pub max_context_bytes: usize,
}

impl From<MemoryConfig> for AgentMemoryConfigView {
    fn from(config: MemoryConfig) -> Self {
        Self {
            enabled: config.enabled,
            strategy: config.strategy_label().to_string(),
            retention_days: config.retention_days,
            max_entries: config.max_entries,
            max_context_bytes: config.max_context_bytes,
        }
    }
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentMemoryPage {
    pub items: Vec<MemoryEntryView>,
    pub config: AgentMemoryConfigView,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateMemoryRequest {
    pub kind: String,
    pub content: String,
    #[serde(default)]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMemoryRequest {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct MemoryListQuery {
    pub kind: Option<String>,
    pub q: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClearMemoryResponse {
    pub deleted: u64,
}

fn validate_kind(kind: &str, field: &str) -> Result<(), ApiError> {
    if is_memory_kind(kind) {
        return Ok(());
    }
    Err(ApiError::validation(vec![ValidationIssue::new(
        field,
        format!("must be one of {}", MEMORY_KINDS.join(", ")),
    )]))
}

fn validate_content(content: &str) -> Result<(), ApiError> {
    if content.trim().is_empty() {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "content",
            "memory content must not be empty",
        )]));
    }
    if content.len() > MAX_MANUAL_MEMORY_BYTES {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "content",
            format!("memory content must be at most {MAX_MANUAL_MEMORY_BYTES} bytes"),
        )]));
    }
    Ok(())
}

fn normalize_metadata(metadata: Option<Value>) -> Result<Value, ApiError> {
    let value = match metadata {
        None | Some(Value::Null) => serde_json::json!({ "source": "manual" }),
        Some(Value::Object(mut map)) => {
            map.entry("source".to_string())
                .or_insert_with(|| Value::String("manual".into()));
            Value::Object(map)
        }
        Some(_) => {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "metadata",
                "must be an object",
            )]))
        }
    };
    if serde_json::to_string(&value).map_or(0, |text| text.len()) > MAX_MEMORY_METADATA_BYTES {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "metadata",
            format!("metadata must be at most {MAX_MEMORY_METADATA_BYTES} bytes"),
        )]));
    }
    Ok(value)
}

async fn agent_memory_config(
    state: &AppState,
    auth: &AuthContext,
    agent: &orbit_store::Agent,
) -> Result<MemoryConfig, ApiError> {
    let version = state.store.get_current_version(auth.org_id, agent).await?;
    let spec = crate::handlers::parse_spec(&version)?;
    Ok(MemoryConfig::from_agent_spec(&spec))
}

#[utoipa::path(get, path = "/api/v1/agents/{agent_id}/memory", tag = "agents", params(("agent_id" = Uuid, Path), MemoryListQuery), responses((status = 200, body = AgentMemoryPage)))]
pub async fn list_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    Query(query): Query<MemoryListQuery>,
) -> Result<Json<AgentMemoryPage>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let agent = crate::handlers::load_visible_agent(&state, &auth, agent_id).await?;
    let config = agent_memory_config(&state, &auth, &agent).await?;
    // An empty filter (`?kind=`) is no filter, for the check and for the store alike.
    let kind = query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|kind| !kind.is_empty());
    if let Some(kind) = kind {
        validate_kind(kind, "kind")?;
    }
    // Out of range is a 400, not a silent clamp (#443).
    let limit = super::limit_i64(query.limit.map(i64::from), 100)? as usize;
    let mut entries = state
        .store
        .list_memory(auth.org_id, agent_id, kind, 500)
        .await?;
    if let Some(days) = config.retention_days {
        let cutoff = Utc::now() - Duration::days(days);
        entries.retain(|entry| entry.created_at >= cutoff);
    }
    let items = if query.q.as_deref().is_some_and(|q| !q.trim().is_empty()) {
        select_memory(
            entries,
            query.q.as_deref(),
            limit,
            config.max_context_bytes.max(65_536),
        )
    } else {
        entries.into_iter().take(limit).collect()
    };
    Ok(Json(AgentMemoryPage {
        items: items.into_iter().map(MemoryEntryView::from).collect(),
        config: AgentMemoryConfigView::from(config),
    }))
}

#[utoipa::path(post, path = "/api/v1/agents/{agent_id}/memory", tag = "agents", request_body = CreateMemoryRequest, responses((status = 201, body = MemoryEntryView)))]
pub async fn create_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateMemoryRequest>,
) -> Result<(StatusCode, Json<MemoryEntryView>), ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let agent = crate::handlers::load_visible_agent(&state, &auth, agent_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    validate_kind(&body.kind, "kind")?;
    validate_content(&body.content)?;
    let metadata = normalize_metadata(body.metadata)?;
    let config = agent_memory_config(&state, &auth, &agent).await?;
    let expires_at = config
        .retention_days
        .map(|days| Utc::now() + Duration::days(days));
    let entry = state
        .store
        .store_memory(
            auth.org_id,
            agent_id,
            &body.kind,
            &body.content,
            &metadata,
            expires_at,
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "agent_memory.created",
        Some("agent_memory"),
        Some(entry.id),
        serde_json::json!({
            "agentId": agent_id,
            "kind": entry.kind,
            "source": "manual",
        }),
    )
    .await;
    Ok((StatusCode::CREATED, Json(entry.into())))
}

#[utoipa::path(patch, path = "/api/v1/agents/{agent_id}/memory/{memory_id}", tag = "agents", request_body = UpdateMemoryRequest, responses((status = 200, body = MemoryEntryView)))]
pub async fn update_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((agent_id, memory_id)): Path<(Uuid, Uuid)>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<UpdateMemoryRequest>,
) -> Result<Json<MemoryEntryView>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let agent = crate::handlers::load_visible_agent(&state, &auth, agent_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    let existing = state
        .store
        .get_memory_entry(auth.org_id, agent_id, memory_id)
        .await?;
    let kind = body.kind.unwrap_or(existing.kind);
    let content = body.content.unwrap_or(existing.content);
    let metadata = match body.metadata {
        Some(metadata) => normalize_metadata(Some(metadata))?,
        None => existing.metadata,
    };
    validate_kind(&kind, "kind")?;
    validate_content(&content)?;
    let entry = state
        .store
        .update_memory(auth.org_id, agent_id, memory_id, &kind, &content, &metadata)
        .await?;
    audit::record(
        &state,
        &auth,
        "agent_memory.updated",
        Some("agent_memory"),
        Some(memory_id),
        serde_json::json!({ "agentId": agent_id, "kind": entry.kind }),
    )
    .await;
    Ok(Json(entry.into()))
}

#[utoipa::path(delete, path = "/api/v1/agents/{agent_id}/memory/{memory_id}", tag = "agents", responses((status = 204)))]
pub async fn delete_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((agent_id, memory_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let agent = crate::handlers::load_visible_agent(&state, &auth, agent_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    state
        .store
        .delete_memory(auth.org_id, agent_id, memory_id)
        .await?;
    audit::record(
        &state,
        &auth,
        "agent_memory.deleted",
        Some("agent_memory"),
        Some(memory_id),
        serde_json::json!({ "agentId": agent_id }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/v1/agents/{agent_id}/memory", tag = "agents", responses((status = 200, body = ClearMemoryResponse)))]
pub async fn clear_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
) -> Result<Json<ClearMemoryResponse>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let agent = crate::handlers::load_visible_agent(&state, &auth, agent_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    let deleted = state.store.delete_all_memory(auth.org_id, agent_id).await?;
    audit::record(
        &state,
        &auth,
        "agent_memory.cleared",
        Some("agent"),
        Some(agent_id),
        serde_json::json!({ "deleted": deleted }),
    )
    .await;
    Ok(Json(ClearMemoryResponse { deleted }))
}
