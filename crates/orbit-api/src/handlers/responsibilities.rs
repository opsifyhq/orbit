//! Responsibilities: standing duties with an owner (#738, ADR 0025).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use orbit_contracts::responsibility::{Occurs, ResponsibilitySpec, SpecRefusal};
use orbit_contracts::work_contract::Actor;
use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use orbit_store::responsibilities::{NewResponsibilityVersion, ResponsibilityChange};
use orbit_store::{
    Responsibility, ResponsibilityOccurrence, ResponsibilityVersion, WorkAttempt, WorkItem,
    WorkTransition,
};

use crate::access::AccessScope;
use crate::audit;
use crate::error::ApiError;
use crate::paging::{Page, PageQuery};
use crate::responsibilities::{authorize, escalation_targets, Denied};
use crate::state::AppState;

/// A new responsibility. `spec` is one version
/// (`orbit_contracts::responsibility::ResponsibilitySpec`). `tenant` and `owner` may be
/// left out: they default to the caller's organization and to the caller.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateResponsibilityRequest {
    #[schema(value_type = Object)]
    pub spec: Value,
}

/// The next version of a responsibility. `owner` left out of `spec` keeps the
/// current owner.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewResponsibilityVersionRequest {
    /// The version this edit was made from. When it is no longer the current one the
    /// edit is refused with 409 and nothing is written.
    pub expected_version: i32,
    #[schema(value_type = Object)]
    pub spec: Value,
}

/// A responsibility with its current version.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResponsibilityDetail {
    pub responsibility: Responsibility,
    pub current: ResponsibilityVersion,
    /// Whether occurrences of the current version start work that this release runs
    /// (ADR 0026): a report by one agent or one team whose evidence is a delivered
    /// output, and a report by one agent that requires its stored artifact while the
    /// installation runs those (`GET /api/v1/settings/work`). When false, occurrences are recorded with the version they froze and
    /// their work is refused.
    pub runs_work: bool,
}

#[derive(Debug, Clone, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct OccurrenceQuery {
    /// 1 to 500, default 100.
    pub limit: Option<i64>,
}

/// One piece of work with its attempts and every transition it went through.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkDetail {
    pub work: WorkItem,
    /// Oldest first. Empty while nothing runs a work contract.
    pub attempts: Vec<WorkAttempt>,
    /// Oldest first; the first is the admission.
    pub transitions: Vec<WorkTransition>,
    /// Whether each attempt met the work contract, decided from the control plane's
    /// records and kept as decided (ADR 0028). Oldest first. An attempt that ended
    /// before its run could be judged (cancelled, failed, refused) has none.
    pub decisions: Vec<orbit_store::WorkDecision>,
}

/// Why work is cancelled. Kept with the transition.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelWorkRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

/// What a person found after an attempt left work uncertain.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReconcileWorkRequest {
    /// `done`: the effect is there and the work is complete. `failed`: the effect is
    /// there and the work failed. `nothing`: nothing was changed, verified and not
    /// assumed; the work is tried again if attempts are left.
    #[schema(value_type = String, example = "nothing")]
    pub found: orbit_contracts::work::Found,
    /// How it was established. Required: it is the only record of the check.
    pub reason: String,
}

fn refused(denied: Denied) -> ApiError {
    let issue = ValidationIssue::new(format!("spec.{}", denied.field), denied.message);
    match denied.reason {
        "permission_revoked" | "connection_revoked" => {
            let mut error = ApiError::forbidden(issue.message.clone());
            error.details = vec![issue];
            error
        }
        _ => ApiError::validation(vec![issue]),
    }
}

/// Read and validate a specification. `tenant` defaults to the caller's
/// organization and `owner` to `owner`: the caller for a new responsibility, the
/// current owner for an edit, so that an edit by an admin does not quietly make the
/// admin the owner.
fn read_spec(
    auth: &AuthContext,
    owner: Uuid,
    mut value: Value,
) -> Result<ResponsibilitySpec, ApiError> {
    let Some(fields) = value.as_object_mut() else {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "spec",
            "the specification is an object",
        )]));
    };
    fields.entry("tenant").or_insert_with(|| json!(auth.org_id));
    fields.entry("owner").or_insert_with(|| json!(owner));
    let spec = ResponsibilitySpec::parse(&value).map_err(|refusal| {
        let path = match &refusal {
            SpecRefusal::Malformed(_) => "spec".to_owned(),
            other => format!("spec.{}", other.field()),
        };
        ApiError::validation(vec![ValidationIssue::new(path, refusal.to_string())])
    })?;
    // The parse also reads frozen versions, so it accepts the seconds and year fields
    // that older versions stored; a version written now has five fields.
    if let Occurs::Cadence { cron, timezone } = &spec.occurs {
        if let Some(issue) = orbit_domain::schedule_issues(cron, timezone.as_deref(), "occurs.")
            .into_iter()
            .next()
        {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "spec.occurs",
                issue.message,
            )]));
        }
    }
    Ok(spec)
}

/// Everything that is checked before a version is written.
async fn check_version(
    state: &AppState,
    auth: &AuthContext,
    access: &AccessScope,
    spec: &ResponsibilitySpec,
) -> Result<(), ApiError> {
    // Only somebody who may act for the whole organization names another owner.
    if spec.owner != auth.user_id && !access.is_privileged() {
        return Err(ApiError::forbidden(
            "only an owner or admin of the organization can make somebody else the owner",
        ));
    }
    authorize(state, auth.org_id, spec)
        .await?
        .map_err(refused)?;
    escalation_targets(state, auth.org_id, spec)
        .await?
        .map_err(refused)
}

fn new_version<'a>(
    spec: &'a ResponsibilitySpec,
    value: &'a Value,
    digest: &'a str,
) -> NewResponsibilityVersion<'a> {
    let (agent_id, agent_team_id) = match &spec.actor {
        Actor::Agent { id } => (Some(*id), None),
        Actor::Team { id } => (None, Some(*id)),
    };
    NewResponsibilityVersion {
        name: &spec.name,
        owner_user_id: spec.owner,
        agent_id,
        agent_team_id,
        cadence: spec.cadence(),
        spec: value,
        digest,
    }
}

/// With team isolation on, a responsibility is seen by its owner and by owners and
/// admins of the organization. Without it, by everyone who may read agents.
fn require_view(access: &AccessScope, responsibility: &Responsibility) -> Result<(), ApiError> {
    if access.is_privileged()
        || responsibility.owner_user_id == access.user_id
        || !access.team_isolation
    {
        Ok(())
    } else {
        Err(ApiError::not_found("responsibility"))
    }
}

fn require_manage(access: &AccessScope, responsibility: &Responsibility) -> Result<(), ApiError> {
    require_view(access, responsibility)?;
    if access.is_privileged() || responsibility.owner_user_id == access.user_id {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "only its owner, or an owner or admin of the organization, can change this responsibility",
        ))
    }
}

async fn detail(
    state: &AppState,
    responsibility: Responsibility,
) -> Result<ResponsibilityDetail, ApiError> {
    let current = state
        .store
        .get_responsibility_version(
            responsibility.org_id,
            responsibility.id,
            responsibility.current_version,
        )
        .await?;
    let stored_reports = crate::work_runs::stored_reports(state).await?;
    let runs_work = orbit_contracts::responsibility::ResponsibilitySpec::parse(&current.spec)
        .ok()
        .and_then(|spec| {
            crate::responsibilities::occurrence_work(
                &spec,
                responsibility.id,
                current.version,
                chrono::Utc::now(),
                stored_reports,
            )
        })
        .is_some_and(|work| work.iter().any(|piece| piece.attempts.is_some()));
    Ok(ResponsibilityDetail {
        responsibility,
        current,
        runs_work,
    })
}

#[utoipa::path(get, path = "/api/v1/responsibilities", tag = "responsibilities", params(PageQuery), responses((status = 200, body = Page<Responsibility>)))]
pub async fn list_responsibilities(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<Responsibility>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let access = AccessScope::load(&state, &auth).await?;
    let visible: Vec<Responsibility> = state
        .store
        .list_responsibilities(auth.org_id)
        .await?
        .into_iter()
        .filter(|responsibility| require_view(&access, responsibility).is_ok())
        .collect();
    Ok(Json(Page::from_vec(visible, &page, 100)?))
}

#[utoipa::path(post, path = "/api/v1/responsibilities", tag = "responsibilities", request_body = CreateResponsibilityRequest, responses((status = 201, body = ResponsibilityDetail), (status = 409, description = "The name is taken"), (status = 422, description = "The specification is refused")))]
pub async fn create_responsibility(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateResponsibilityRequest>,
) -> Result<(StatusCode, Json<ResponsibilityDetail>), ApiError> {
    auth.require(Permission::TriggersWrite)?;
    let spec = read_spec(&auth, auth.user_id, body.spec)?;
    let access = AccessScope::load(&state, &auth).await?;
    check_version(&state, &auth, &access, &spec).await?;
    let value = serde_json::to_value(&spec).map_err(|e| ApiError::internal(e.to_string()))?;
    let digest = spec.digest();
    let responsibility = state
        .store
        .create_responsibility(
            auth.org_id,
            Some(auth.user_id),
            &new_version(&spec, &value, &digest),
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "responsibility.created",
        Some("responsibility"),
        Some(responsibility.id),
        json!({ "version": 1, "digest": digest, "owner": spec.owner, "goal": spec.goal.kind() }),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(detail(&state, responsibility).await?),
    ))
}

#[utoipa::path(get, path = "/api/v1/responsibilities/{responsibility_id}", tag = "responsibilities", responses((status = 200, body = ResponsibilityDetail)))]
pub async fn get_responsibility(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<ResponsibilityDetail>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let access = AccessScope::load(&state, &auth).await?;
    let responsibility = state.store.get_responsibility(auth.org_id, id).await?;
    require_view(&access, &responsibility)?;
    Ok(Json(detail(&state, responsibility).await?))
}

#[utoipa::path(get, path = "/api/v1/responsibilities/{responsibility_id}/versions", tag = "responsibilities", responses((status = 200, body = Vec<ResponsibilityVersion>)))]
pub async fn list_responsibility_versions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<ResponsibilityVersion>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let access = AccessScope::load(&state, &auth).await?;
    let responsibility = state.store.get_responsibility(auth.org_id, id).await?;
    require_view(&access, &responsibility)?;
    Ok(Json(
        state
            .store
            .list_responsibility_versions(auth.org_id, id)
            .await?,
    ))
}

#[utoipa::path(get, path = "/api/v1/responsibilities/{responsibility_id}/versions/{version}", tag = "responsibilities", responses((status = 200, body = ResponsibilityVersion)))]
pub async fn get_responsibility_version(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, version)): Path<(Uuid, i32)>,
) -> Result<Json<ResponsibilityVersion>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let access = AccessScope::load(&state, &auth).await?;
    let responsibility = state.store.get_responsibility(auth.org_id, id).await?;
    require_view(&access, &responsibility)?;
    Ok(Json(
        state
            .store
            .get_responsibility_version(auth.org_id, id, version)
            .await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/responsibilities/{responsibility_id}/versions", tag = "responsibilities", request_body = NewResponsibilityVersionRequest, responses((status = 200, body = ResponsibilityDetail), (status = 409, description = "expectedVersion is no longer current, or the responsibility is retired")))]
pub async fn add_responsibility_version(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<NewResponsibilityVersionRequest>,
) -> Result<Json<ResponsibilityDetail>, ApiError> {
    auth.require(Permission::TriggersWrite)?;
    let access = AccessScope::load(&state, &auth).await?;
    let responsibility = state.store.get_responsibility(auth.org_id, id).await?;
    require_manage(&access, &responsibility)?;
    let spec = read_spec(&auth, responsibility.owner_user_id, body.spec)?;
    check_version(&state, &auth, &access, &spec).await?;
    let value = serde_json::to_value(&spec).map_err(|e| ApiError::internal(e.to_string()))?;
    let digest = spec.digest();
    let updated = state
        .store
        .add_responsibility_version(
            auth.org_id,
            id,
            body.expected_version,
            Some(auth.user_id),
            &new_version(&spec, &value, &digest),
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "responsibility.versioned",
        Some("responsibility"),
        Some(id),
        json!({
            "version": updated.current_version,
            "from": body.expected_version,
            "digest": digest,
            "owner": spec.owner,
        }),
    )
    .await;
    Ok(Json(detail(&state, updated).await?))
}

async fn change(
    state: AppState,
    auth: AuthContext,
    id: Uuid,
    change: ResponsibilityChange,
) -> Result<Json<ResponsibilityDetail>, ApiError> {
    auth.require(Permission::TriggersWrite)?;
    let access = AccessScope::load(&state, &auth).await?;
    let responsibility = state.store.get_responsibility(auth.org_id, id).await?;
    require_manage(&access, &responsibility)?;
    // Resuming is acting again: what the owner may do is checked as it is now, not as
    // it was when the responsibility was paused.
    if change == ResponsibilityChange::Resume && responsibility.state == "paused" {
        let current = state
            .store
            .get_responsibility_version(auth.org_id, id, responsibility.current_version)
            .await?;
        let spec = ResponsibilitySpec::parse(&current.spec).map_err(|refusal| {
            ApiError::conflict(format!(
                "the current version cannot be resumed ({refusal}); write a new version first"
            ))
        })?;
        authorize(&state, auth.org_id, &spec)
            .await?
            .map_err(refused)?;
    }
    let (updated, ended) = state
        .store
        .change_responsibility(auth.org_id, id, change)
        .await?;
    if updated.state != responsibility.state {
        let action = match change {
            ResponsibilityChange::Pause => "responsibility.paused",
            ResponsibilityChange::Resume => "responsibility.resumed",
            ResponsibilityChange::Retire => "responsibility.retired",
        };
        audit::record(
            &state,
            &auth,
            action,
            Some("responsibility"),
            Some(id),
            json!({ "version": updated.current_version, "waitingOccurrencesEnded": ended }),
        )
        .await;
    }
    Ok(Json(detail(&state, updated).await?))
}

#[utoipa::path(post, path = "/api/v1/responsibilities/{responsibility_id}/pause", tag = "responsibilities", responses((status = 200, body = ResponsibilityDetail), (status = 409, description = "The responsibility is retired")))]
pub async fn pause_responsibility(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<ResponsibilityDetail>, ApiError> {
    change(state, auth, id, ResponsibilityChange::Pause).await
}

#[utoipa::path(post, path = "/api/v1/responsibilities/{responsibility_id}/resume", tag = "responsibilities", responses((status = 200, body = ResponsibilityDetail), (status = 409, description = "The responsibility is retired")))]
pub async fn resume_responsibility(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<ResponsibilityDetail>, ApiError> {
    change(state, auth, id, ResponsibilityChange::Resume).await
}

#[utoipa::path(post, path = "/api/v1/responsibilities/{responsibility_id}/retire", tag = "responsibilities", responses((status = 200, body = ResponsibilityDetail)))]
pub async fn retire_responsibility(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<ResponsibilityDetail>, ApiError> {
    change(state, auth, id, ResponsibilityChange::Retire).await
}

#[utoipa::path(get, path = "/api/v1/responsibilities/{responsibility_id}/occurrences", tag = "responsibilities", params(OccurrenceQuery), responses((status = 200, body = Vec<ResponsibilityOccurrence>)))]
pub async fn list_responsibility_occurrences(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Query(query): Query<OccurrenceQuery>,
) -> Result<Json<Vec<ResponsibilityOccurrence>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::bad_request("limit must be between 1 and 500"));
    }
    let access = AccessScope::load(&state, &auth).await?;
    let responsibility = state.store.get_responsibility(auth.org_id, id).await?;
    require_view(&access, &responsibility)?;
    Ok(Json(
        state
            .store
            .list_responsibility_occurrences(auth.org_id, id, limit)
            .await?,
    ))
}

/// The work a responsibility's occurrences were admitted as (#739), newest first.
#[utoipa::path(get, path = "/api/v1/responsibilities/{responsibility_id}/work", tag = "responsibilities", params(OccurrenceQuery), responses((status = 200, body = Vec<WorkItem>)))]
pub async fn list_responsibility_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Query(query): Query<OccurrenceQuery>,
) -> Result<Json<Vec<WorkItem>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::bad_request("limit must be between 1 and 500"));
    }
    let access = AccessScope::load(&state, &auth).await?;
    let responsibility = state.store.get_responsibility(auth.org_id, id).await?;
    require_view(&access, &responsibility)?;
    Ok(Json(
        state
            .store
            .list_work(auth.org_id, None, None, Some(id), limit)
            .await?,
    ))
}

#[utoipa::path(get, path = "/api/v1/responsibilities/{responsibility_id}/work/{work_id}", tag = "responsibilities", responses((status = 200, body = WorkDetail), (status = 404, description = "No such work of this responsibility")))]
pub async fn get_responsibility_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, work_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WorkDetail>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let access = AccessScope::load(&state, &auth).await?;
    let responsibility = state.store.get_responsibility(auth.org_id, id).await?;
    require_view(&access, &responsibility)?;
    let work = state.store.get_work(auth.org_id, work_id).await?;
    if work.responsibility_id != Some(id) {
        return Err(ApiError::not_found("work"));
    }
    Ok(Json(WorkDetail {
        attempts: state.store.list_work_attempts(auth.org_id, work_id).await?,
        decisions: state
            .store
            .list_work_decisions(auth.org_id, work_id)
            .await?,
        transitions: state
            .store
            .list_work_transitions(auth.org_id, work_id)
            .await?,
        work,
    }))
}

/// The work, for a caller who may change the responsibility it belongs to.
async fn managed_work(
    state: &AppState,
    auth: &AuthContext,
    id: Uuid,
    work_id: Uuid,
) -> Result<WorkItem, ApiError> {
    auth.require(Permission::TriggersWrite)?;
    let access = AccessScope::load(state, auth).await?;
    let responsibility = state.store.get_responsibility(auth.org_id, id).await?;
    require_manage(&access, &responsibility)?;
    let work = state.store.get_work(auth.org_id, work_id).await?;
    if work.responsibility_id != Some(id) {
        return Err(ApiError::not_found("work"));
    }
    Ok(work)
}

pub(super) async fn work_detail(
    state: &AppState,
    work: WorkItem,
) -> Result<Json<WorkDetail>, ApiError> {
    Ok(Json(WorkDetail {
        attempts: state.store.list_work_attempts(work.org_id, work.id).await?,
        decisions: state
            .store
            .list_work_decisions(work.org_id, work.id)
            .await?,
        transitions: state
            .store
            .list_work_transitions(work.org_id, work.id)
            .await?,
        work,
    }))
}

pub(super) fn bounded_reason(reason: Option<&str>) -> Result<Option<&str>, ApiError> {
    let reason = reason.map(str::trim).filter(|reason| !reason.is_empty());
    if reason.is_some_and(|reason| reason.chars().count() > 500) {
        return Err(ApiError::bad_request(
            "reason must be at most 500 characters",
        ));
    }
    Ok(reason)
}

pub(super) fn actor(auth: &AuthContext) -> String {
    format!("user:{}", auth.user_id)
}

/// Cancel work. Work nobody holds ends as cancelled at once. For work under attempt
/// the request is recorded and passed to its run; the run's end settles the work.
/// Work whose last attempt may have changed something stays uncertain until it is
/// reconciled: cancelling it does not release it.
#[utoipa::path(post, path = "/api/v1/responsibilities/{responsibility_id}/work/{work_id}/cancel", tag = "responsibilities", request_body = CancelWorkRequest, responses((status = 200, body = WorkDetail), (status = 409, description = "The work is settled")))]
pub async fn cancel_responsibility_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, work_id)): Path<(Uuid, Uuid)>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CancelWorkRequest>,
) -> Result<Json<WorkDetail>, ApiError> {
    let before = managed_work(&state, &auth, id, work_id).await?;
    cancel_work(&state, &auth, before, body).await
}

pub(super) async fn cancel_work(
    state: &AppState,
    auth: &AuthContext,
    before: WorkItem,
    body: CancelWorkRequest,
) -> Result<Json<WorkDetail>, ApiError> {
    let reason = bounded_reason(body.reason.as_deref())?;
    let work = state
        .store
        .cancel_work(auth.org_id, before.id, reason, Some(&actor(auth)))
        .await?;
    audit::record(
        state,
        auth,
        "work.cancel_requested",
        Some("work"),
        Some(before.id),
        json!({ "responsibilityId": before.responsibility_id, "from": before.state, "to": work.state, "reason": reason }),
    )
    .await;
    work_detail(state, work).await
}

/// Say what the last attempt of uncertain work changed. Only uncertain work is
/// reconciled, and only by someone who may change the responsibility.
#[utoipa::path(post, path = "/api/v1/responsibilities/{responsibility_id}/work/{work_id}/reconcile", tag = "responsibilities", request_body = ReconcileWorkRequest, responses((status = 200, body = WorkDetail), (status = 409, description = "The work is not uncertain")))]
pub async fn reconcile_responsibility_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, work_id)): Path<(Uuid, Uuid)>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ReconcileWorkRequest>,
) -> Result<Json<WorkDetail>, ApiError> {
    let before = managed_work(&state, &auth, id, work_id).await?;
    reconcile_work(&state, &auth, before, body).await
}

pub(super) async fn reconcile_work(
    state: &AppState,
    auth: &AuthContext,
    before: WorkItem,
    body: ReconcileWorkRequest,
) -> Result<Json<WorkDetail>, ApiError> {
    let Some(reason) = bounded_reason(Some(&body.reason))? else {
        return Err(ApiError::bad_request(
            "reason is required: say how it was established",
        ));
    };
    // Nothing can be said about a run that is still going. Its work would be tried
    // again beside it.
    let attempts = state
        .store
        .list_work_attempts(auth.org_id, before.id)
        .await?;
    if let Some(execution_id) = attempts.last().and_then(|attempt| attempt.execution_id) {
        match state.store.get_execution(auth.org_id, execution_id).await {
            Ok(execution)
                if !execution
                    .status
                    .parse::<orbit_domain::ExecutionStatus>()
                    .is_ok_and(|status| status.is_terminal()) =>
            {
                return Err(ApiError::conflict(format!(
                    "the run of its last attempt has not ended (execution {execution_id} is {}); cancel that run first",
                    execution.status
                )));
            }
            Ok(_) | Err(orbit_store::StoreError::NotFound(_)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    // The same for work a team does: its attempt's run is the team's run.
    if let Some(team_run_id) = attempts.last().and_then(|attempt| attempt.team_run_id) {
        match state.store.get_team_run(auth.org_id, team_run_id).await {
            Ok(run) if !matches!(run.status.as_str(), "succeeded" | "failed" | "cancelled") => {
                return Err(ApiError::conflict(format!(
                    "the run of its last attempt has not ended (team run {team_run_id} is {}); cancel that run first",
                    run.status
                )));
            }
            Ok(_) | Err(orbit_store::StoreError::NotFound(_)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let work = state
        .store
        .reconcile_work(
            auth.org_id,
            before.id,
            body.found,
            reason,
            Some(&actor(auth)),
        )
        .await?;
    audit::record(
        state,
        auth,
        "work.reconciled",
        Some("work"),
        Some(before.id),
        json!({ "responsibilityId": before.responsibility_id, "found": body.found, "to": work.state, "outcome": work.outcome, "reason": reason }),
    )
    .await;
    work_detail(state, work).await
}

/// Try failed or cancelled work again, with its attempts again. What the owner may
/// do is checked when it starts, as for any work.
#[utoipa::path(post, path = "/api/v1/responsibilities/{responsibility_id}/work/{work_id}/reopen", tag = "responsibilities", responses((status = 200, body = WorkDetail), (status = 409, description = "The work is not failed or cancelled")))]
pub async fn reopen_responsibility_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, work_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WorkDetail>, ApiError> {
    let before = managed_work(&state, &auth, id, work_id).await?;
    reopen_work(&state, &auth, before).await
}

pub(super) async fn reopen_work(
    state: &AppState,
    auth: &AuthContext,
    before: WorkItem,
) -> Result<Json<WorkDetail>, ApiError> {
    let work = state
        .store
        .reopen_work(auth.org_id, before.id, Some(&actor(auth)))
        .await?;
    audit::record(
        state,
        auth,
        "work.reopened",
        Some("work"),
        Some(before.id),
        json!({ "responsibilityId": before.responsibility_id, "outcomeBefore": before.outcome }),
    )
    .await;
    work_detail(state, work).await
}
