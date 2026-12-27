use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::Deserialize;
use uuid::Uuid;

use orbit_security::{AuthContext, Permission};
use orbit_store::Trigger;

use crate::access::AccessScope;
use crate::audit;
use crate::dto::{CreateTriggerRequest, TriggerView, UpdateTriggerRequest};
use crate::error::ApiError;
use crate::paging::{Page, PageQuery};
use crate::state::AppState;

#[derive(Debug, Clone, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct TriggerListQuery {
    pub agent_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

impl TriggerListQuery {
    fn page(&self) -> PageQuery {
        PageQuery {
            limit: self.limit,
            cursor: self.cursor.clone(),
        }
    }
}

#[utoipa::path(get, path = "/api/v1/triggers", tag = "triggers", params(TriggerListQuery), responses((status = 200, body = Page<TriggerView>)))]
pub async fn list_triggers(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<TriggerListQuery>,
) -> Result<Json<Page<TriggerView>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let access = AccessScope::load(&state, &auth).await?;
    if query.agent_id.is_some() && query.team_id.is_some() {
        return Err(ApiError::bad_request(
            "choose either agentId or teamId, not both",
        ));
    }
    let triggers = state
        .store
        .list_triggers(
            auth.org_id,
            query.agent_id,
            query.team_id,
            Some(&access.store_access()),
        )
        .await?;
    let page = Page::from_vec(triggers, &query.page(), 100)?;
    Ok(Json(Page {
        items: trigger_views(&state, auth.org_id, &access, page.items).await?,
        next_cursor: page.next_cursor,
        total: page.total,
    }))
}

#[utoipa::path(post, path = "/api/v1/triggers", tag = "triggers", request_body = CreateTriggerRequest, responses((status = 201, body = TriggerView)))]
pub async fn create_trigger(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateTriggerRequest>,
) -> Result<(StatusCode, Json<TriggerView>), ApiError> {
    auth.require(Permission::TriggersWrite)?;
    if body.agent_id.is_some() == body.team_id.is_some() {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new(
                "agentId",
                "choose exactly one target: agentId or teamId",
            ),
        ]));
    }
    if body.team_id.is_some() {
        if body.harness.is_some() {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new(
                    "harness",
                    "worker and harness are chosen by the team, not the trigger",
                ),
            ]));
        }
        if body.kind != "schedule" {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new("kind", "team triggers support only schedule"),
            ]));
        }
    }
    if let Some(harness) = &body.harness {
        let kind = crate::preflight::parse_harness("harness", harness)?;
        crate::preflight::require_harness_available(&state, auth.org_id, kind).await?;
    }
    let mut issues = Vec::new();
    match body.kind.as_str() {
        "schedule" => {
            let cron = body
                .config
                .get("cron")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let timezone = body.config.get("timezone").and_then(|v| v.as_str());
            issues.extend(orbit_domain::schedule_issues(cron, timezone, "config."));
        }
        "event" => {
            if body
                .config
                .get("subject")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .is_empty()
            {
                issues.push(orbit_domain::ValidationIssue::new(
                    "config.subject",
                    "event subject filter is required",
                ));
            }
        }
        "webhook" | "manual" => {}
        other => issues.push(orbit_domain::ValidationIssue::new(
            "kind",
            format!("unknown trigger kind '{other}'"),
        )),
    }
    if !issues.is_empty() {
        return Err(ApiError::validation(issues));
    }

    let access = AccessScope::load(&state, &auth).await?;
    let trigger = if let Some(team_id) = body.team_id {
        // A team trigger makes its owner run the whole team, so creation needs use rights
        // on the team and on every step agent it will execute.
        let team = state.store.get_agent_team(auth.org_id, team_id).await?;
        access.require_use(
            "agent team",
            team.owner_user_id,
            team.owner_team_id,
            &team.visibility,
        )?;
        let definition = crate::team_runs::parse_definition(&team)?;
        let step_agent_ids: Vec<Uuid> = definition.steps.iter().map(|step| step.agent_id).collect();
        crate::preflight::authorize_team_run(
            &state,
            auth.org_id,
            &access,
            &team,
            &step_agent_ids,
            &crate::team_runs::team_connection_ids(&definition),
        )
        .await?;
        let trigger = state
            .store
            .create_team_trigger(
                auth.org_id,
                Some(auth.user_id),
                team_id,
                &body.kind,
                body.config,
                body.enabled.unwrap_or(true),
            )
            .await?;
        audit::record(
            &state,
            &auth,
            "trigger.created",
            Some("trigger"),
            Some(trigger.id),
            serde_json::json!({ "teamId": team_id, "kind": trigger.kind }),
        )
        .await;
        trigger
    } else {
        let agent_id = body.agent_id.ok_or_else(|| {
            ApiError::validation(vec![orbit_domain::ValidationIssue::new(
                "agentId",
                "agentId or teamId is required",
            )])
        })?;
        // A trigger makes its owner run the target agent, so creation needs use rights on
        // the agent and on every connection/provider its current spec references. Without
        // this an Operator could attach a trigger to a private agent and execute it via
        // the scheduler.
        let agent = state.store.get_agent(auth.org_id, agent_id).await?;
        access.require_use(
            "agent",
            agent.owner_user_id,
            agent.owner_team_id,
            &agent.visibility,
        )?;
        // An archived agent cannot run, so a trigger on it could only fail (#438).
        if agent.status == "archived" {
            return Err(ApiError::conflict(
                "the agent is archived; restore it before adding a trigger",
            ));
        }
        let version = state.store.get_current_version(auth.org_id, &agent).await?;
        let spec = crate::handlers::parse_spec(&version)?;
        crate::preflight::require_spec_references_use(&state, auth.org_id, &access, &spec).await?;
        let trigger = state
            .store
            .create_trigger(
                auth.org_id,
                Some(auth.user_id),
                agent_id,
                &body.kind,
                body.harness.as_deref(),
                body.config,
                body.enabled.unwrap_or(true),
            )
            .await?;
        audit::record(
            &state,
            &auth,
            "trigger.created",
            Some("trigger"),
            Some(trigger.id),
            serde_json::json!({ "agentId": agent_id, "kind": trigger.kind }),
        )
        .await;
        trigger
    };
    Ok((
        StatusCode::CREATED,
        Json(trigger_view(&state, &auth, trigger).await?),
    ))
}

/// Each trigger with what the caller may do with it, from the check the routes make.
pub(crate) async fn trigger_views(
    state: &AppState,
    org_id: Uuid,
    access: &AccessScope,
    triggers: Vec<Trigger>,
) -> Result<Vec<TriggerView>, ApiError> {
    let agents: Vec<Uuid> = triggers.iter().filter_map(|t| t.agent_id).collect();
    let teams: Vec<Uuid> = triggers.iter().filter_map(|t| t.agent_team_id).collect();
    let mut targets = state
        .store
        .resource_ownerships(org_id, "agents", &agents)
        .await?;
    targets.extend(
        state
            .store
            .resource_ownerships(org_id, "agent_teams", &teams)
            .await?,
    );
    Ok(triggers
        .into_iter()
        .map(|trigger| {
            let target = trigger
                .agent_id
                .or(trigger.agent_team_id)
                .and_then(|id| targets.get(&id));
            let may = |stops| check_trigger_manage(access, &trigger, target, stops).is_ok();
            TriggerView {
                can_pause: may(true),
                can_resume: may(false),
                trigger,
            }
        })
        .collect())
}

async fn trigger_view(
    state: &AppState,
    auth: &AuthContext,
    trigger: Trigger,
) -> Result<TriggerView, ApiError> {
    let access = AccessScope::load(state, auth).await?;
    trigger_views(state, auth.org_id, &access, vec![trigger])
        .await?
        .pop()
        .ok_or_else(|| ApiError::not_found("trigger"))
}

/// Who owns the agent or team a trigger runs, which team it belongs to, and its visibility.
type Target = (Option<Uuid>, Option<Uuid>, String);

/// Whether the caller may change this trigger. As in the trigger list, the caller must see
/// the trigger and the agent or team it runs, or the trigger is not found.
///
/// A trigger a user owns fires as that user, so turning it on takes manage rights on the
/// trigger itself. Stopping it (`stops`: disable or delete) also needs only manage on
/// the agent or team it runs, whose manager may stop anything that runs it, as creating
/// a trigger there needed only use. A spec-managed trigger has no owner of its own: the
/// agent's or team's manager manages it. A trigger's owner who no longer sees what it
/// runs may still stop it, but not turn it on again.
fn check_trigger_manage(
    access: &AccessScope,
    trigger: &Trigger,
    target: Option<&Target>,
    stops: bool,
) -> Result<(), ApiError> {
    if !access.can_view(
        trigger.owner_user_id,
        trigger.owner_team_id,
        &trigger.visibility,
    ) {
        return Err(ApiError::not_found("trigger"));
    }
    let sees_target =
        target.is_none_or(|(user, team, visibility)| access.can_view(*user, *team, visibility));
    if !sees_target {
        if stops && trigger.owner_user_id == Some(access.user_id) {
            return Ok(());
        }
        return Err(ApiError::not_found("trigger"));
    }
    let manages_trigger = access.can_manage(trigger.owner_user_id, trigger.owner_team_id);
    let manages_target = (trigger.owner_user_id.is_none() || stops)
        && target.is_some_and(|(user, team, _)| access.can_manage(*user, *team));
    if !manages_trigger && !manages_target {
        return Err(ApiError::forbidden("you cannot manage this trigger"));
    }
    Ok(())
}

/// A trigger the caller may change ([`check_trigger_manage`]).
async fn require_trigger_manage(
    state: &AppState,
    auth: &AuthContext,
    trigger_id: Uuid,
    stops: bool,
) -> Result<Trigger, ApiError> {
    let (trigger, target) = trigger_with_target(state, auth.org_id, trigger_id).await?;
    let access = AccessScope::load(state, auth).await?;
    check_trigger_manage(&access, &trigger, target.as_ref(), stops)?;
    Ok(trigger)
}

/// A trigger with the ownership of the agent or team it runs.
async fn trigger_with_target(
    state: &AppState,
    org_id: Uuid,
    trigger_id: Uuid,
) -> Result<(Trigger, Option<Target>), ApiError> {
    let trigger = state.store.get_trigger(org_id, trigger_id).await?;
    let target = match (trigger.agent_id, trigger.agent_team_id) {
        (Some(agent_id), _) => {
            let agent = state.store.get_agent(org_id, agent_id).await?;
            Some((agent.owner_user_id, agent.owner_team_id, agent.visibility))
        }
        (None, Some(team_id)) => {
            let team = state.store.get_agent_team(org_id, team_id).await?;
            Some((team.owner_user_id, team.owner_team_id, team.visibility))
        }
        (None, None) => None,
    };
    Ok((trigger, target))
}

/// A trigger is seen only by somebody who sees the agent or team it runs, as in the
/// list: its schedule holds that agent's task. Its own row does not say so, since one
/// written from a specification has no owner.
pub(super) async fn require_target_view(
    state: &AppState,
    org_id: Uuid,
    access: &AccessScope,
    trigger_id: Uuid,
) -> Result<(), ApiError> {
    let (_, target) = trigger_with_target(state, org_id, trigger_id).await?;
    match target {
        Some((user, team, visibility)) if !access.can_view(user, team, &visibility) => {
            Err(ApiError::not_found("trigger"))
        }
        _ => Ok(()),
    }
}

#[utoipa::path(patch, path = "/api/v1/triggers/{trigger_id}", tag = "triggers", request_body = UpdateTriggerRequest, responses((status = 200, body = TriggerView)))]
pub async fn update_trigger(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(trigger_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<UpdateTriggerRequest>,
) -> Result<Json<TriggerView>, ApiError> {
    auth.require(Permission::TriggersWrite)?;
    let trigger =
        require_trigger_manage(&state, &auth, trigger_id, body.enabled != Some(true)).await?;
    // Enabling a trigger that names a harness applies the create rule again: the
    // harness may have been disabled since.
    if body.enabled == Some(true) {
        if let Some(harness) = trigger.harness_kind.as_deref() {
            let kind = crate::preflight::parse_harness("harness", harness)?;
            crate::preflight::require_harness_available(&state, auth.org_id, kind).await?;
        }
    }
    let trigger = match body.enabled {
        Some(enabled) => {
            state
                .store
                .set_trigger_enabled(auth.org_id, trigger_id, enabled)
                .await?
        }
        None => state.store.get_trigger(auth.org_id, trigger_id).await?,
    };
    audit::record(
        &state,
        &auth,
        "trigger.updated",
        Some("trigger"),
        Some(trigger.id),
        serde_json::json!({ "enabled": trigger.enabled }),
    )
    .await;
    Ok(Json(trigger_view(&state, &auth, trigger).await?))
}

#[utoipa::path(delete, path = "/api/v1/triggers/{trigger_id}", tag = "triggers", responses((status = 204)))]
pub async fn delete_trigger(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(trigger_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::TriggersWrite)?;
    require_trigger_manage(&state, &auth, trigger_id, true).await?;
    state.store.delete_trigger(auth.org_id, trigger_id).await?;
    audit::record(
        &state,
        &auth,
        "trigger.deleted",
        Some("trigger"),
        Some(trigger_id),
        serde_json::json!({}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
