//! Measures of delegated tasks (#670): what was accepted, the attention it took, the
//! rework and the cost. The numbers come from `orbit_domain::measures`; the dictionary
//! is `docs/architecture/task-measures.md`.
//!
//! Nothing here calls a code host. A change request's state is what the delivery
//! verification last read; a person refreshes it with
//! `POST /api/v1/team-runs/{id}/delivery/verify`.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use chrono::{DateTime, Duration, Utc};
use orbit_domain::measures::{
    aggregate, measure_task, segments, Aggregate, CostBasis, Segment, TaskMeasure, Verdict,
};
use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use orbit_store::measures::NewModelPrice;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;

/// The longest window one request measures.
const MAX_WINDOW_DAYS: i64 = 366;
const DEFAULT_WINDOW_DAYS: i64 = 30;
/// Tasks listed in one answer. The totals always cover every task of the window.
const MAX_TASKS: usize = 500;

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct TaskMeasuresQuery {
    /// Start of the window, inclusive. Default: 30 days before `until`.
    pub from: Option<DateTime<Utc>>,
    /// End of the window, exclusive. Default and upper limit: now.
    pub until: Option<DateTime<Utc>>,
    /// Only attempts of this agent team.
    pub team_id: Option<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskMeasuresResponse {
    /// Tasks whose first attempt started at or after this moment.
    pub from: DateTime<Utc>,
    /// Nothing at or after this moment is counted.
    pub until: DateTime<Utc>,
    pub total: Aggregate,
    /// The same sums per code host and instance.
    pub segments: Vec<Segment>,
    /// The tasks, latest first. At most 500; `tasksOmitted` says how many are left out.
    pub tasks: Vec<TaskMeasure>,
    pub tasks_omitted: u32,
}

/// Measures of the tasks that started in a window.
#[utoipa::path(get, path = "/api/v1/task-measures", tag = "measures", params(TaskMeasuresQuery), responses((status = 200, body = TaskMeasuresResponse), (status = 422, description = "the window is not valid")))]
pub async fn task_measures(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<TaskMeasuresQuery>,
) -> Result<Json<TaskMeasuresResponse>, ApiError> {
    auth.require(Permission::ExecutionsRead)?;
    let now = Utc::now();
    // A window that ends in the future would change while it is read.
    let until = query.until.map_or(now, |until| until.min(now));
    let from = query
        .from
        .unwrap_or(until - Duration::days(DEFAULT_WINDOW_DAYS));
    if from >= until {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "from",
            "must be before until, and not in the future",
        )]));
    }
    if until - from > Duration::days(MAX_WINDOW_DAYS) {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "from",
            format!("a window covers at most {MAX_WINDOW_DAYS} days"),
        )]));
    }
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let scope = access.store_access();
    let facts = state
        .store
        .task_facts(auth.org_id, Some(&scope), from, until, query.team_id)
        .await?;
    let prices: Vec<_> = state
        .store
        .list_model_prices(auth.org_id)
        .await?
        .iter()
        .filter_map(|row| row.price())
        .collect();
    let mut tasks: Vec<TaskMeasure> = facts
        .iter()
        .filter_map(|facts| measure_task(facts, &prices, until))
        .collect();
    let total = aggregate(&tasks);
    let segments = segments(&tasks);
    tasks.sort_by(|a, b| (b.started_at, &b.key).cmp(&(a.started_at, &a.key)));
    let tasks_omitted = tasks.len().saturating_sub(MAX_TASKS) as u32;
    tasks.truncate(MAX_TASKS);
    Ok(Json(TaskMeasuresResponse {
        from,
        until,
        total,
        segments,
        tasks,
        tasks_omitted,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskVerdictRequest {
    pub verdict: Verdict,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskVerdictResponse {
    pub verdict: Verdict,
    pub recorded_at: DateTime<Utc>,
}

/// Record a reviewer's verdict on the task of a queue item: accepted, declined or
/// abandoned. The latest verdict counts. It changes nothing on the code host and
/// starts nothing.
#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/verdict", tag = "measures", request_body = TaskVerdictRequest, responses((status = 201, body = TaskVerdictResponse), (status = 404, description = "no such queue item")))]
pub async fn record_verdict(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<TaskVerdictRequest>,
) -> Result<(StatusCode, Json<TaskVerdictResponse>), ApiError> {
    // A verdict is a reviewer's decision, as an approval is, on the team's work: it
    // needs use access to the team, not only sight of it.
    auth.require(Permission::ApprovalsDecide)?;
    crate::handlers::teams::require_team_use(&state, &auth, team_id).await?;
    let item = state
        .store
        .get_team_queue_item(auth.org_id, item_id)
        .await?;
    if item.team_id != team_id {
        return Err(ApiError::not_found("queue item"));
    }
    let recorded_at = state
        .store
        .record_task_verdict(auth.org_id, item_id, body.verdict, Some(auth.user_id))
        .await?;
    crate::audit::record(
        &state,
        &auth,
        "task.verdict_recorded",
        Some("agent_team"),
        Some(team_id),
        serde_json::json!({ "itemId": item_id, "verdict": body.verdict.as_str() }),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(TaskVerdictResponse {
            verdict: body.verdict,
            recorded_at,
        }),
    ))
}

/// One line of a price list. Amounts are millionths of the currency unit per million
/// tokens: 3000000 is 3.00 per million tokens.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelPrice {
    pub version: String,
    /// `provider/model`, as an agent names them.
    pub model: String,
    pub basis: CostBasis,
    pub currency: String,
    pub input_micros_per_million: i64,
    pub output_micros_per_million: i64,
    pub effective_from: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ModelPricesResponse {
    pub prices: Vec<ModelPrice>,
}

/// The organization's price lists, latest first.
#[utoipa::path(get, path = "/api/v1/model-prices", tag = "measures", responses((status = 200, body = ModelPricesResponse)))]
pub async fn list_prices(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<ModelPricesResponse>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    let prices = state
        .store
        .list_model_prices(auth.org_id)
        .await?
        .into_iter()
        .filter_map(|row| {
            Some(ModelPrice {
                basis: CostBasis::parse(&row.basis)?,
                version: row.version,
                model: row.model,
                currency: row.currency,
                input_micros_per_million: row.input_micros_per_million,
                output_micros_per_million: row.output_micros_per_million,
                effective_from: row.effective_from,
                created_at: row.created_at,
            })
        })
        .collect();
    Ok(Json(ModelPricesResponse { prices }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewPriceLine {
    pub model: String,
    pub basis: CostBasis,
    #[serde(default)]
    pub input_micros_per_million: i64,
    #[serde(default)]
    pub output_micros_per_million: i64,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddModelPricesRequest {
    /// Your name for this price list, for example `2026-12`.
    pub version: String,
    /// ISO 4217 code, three capital letters.
    pub currency: String,
    /// Executions created from this moment on use these prices.
    pub effective_from: DateTime<Utc>,
    pub prices: Vec<NewPriceLine>,
}

/// Add a price list. Prices are the operator's own statement: ORBIT looks none up and
/// ships none. A stored line is never changed; state a new price as a new version.
#[utoipa::path(post, path = "/api/v1/model-prices", tag = "measures", request_body = AddModelPricesRequest, responses((status = 201, body = ModelPricesResponse), (status = 409, description = "the version already prices one of the models"), (status = 422, description = "validation failed")))]
pub async fn add_prices(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<AddModelPricesRequest>,
) -> Result<(StatusCode, Json<ModelPricesResponse>), ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let mut issues = Vec::new();
    let version = body.version.trim();
    if version.is_empty() || version.chars().count() > 64 {
        issues.push(ValidationIssue::new("version", "1 to 64 characters"));
    }
    if body.currency.len() != 3 || !body.currency.bytes().all(|b| b.is_ascii_uppercase()) {
        issues.push(ValidationIssue::new(
            "currency",
            "three capital letters, for example EUR",
        ));
    }
    if body.prices.is_empty() || body.prices.len() > 200 {
        issues.push(ValidationIssue::new("prices", "1 to 200 lines"));
    }
    let mut lines = Vec::new();
    for (index, line) in body.prices.iter().enumerate() {
        let path = |field: &str| format!("prices[{index}].{field}");
        let model = line.model.trim();
        let named = model
            .split_once('/')
            .is_some_and(|(provider, name)| !provider.is_empty() && !name.is_empty());
        if !named || model.chars().count() > 200 {
            issues.push(ValidationIssue::new(
                path("model"),
                "provider/model, as the agent names them",
            ));
        }
        if lines
            .iter()
            .any(|other: &NewModelPrice| other.model == model)
        {
            issues.push(ValidationIssue::new(path("model"), "listed twice"));
        }
        if line.input_micros_per_million < 0 || line.output_micros_per_million < 0 {
            issues.push(ValidationIssue::new(
                path("inputMicrosPerMillion"),
                "amounts are not negative",
            ));
        }
        if line.basis == CostBasis::Subscription
            && (line.input_micros_per_million != 0 || line.output_micros_per_million != 0)
        {
            issues.push(ValidationIssue::new(
                path("basis"),
                "a subscription has no price per token; leave the amounts out",
            ));
        }
        lines.push(NewModelPrice {
            model: model.to_string(),
            basis: line.basis,
            input_micros_per_million: line.input_micros_per_million,
            output_micros_per_million: line.output_micros_per_million,
        });
    }
    if !issues.is_empty() {
        return Err(ApiError::validation(issues));
    }
    state
        .store
        .add_model_prices(
            auth.org_id,
            Some(auth.user_id),
            version,
            &body.currency,
            body.effective_from,
            &lines,
        )
        .await?;
    crate::audit::record(
        &state,
        &auth,
        "model_prices.added",
        Some("model_prices"),
        None,
        serde_json::json!({ "version": version, "currency": body.currency, "lines": lines.len() }),
    )
    .await;
    let Json(prices) = list_prices(State(state), Extension(auth)).await?;
    Ok((StatusCode::CREATED, Json(prices)))
}
