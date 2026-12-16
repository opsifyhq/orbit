//! Work, whatever started it (#739, ADR 0026): asking for a task once, and seeing
//! and steering work without going through a responsibility.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use orbit_contracts::responsibility::SpecRefusal;
use orbit_contracts::task_request::{TaskRequest, TASK_REQUEST_CONTRACT};
use orbit_contracts::work::{Admit, WorkKey};
use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use orbit_store::work::{Admitted, NewWork};
use orbit_store::WorkItem;

use super::responsibilities::{
    cancel_work, reconcile_work, reopen_work, work_detail, CancelWorkRequest, ReconcileWorkRequest,
    WorkDetail,
};
use crate::access::AccessScope;
use crate::audit;
use crate::error::ApiError;
use crate::responsibilities::{authorize_owner, Asked};
use crate::state::AppState;

/// A task asked for once. `request` is an
/// `orbit_contracts::task_request::TaskRequest`; `contract`, `tenant` and
/// `requestedBy` may be left out and default to the current contract, the caller's
/// organization and the caller. `key` is the caller's own name for the request:
/// asking again with the same key and the same request is asking once.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AskWorkRequest {
    pub key: String,
    #[schema(value_type = Object)]
    pub request: Value,
}

#[derive(Debug, Clone, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct WorkQuery {
    /// 1 to 500, default 100.
    pub limit: Option<i64>,
    /// `queued`, `blocked`, `active`, `waiting`, `settled` or `uncertain`.
    pub state: Option<String>,
}

fn invalid(path: impl Into<String>, message: impl Into<String>) -> ApiError {
    ApiError::validation(vec![ValidationIssue::new(path, message)])
}

fn read_request(auth: &AuthContext, mut value: Value) -> Result<TaskRequest, ApiError> {
    let Some(fields) = value.as_object_mut() else {
        return Err(invalid("request", "the request is an object"));
    };
    fields
        .entry("contract")
        .or_insert_with(|| json!(TASK_REQUEST_CONTRACT));
    fields.entry("tenant").or_insert_with(|| json!(auth.org_id));
    fields
        .entry("requestedBy")
        .or_insert_with(|| json!(auth.user_id));
    let request = TaskRequest::parse(&value).map_err(|refusal| {
        let path = match &refusal {
            SpecRefusal::Malformed(_) => "request".to_owned(),
            other => format!("request.{}", other.field()),
        };
        invalid(path, refusal.to_string())
    })?;
    // Nobody asks in another's name: the requester's permissions decide what runs.
    if request.requested_by != auth.user_id {
        return Err(invalid(
            "request.requestedBy",
            "a task is asked for as yourself",
        ));
    }
    Ok(request)
}

/// Who answers for the work now: the owner of its responsibility, or who asked.
async fn answers_for(state: &AppState, work: &WorkItem) -> Result<Option<Uuid>, ApiError> {
    match work.responsibility_id {
        Some(id) => Ok(Some(
            state
                .store
                .get_responsibility(work.org_id, id)
                .await?
                .owner_user_id,
        )),
        None => match work.queue_item_id {
            // The record of a queue item: the owner of the item's team, now.
            Some(item) => match state.store.get_team_queue_item(work.org_id, item).await {
                Ok(item) => Ok(state
                    .store
                    .get_agent_team(work.org_id, item.team_id)
                    .await?
                    .owner_user_id),
                Err(orbit_store::StoreError::NotFound(_)) => Ok(work.owner_user_id),
                Err(error) => Err(error.into()),
            },
            None => Ok(work.owner_user_id),
        },
    }
}

/// Work a team's queue runs is steered where the queue is: the queue decides and
/// the ledger copies, so a change made here would be undone or, worse, would say
/// something the queue did not decide.
///
/// Once the item is gone (removed, or deleted with its team) there is no queue left
/// to steer it in. A record that it left uncertain would then never be closed, so
/// saying what was found (`reconciling`) is allowed here; cancelling and trying again
/// are not, because nothing would run it.
async fn steered_here(
    state: &AppState,
    work: WorkItem,
    reconciling: bool,
) -> Result<WorkItem, ApiError> {
    let Some(item) = work.queue_item_id else {
        return Ok(work);
    };
    match state.store.get_team_queue_item(work.org_id, item).await {
        Ok(_) => Err(ApiError::conflict(
            "this work is run by its team's queue: cancel, retry or resolve the queue item instead",
        )),
        Err(orbit_store::StoreError::NotFound(_)) if reconciling => Ok(work),
        Err(orbit_store::StoreError::NotFound(_)) => Err(ApiError::conflict(
            "the queue item this work was for is gone: nothing would run it again. If it is uncertain, say what was found",
        )),
        Err(error) => Err(error.into()),
    }
}

fn sees_all(access: &AccessScope) -> bool {
    access.is_privileged() || !access.team_isolation
}

/// Whether the caller may see the work. The record of a queue item says what the
/// item is about, so on top of the rule for all work the caller must be allowed to
/// see the item's team, also where the organization does not isolate teams. Once the item or its
/// team is gone, to who answered for it and to owners and admins.
async fn sees(
    state: &AppState,
    access: &AccessScope,
    work: &WorkItem,
    owner: Option<Uuid>,
) -> Result<bool, ApiError> {
    let Some(item) = work.queue_item_id else {
        return Ok(sees_all(access) || owner == Some(access.user_id));
    };
    if access.is_privileged() {
        return Ok(true);
    }
    let team = match state.store.get_team_queue_item(work.org_id, item).await {
        Ok(item) => state.store.get_agent_team(work.org_id, item.team_id).await,
        Err(error) => Err(error),
    };
    let answers = owner == Some(access.user_id);
    match team {
        Ok(team) => Ok(queue_record_shown(
            sees_all(access),
            answers,
            Some(access.can_view(team.owner_user_id, team.owner_team_id, &team.visibility)),
        )),
        Err(orbit_store::StoreError::NotFound(_)) => {
            Ok(queue_record_shown(sees_all(access), answers, None))
        }
        Err(error) => Err(error.into()),
    }
}

/// The rule for a caller who is not an owner or admin. `sees_team` is `None` once
/// the item or its team is gone.
fn queue_record_shown(sees_all: bool, answers: bool, sees_team: Option<bool>) -> bool {
    match sees_team {
        Some(sees_team) => (sees_all || answers) && sees_team,
        None => answers,
    }
}

#[cfg(test)]
mod tests {
    use super::queue_record_shown;

    /// Seeing all of the organization's work is not seeing a private team's queue,
    /// and nothing is shown of a team that is gone except to who answered for it.
    #[test]
    fn a_queue_record_is_shown_only_with_its_team() {
        assert!(!queue_record_shown(true, false, Some(false)));
        assert!(!queue_record_shown(true, true, Some(false)));
        assert!(queue_record_shown(true, false, Some(true)));
        assert!(!queue_record_shown(false, false, Some(true)));
        assert!(queue_record_shown(false, true, Some(true)));
        assert!(!queue_record_shown(true, false, None));
        assert!(queue_record_shown(false, true, None));
    }
}

/// The work, for a caller who may see it. Work that is hidden does not exist.
async fn visible_work(
    state: &AppState,
    auth: &AuthContext,
    id: Uuid,
) -> Result<(WorkItem, AccessScope, Option<Uuid>), ApiError> {
    let access = AccessScope::load(state, auth).await?;
    let work = state.store.get_work(auth.org_id, id).await?;
    let owner = answers_for(state, &work).await?;
    if !sees(state, &access, &work, owner).await? {
        return Err(ApiError::not_found("work"));
    }
    Ok((work, access, owner))
}

/// The work, for a caller who may steer it: who answers for it, or an owner or
/// admin of the organization.
async fn steered_work(
    state: &AppState,
    auth: &AuthContext,
    id: Uuid,
) -> Result<WorkItem, ApiError> {
    auth.require(Permission::TriggersWrite)?;
    let (work, access, owner) = visible_work(state, auth, id).await?;
    if !access.is_privileged() && owner != Some(access.user_id) {
        return Err(ApiError::forbidden(
            "only who answers for this work, or an owner or admin of the organization, can change it",
        ));
    }
    Ok(work)
}

/// Ask for a task once. The request is frozen with the work; what the requester may
/// do is checked now and again when an attempt starts. Asking again with the same key
/// and the same request returns the same work (200); the same key with another
/// request is refused (409).
#[utoipa::path(post, path = "/api/v1/work", tag = "work", request_body = AskWorkRequest, responses((status = 201, body = WorkDetail), (status = 200, body = WorkDetail, description = "Asked before with this key"), (status = 409, description = "The key names another request"), (status = 422, description = "The request is refused")))]
pub async fn ask_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<AskWorkRequest>,
) -> Result<(StatusCode, Json<WorkDetail>), ApiError> {
    auth.require(Permission::TriggersWrite)?;
    let request = read_request(&auth, body.request)?;
    let contract = request.contract(Uuid::nil());
    // Stored and never run would be a promise nobody keeps: refuse what this build
    // does not run.
    if !crate::work_runs::runs(&contract, crate::work_runs::stored_reports(&state).await?) {
        return Err(invalid(
            "request",
            format!(
                "{}: this installation runs a report by one agent or one team whose evidence is a delivered output; a report by one agent that requires its stored artifact runs only when an owner has turned that on, and the requirement's id has to be an artifact name",
                crate::responsibilities::NOT_RUN
            ),
        ));
    }
    if let Err(denied) = authorize_owner(
        &state,
        auth.org_id,
        &Asked {
            tenant: request.tenant,
            owner: request.requested_by,
            actor: &request.actor,
            connections: &request.connections,
        },
    )
    .await?
    {
        let issue = ValidationIssue::new(format!("request.{}", denied.field), denied.message);
        return Err(match denied.reason {
            "permission_revoked" | "connection_revoked" => {
                let mut error = ApiError::forbidden(issue.message.clone());
                error.details = vec![issue];
                error
            }
            _ => ApiError::validation(vec![issue]),
        });
    }
    let key = WorkKey::of(
        auth.org_id,
        &request.source(),
        &request.subject,
        Some(body.key.as_str()),
    )
    .map_err(|refusal| invalid("key", refusal.to_string()))?;
    let frozen = serde_json::to_value(&request).map_err(|e| ApiError::internal(e.to_string()))?;
    let digest = request.digest();
    let admitted = state
        .store
        .admit_work(&NewWork {
            key: &key,
            source_ref: &json!(request.source()),
            subject: &json!(request.subject),
            title: &request.name,
            owner_user_id: Some(request.requested_by),
            responsibility: None,
            request: Some((&frozen, &digest)),
            max_attempts: i32::from(request.attempts),
            admit: Admit::Queued,
            reason: None,
        })
        .await?;
    let (status, work) = match admitted {
        Admitted::Stored(work) => {
            audit::record(
                &state,
                &auth,
                "work.asked",
                Some("work"),
                Some(work.id),
                json!({ "digest": digest, "goal": request.goal.kind(), "actor": request.actor }),
            )
            .await;
            (StatusCode::CREATED, work)
        }
        Admitted::Duplicate(work) | Admitted::AlreadyOpen(work) => {
            if work.request_digest.as_deref() != Some(digest.as_str()) {
                return Err(ApiError::conflict(
                    "this key was used for another request; give a new request a key of its own",
                ));
            }
            (StatusCode::OK, work)
        }
    };
    Ok((status, work_detail(&state, work).await?))
}

/// Work, newest first: all of the organization's for who may see all of it,
/// otherwise the work the caller answers for.
#[utoipa::path(get, path = "/api/v1/work", tag = "work", params(WorkQuery), responses((status = 200, body = [WorkItem])))]
pub async fn list_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<WorkQuery>,
) -> Result<Json<Vec<WorkItem>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::bad_request("limit must be between 1 and 500"));
    }
    if let Some(state) = query.state.as_deref() {
        if ![
            "queued",
            "blocked",
            "active",
            "waiting",
            "settled",
            "uncertain",
        ]
        .contains(&state)
        {
            return Err(ApiError::bad_request(
                "state is queued, blocked, active, waiting, settled or uncertain",
            ));
        }
    }
    let access = AccessScope::load(&state, &auth).await?;
    let only_owner = (!sees_all(&access)).then_some(access.user_id);
    let listed = state
        .store
        .list_work(auth.org_id, only_owner, query.state.as_deref(), None, limit)
        .await?;
    // Records of queue items are checked one by one: who may see them depends on
    // the item's team. A page can therefore be shorter than its limit.
    let mut shown = Vec::with_capacity(listed.len());
    for work in listed {
        // Listed for one owner means the caller answers for it.
        if work.queue_item_id.is_none() || sees(&state, &access, &work, only_owner).await? {
            shown.push(work);
        }
    }
    Ok(Json(shown))
}

#[utoipa::path(get, path = "/api/v1/work/{work_id}", tag = "work", responses((status = 200, body = WorkDetail), (status = 404, description = "No such work, or not the caller's to see")))]
pub async fn get_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<WorkDetail>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let (work, _, _) = visible_work(&state, &auth, id).await?;
    work_detail(&state, work).await
}

/// Cancel work. See the control of the same name under a responsibility.
#[utoipa::path(post, path = "/api/v1/work/{work_id}/cancel", tag = "work", request_body = CancelWorkRequest, responses((status = 200, body = WorkDetail), (status = 409, description = "The work is settled")))]
pub async fn cancel(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CancelWorkRequest>,
) -> Result<Json<WorkDetail>, ApiError> {
    let before = steered_here(&state, steered_work(&state, &auth, id).await?, false).await?;
    cancel_work(&state, &auth, before, body).await
}

/// Say what the last attempt of uncertain work changed.
#[utoipa::path(post, path = "/api/v1/work/{work_id}/reconcile", tag = "work", request_body = ReconcileWorkRequest, responses((status = 200, body = WorkDetail), (status = 409, description = "The work is not uncertain, or its last run has not ended")))]
pub async fn reconcile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ReconcileWorkRequest>,
) -> Result<Json<WorkDetail>, ApiError> {
    let before = steered_here(&state, steered_work(&state, &auth, id).await?, true).await?;
    reconcile_work(&state, &auth, before, body).await
}

/// Try failed or cancelled work again.
#[utoipa::path(post, path = "/api/v1/work/{work_id}/reopen", tag = "work", responses((status = 200, body = WorkDetail), (status = 409, description = "The work is not failed or cancelled")))]
pub async fn reopen(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<WorkDetail>, ApiError> {
    let before = steered_here(&state, steered_work(&state, &auth, id).await?, false).await?;
    reopen_work(&state, &auth, before).await
}
