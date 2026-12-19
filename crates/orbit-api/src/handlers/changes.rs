//! Change lifecycle (#86): skill versions, change proposals for agents and skills, their
//! review, and the organization's review policy.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_domain::{AgentDefinition, ValidationIssue};
use orbit_security::{AuthContext, AuthMethod, Permission};
use orbit_store::{
    ChangeProposal, ChangeProposalFilter, ChangeReviewPolicy, NewChangeProposal, Skill,
    SkillVersion, SkillVersionSummary,
};

use crate::access::AccessScope;
use crate::audit;
use crate::changes::{
    agent_snapshot, agent_version_definition, diff_snapshots, review_required_for, skill_snapshot,
    ChangeDiff, SkillContent,
};
use crate::error::ApiError;
use crate::handlers::agents::check_agent_definition;
use crate::state::AppState;

const MAX_REASON_CHARS: usize = 2000;
const MAX_NOTE_CHARS: usize = 2000;

// ---- shared helpers --------------------------------------------------------------------

fn clean_text(field: &str, text: Option<&str>, max: usize) -> Result<String, ApiError> {
    let text = text.unwrap_or_default().trim().to_string();
    if text.chars().count() > max {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            field,
            format!("at most {max} characters"),
        )]));
    }
    Ok(text)
}

/// The client the caller reported, for the proposal record. Reported, not proven.
fn client_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(|agent| agent.chars().take(200).collect())
}

fn author_type(auth: &AuthContext) -> &'static str {
    if auth.method == AuthMethod::ApiToken {
        "api_token"
    } else {
        "user"
    }
}

async fn load_skill_for(
    state: &AppState,
    auth: &AuthContext,
    skill_id: Uuid,
    manage: bool,
) -> Result<Skill, ApiError> {
    let skill = state.store.get_skill(auth.org_id, skill_id).await?;
    let access = AccessScope::load(state, auth).await?;
    if manage {
        access.require_manage(
            "skill",
            skill.owner_user_id,
            skill.owner_team_id,
            &skill.visibility,
        )?;
    } else {
        access.require_view(
            "skill",
            skill.owner_user_id,
            skill.owner_team_id,
            &skill.visibility,
        )?;
    }
    Ok(skill)
}

/// Loads the agent or skill a proposal is for, checking the caller's access to it.
/// Returns its display name and current version.
async fn proposal_resource(
    state: &AppState,
    auth: &AuthContext,
    proposal: &ChangeProposal,
    manage: bool,
) -> Result<(String, i32), ApiError> {
    if proposal.resource_type == "agent" {
        let agent = state
            .store
            .get_agent(auth.org_id, proposal.resource_id)
            .await?;
        let access = AccessScope::load(state, auth).await?;
        if manage {
            access.require_manage(
                "agent",
                agent.owner_user_id,
                agent.owner_team_id,
                &agent.visibility,
            )?;
        } else {
            access.require_view(
                "agent",
                agent.owner_user_id,
                agent.owner_team_id,
                &agent.visibility,
            )?;
        }
        Ok((agent.name, agent.current_version))
    } else {
        let skill = load_skill_for(state, auth, proposal.resource_id, manage).await?;
        Ok((skill.name, skill.version))
    }
}

/// Loads a proposal the caller may view; a proposal on a resource the caller cannot see
/// is reported as not found.
async fn visible_proposal(
    state: &AppState,
    auth: &AuthContext,
    id: Uuid,
) -> Result<(ChangeProposal, String, i32), ApiError> {
    let proposal = state.store.get_change_proposal(auth.org_id, id).await?;
    let (name, current) = proposal_resource(state, auth, &proposal, false)
        .await
        .map_err(|error| {
            if error.status == StatusCode::FORBIDDEN {
                ApiError::not_found("change proposal")
            } else {
                error
            }
        })?;
    Ok((proposal, name, current))
}

// ---- views -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeProposalPage {
    pub items: Vec<ChangeProposal>,
    pub next_cursor: Option<String>,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeProposalDetail {
    pub proposal: ChangeProposal,
    /// The agent or skill name.
    pub resource_name: String,
    /// The resource's version now.
    pub current_version: i32,
    /// The resource moved past the proposal's base version: approving it is refused.
    pub stale: bool,
    /// The proposal compared with its base version.
    pub diff: ChangeDiff,
    /// What the caller may do with it.
    pub can_decide: bool,
    pub can_withdraw: bool,
}

use utoipa::ToSchema;

// ---- skill versions --------------------------------------------------------------------

#[utoipa::path(
    get,
    path = "/api/v1/skills/{skill_id}/versions",
    tag = "skills",
    responses((status = 200, body = [SkillVersionSummary]))
)]
pub async fn list_skill_versions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(skill_id): Path<Uuid>,
) -> Result<Json<Vec<SkillVersionSummary>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    load_skill_for(&state, &auth, skill_id, false).await?;
    Ok(Json(
        state
            .store
            .list_skill_versions(auth.org_id, skill_id)
            .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/v1/skills/{skill_id}/versions/{version}",
    tag = "skills",
    responses((status = 200, body = SkillVersion))
)]
pub async fn get_skill_version(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((skill_id, version)): Path<(Uuid, i32)>,
) -> Result<Json<SkillVersion>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    load_skill_for(&state, &auth, skill_id, false).await?;
    Ok(Json(
        state
            .store
            .get_skill_version(auth.org_id, skill_id, version)
            .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/v1/skills/{skill_id}/versions/compare",
    tag = "skills",
    params(crate::handlers::agents::CompareQuery),
    responses((status = 200, body = ChangeDiff))
)]
pub async fn compare_skill_versions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(skill_id): Path<Uuid>,
    Query(query): Query<crate::handlers::agents::CompareQuery>,
) -> Result<Json<ChangeDiff>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let skill = load_skill_for(&state, &auth, skill_id, false).await?;
    let to = query.to.unwrap_or(skill.version);
    let left = state
        .store
        .get_skill_version(auth.org_id, skill_id, query.from)
        .await?;
    let right = state
        .store
        .get_skill_version(auth.org_id, skill_id, to)
        .await?;
    Ok(Json(diff_snapshots(
        &format!("version {}", query.from),
        &skill_snapshot(&SkillContent::from(&left)),
        &format!("version {to}"),
        &skill_snapshot(&SkillContent::from(&right)),
    )))
}

#[utoipa::path(
    post,
    path = "/api/v1/skills/{skill_id}/versions/{version}/restore",
    tag = "skills",
    request_body = crate::handlers::agents::RestoreVersionRequest,
    responses(
        (status = 200, body = Skill, description = "The earlier content is now the newest version"),
        (status = 403, description = "The review policy requires a proposal (`review_required`)", body = crate::error::ErrorEnvelope),
        (status = 409, description = "Nothing to restore, or the skill moved on since `expectedVersion`", body = crate::error::ErrorEnvelope)
    )
)]
pub async fn restore_skill_version(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((skill_id, version)): Path<(Uuid, i32)>,
    crate::extract::OptionalJson(body): crate::extract::OptionalJson<
        crate::handlers::agents::RestoreVersionRequest,
    >,
) -> Result<Json<Skill>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    load_skill_for(&state, &auth, skill_id, true).await?;
    crate::changes::require_direct_change(&state, &auth, "skills").await?;
    let expected = body.expected_version;
    let earlier = state
        .store
        .get_skill_version(auth.org_id, skill_id, version)
        .await?;
    let content = SkillContent::from(&earlier);
    let (skill, changed) = state
        .store
        .update_skill_versioned(
            auth.org_id,
            skill_id,
            Some(auth.user_id),
            &content.change(),
            expected,
        )
        .await?;
    if !changed {
        return Err(ApiError::conflict(
            "nothing to restore: this version's content is already the current version",
        ));
    }
    audit::record(
        &state,
        &auth,
        "skill.version_restored",
        Some("skill"),
        Some(skill_id),
        serde_json::json!({ "fromVersion": version, "version": skill.version }),
    )
    .await;
    Ok(Json(skill))
}

// ---- proposing -------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProposeAgentChangeRequest {
    /// The proposed definition. Give this or `restoreFrom`.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub definition: Option<AgentDefinition>,
    /// Propose bringing back this earlier version.
    #[serde(default)]
    pub restore_from: Option<i32>,
    /// Why the change is proposed (shown to reviewers).
    #[serde(default)]
    pub reason: Option<String>,
    /// The version the change was written against (default: the current one). A
    /// proposal against an older version is refused with 409.
    #[serde(default)]
    pub base_version: Option<i32>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProposeSkillChangeRequest {
    /// Fields left out keep their current value.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub files: Option<serde_json::Value>,
    #[serde(default)]
    pub required_tools: Option<Vec<String>>,
    /// Propose bringing back this earlier version instead.
    #[serde(default)]
    pub restore_from: Option<i32>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub base_version: Option<i32>,
}

fn require_base(base: Option<i32>, current: i32) -> Result<i32, ApiError> {
    let base = base.unwrap_or(current);
    if base != current {
        return Err(ApiError::conflict(
            orbit_store::agents::stale_version_message(base, current),
        ));
    }
    Ok(base)
}

#[allow(clippy::too_many_arguments)]
async fn store_proposal(
    state: &AppState,
    auth: &AuthContext,
    headers: &HeaderMap,
    resource_type: &str,
    resource_id: Uuid,
    base_version: i32,
    proposed: &serde_json::Value,
    reason: &str,
    restore_from: Option<i32>,
) -> Result<ChangeProposal, ApiError> {
    let client = client_of(headers);
    let proposal = state
        .store
        .create_change_proposal(&NewChangeProposal {
            org_id: auth.org_id,
            resource_type,
            resource_id,
            base_version,
            proposed,
            reason,
            kind: if restore_from.is_some() {
                "restore"
            } else {
                "edit"
            },
            restore_from,
            author_type: author_type(auth),
            author_user_id: Some(auth.user_id),
            author_email: Some(auth.email.as_str()),
            author_token_id: auth.token_id,
            client: client.as_deref(),
        })
        .await?;
    audit::record(
        state,
        auth,
        &format!("{resource_type}.change_proposed"),
        Some(resource_type),
        Some(resource_id),
        serde_json::json!({
            "proposalId": proposal.id,
            "baseVersion": base_version,
            "kind": proposal.kind,
            "restoreFrom": restore_from,
        }),
    )
    .await;
    Ok(proposal)
}

#[utoipa::path(
    post,
    path = "/api/v1/agents/{agent_id}/proposals",
    tag = "changes",
    request_body = ProposeAgentChangeRequest,
    responses(
        (status = 201, body = ChangeProposal),
        (status = 409, description = "The agent moved past `baseVersion`, or nothing would change", body = crate::error::ErrorEnvelope)
    )
)]
pub async fn propose_agent_change(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(agent_id): Path<Uuid>,
    headers: HeaderMap,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ProposeAgentChangeRequest>,
) -> Result<(StatusCode, Json<ChangeProposal>), ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let agent = state.store.get_agent(auth.org_id, agent_id).await?;
    // Anyone who may use the agent may propose a change for review; deciding it needs
    // manage access and approvals:decide.
    AccessScope::load(&state, &auth).await?.require_use(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    let reason = clean_text("reason", body.reason.as_deref(), MAX_REASON_CHARS)?;
    let base = require_base(body.base_version, agent.current_version)?;
    let definition = match (body.definition, body.restore_from) {
        (Some(definition), None) => definition,
        (None, Some(version)) => {
            let earlier = state
                .store
                .get_agent_version(auth.org_id, agent_id, version)
                .await?;
            agent_version_definition(&agent, &earlier)?
        }
        _ => {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "definition",
                "give either definition or restoreFrom",
            )]))
        }
    };
    // Metadata is edited directly and never reviewed; the proposal carries only the
    // configuration (the web app saves a changed name separately).
    let mut definition = definition;
    definition.metadata = crate::changes::current_metadata(&agent);
    check_agent_definition(&state, &auth, &definition).await?;
    let current = state.store.get_current_version(auth.org_id, &agent).await?;
    let spec = serde_json::to_value(&definition.spec)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if current.spec == spec {
        return Err(ApiError::conflict(
            "nothing to propose: the definition matches the current version",
        ));
    }
    let proposed =
        serde_json::to_value(&definition).map_err(|error| ApiError::internal(error.to_string()))?;
    let proposal = store_proposal(
        &state,
        &auth,
        &headers,
        "agent",
        agent_id,
        base,
        &proposed,
        &reason,
        body.restore_from,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(proposal)))
}

#[utoipa::path(
    post,
    path = "/api/v1/skills/{skill_id}/proposals",
    tag = "changes",
    request_body = ProposeSkillChangeRequest,
    responses(
        (status = 201, body = ChangeProposal),
        (status = 409, description = "The skill moved past `baseVersion`, or nothing would change", body = crate::error::ErrorEnvelope)
    )
)]
pub async fn propose_skill_change(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(skill_id): Path<Uuid>,
    headers: HeaderMap,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ProposeSkillChangeRequest>,
) -> Result<(StatusCode, Json<ChangeProposal>), ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let skill = state.store.get_skill(auth.org_id, skill_id).await?;
    AccessScope::load(&state, &auth).await?.require_use(
        "skill",
        skill.owner_user_id,
        skill.owner_team_id,
        &skill.visibility,
    )?;
    let reason = clean_text("reason", body.reason.as_deref(), MAX_REASON_CHARS)?;
    let base = require_base(body.base_version, skill.version)?;
    let current = SkillContent::from(&skill);
    let proposed = if let Some(version) = body.restore_from {
        let edits = body.name.is_some()
            || body.description.is_some()
            || body.content.is_some()
            || body.files.is_some()
            || body.required_tools.is_some();
        if edits {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "restoreFrom",
                "give either restoreFrom or new content, not both",
            )]));
        }
        let earlier = state
            .store
            .get_skill_version(auth.org_id, skill_id, version)
            .await?;
        SkillContent::from(&earlier)
    } else {
        SkillContent {
            name: body
                .name
                .map(|name| name.trim().to_string())
                .unwrap_or(current.name.clone()),
            description: body
                .description
                .map(|text| text.trim().to_string())
                .unwrap_or(current.description.clone()),
            content: body.content.unwrap_or(current.content.clone()),
            files: body.files.unwrap_or(current.files.clone()),
            required_tools: body
                .required_tools
                .unwrap_or(current.required_tools.clone()),
        }
    };
    crate::handlers::skills::validate_skill(
        &skill.slug,
        &proposed.name,
        &proposed.content,
        &proposed.files,
        &proposed.required_tools,
    )?;
    if proposed == current {
        return Err(ApiError::conflict(
            "nothing to propose: the content matches the current version",
        ));
    }
    let value =
        serde_json::to_value(&proposed).map_err(|error| ApiError::internal(error.to_string()))?;
    let proposal = store_proposal(
        &state,
        &auth,
        &headers,
        "skill",
        skill_id,
        base,
        &value,
        &reason,
        body.restore_from,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(proposal)))
}

// ---- listing and reading ---------------------------------------------------------------

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct ChangeProposalQuery {
    /// `pending`, `approved`, `rejected`, `withdrawn` or `superseded`.
    pub status: Option<String>,
    /// `agent` or `skill`.
    pub resource_type: Option<String>,
    pub resource_id: Option<Uuid>,
    pub cursor: Option<String>,
    /// 1 to 100 (default 50).
    pub limit: Option<i64>,
}

#[utoipa::path(
    get,
    path = "/api/v1/change-proposals",
    tag = "changes",
    params(ChangeProposalQuery),
    responses((status = 200, body = ChangeProposalPage))
)]
pub async fn list_change_proposals(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<ChangeProposalQuery>,
) -> Result<Json<ChangeProposalPage>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    if let Some(status) = query.status.as_deref() {
        if !["pending", "approved", "rejected", "withdrawn", "superseded"].contains(&status) {
            return Err(ApiError::bad_request(format!("unknown status '{status}'")));
        }
    }
    if let Some(kind) = query.resource_type.as_deref() {
        if !["agent", "skill"].contains(&kind) {
            return Err(ApiError::bad_request(format!(
                "unknown resource type '{kind}'"
            )));
        }
    }
    let cursor = match query.cursor.as_deref().filter(|cursor| !cursor.is_empty()) {
        Some(cursor) => {
            Some(Uuid::parse_str(cursor).map_err(|_| ApiError::bad_request("invalid cursor"))?)
        }
        None => None,
    };
    // Out of range is a 400, not a silent clamp (#443).
    let limit = query.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::bad_request("limit must be 1 to 100"));
    }
    let access = AccessScope::load(&state, &auth).await?;
    let (items, next_cursor, total) = state
        .store
        .list_change_proposals(
            auth.org_id,
            &ChangeProposalFilter {
                status: query.status.as_deref(),
                resource_type: query.resource_type.as_deref(),
                resource_id: query.resource_id,
            },
            cursor,
            limit,
            Some(&access.store_access()),
        )
        .await?;
    Ok(Json(ChangeProposalPage {
        items,
        next_cursor,
        total,
    }))
}

/// Whether the caller could decide this proposal: the reviewer checks without the
/// resource lookup (done by the caller).
fn decide_refusal(
    auth: &AuthContext,
    policy: &ChangeReviewPolicy,
    proposal: &ChangeProposal,
) -> Option<&'static str> {
    if !auth.can(Permission::ApprovalsDecide) || !auth.can(Permission::AgentsWrite) {
        return Some("deciding changes needs the approvals:decide and agents:write permissions");
    }
    if auth.method == AuthMethod::ApiToken && policy.mode != "off" {
        return Some("changes under review are decided by a person, not with an API token");
    }
    if policy.require_different_reviewer && proposal.author_user_id == Some(auth.user_id) {
        return Some("this organization requires a different person to approve a change");
    }
    None
}

#[utoipa::path(
    get,
    path = "/api/v1/change-proposals/{proposal_id}",
    tag = "changes",
    responses((status = 200, body = ChangeProposalDetail))
)]
pub async fn get_change_proposal(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(proposal_id): Path<Uuid>,
) -> Result<Json<ChangeProposalDetail>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let (proposal, resource_name, current_version) =
        visible_proposal(&state, &auth, proposal_id).await?;
    Ok(Json(
        detail(&state, &auth, proposal, resource_name, current_version).await?,
    ))
}

async fn detail(
    state: &AppState,
    auth: &AuthContext,
    proposal: ChangeProposal,
    resource_name: String,
    current_version: i32,
) -> Result<ChangeProposalDetail, ApiError> {
    let base_label = format!("version {}", proposal.base_version);
    let to_label = if proposal.status == "approved" {
        proposal
            .result_version
            .map(|version| format!("version {version}"))
            .unwrap_or_else(|| "proposal".into())
    } else {
        "proposal".into()
    };
    let diff = if proposal.resource_type == "agent" {
        let agent = state
            .store
            .get_agent(auth.org_id, proposal.resource_id)
            .await?;
        let mut proposed: AgentDefinition = serde_json::from_value(proposal.proposed.clone())
            .map_err(|error| ApiError::internal(format!("stored proposal is invalid: {error}")))?;
        let base = match state
            .store
            .get_agent_version(auth.org_id, agent.id, proposal.base_version)
            .await
        {
            Ok(version) => {
                // Only the configuration is reviewed: show both sides with the same
                // name, description and labels.
                let base = agent_version_definition(&agent, &version)?;
                proposed.metadata = base.metadata.clone();
                agent_snapshot(&base)
            }
            Err(_) => Vec::new(),
        };
        diff_snapshots(&base_label, &base, &to_label, &agent_snapshot(&proposed))
    } else {
        let base = match state
            .store
            .get_skill_version(auth.org_id, proposal.resource_id, proposal.base_version)
            .await
        {
            Ok(version) => skill_snapshot(&SkillContent::from(&version)),
            Err(_) => Vec::new(),
        };
        let proposed: SkillContent = serde_json::from_value(proposal.proposed.clone())
            .map_err(|error| ApiError::internal(format!("stored proposal is invalid: {error}")))?;
        diff_snapshots(&base_label, &base, &to_label, &skill_snapshot(&proposed))
    };
    let pending = proposal.status == "pending";
    let policy = state.store.get_change_review_policy(auth.org_id).await?;
    let manage = proposal_resource(state, auth, &proposal, true)
        .await
        .is_ok();
    let can_decide = pending && manage && decide_refusal(auth, &policy, &proposal).is_none();
    let can_withdraw = pending && proposal.author_user_id == Some(auth.user_id);
    Ok(ChangeProposalDetail {
        stale: pending && proposal.base_version != current_version,
        proposal,
        resource_name,
        current_version,
        diff,
        can_decide,
        can_withdraw,
    })
}

// ---- deciding --------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecideChangeRequest {
    /// Shown with the decision.
    #[serde(default)]
    pub note: Option<String>,
}

async fn require_decider(
    state: &AppState,
    auth: &AuthContext,
    proposal: &ChangeProposal,
) -> Result<(), ApiError> {
    auth.require(Permission::ApprovalsDecide)?;
    auth.require(Permission::AgentsWrite)?;
    proposal_resource(state, auth, proposal, true).await?;
    let policy = state.store.get_change_review_policy(auth.org_id).await?;
    if let Some(message) = decide_refusal(auth, &policy, proposal) {
        return Err(ApiError::forbidden(message));
    }
    Ok(())
}

#[utoipa::path(
    post,
    path = "/api/v1/change-proposals/{proposal_id}/approve",
    tag = "changes",
    request_body = DecideChangeRequest,
    responses(
        (status = 200, body = ChangeProposalDetail, description = "Approved; the change is now the newest version"),
        (status = 403, description = "The caller may not decide this proposal", body = crate::error::ErrorEnvelope),
        (status = 409, description = "The proposal is not pending, or the resource moved past its base version (the proposal stays pending)", body = crate::error::ErrorEnvelope)
    )
)]
pub async fn approve_change_proposal(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(proposal_id): Path<Uuid>,
    crate::extract::OptionalJson(body): crate::extract::OptionalJson<DecideChangeRequest>,
) -> Result<Json<ChangeProposalDetail>, ApiError> {
    let (proposal, _, _) = visible_proposal(&state, &auth, proposal_id).await?;
    require_decider(&state, &auth, &proposal).await?;
    let note = clean_text("note", body.note.as_deref(), MAX_NOTE_CHARS)?;
    let note = Some(note.as_str()).filter(|note| !note.is_empty());
    if proposal.status != "pending" {
        return Err(ApiError::conflict("this proposal is no longer pending"));
    }
    let (approved, version) = if proposal.resource_type == "agent" {
        let mut definition: AgentDefinition = serde_json::from_value(proposal.proposed.clone())
            .map_err(|error| ApiError::internal(format!("stored proposal is invalid: {error}")))?;
        // A rename after the proposal must survive its approval.
        let agent = state
            .store
            .get_agent(auth.org_id, proposal.resource_id)
            .await?;
        definition.metadata = crate::changes::current_metadata(&agent);
        // Providers, connections and skills may have changed since it was proposed, and
        // the approver must be allowed to use what the definition binds.
        check_agent_definition(&state, &auth, &definition).await?;
        let (approved, version) = state
            .store
            .approve_agent_change(
                auth.org_id,
                proposal_id,
                &definition,
                auth.user_id,
                &auth.email,
                note,
            )
            .await?;
        (approved, version.version)
    } else {
        let content: SkillContent = serde_json::from_value(proposal.proposed.clone())
            .map_err(|error| ApiError::internal(format!("stored proposal is invalid: {error}")))?;
        let skill = state
            .store
            .get_skill(auth.org_id, proposal.resource_id)
            .await?;
        crate::handlers::skills::validate_skill(
            &skill.slug,
            &content.name,
            &content.content,
            &content.files,
            &content.required_tools,
        )?;
        let (approved, skill) = state
            .store
            .approve_skill_change(
                auth.org_id,
                proposal_id,
                &content.change(),
                auth.user_id,
                &auth.email,
                note,
            )
            .await?;
        (approved, skill.version)
    };
    audit::record(
        &state,
        &auth,
        &format!("{}.change_approved", approved.resource_type),
        Some(&approved.resource_type),
        Some(approved.resource_id),
        serde_json::json!({
            "proposalId": approved.id,
            "version": version,
            "author": approved.author_email,
        }),
    )
    .await;
    let (approved, name, current) = visible_proposal(&state, &auth, approved.id).await?;
    Ok(Json(detail(&state, &auth, approved, name, current).await?))
}

#[utoipa::path(
    post,
    path = "/api/v1/change-proposals/{proposal_id}/reject",
    tag = "changes",
    request_body = DecideChangeRequest,
    responses((status = 200, body = ChangeProposalDetail))
)]
pub async fn reject_change_proposal(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(proposal_id): Path<Uuid>,
    crate::extract::OptionalJson(body): crate::extract::OptionalJson<DecideChangeRequest>,
) -> Result<Json<ChangeProposalDetail>, ApiError> {
    let (proposal, _, _) = visible_proposal(&state, &auth, proposal_id).await?;
    auth.require(Permission::ApprovalsDecide)?;
    auth.require(Permission::AgentsWrite)?;
    proposal_resource(&state, &auth, &proposal, true).await?;
    let policy = state.store.get_change_review_policy(auth.org_id).await?;
    if auth.method == AuthMethod::ApiToken && policy.mode != "off" {
        return Err(ApiError::forbidden(
            "changes under review are decided by a person, not with an API token",
        ));
    }
    close(&state, &auth, proposal, "rejected", body).await
}

#[utoipa::path(
    post,
    path = "/api/v1/change-proposals/{proposal_id}/withdraw",
    tag = "changes",
    request_body = DecideChangeRequest,
    responses((status = 200, body = ChangeProposalDetail))
)]
pub async fn withdraw_change_proposal(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(proposal_id): Path<Uuid>,
    crate::extract::OptionalJson(body): crate::extract::OptionalJson<DecideChangeRequest>,
) -> Result<Json<ChangeProposalDetail>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let (proposal, _, _) = visible_proposal(&state, &auth, proposal_id).await?;
    if proposal.author_user_id != Some(auth.user_id) {
        return Err(ApiError::forbidden(
            "only the author can withdraw a proposal; reviewers reject it",
        ));
    }
    close(&state, &auth, proposal, "withdrawn", body).await
}

async fn close(
    state: &AppState,
    auth: &AuthContext,
    proposal: ChangeProposal,
    status: &str,
    body: DecideChangeRequest,
) -> Result<Json<ChangeProposalDetail>, ApiError> {
    let note = clean_text("note", body.note.as_deref(), MAX_NOTE_CHARS)?;
    let closed = state
        .store
        .close_change_proposal(
            auth.org_id,
            proposal.id,
            status,
            auth.user_id,
            &auth.email,
            Some(note.as_str()).filter(|note| !note.is_empty()),
        )
        .await?;
    audit::record(
        state,
        auth,
        &format!("{}.change_{status}", closed.resource_type),
        Some(&closed.resource_type),
        Some(closed.resource_id),
        serde_json::json!({ "proposalId": closed.id }),
    )
    .await;
    let (closed, name, current) = visible_proposal(state, auth, closed.id).await?;
    Ok(Json(detail(state, auth, closed, name, current).await?))
}

// ---- policy ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeReviewSettings {
    /// `off`, `api_tokens` or `all`.
    pub mode: String,
    pub require_different_reviewer: bool,
    pub updated_by: Option<Uuid>,
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Whether changes made by this caller (with this sign-in or token) need review.
    pub review_required_for_me: bool,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateChangeReviewRequest {
    pub mode: String,
    #[serde(default = "default_true")]
    pub require_different_reviewer: bool,
}

fn default_true() -> bool {
    true
}

/// Whether a change-review update weakens the policy: a mode that reviews fewer
/// changes (`all` > `api_tokens` > `off`), or dropping the different-reviewer rule.
fn relaxes_review(before: &ChangeReviewPolicy, update: &UpdateChangeReviewRequest) -> bool {
    let reach = |mode: &str| match mode {
        "all" => 2,
        "api_tokens" => 1,
        _ => 0,
    };
    reach(&update.mode) < reach(&before.mode)
        || (before.require_different_reviewer && !update.require_different_reviewer)
}

fn settings_view(policy: ChangeReviewPolicy, auth: &AuthContext) -> ChangeReviewSettings {
    ChangeReviewSettings {
        review_required_for_me: review_required_for(&policy, auth),
        mode: policy.mode,
        require_different_reviewer: policy.require_different_reviewer,
        updated_by: policy.updated_by,
        updated_at: policy.updated_at,
    }
}

/// Anyone who can read agents may read the policy: the web app needs it to know whether
/// a save will be proposed.
#[utoipa::path(
    get,
    path = "/api/v1/settings/change-review",
    tag = "settings",
    responses((status = 200, body = ChangeReviewSettings))
)]
pub async fn get_change_review(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<ChangeReviewSettings>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let policy = state.store.get_change_review_policy(auth.org_id).await?;
    Ok(Json(settings_view(policy, &auth)))
}

#[utoipa::path(
    put,
    path = "/api/v1/settings/change-review",
    tag = "settings",
    request_body = UpdateChangeReviewRequest,
    responses((status = 200, body = ChangeReviewSettings))
)]
pub async fn update_change_review(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<UpdateChangeReviewRequest>,
) -> Result<Json<ChangeReviewSettings>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    if !orbit_store::CHANGE_REVIEW_MODES.contains(&body.mode.as_str()) {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "mode",
            "use off, api_tokens or all",
        )]));
    }
    let before = state.store.get_change_review_policy(auth.org_id).await?;
    // Otherwise a token the policy constrains could switch it off and write directly.
    if auth.method == AuthMethod::ApiToken && before.mode != "off" {
        return Err(ApiError::forbidden(
            "while change review is on, the policy is changed by a person, not with an API token",
        ));
    }
    // Reviewing fewer changes, or letting a proposer approve their own, weakens an
    // approval control: that needs every permission, not just settings:write (#324).
    if relaxes_review(&before, &body) {
        super::settings::require_full_authority(&auth, "change review")?;
    }
    let policy = state
        .store
        .set_change_review_policy(
            auth.org_id,
            &body.mode,
            body.require_different_reviewer,
            auth.user_id,
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "settings.change_review.updated",
        Some("settings"),
        None,
        serde_json::json!({
            "mode": policy.mode,
            "previousMode": before.mode,
            "requireDifferentReviewer": policy.require_different_reviewer,
        }),
    )
    .await;
    Ok(Json(settings_view(policy, &auth)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(mode: &str, require_different_reviewer: bool) -> ChangeReviewPolicy {
        ChangeReviewPolicy {
            mode: mode.into(),
            require_different_reviewer,
            updated_by: None,
            updated_at: None,
        }
    }

    fn update(mode: &str, require_different_reviewer: bool) -> UpdateChangeReviewRequest {
        UpdateChangeReviewRequest {
            mode: mode.into(),
            require_different_reviewer,
        }
    }

    #[test]
    fn reviewing_fewer_changes_or_dropping_the_reviewer_rule_relaxes_the_policy() {
        for (before, after) in [("all", "api_tokens"), ("all", "off"), ("api_tokens", "off")] {
            assert!(relaxes_review(
                &policy(before, false),
                &update(after, false)
            ));
            assert!(!relaxes_review(
                &policy(after, false),
                &update(before, false)
            ));
        }
        assert!(relaxes_review(&policy("all", true), &update("all", false)));
        assert!(!relaxes_review(&policy("all", false), &update("all", true)));
        assert!(!relaxes_review(&policy("off", true), &update("off", true)));
    }
}
