//! Recovering a queue item whose last attempt wrote to its code host (#663, #702,
//! ADR 0019).
//!
//! The item is held when such an attempt ends without a completed delivery. The view
//! shows what ORBIT recorded and what the code host holds, with the actions the domain
//! rule allows. A resolution reads the code host again inside the call, is recorded
//! with its actor and reason, and is the only way the hold changes. Nothing here
//! starts an execution or writes to a repository.
//!
//! One flow for every code host. What differs is which records an attempt left
//! (`Policy`) and which adapter reads the remote (`read_again`, `read_branches`).
use axum::extract::{Path, State};
use axum::{Extension, Json};
use orbit_contracts::binding::DeliveryBinding;
use orbit_contracts::completion::GithubCompletionSnapshot;
use orbit_contracts::issue_sync::{IssueSync, SyncState};
use orbit_domain::delivery::DeliveryVerification;
use orbit_domain::recovery::{
    actions, change_request_noun, check, host_name, ActionState, RecoveryAction, RecoveryFacts,
    RecoveryHold,
};
use orbit_domain::work::CodeHostKind;
use orbit_security::{AuthContext, Permission};
use orbit_store::github_delivery::GithubDeliveryVerification;
use orbit_store::recovery::{NewResolution, TeamRunResolution};
use orbit_store::team_queue::TeamQueueItem;
use orbit_store::TeamRun;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::ApiError;
use crate::github_delivery::BranchState;
use crate::state::AppState;

const MAX_REASON: usize = 500;

/// The completion policy an attempt ran under. It decides which records the attempt
/// left and which code host it can be compared with.
pub(crate) enum Policy {
    /// A version 1 snapshot: GitHub, by repository name.
    Github(Box<GithubCompletionSnapshot>),
    /// A version 2 binding: a repository by instance and stable id (GitLab today).
    Bound(Box<DeliveryBinding>),
    /// No policy, or one that cannot be read. Nothing is compared.
    None,
}

impl Policy {
    /// The one classifier every reader of a run's contract uses.
    pub(crate) fn of(run: &TeamRun) -> Self {
        use crate::gitlab_delivery::Reader;
        match crate::gitlab_delivery::reader(run) {
            Reader::Bound(binding) => Self::Bound(binding),
            Reader::Github => match GithubCompletionSnapshot::from_run_input(&run.input) {
                Ok(Some(snapshot)) => Self::Github(Box::new(snapshot)),
                _ => Self::None,
            },
            Reader::Invalid(_) => Self::None,
        }
    }

    pub(crate) fn host(&self) -> Option<CodeHostKind> {
        match self {
            Self::Github(_) => Some(CodeHostKind::Github),
            Self::Bound(binding) => Some(binding.work.repository.instance.kind),
            Self::None => None,
        }
    }
}

/// The code host of a run's attempt, for the wording of a refusal.
pub(crate) fn host_of(run: &TeamRun) -> Option<CodeHostKind> {
    Policy::of(run).host().or_else(|| {
        // A binding that no longer parses still says which code host it was for.
        run.input["deliveryBinding"]["work"]["repository"]["instance"]["kind"]
            .as_str()
            .and_then(CodeHostKind::parse)
    })
}

/// Why a held item does not start, in the words of its attempt's code host.
pub(crate) async fn held_refusal(state: &AppState, item: &TeamQueueItem) -> Option<String> {
    let hold = item
        .recovery_hold
        .as_deref()
        .and_then(RecoveryHold::parse)?;
    let host = match item.held_run_id.or(item.team_run_id) {
        Some(run) => state
            .store
            .get_team_run(item.org_id, run)
            .await
            .ok()
            .and_then(|run| host_of(&run)),
        None => None,
    };
    Some(hold.refusal(host))
}

/// Writes the attempt recorded, writes without a confirmed result, and writes that
/// were approved and handed out without any record.
async fn write_counts(state: &AppState, run: &TeamRun) -> anyhow::Result<(usize, usize, usize)> {
    Ok(match Policy::of(run) {
        // Every receipt of the run counts, also one that names another project: it
        // is a write all the same.
        Policy::Bound(binding) => {
            let receipts = state.store.bound_write_receipts(run.id).await?;
            let unrecorded = state
                .store
                .unrecorded_bound_writes(run.id, binding.work.repository.instance.kind.as_str())
                .await?;
            (
                receipts.len(),
                receipts
                    .iter()
                    .filter(|row| row.confirmation.is_none())
                    .count(),
                usize::try_from(unrecorded).unwrap_or(0),
            )
        }
        _ => {
            let receipts = state.store.github_write_receipts(run.id).await?;
            (
                receipts.len(),
                receipts
                    .iter()
                    .filter(|row| row.confirmation.is_none())
                    .count(),
                0,
            )
        }
    })
}

/// The hold a finished attempt under a completion policy leaves on its item.
pub(crate) async fn hold_after(
    state: &AppState,
    run: &TeamRun,
    completed: bool,
) -> anyhow::Result<Option<RecoveryHold>> {
    let (writes, unconfirmed, unrecorded) = write_counts(state, run).await?;
    Ok(RecoveryHold::after(
        completed,
        writes,
        unconfirmed,
        unrecorded,
    ))
}

/// The hold a terminal run would leave, for routes that start work from a run.
pub(crate) async fn run_hold(
    state: &AppState,
    run: &TeamRun,
) -> anyhow::Result<Option<RecoveryHold>> {
    // Holds follow the write records of a run under a completion policy. A run
    // without one cannot be verified and keeps the earlier behaviour.
    if matches!(Policy::of(run), Policy::None) {
        return Ok(None);
    }
    // A closure verified nothing, so it allows nothing.
    if state
        .store
        .team_run_resolution(run.org_id, run.id)
        .await?
        .is_some_and(|resolution| resolution.kind == "closed")
    {
        return Ok(Some(RecoveryHold::OperatorClosed));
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
    /// `repo.push`, or the creation of a change request: `pulls.create` on GitHub,
    /// `merge_requests.create` on GitLab.
    pub capability: String,
    pub repository: String,
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    /// The change request's number: a pull request on GitHub, a merge request on
    /// GitLab.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull: Option<u64>,
    pub at: chrono::DateTime<chrono::Utc>,
}

/// A change request of the attempt's branch: a pull request on GitHub, a merge
/// request on GitLab.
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

/// What ORBIT recorded about an item's last attempt, what its code host holds, and
/// what an operator may do about it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryView {
    pub item: TeamQueueItem,
    /// The code host whose remote this view compares the attempt with: `github` or
    /// `gitlab`, or absent when the item has no attempt under a completion policy.
    /// The remote actions are listed only when it is present.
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
    /// The head of that branch on the code host at the last read. Absent when the
    /// branch does not exist or was not read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_confirmed: Option<RecoveryWrite>,
    pub unconfirmed: Vec<RecoveryWrite>,
    /// Writes that were approved and handed to a worker that recorded nothing about
    /// them. ORBIT does not know what they wrote, or where.
    pub unrecorded_writes: i64,
    /// `verified`, `missing`, `ambiguous`, `mismatched`, `stale`, `unreadable` or
    /// `unsupported`, with the reason and time of the last read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Open, closed and merged change requests of the attempt's branch.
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
    policy: Policy,
    host: Option<CodeHostKind>,
    verification: Option<GithubDeliveryVerification>,
    sync: Vec<IssueSync>,
    resolution: Option<TeamRunResolution>,
    /// The connection's API host is github.com, so web links are known.
    public_host: bool,
    verifiable: bool,
    live: bool,
    unrecorded: i64,
    /// Why no change request of the attempt can be accepted as its delivery.
    cannot_complete: Option<String>,
    /// The caller may close an attempt without verification.
    may_close: bool,
}

async fn load(
    state: &AppState,
    auth: &AuthContext,
    item: &TeamQueueItem,
) -> Result<Loaded, ApiError> {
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
        policy: Policy::None,
        host: None,
        verification: None,
        sync: vec![],
        resolution: None,
        public_host: false,
        verifiable: false,
        live: false,
        unrecorded: 0,
        cannot_complete: None,
        may_close: crate::handlers::teams::require_team_manage(state, auth, item.team_id)
            .await
            .is_ok(),
    };
    let Some(run) = run else {
        return Ok(loaded);
    };
    loaded.sync = store.issue_sync(run.org_id, run.id).await?;
    loaded.resolution = store.team_run_resolution(run.org_id, run.id).await?;
    loaded.live = store.team_run_has_live_executions(run.id).await?;
    loaded.policy = Policy::of(&run);
    // An item is held only for an attempt under a policy. One whose policy can no
    // longer be read is still shown as its code host's, so it can be closed.
    loaded.host = host_of(&run).or(item.recovery_hold.is_some().then_some(CodeHostKind::Github));
    match &loaded.policy {
        Policy::Github(snapshot) => {
            loaded.verification = store.get_delivery_verification(run.org_id, run.id).await?;
            let team = store.get_agent_team(run.org_id, run.team_id).await?;
            if let Ok(connection) =
                crate::work_sources::work_source_connection(state, &team, snapshot.connection_id)
                    .await
            {
                loaded.verifiable = true;
                loaded.public_host = connection
                    .config
                    .get("baseUrl")
                    .and_then(Value::as_str)
                    .is_none_or(|url| url.trim_end_matches('/') == "https://api.github.com");
            }
        }
        Policy::Bound(binding) => {
            let host = binding.work.repository.instance.kind;
            loaded.verification = store
                .get_bound_delivery_verification(run.org_id, run.id)
                .await?;
            loaded.unrecorded = store.unrecorded_bound_writes(run.id, host.as_str()).await?;
            let team = store.get_agent_team(run.org_id, run.team_id).await?;
            // Only GitLab is read for a version 2 binding today.
            loaded.verifiable = host == CodeHostKind::Gitlab
                && crate::work_sources::work_source_connection(state, &team, binding.connection_id)
                    .await
                    .is_ok();
            if !crate::delivery_result::verifiable(state, &run, binding).await {
                loaded.cannot_complete = Some(format!(
                    "ORBIT cannot verify a delivery on {} yet, so no {} can be accepted as \
                     this task's delivery. Look at it yourself, and close the attempt once \
                     you have dealt with it.",
                    host_name(host),
                    change_request_noun(host)
                ));
            }
        }
        Policy::None => {}
    }
    loaded.run = Some(run);
    Ok(loaded)
}

fn facts<'a>(item: &'a TeamQueueItem, loaded: &'a Loaded) -> RecoveryFacts<'a> {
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
        host: loaded.host,
        cannot_complete: loaded.cannot_complete.as_deref(),
        may_close: loaded.may_close,
        unrecorded: loaded.unrecorded > 0,
    }
}

fn view(item: TeamQueueItem, loaded: Loaded, resolutions: &[(Uuid, String)]) -> RecoveryView {
    let actions = actions(&facts(&item, &loaded));
    let provider = loaded.host.map(|host| host.as_str().to_string());
    let observed = loaded
        .verification
        .as_ref()
        .map(|v| v.observed.clone())
        .unwrap_or(Value::Null);
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let (repository, issue) = match &loaded.policy {
        Policy::Github(snapshot) => (Some(snapshot.repository.clone()), Some(snapshot.issue)),
        Policy::Bound(binding) => (
            Some(binding.work.repository.path.clone()),
            Some(binding.work.issue),
        ),
        Policy::None => (item.repository.clone(), None),
    };
    let branch = text(&observed["branch"]);
    // Web links only for github.com, built from validated names. Never a URL that a
    // run, an agent or a response supplied, and none built from an API address: a
    // self-managed instance is often reached from the cluster under another name
    // than from a browser.
    let web = loaded
        .public_host
        .then_some(repository.as_deref())
        .flatten()
        .filter(|name| crate::work_sources::github_repo_segments(name).is_ok())
        .map(|name| format!("https://github.com/{name}"));
    // GitHub's verification stores `pulls`, GitLab's `requests`: the same fields.
    let remote = &observed["remote"];
    let listed = if remote["pulls"].is_array() {
        &remote["pulls"]
    } else {
        &remote["requests"]
    };
    let pulls: Vec<RecoveryPull> = listed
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
    // the code host's answer was recorded.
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
                .or(receipt["pull"].as_u64())
                .or(receipt["changeRequest"]["number"].as_u64()),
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
        unrecorded_writes: loaded.unrecorded,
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

async fn build(
    state: &AppState,
    auth: &AuthContext,
    item: TeamQueueItem,
) -> Result<RecoveryView, ApiError> {
    let loaded = load(state, auth, &item).await?;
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

/// What ORBIT recorded about the item's last attempt and what its code host held at
/// the last read, with the actions that apply now and the reason for each that does
/// not.
#[utoipa::path(get, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/recovery", tag = "agent-teams", responses((status = 200, body = RecoveryView)))]
pub async fn get_recovery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RecoveryView>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    crate::handlers::teams::require_team_view(&state, &auth, team_id).await?;
    let item = item_of(&state, &auth, team_id, item_id).await?;
    Ok(Json(build(&state, &auth, item).await?))
}

/// Read the attempt's remote again with the adapter of its code host and store the
/// comparison. `None` when the attempt declares no change request to compare.
async fn read_again(
    state: &AppState,
    run: &TeamRun,
    policy: &Policy,
) -> anyhow::Result<Option<GithubDeliveryVerification>> {
    match policy {
        Policy::Github(_) => crate::github_delivery::verify_run(state, run).await,
        Policy::Bound(binding) => crate::gitlab_delivery::verify_run(state, run, binding).await,
        Policy::None => Ok(None),
    }
}

/// Every branch the attempt's records name, read now. `Err` carries why the code
/// host could not be read, which is never an absence.
async fn read_branches(
    state: &AppState,
    run: &TeamRun,
    policy: &Policy,
) -> anyhow::Result<Result<Vec<BranchState>, String>> {
    match policy {
        Policy::Github(_) => crate::github_delivery::read_branches(state, run).await,
        Policy::Bound(binding) if binding.work.repository.instance.kind == CodeHostKind::Gitlab => {
            crate::gitlab_delivery::read_branches(state, run, binding).await
        }
        Policy::Bound(_) => Ok(Err("This code host is not read for this attempt.".into())),
        Policy::None => Ok(Err("This attempt ran without a completion policy.".into())),
    }
}

/// Read the code host again for the item's last attempt and return the view.
/// Read-only: it writes nothing to the code host and changes neither the item nor its
/// delivery result.
#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/recovery/refresh", tag = "agent-teams", responses((status = 200, body = RecoveryView), (status = 409, description = "the attempt cannot be read")))]
pub async fn refresh_recovery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RecoveryView>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    crate::handlers::teams::require_team_use(&state, &auth, team_id).await?;
    let item = item_of(&state, &auth, team_id, item_id).await?;
    let loaded = load(&state, &auth, &item).await?;
    check(&facts(&item, &loaded), RecoveryAction::Refresh).map_err(ApiError::conflict)?;
    let run = loaded
        .run
        .as_ref()
        .expect("checked: the item has an attempt");
    read_again(&state, run, &loaded.policy)
        .await
        .map_err(|error| crate::handlers::read_failed(error, "the recovery read"))?;
    Ok(Json(build(&state, &auth, item).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResolveRequest {
    /// `reconciled`: accept the existing change request as the delivery.
    /// `absence`: record that the code host holds nothing of the attempt.
    /// `closed`: record that you dealt with the attempt outside ORBIT. ORBIT verifies
    /// nothing and does not start the item again. Needs manage access to the team.
    pub kind: String,
    /// Why, in the operator's words. Stored with the resolution and the audit entry.
    pub reason: String,
}

/// What a resolution found on the fresh read, or why it cannot be recorded.
async fn evidence_for(
    state: &AppState,
    run: &TeamRun,
    policy: &Policy,
    kind: &str,
) -> Result<(Value, Value), ApiError> {
    let host = policy.host();
    let name = host.map(host_name).unwrap_or("The code host");
    let noun = host.map(change_request_noun).unwrap_or("change request");
    let internal = |error: anyhow::Error| crate::handlers::read_failed(error, "the recovery read");
    let comparison = |fresh: &GithubDeliveryVerification| {
        json!({
            "status": fresh.status, "reason": fresh.reason,
            "checkedAt": fresh.checked_at, "observed": fresh.observed,
        })
    };
    let not_compared = || json!({ "status": "not_compared", "checkedAt": chrono::Utc::now() });
    let listed = |branches: &[BranchState]| -> Vec<Value> {
        branches
            .iter()
            .map(|b| {
                json!({
                    "branch": b.branch, "head": b.sha,
                    "openOrMerged": b.live, "closed": b.closed,
                })
            })
            .collect()
    };
    if kind == "closed" {
        // Nothing is required of the code host, and nothing is claimed about it. What
        // could be read is recorded as it is; what could not is recorded as not read.
        let fresh = read_again(state, run, policy).await.map_err(internal)?;
        let compared = fresh.as_ref().map(comparison).unwrap_or_else(not_compared);
        let (remote, verification) =
            match read_branches(state, run, policy).await.map_err(internal)? {
                Ok(branches) => (
                    json!({ "read": true, "branches": listed(&branches) }),
                    compared,
                ),
                // The attempt's branches were not all read. A comparison made from the
                // records alone ("no merge request was recorded") must not stand as
                // what the code host showed, so the closure says unreadable and keeps
                // the comparison beside it.
                Err(reason) => (
                    json!({ "read": false, "reason": reason }),
                    json!({
                        "status": "unreadable", "reason": reason,
                        "checkedAt": chrono::Utc::now(), "comparison": compared,
                    }),
                ),
            };
        let (writes, unconfirmed, unrecorded) = write_counts(state, run).await.map_err(internal)?;
        return Ok((
            verification,
            json!({
                "verifiedByOrbit": false,
                "remote": remote,
                "writes": { "recorded": writes, "unconfirmed": unconfirmed, "unrecorded": unrecorded },
            }),
        ));
    }
    let fresh = read_again(state, run, policy).await.map_err(internal)?;
    if kind == "absence" {
        // Every branch the attempt wrote to, read now: no branch, and no open or
        // merged change request. This needs no comparison of a change request, so it
        // also works for a run whose goal declares none (a read-only task that wrote).
        let branches = read_branches(state, run, policy)
            .await
            .map_err(internal)?
            .map_err(|reason| {
                ApiError::conflict(format!(
                    "{name} could not be read, so nothing was resolved: {reason}"
                ))
            })?;
        // An attempt without a recorded branch has nothing that could be confirmed as
        // absent. An empty list must never read as "nothing is there".
        let (_, _, unrecorded) = write_counts(state, run).await.map_err(internal)?;
        if branches.is_empty() || unrecorded > 0 {
            return Err(ApiError::conflict(format!(
                "ORBIT has no complete record of what this attempt wrote, so there is nothing \
                 it could confirm as absent on {name}; close the attempt instead"
            )));
        }
        // Nothing has to be deleted to get out of this view: an attempt whose work
        // is still there is accepted where that can be verified, or closed.
        let otherwise = "Or close the attempt once you have dealt with it yourself; \
                         nothing has to be deleted for that.";
        for state in &branches {
            if !state.live.is_empty() {
                return Err(ApiError::conflict(format!(
                    "{} open or merged {noun}(s) of the branch {} exist; reconcile the \
                     {noun}, or close it and delete the branch, then read again. {otherwise}",
                    state.live.len(),
                    state.branch
                )));
            }
            if let Some(sha) = &state.sha {
                return Err(ApiError::conflict(format!(
                    "the branch {} exists at {}; a new attempt would not push over it. Open \
                     its {noun} and reconcile, or delete the branch, then read again. \
                     {otherwise}",
                    state.branch,
                    &sha[..sha.len().min(12)]
                )));
            }
        }
        // Change requests closed without a merge stay on the code host. They are
        // recorded here and do not block: their branch is gone and nothing of them
        // is live.
        let absent: Vec<Value> = branches
            .iter()
            .map(|b| json!({ "branch": b.branch, "closedPullRequests": b.closed }))
            .collect();
        return Ok((
            fresh.as_ref().map(comparison).unwrap_or_else(not_compared),
            json!({ "openPullRequests": 0, "branches": absent }),
        ));
    }
    let fresh = fresh
        .ok_or_else(|| ApiError::conflict(format!("this attempt declares no {noun} to accept")))?;
    let status = fresh.status.as_str();
    if status == DeliveryVerification::Unreadable.as_str()
        || status == DeliveryVerification::Unsupported.as_str()
    {
        return Err(ApiError::conflict(format!(
            "{name} could not be read, so nothing was resolved: {}",
            fresh.reason
        )));
    }
    // Reconcile: the evaluator of the delivery result, on the fresh read. Only how the
    // run itself ended may be waived; every requirement about the work must hold.
    if status != DeliveryVerification::Verified.as_str() {
        return Err(ApiError::conflict(format!(
            "the {noun} does not match what this attempt was authorized to deliver: {}",
            fresh.reason
        )));
    }
    let decided = crate::delivery_result::reassess(state, run)
        .await
        .map_err(internal)?
        .ok_or_else(|| ApiError::conflict("this attempt ran without a completion policy"))?;
    // The evaluator's own verdict, with only the run's ending set aside: the commit,
    // its required checks, the write accounting, the change request and the issue
    // link must all hold. Nothing here is decided by this handler, and a code host
    // whose delivery cannot be verified yet is never accepted here either.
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
            "the {noun} cannot be accepted as the delivery: {}{}",
            decided.result.reason,
            if unmet.is_empty() {
                String::new()
            } else {
                format!(" Not met: {}.", unmet.join("; "))
            }
        )));
    }
    let Some(pull) = decided.pull.or(fresh.observed["pull"].as_u64()) else {
        return Err(ApiError::conflict(format!("no verified {noun} was found")));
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
        kind @ ("reconciled" | "absence" | "closed") => kind,
        _ => {
            return Err(ApiError::bad_request(
                "kind must be reconciled, absence or closed",
            ))
        }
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

/// Resolve the item's held attempt. The code host is read inside this call.
///
/// `reconciled` needs the attempt's change request to be there with the authorized
/// commit, its issue link and its checks; the item then closes as succeeded and the
/// issue gets the done label and the comment. Not available where ORBIT cannot verify
/// a delivery (GitLab without the qualified project profile). `absence` needs no open or merged change request and no
/// branch (closed ones are recorded); the hold lifts and new work is allowed.
/// `closed` records that an operator dealt with the attempt outside ORBIT: what could
/// be read is stored as it was, nothing is verified, nothing is written to the code
/// host, and the item is not started again. It needs manage access to the team. One
/// resolution per attempt; only a verified `absence` may follow a `closed`. It starts
/// no run.
#[utoipa::path(post, path = "/api/v1/agent-teams/{team_id}/queue/{item_id}/recovery/resolve", tag = "agent-teams", request_body = ResolveRequest, responses((status = 200, body = RecoveryView), (status = 409, description = "the code host does not support the resolution, or the attempt was already resolved")))]
pub async fn resolve_recovery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((team_id, item_id)): Path<(Uuid, Uuid)>,
    crate::extract::ApiJson(request): crate::extract::ApiJson<ResolveRequest>,
) -> Result<Json<RecoveryView>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    crate::handlers::teams::require_team_use(&state, &auth, team_id).await?;
    let (kind, reason) = reason_of(&request)?;
    if kind == "closed" {
        crate::handlers::teams::require_team_manage(&state, &auth, team_id).await?;
    }
    let item = item_of(&state, &auth, team_id, item_id).await?;
    let loaded = load(&state, &auth, &item).await?;
    let action = match kind {
        "absence" => RecoveryAction::ResolveAbsence,
        "closed" => RecoveryAction::Close,
        _ => RecoveryAction::Reconcile,
    };
    check(&facts(&item, &loaded), action).map_err(ApiError::conflict)?;
    let run = loaded
        .run
        .clone()
        .expect("checked: the item is held for an attempt");
    // The issue update is planned again after a reconciliation. An update in flight
    // would be replaced under it, so the operator waits for it instead.
    if kind == "reconciled" && state.store.issue_sync_claimed(run.org_id, run.id).await? {
        return Err(ApiError::conflict(
            "the issue is being updated right now; try again in a moment",
        ));
    }
    let (verification, outcome) = evidence_for(&state, &run, &loaded.policy, kind).await?;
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
    Ok(Json(build(&state, &auth, item).await?))
}

/// Resolve a run no queue item answers for (a rerun of an earlier run). `absence`
/// records that the code host holds nothing of it, which allows one rerun. It is the
/// only kind here: such a run is never started again by itself, so a closure would
/// stop nothing. The code host is read inside this call.
#[utoipa::path(post, path = "/api/v1/team-runs/{run_id}/recovery/resolve", tag = "agent-teams", request_body = ResolveRequest, responses((status = 200, body = TeamRunResolution), (status = 409, description = "the code host does not support the resolution, or the run was already resolved")))]
pub async fn resolve_run(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
    crate::extract::ApiJson(request): crate::extract::ApiJson<ResolveRequest>,
) -> Result<Json<TeamRunResolution>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    crate::handlers::teams::require_team_use(&state, &auth, run.team_id).await?;
    let (kind, reason) = reason_of(&request)?;
    // A run no queue item answers for is never started again by itself, so there is
    // nothing a closure would stop. Only the one thing that allows a rerun exists here.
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
    let policy = Policy::of(&run);
    if run_hold(&state, &run)
        .await
        .map_err(|error| crate::handlers::read_failed(error, "the recovery check"))?
        .is_none()
    {
        return Err(ApiError::conflict("nothing of this run is unresolved"));
    }
    let (verification, outcome) = evidence_for(&state, &run, &policy, kind).await?;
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
