//! Recovering a queue item whose last attempt wrote to GitHub (#663, ADR 0019).
//!
//! The item is held when such an attempt ends without a completed delivery. The view
//! shows what ORBIT recorded and what GitHub holds, with the actions the domain rule
//! allows. A resolution reads GitHub again inside the call, is recorded with its actor
//! and reason, and is the only way the hold lifts. Nothing here starts an execution.
use axum::extract::{Path, State};
use axum::{Extension, Json};
use orbit_contracts::completion::GithubCompletionSnapshot;
use orbit_contracts::issue_sync::{IssueSync, SyncState};
use orbit_domain::delivery::DeliveryVerification;
use orbit_domain::recovery::{
    actions, check, ActionState, RecoveryAction, RecoveryFacts, RecoveryHold,
};
use orbit_security::{AuthContext, Permission};
use orbit_store::github_delivery::GithubDeliveryVerification;
use orbit_store::recovery::{NewResolution, TeamRunResolution};
use orbit_store::team_queue::TeamQueueItem;
use orbit_store::TeamRun;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;

const MAX_REASON: usize = 500;

/// The hold a finished attempt under a completion policy leaves on its item.
pub(crate) async fn hold_after(
    state: &AppState,
    run: &TeamRun,
    completed: bool,
) -> anyhow::Result<Option<RecoveryHold>> {
    let receipts = state.store.github_write_receipts(run.id).await?;
    let unconfirmed = receipts
        .iter()
        .filter(|row| row.confirmation.is_none())
        .count();
    Ok(RecoveryHold::after(completed, receipts.len(), unconfirmed))
}

/// The hold a terminal run would leave, for routes that start work from a run.
pub(crate) async fn run_hold(
    state: &AppState,
    run: &TeamRun,
) -> anyhow::Result<Option<RecoveryHold>> {
    // Holds follow GitHub write receipts, which only a version 1 run has. A version
    // 2 run records none yet; holding and recovering it is #702.
    if !matches!(
        GithubCompletionSnapshot::from_run_input(&run.input),
        Ok(Some(_))
    ) {
        return Ok(None);
    }
    let completed = run
        .delivery
        .as_ref()
        .is_some_and(|delivery| delivery["result"] == "completed");
    hold_after(state, run, completed).await
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryWrite {
    /// `repo.push` or `pulls.create`.
    pub capability: String,
    pub repository: String,
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull: Option<u64>,
    pub at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryPull {
    pub number: u64,
    /// `open`, `closed` or `merged`.
    pub state: String,
    pub head: String,
    pub base: String,
    pub sha: String,
    /// On github.com only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryAttempt {
    pub run_id: Uuid,
    pub number: usize,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryLink {
    pub label: String,
    pub url: String,
}

/// What ORBIT recorded about an item's last attempt, what GitHub holds, and what an
/// operator may do about it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryView {
    pub item: TeamQueueItem,
    /// The provider whose remote this view compares the attempt with: `github`, or
    /// absent when the item has no such attempt (GitLab, generic, no policy). The
    /// remote actions are listed only when it is present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold: Option<RecoveryHold>,
    /// The attempt this view is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<Uuid>,
    /// Every attempt of the item, oldest first. Earlier ones keep their evidence.
    pub attempts: Vec<RecoveryAttempt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The commit the attempt pushed, from its receipts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_sha: Option<String>,
    /// The head of that branch on GitHub at the last read. Absent when the branch
    /// does not exist or was not read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_confirmed: Option<RecoveryWrite>,
    pub unconfirmed: Vec<RecoveryWrite>,
    /// `verified`, `missing`, `ambiguous`, `mismatched`, `stale`, `unreadable` or
    /// `unsupported`, with the reason and time of the last read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Open, closed and merged pull requests of the attempt's branch.
    pub pulls: Vec<RecoveryPull>,
    pub sync: Vec<IssueSync>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<TeamRunResolution>,
    pub links: Vec<RecoveryLink>,
    pub actions: Vec<ActionState>,
}

struct Loaded {
    run: Option<TeamRun>,
    runs: Vec<TeamRun>,
    verification: Option<GithubDeliveryVerification>,
    sync: Vec<IssueSync>,
    resolution: Option<TeamRunResolution>,
    snapshot: Option<GithubCompletionSnapshot>,
    /// The connection's API host is github.com, so web links are known.
    public_host: bool,
    verifiable: bool,
    live: bool,
}

async fn load(state: &AppState, item: &TeamQueueItem) -> Result<Loaded, ApiError> {
    let store = &state.store;
    let runs = store.team_queue_item_runs(item.org_id, item.id).await?;
    let run_id = item
        .held_run_id
        .or(item.team_run_id)
        .or(runs.last().map(|run| run.id));
    let run = match run_id {
        Some(id) => Some(store.get_team_run(item.org_id, id).await?),
        None => None,
    };
    let mut loaded = Loaded {
        run: None,
        runs,
        verification: None,
        sync: vec![],
        resolution: None,
        snapshot: None,
        public_host: false,
        verifiable: false,
        live: false,
    };
    let Some(run) = run else {
        return Ok(loaded);
    };
    loaded.verification = store.get_delivery_verification(run.org_id, run.id).await?;
    loaded.sync = store.issue_sync(run.org_id, run.id).await?;
    loaded.resolution = store.team_run_resolution(run.org_id, run.id).await?;
    loaded.live = store.team_run_has_live_executions(run.id).await?;
    loaded.snapshot = GithubCompletionSnapshot::from_run_input(&run.input)
        .ok()
        .flatten();
    if let Some(snapshot) = &loaded.snapshot {
        let team = store.get_agent_team(run.org_id, run.team_id).await?;
        if let Ok(connection) =
            crate::work_sources::work_source_connection(state, &team, snapshot.connection_id).await
        {
            loaded.verifiable = true;
            loaded.public_host = connection
                .config
                .get("baseUrl")
                .and_then(Value::as_str)
                .is_none_or(|url| url.trim_end_matches('/') == "https://api.github.com");
        }
    }
    loaded.run = Some(run);
    Ok(loaded)
}

/// The attempt ran under a GitHub completion policy (only such a run carries a
/// snapshot, and only such a run is ever held). Nothing else is compared with a
/// remote here; GitLab follows in #702.
fn remote_recovery(item: &TeamQueueItem, loaded: &Loaded) -> bool {
    loaded.snapshot.is_some() || item.recovery_hold.is_some()
}

fn facts<'a>(item: &'a TeamQueueItem, loaded: &Loaded) -> RecoveryFacts<'a> {
    RecoveryFacts {
        status: &item.status,
        attempts: item.attempts,
        max_attempts: item.max_attempts,
        hold: item.recovery_hold.as_deref().and_then(RecoveryHold::parse),
        has_run: loaded
            .run
            .as_ref()
            .is_some_and(|run| matches!(run.status.as_str(), "succeeded" | "failed" | "cancelled")),
        previous_run_live: loaded.live,
        sync_outstanding: loaded
            .sync
            .iter()
            .any(|operation| operation.state != SyncState::Synchronized),
        verifiable: loaded.verifiable,
        remote_recovery: remote_recovery(item, loaded),
    }
}

fn view(item: TeamQueueItem, loaded: Loaded, resolutions: &[(Uuid, String)]) -> RecoveryView {
    let actions = actions(&facts(&item, &loaded));
    let provider = remote_recovery(&item, &loaded).then(|| "github".to_string());
    let observed = loaded
        .verification
        .as_ref()
        .map(|v| v.observed.clone())
        .unwrap_or(Value::Null);
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let repository = loaded
        .snapshot
        .as_ref()
        .map(|s| s.repository.clone())
        .or_else(|| item.repository.clone());
    let issue = loaded.snapshot.as_ref().map(|s| s.issue);
    let branch = text(&observed["branch"]);
    // Web links only for github.com, built from validated names. Never a URL that a
    // run, an agent or a response supplied.
    let web = loaded
        .public_host
        .then_some(repository.as_deref())
        .flatten()
        .filter(|name| crate::work_sources::github_repo_segments(name).is_ok())
        .map(|name| format!("https://github.com/{name}"));
    let pulls: Vec<RecoveryPull> = observed["remote"]["pulls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pull| {
            let number = pull["number"].as_u64()?;
            Some(RecoveryPull {
                number,
                state: text(&pull["state"])?,
                head: text(&pull["head"])?,
                base: text(&pull["base"])?,
                sha: text(&pull["sha"])?,
                url: web.as_ref().map(|web| format!("{web}/pull/{number}")),
            })
        })
        .collect();
    // Receipts as the verification stored them: flat, with `confirmedAt` set once
    // GitHub's answer was recorded.
    let write = |receipt: &Value| {
        let confirmed = !receipt["confirmedAt"].is_null();
        let at = if confirmed {
            &receipt["confirmedAt"]
        } else {
            &receipt["startedAt"]
        };
        Some(RecoveryWrite {
            capability: text(&receipt["capability"])?,
            repository: text(&receipt["repository"])?,
            branch: text(&receipt["branch"])?,
            sha: text(&receipt["sha"]).or_else(|| text(&receipt["intendedSha"])),
            pull: receipt["pull"]["number"]
                .as_u64()
                .or(receipt["pull"].as_u64()),
            at: serde_json::from_value(at.clone()).ok()?,
        })
    };
    let receipts: Vec<&Value> = observed["receipts"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let last_confirmed = receipts
        .iter()
        .filter(|receipt| !receipt["confirmedAt"].is_null())
        .filter_map(|receipt| write(receipt))
        .max_by_key(|write| write.at);
    let unconfirmed = receipts
        .iter()
        .filter(|receipt| receipt["confirmedAt"].is_null())
        .filter_map(|receipt| write(receipt))
        .collect();
    let mut links = vec![];
    if let Some(web) = &web {
        if let Some(issue) = issue {
            links.push(RecoveryLink {
                label: format!("Issue #{issue}"),
                url: format!("{web}/issues/{issue}"),
            });
        }
        if let Some(branch) = &branch {
            let encoded = crate::work_sources::encode_segment(branch);
            links.push(RecoveryLink {
                label: "Pull requests of the branch, open and closed".into(),
                url: format!("{web}/pulls?q=is%3Apr+head%3A{encoded}"),
            });
            links.push(RecoveryLink {
                label: format!("Branch {branch}"),
                url: format!("{web}/tree/{encoded}"),
            });
        }
    }
    let delivery = loaded.run.as_ref().and_then(|run| run.delivery.clone());
    RecoveryView {
        provider,
        hold: item.recovery_hold.as_deref().and_then(RecoveryHold::parse),
        run_id: loaded.run.as_ref().map(|run| run.id),
        attempts: loaded
            .runs
            .iter()
            .enumerate()
            .map(|(index, run)| RecoveryAttempt {
                run_id: run.id,
                number: index + 1,
                status: run.status.clone(),
                delivery: run.delivery.as_ref().and_then(|d| text(&d["result"])),
                created_at: run.created_at,
                resolution: resolutions
                    .iter()
                    .find(|(id, _)| *id == run.id)
                    .map(|(_, kind)| kind.clone()),
            })
            .collect(),
        delivery: delivery.as_ref().and_then(|d| text(&d["result"])),
        delivery_reason: delivery.as_ref().and_then(|d| text(&d["reason"])),
        repository,
        issue,
        branch,
        expected_sha: text(&observed["pushedSha"]),
        observed_sha: text(&observed["remote"]["branchSha"]),
        last_confirmed,
        unconfirmed,
        verification: loaded.verification.as_ref().map(|v| v.status.clone()),
        verification_reason: loaded.verification.as_ref().map(|v| v.reason.clone()),
        checked_at: loaded.verification.as_ref().map(|v| v.checked_at),
        pulls,
        sync: loaded.sync,
        resolution: loaded.resolution,
        links,
        actions,
        item,
    }
}

async fn build(state: &AppState, item: TeamQueueItem) -> Result<RecoveryView, ApiError> {
    let loaded = load(state, &item).await?;
    let mut resolutions = vec![];
    for run in &loaded.runs {
        if let Some(resolution) = state.store.team_run_resolution(run.org_id, run.id).await? {
            resolutions.push((run.id, resolution.kind));
        }
    }
    Ok(view(item, loaded, &resolutions))
}

async fn item_of(
    state: &AppState,
    auth: &AuthContext,
    team_id: Uuid,
    item_id: Uuid,
) -> Result<TeamQueueItem, ApiError> {
    let item = state
        .store
        .get_team_queue_item(auth.org_id, item_id)
        .await?;
    if item.team_id != team_id {
        return Err(ApiError::not_found("queue item"));
    }
    Ok(item)
}

/// What ORBIT recorded about the item's last attempt and what GitHub held at the
/// last read, with the actions that apply now and the reason for each that does not.
#[utoipa::path(get, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/recovery", tag = "agent-teams", responses((status = 200, body = RecoveryView)))]
pub async fn get_recovery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RecoveryView>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    crate::handlers::teams::require_team_view(&state, &auth, team_id).await?;
    let item = item_of(&state, &auth, team_id, item_id).await?;
    Ok(Json(build(&state, item).await?))
}

/// Read GitHub again for the item's last attempt and return the view. Read-only: it
/// writes nothing to GitHub and changes neither the item nor its delivery result.
#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/recovery/refresh", tag = "agent-teams", responses((status = 200, body = RecoveryView), (status = 409, description = "the attempt cannot be read")))]
pub async fn refresh_recovery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RecoveryView>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    crate::handlers::teams::require_team_use(&state, &auth, team_id).await?;
    let item = item_of(&state, &auth, team_id, item_id).await?;
    let loaded = load(&state, &item).await?;
    check(&facts(&item, &loaded), RecoveryAction::Refresh).map_err(ApiError::conflict)?;
    let run = loaded.run.expect("checked: the item has an attempt");
    crate::github_delivery::verify_run(&state, &run)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(build(&state, item).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResolveRequest {
    /// `reconciled`: accept the existing pull request as the delivery.
    /// `absence`: record that GitHub holds nothing of the attempt.
    pub kind: String,
    /// Why, in the operator's words. Stored with the resolution and the audit entry.
    pub reason: String,
}

/// What a resolution found on the fresh read, or why it cannot be recorded.
async fn evidence_for(
    state: &AppState,
    run: &TeamRun,
    kind: &str,
) -> Result<(Value, Value), ApiError> {
    let fresh = crate::github_delivery::verify_run(state, run)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let comparison = |fresh: &GithubDeliveryVerification| {
        json!({
            "status": fresh.status, "reason": fresh.reason,
            "checkedAt": fresh.checked_at, "observed": fresh.observed,
        })
    };
    if kind == "absence" {
        // Every branch the attempt wrote to, read now: no branch, and no open or
        // merged pull request. This needs no pull request comparison, so it also
        // works for a run whose goal declares none (a read-only task that wrote).
        let branches = crate::github_delivery::read_branches(state, run)
            .await
            .map_err(|error| ApiError::internal(error.to_string()))?
            .map_err(|reason| {
                ApiError::conflict(format!(
                    "GitHub could not be read, so nothing was resolved: {reason}"
                ))
            })?;
        for state in &branches {
            if !state.live.is_empty() {
                return Err(ApiError::conflict(format!(
                    "{} open or merged pull request(s) of the branch {} exist; reconcile the \
                     pull request, or close it and delete the branch, then read again",
                    state.live.len(),
                    state.branch
                )));
            }
            if let Some(sha) = &state.sha {
                return Err(ApiError::conflict(format!(
                    "the branch {} exists at {}; a new attempt would not push over it. Open \
                     its pull request and reconcile, or delete the branch, then read again",
                    state.branch,
                    &sha[..sha.len().min(12)]
                )));
            }
        }
        // Pull requests closed without a merge stay on GitHub. They are recorded here
        // and do not block: their branch is gone and nothing of them is live.
        let absent: Vec<Value> = branches
            .iter()
            .map(|b| json!({ "branch": b.branch, "closedPullRequests": b.closed }))
            .collect();
        let verification = fresh.as_ref().map(comparison).unwrap_or_else(
            || json!({ "status": "not_compared", "checkedAt": chrono::Utc::now() }),
        );
        return Ok((
            verification,
            json!({ "openPullRequests": 0, "branches": absent }),
        ));
    }
    let fresh = fresh
        .ok_or_else(|| ApiError::conflict("this attempt declares no pull request to accept"))?;
    let status = fresh.status.as_str();
    if status == DeliveryVerification::Unreadable.as_str()
        || status == DeliveryVerification::Unsupported.as_str()
    {
        return Err(ApiError::conflict(format!(
            "GitHub could not be read, so nothing was resolved: {}",
            fresh.reason
        )));
    }
    // Reconcile: the evaluator of the delivery result, on the fresh read. Only how the
    // run itself ended may be waived; every requirement about the work must hold.
    if status != DeliveryVerification::Verified.as_str() {
        return Err(ApiError::conflict(format!(
            "the pull request does not match what this attempt was authorized to deliver: {}",
            fresh.reason
        )));
    }
    let decided = crate::delivery_result::reassess(state, run)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::conflict("this attempt ran without a completion policy"))?;
    // The evaluator's own verdict, with only the run's ending set aside: the commit,
    // its required checks, the write accounting, the pull request and the issue link
    // must all hold. Nothing here is decided by this handler.
    if decided.result.result != orbit_domain::completion::Delivery::Completed {
        let unmet: Vec<String> = decided
            .result
            .requirements
            .iter()
            .filter(|requirement| {
                requirement.state != orbit_domain::completion::RequirementState::Satisfied
            })
            .map(|requirement| format!("{} ({})", requirement.id, requirement.detail))
            .collect();
        return Err(ApiError::conflict(format!(
            "the pull request cannot be accepted as the delivery: {}{}",
            decided.result.reason,
            if unmet.is_empty() {
                String::new()
            } else {
                format!(" Not met: {}.", unmet.join("; "))
            }
        )));
    }
    let Some(pull) = decided.pull.or(fresh.observed["pull"].as_u64()) else {
        return Err(ApiError::conflict("no verified pull request was found"));
    };
    Ok((
        comparison(&fresh),
        json!({
            "pull": pull,
            "runEnded": run.status,
            "workerLost": decided.result.evidence["workerLost"],
            "requirements": decided.result.requirements,
        }),
    ))
}

fn reason_of(request: &ResolveRequest) -> Result<(&str, &str), ApiError> {
    let kind = match request.kind.as_str() {
        kind @ ("reconciled" | "absence") => kind,
        _ => return Err(ApiError::bad_request("kind must be reconciled or absence")),
    };
    let reason = request.reason.trim();
    if reason.is_empty() || reason.chars().count() > MAX_REASON {
        return Err(ApiError::bad_request(format!(
            "a reason of 1 to {MAX_REASON} characters is required"
        )));
    }
    Ok((kind, reason))
}

fn stored(error: orbit_store::StoreError) -> ApiError {
    match error {
        orbit_store::StoreError::Conflict(message) => ApiError::conflict(message),
        other => other.into(),
    }
}

/// Resolve the item's held attempt. GitHub is read inside this call.
///
/// `reconciled` needs the attempt's pull request to be there with the authorized
/// commit, its issue link and its checks; the item then closes as succeeded and the
/// issue gets the done label and the comment. `absence` needs no open or merged pull
/// request and no branch (closed ones are recorded); the hold lifts and new work is allowed. One resolution per
/// attempt. It starts no run.
#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/recovery/resolve", tag = "agent-teams", request_body = ResolveRequest, responses((status = 200, body = RecoveryView), (status = 409, description = "GitHub does not support the resolution, or the attempt was already resolved")))]
pub async fn resolve_recovery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<ResolveRequest>,
) -> Result<Json<RecoveryView>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    crate::handlers::teams::require_team_use(&state, &auth, team_id).await?;
    let (kind, reason) = reason_of(&request)?;
    let item = item_of(&state, &auth, team_id, item_id).await?;
    let loaded = load(&state, &item).await?;
    let action = if kind == "absence" {
        RecoveryAction::ResolveAbsence
    } else {
        RecoveryAction::Reconcile
    };
    check(&facts(&item, &loaded), action).map_err(ApiError::conflict)?;
    let run = loaded
        .run
        .expect("checked: the item is held for an attempt");
    // The issue update is planned again after a reconciliation. An update in flight
    // would be replaced under it, so the operator waits for it instead.
    if kind == "reconciled" && state.store.issue_sync_claimed(run.org_id, run.id).await? {
        return Err(ApiError::conflict(
            "the issue is being updated right now; try again in a moment",
        ));
    }
    let (verification, outcome) = evidence_for(&state, &run, kind).await?;
    state
        .store
        .resolve_team_run(&NewResolution {
            org_id: run.org_id,
            team_id: run.team_id,
            team_run_id: run.id,
            queue_item_id: Some(item.id),
            kind,
            actor_user_id: auth.user_id,
            reason,
            verification: &verification,
            outcome: &outcome,
        })
        .await
        .map_err(stored)?;
    if kind == "reconciled" {
        if let Err(error) =
            crate::team_outcomes::sync_reconciled(&state, &run, &item, outcome["pull"].as_u64())
                .await
        {
            tracing::warn!(%error, run_id = %run.id, "could not plan the issue update of a reconciled attempt");
        }
    }
    crate::audit::record(
        &state,
        &auth,
        "team_queue.recovery_resolved",
        Some("agent_team"),
        Some(team_id),
        json!({
            "itemId": item.id, "externalKey": item.external_key, "runId": run.id,
            "kind": kind, "reason": reason, "outcome": outcome,
            "verification": verification["status"],
        }),
    )
    .await;
    let item = item_of(&state, &auth, team_id, item_id).await?;
    Ok(Json(build(&state, item).await?))
}

/// Record that GitHub holds nothing of a run no queue item answers for (a rerun of an
/// earlier run), which allows one rerun of it. GitHub is read inside this call.
#[utoipa::path(post, path = "/api/v1/team-runs/{run_id}/recovery/resolve", tag = "agent-teams", request_body = ResolveRequest, responses((status = 200, body = TeamRunResolution), (status = 409, description = "GitHub does not support the resolution, or the run was already resolved")))]
pub async fn resolve_run(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
    Json(request): Json<ResolveRequest>,
) -> Result<Json<TeamRunResolution>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    crate::handlers::teams::require_team_use(&state, &auth, run.team_id).await?;
    let (kind, reason) = reason_of(&request)?;
    if kind != "absence" {
        return Err(ApiError::bad_request(
            "a run outside the queue can only be resolved as absence",
        ));
    }
    if !matches!(run.status.as_str(), "succeeded" | "failed" | "cancelled") {
        return Err(ApiError::conflict(
            "only terminal team runs can be resolved",
        ));
    }
    if state.store.team_run_is_queue_attempt(run.id).await? {
        return Err(ApiError::conflict(
            "this run is a queue item's attempt; resolve it in the item's recovery view",
        ));
    }
    if run_hold(&state, &run)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .is_none()
    {
        return Err(ApiError::conflict("nothing of this run is unresolved"));
    }
    let (verification, outcome) = evidence_for(&state, &run, kind).await?;
    let resolution = state
        .store
        .resolve_team_run(&NewResolution {
            org_id: run.org_id,
            team_id: run.team_id,
            team_run_id: run.id,
            queue_item_id: None,
            kind,
            actor_user_id: auth.user_id,
            reason,
            verification: &verification,
            outcome: &outcome,
        })
        .await
        .map_err(stored)?;
    crate::audit::record(
        &state,
        &auth,
        "team_run.recovery_resolved",
        Some("team_run"),
        Some(run_id),
        json!({ "kind": kind, "reason": reason, "outcome": outcome, "verification": verification["status"] }),
    )
    .await;
    Ok(Json(resolution))
}
