//! Agent Team work queue API.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use orbit_store::team_queue::TeamQueueItem;

use crate::error::ApiError;
use crate::paging::{Page, PageQuery};
use crate::state::AppState;
use crate::team_runs::{effective_payload, start_queue_item};

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueItemInput {
    pub external_key: String,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueRequest {
    /// 1 to 500 items. The batch is stored all or nothing.
    pub items: Vec<QueueItemInput>,
}

/// Most items one enqueue request may carry.
const MAX_ENQUEUE_ITEMS: usize = 500;

/// A queue item as enqueued: `created` is false when an item with that `externalKey`
/// was already queued, which is then returned unchanged.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnqueuedItem {
    #[serde(flatten)]
    pub item: TeamQueueItem,
    pub created: bool,
}

#[utoipa::path(
    post, path = "/api/v1/agent-teams/{team_id}/queue", tag = "agent-teams",
    request_body = EnqueueRequest,
    responses(
        (status = 201, description = "at least one item was created", body = [EnqueuedItem]),
        (status = 200, description = "every item was already queued", body = [EnqueuedItem]),
    )
)]
pub async fn enqueue(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<EnqueueRequest>,
) -> Result<(StatusCode, Json<Vec<EnqueuedItem>>), ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    let team = crate::handlers::teams::require_team_use(&state, &auth, team_id).await?;
    let definition = crate::team_runs::parse_definition(&team)?;
    if body.items.is_empty() || body.items.len() > MAX_ENQUEUE_ITEMS {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "items",
            format!("send 1 to {MAX_ENQUEUE_ITEMS} queue items"),
        )]));
    }
    // Validate the whole batch before storing anything (#432).
    for (index, item) in body.items.iter().enumerate() {
        if item.external_key.trim().is_empty() {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                format!("items[{index}].externalKey"),
                "externalKey is required",
            )]));
        }
        // The run uses the team's connection credentials, so an item may only target the
        // team's configured repositories, the same rule as `create_run` (#384).
        crate::team_runs::validate_queue_repositories(
            &definition,
            &effective_payload(&item.payload, item.repository.as_deref()),
            false,
        )?;
    }
    let new_items: Vec<orbit_store::team_queue::NewQueueItem<'_>> = body
        .items
        .iter()
        .map(|item| orbit_store::team_queue::NewQueueItem {
            external_key: item.external_key.trim(),
            repository: item
                .repository
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty()),
            payload: &item.payload,
        })
        .collect();
    let stored = state
        .store
        .enqueue_team_items(auth.org_id, team_id, &new_items)
        .await?;
    let created: Vec<Uuid> = stored
        .iter()
        .filter(|(_, created)| *created)
        .map(|(item, _)| item.id)
        .collect();
    let status = if created.is_empty() {
        StatusCode::OK
    } else {
        crate::audit::record(
            &state,
            &auth,
            "team_queue.enqueued",
            Some("agent_team"),
            Some(team_id),
            serde_json::json!({ "items": created }),
        )
        .await;
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(
            stored
                .into_iter()
                .map(|(item, created)| EnqueuedItem { item, created })
                .collect(),
        ),
    ))
}

#[utoipa::path(get, path = "/api/v1/agent-teams/{team_id}/queue", tag = "agent-teams", params(PageQuery), responses((status = 200, description = "the newest items, oldest first", body = Page<orbit_store::team_queue::TeamQueueItem>)))]
pub async fn list(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
    axum::extract::Query(query): axum::extract::Query<PageQuery>,
) -> Result<Json<Page<TeamQueueItem>>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    crate::handlers::teams::require_team_view(&state, &auth, team_id).await?;
    // The store keeps a bounded window of recent items. Paging that window with the
    // shared cursor keeps the response shape identical to every other list (#443).
    let mut items = state
        .store
        .list_team_queue(auth.org_id, team_id, crate::paging::MAX_PAGE_LIMIT, None)
        .await?;
    // Store order is oldest-first. Page over newest-first so the first page is the
    // latest items, then restore chronological order inside the page.
    items.reverse();
    let mut page = Page::from_window(items, &query, 100)?;
    page.items.reverse();
    Ok(Json(page))
}

#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/run", tag = "agent-teams", responses((status = 201, body = crate::team_runs::TeamRunDetail)))]
pub async fn run_item(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
) -> Result<(StatusCode, Json<crate::team_runs::TeamRunDetail>), ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    // The limit is checked atomically in start_step, which also serves dispatcher auto-run.
    let team = crate::handlers::teams::require_team_use(&state, &auth, team_id).await?;
    let item = state
        .store
        .get_team_queue_item(auth.org_id, item_id)
        .await?;
    if item.team_id != team_id {
        return Err(ApiError::not_found("queue item"));
    }
    if item.status == "running" {
        return Err(ApiError::conflict("queue item is already running"));
    }
    reject_held(&state, &item).await?;
    let detail = start_queue_item(
        &state,
        &auth,
        &team,
        &item,
        crate::team_runs::StartedBy::Person,
    )
    .await?;
    audit_item(
        &state,
        &auth,
        "team_queue.run_started",
        &item,
        Some(detail.run.id),
    )
    .await;
    Ok((StatusCode::CREATED, Json(detail)))
}

/// An unresolved write of the last attempt to its code host refuses every restart
/// (#663, #702). The store statements carry the same condition, so a race cannot slip
/// past this.
async fn reject_held(state: &AppState, item: &TeamQueueItem) -> Result<(), ApiError> {
    match crate::recovery::held_refusal(state, item).await {
        Some(refusal) => Err(ApiError::conflict(refusal)),
        None => Ok(()),
    }
}

/// A cancelled item keeps its run link until it is retried or requeued, so a second run is
/// never started while the first one's execution is still stopping (#299).
async fn reject_while_previous_run_is_live(
    state: &AppState,
    item: &TeamQueueItem,
) -> Result<(), ApiError> {
    if let Some(run_id) = item.team_run_id {
        if state.store.team_run_has_live_executions(run_id).await? {
            return Err(ApiError::conflict(
                "the previous run is still stopping; try again once its execution has ended",
            ));
        }
    }
    Ok(())
}

async fn fetch_item(
    state: &AppState,
    auth: &AuthContext,
    team_id: Uuid,
    item_id: Uuid,
) -> Result<TeamQueueItem, ApiError> {
    crate::handlers::teams::require_team_use(state, auth, team_id).await?;
    let item = state
        .store
        .get_team_queue_item(auth.org_id, item_id)
        .await?;
    if item.team_id != team_id {
        return Err(ApiError::not_found("queue item"));
    }
    Ok(item)
}

#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/retry", tag = "agent-teams", responses((status = 200, body = orbit_store::team_queue::TeamQueueItem)))]
pub async fn retry(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<TeamQueueItem>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    let item = fetch_item(&state, &auth, team_id, item_id).await?;
    if item.status == "running" {
        return Err(ApiError::conflict("running items must be cancelled first"));
    }
    reject_held(&state, &item).await?;
    reject_while_previous_run_is_live(&state, &item).await?;
    let updated = state
        .store
        .retry_team_queue_item(auth.org_id, item_id, None)
        .await
        .map_err(held_elsewhere)?
        .ok_or_else(|| {
            ApiError::conflict(
                "item cannot be retried (only failed or cancelled items with attempts left; use requeue to reset)",
            )
        })?;
    audit_item(&state, &auth, "team_queue.retried", &updated, None).await;
    Ok(Json(updated))
}

#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/requeue", tag = "agent-teams", responses((status = 200, body = orbit_store::team_queue::TeamQueueItem)))]
pub async fn requeue(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<TeamQueueItem>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    let item = fetch_item(&state, &auth, team_id, item_id).await?;
    if item.status == "running" {
        return Err(ApiError::conflict("running items must be cancelled first"));
    }
    reject_held(&state, &item).await?;
    reject_while_previous_run_is_live(&state, &item).await?;
    let updated = state
        .store
        .requeue_team_queue_item(auth.org_id, item_id)
        .await
        .map_err(held_elsewhere)?
        .ok_or_else(|| {
            ApiError::conflict("only pending, failed or cancelled items can be requeued")
        })?;
    audit_item(&state, &auth, "team_queue.requeued", &updated, None).await;
    Ok(Json(updated))
}

#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/cancel", tag = "agent-teams", responses((status = 200, body = orbit_store::team_queue::TeamQueueItem)))]
pub async fn cancel(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<TeamQueueItem>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    // Cancelling stops the item's run, as POST /team-runs/{id}/cancel does.
    auth.require(Permission::ExecutionsCancel)?;
    let item = fetch_item(&state, &auth, team_id, item_id).await?;
    let run_id = item.team_run_id;
    // A running item has claimed its source issue. Stop its run first, then close the
    // item through the outcome writer so the claim label is removed (#393).
    if let (true, Some(run_id)) = (item.status == "running", run_id) {
        let mut cancelled = state
            .store
            .request_team_run_cancel(auth.org_id, run_id)
            .await?;
        if let Some(run) = state
            .store
            .finish_team_run(run_id, "cancelled", None, Some("queue item cancelled"))
            .await?
        {
            // Second sweep: a step started meanwhile may have missed the first.
            cancelled.extend(
                state
                    .store
                    .request_team_run_cancel(auth.org_id, run_id)
                    .await?,
            );
            crate::team_runs::announce_cancel(&state, auth.org_id, &cancelled).await;
            crate::team_outcomes::close_cancelled_queue_loop(&state, &run, "cancelled by operator")
                .await;
            let updated = state
                .store
                .get_team_queue_item(auth.org_id, item_id)
                .await?;
            audit_item(
                &state,
                &auth,
                "team_queue.cancelled",
                &updated,
                Some(run_id),
            )
            .await;
            return Ok(Json(updated));
        }
        // The run had already ended; its outcome is pending. Cancel the item directly.
        crate::team_runs::announce_cancel(&state, auth.org_id, &cancelled).await;
    }
    let updated = state
        .store
        .cancel_team_queue_item(auth.org_id, item_id, Some("cancelled by operator"))
        .await?
        .ok_or_else(|| ApiError::conflict("item is already succeeded or cancelled"))?;
    if let Some(run_id) = run_id {
        // Stop the work, not only the bookkeeping: the step execution would otherwise run
        // to completion while the item shows as cancelled (#299).
        let cancelled = state
            .store
            .request_team_run_cancel(auth.org_id, run_id)
            .await?;
        crate::team_runs::announce_cancel(&state, auth.org_id, &cancelled).await;
        let _ = state
            .store
            .finish_team_run(run_id, "cancelled", None, Some("queue item cancelled"))
            .await;
    }
    // An item cancelled before it ran may have left its claim label on the issue
    // (#700). It is given up now when that can be settled within a few seconds, and
    // at the team's next polls otherwise. The item is cancelled either way, and
    // nothing here can fail the request.
    let updated = crate::dispatcher::release_cancelled(&state, updated).await;
    audit_item(&state, &auth, "team_queue.cancelled", &updated, run_id).await;
    Ok(Json(updated))
}

/// Reviving a finished source item fails when another team took the issue meanwhile:
/// one team of the organization holds an issue (#661, #700).
fn held_elsewhere(error: orbit_store::StoreError) -> ApiError {
    if error.is_unique_violation() {
        return ApiError::conflict("another team now holds this issue");
    }
    error.into()
}

/// An operator's decision on a source claim that is not confirmed (#661).
#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimDecision {
    /// `recheck` has the dispatcher compare the item with the source again at the
    /// next poll. `confirm` records that the issue is this team's, so the item can
    /// start.
    pub action: ClaimAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimAction {
    Recheck,
    Confirm,
}

/// Decide an unconfirmed source claim of a pending item. To give the issue up, cancel
/// the item instead.
#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/claim", tag = "agent-teams", request_body = ClaimDecision, responses((status = 200, body = orbit_store::team_queue::TeamQueueItem)))]
pub async fn resolve_claim(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
    crate::extract::ApiJson(decision): crate::extract::ApiJson<ClaimDecision>,
) -> Result<Json<TeamQueueItem>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    fetch_item(&state, &auth, team_id, item_id).await?;
    let confirm = decision.action == ClaimAction::Confirm;
    let updated = state
        .store
        .resolve_source_claim(auth.org_id, item_id, confirm)
        .await?
        .ok_or_else(|| {
            ApiError::conflict("the item is not pending with an unconfirmed source claim")
        })?;
    let action = if confirm {
        "team_queue.claim_confirmed"
    } else {
        "team_queue.claim_recheck_requested"
    };
    audit_item(&state, &auth, action, &updated, None).await;
    Ok(Json(updated))
}

/// Audit a queue action on the team, naming the item (#432).
async fn audit_item(
    state: &AppState,
    auth: &AuthContext,
    action: &str,
    item: &TeamQueueItem,
    run_id: Option<Uuid>,
) {
    crate::audit::record(
        state,
        auth,
        action,
        Some("agent_team"),
        Some(item.team_id),
        serde_json::json!({
            "itemId": item.id,
            "externalKey": item.external_key,
            "runId": run_id,
        }),
    )
    .await;
}
