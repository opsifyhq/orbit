use axum::extract::{Path, Query, State};
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_security::{AuthContext, Permission};
use orbit_store::Approval;

use crate::audit;
use crate::error::ApiError;
use crate::paging::{Page, PageQuery};
use crate::state::AppState;

#[derive(Debug, Clone, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ApprovalListQuery {
    /// `pending`, `approved`, `rejected`, `expired`, or `decided` (every status but `pending`).
    pub status: Option<String>,
    /// Only approvals requested by this execution.
    pub execution_id: Option<Uuid>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

impl ApprovalListQuery {
    fn page(&self) -> PageQuery {
        PageQuery {
            limit: self.limit,
            cursor: self.cursor.clone(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDecisionRequest {
    /// For a Git change approval (GitHub or GitLab): the confirmation `reviewed <object ID>`.
    #[serde(default)]
    pub comment: Option<String>,
    /// The reviewer's own words, kept with the decision. At most 2000 characters.
    #[serde(default)]
    pub note: Option<String>,
}

/// A request in the list, with whether the caller may decide it.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalView {
    #[serde(flatten)]
    pub approval: orbit_store::ApprovalWithExecution,
    /// Whether the caller may approve or reject it while it is pending. It takes the same
    /// access as running the agent; somebody who may only look at the agent sees the request
    /// and cannot decide it.
    pub can_decide: bool,
    /// The caller started the run, and the organization asks somebody else to decide.
    pub needs_other_approver: bool,
}

/// The issue a team run works on.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SourceIssue {
    pub repository: String,
    pub number: u64,
}

/// One required check and what is known about it for the reviewed revision.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewCheck {
    /// The versioned check ID of the completion policy.
    pub check: String,
    /// The fixed command the ID stands for; absent when this version does not know the ID.
    pub command: Option<Vec<String>>,
    /// `passed` (ran on exactly this commit and tree), `other_revision` (ran, on another
    /// commit), `missing` (no result for this dispatch, or the worker reported that it could
    /// not run the check, for example without its toolchain), or the result that was recorded:
    /// `failed`, `skipped`, `timed_out`, `cancelled`, `stale`, `terminated`.
    pub state: String,
    /// The commit the check ran on.
    pub commit: Option<String>,
    pub exit_code: Option<i32>,
    pub finished_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewChecks {
    /// `required` when the run's completion policy names checks for this repository,
    /// `none` when it names none, `unavailable` when the policy could not be read.
    pub policy: String,
    /// False for a commit request: checks are recorded for a commit, and this one does
    /// not exist until the request is approved.
    pub applicable: bool,
    pub items: Vec<ReviewCheck>,
}

/// Everything a reviewer needs to decide one proposed Git change (a commit, a push,
/// or a pull request or merge request) in the web app.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalReview {
    pub approval_id: Uuid,
    pub execution_id: Uuid,
    pub status: String,
    /// `repo.commit`, `repo.push`, `pulls.create` on GitHub, `merge_requests.create` on
    /// GitLab, or `repo.deliver` for one review of all three.
    pub operation: String,
    /// The kind of code host the change is for: `github` or `gitlab`.
    pub code_host: String,
    /// The instance and the repository's id on it, for a proposal that names them
    /// (GitLab). Absent for GitHub proposals, which name the repository by path.
    pub instance: Option<String>,
    pub repository_id: Option<u64>,
    pub effect: Option<String>,
    pub agent_name: String,
    /// Who started the run, when a person did.
    pub requested_by: Option<String>,
    pub connection_name: Option<String>,
    /// The repository the broker resolved, not the one the agent named.
    pub repository: String,
    pub source_issue: Option<SourceIssue>,
    /// The branch that is committed to, pushed, or proposed as the pull request head.
    pub branch: String,
    pub base: String,
    pub base_sha: String,
    pub head: String,
    pub tree: String,
    /// The object the decision is bound to: `tree` for a commit, else `commit`.
    pub reviewed_kind: String,
    pub reviewed_object: String,
    pub digest: String,
    /// Why a pending request can no longer be approved: the execution, policy, connection
    /// or target changed since it was made. Absent while it is still current.
    pub stale_reason: Option<String>,
    /// The newer request that replaced this one.
    pub superseded_by: Option<Uuid>,
    /// When the worker used the approval. An approved request without it was not used.
    pub consumed_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The diff from the worker that holds the objects; absent when it supplied none or
    /// the request asked to leave it out.
    pub evidence: Option<orbit_contracts::review::ReviewEvidence>,
    /// True when every changed file is listed and shown in full.
    pub evidence_complete: bool,
    pub checks: ReviewChecks,
}

#[utoipa::path(get, path = "/api/v1/approvals", tag = "approvals", params(ApprovalListQuery), responses((status = 200, body = Page<ApprovalView>)))]
pub async fn list_approvals(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<ApprovalListQuery>,
) -> Result<Json<Page<ApprovalView>>, ApiError> {
    auth.require(Permission::ApprovalsDecide)?;
    let status = query.status.as_deref().filter(|s| !s.is_empty());
    if let Some(status) = status {
        if !matches!(
            status,
            "pending" | "approved" | "rejected" | "expired" | "decided"
        ) {
            return Err(ApiError::bad_request("unknown approval status"));
        }
    }
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let store_access = access.store_access();
    let mut approvals = state
        .store
        .list_approvals(
            auth.org_id,
            status,
            query.execution_id,
            // A fixed window keeps the offset cursor stable across pages; the response
            // itself is bounded by the validated `limit`.
            crate::paging::MAX_PAGE_LIMIT,
            Some(&store_access),
        )
        .await?;
    // As on the run itself: who started it is for someone who may see people.
    if !auth.can(Permission::MembersRead) {
        for approval in &mut approvals {
            approval.requested_by_email = None;
        }
    }
    let page = Page::from_vec(approvals, &query.page(), 100)?;
    let agents: Vec<Uuid> = page.items.iter().map(|a| a.agent_id).collect();
    let owners = state
        .store
        .resource_ownerships(auth.org_id, "agents", &agents)
        .await?;
    let settings = super::settings::load_approvals_settings(&state.store).await?;
    let items = page
        .items
        .into_iter()
        .map(|approval| {
            let needs_other_approver =
                needs_other_approver(&auth, approval.requested_by, &settings);
            let may_use = owners
                .get(&approval.agent_id)
                .is_some_and(|(user, team, visibility)| {
                    check_decider(&access, *user, *team, visibility).is_ok()
                });
            ApprovalView {
                can_decide: may_use && !needs_other_approver,
                needs_other_approver,
                approval,
            }
        })
        .collect();
    Ok(Json(Page {
        items,
        next_cursor: page.next_cursor,
        total: page.total,
    }))
}

/// Deciding lets the agent run a gated action, so it needs the same access as running
/// the agent (use/manage), not just visibility. Invisible agents stay 404.
fn check_decider(
    access: &crate::access::AccessScope,
    owner_user: Option<Uuid>,
    owner_team: Option<Uuid>,
    visibility: &str,
) -> Result<(), ApiError> {
    access.require_use("approval", owner_user, owner_team, visibility)
}

/// Optional four-eyes policy: whoever requested the execution cannot decide it.
fn needs_other_approver(
    auth: &AuthContext,
    requested_by: Option<Uuid>,
    settings: &super::settings::ApprovalsSettings,
) -> bool {
    requested_by == Some(auth.user_id) && settings.approvals_require_different_approver
}

#[derive(Debug, Clone, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ReviewQuery {
    /// `false` leaves the diff out. The diff of a request never changes, so a client
    /// that polls for state asks for it once.
    pub evidence: Option<bool>,
}

/// Strip what a decided approval gained, so its proposal still parses.
fn proposal_of(action: &serde_json::Value) -> Option<orbit_contracts::proposal::Proposal> {
    let mut action = action.clone();
    if let Some(fields) = action.as_object_mut() {
        fields.remove("consumedAt");
    }
    orbit_contracts::proposal::Proposal::read(&action)
        .ok()
        .flatten()
}

/// The same access as deciding: the permission, and use of the agent that asked.
async fn require_decider(
    state: &AppState,
    auth: &AuthContext,
    approval: &Approval,
) -> Result<orbit_store::ExecutionRecord, ApiError> {
    auth.require(Permission::ApprovalsDecide)?;
    let execution = state
        .store
        .get_execution(auth.org_id, approval.execution_id)
        .await?;
    let agent = state
        .store
        .get_agent(auth.org_id, execution.agent_id)
        .await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    check_decider(
        &access,
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    Ok(execution)
}

#[utoipa::path(get, path = "/api/v1/approvals/{approval_id}/review", tag = "approvals", params(ReviewQuery), responses((status = 200, body = ApprovalReview), (status = 404, description = "The approval has no Git change proposal")))]
pub async fn review(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(approval_id): Path<Uuid>,
    Query(query): Query<ReviewQuery>,
) -> Result<Json<ApprovalReview>, ApiError> {
    use orbit_contracts::checks::{command, Phase};
    use orbit_contracts::review::ReviewEvidence;
    auth.require(Permission::ApprovalsDecide)?;
    let approval = state.store.get_approval(auth.org_id, approval_id).await?;
    let execution = require_decider(&state, &auth, &approval).await?;
    let action = &approval.requested_action;
    use orbit_contracts::proposal::Proposal;
    let proposal = proposal_of(action).ok_or_else(|| ApiError::not_found("approval review"))?;
    let digest = proposal.digest();
    let p = proposal.git();
    let commit = p.operation == "repo.commit";

    let stale_reason = if approval.status == "pending" {
        super::worker_api::validate_git_proposal(&state, &execution, action)
            .await
            .err()
            .map(|error| error.message)
    } else {
        None
    };
    let evidence = state
        .store
        .review_evidence(auth.org_id, execution.id, &digest)
        .await?
        // Stored evidence was checked against its proposal on upload; check again so a
        // record can never be shown for another change.
        .filter(|evidence| evidence.valid_for_proposal(&proposal));

    // A plan that cannot be read is not "no required checks". The plan is the one of
    // the proposal's own contract version, for the repository the proposal names.
    enum Plan {
        V1(orbit_contracts::checks::CheckPlan),
        V2(orbit_contracts::checks::BoundCheckPlan),
    }
    let (plan, plan_known) = match &proposal {
        Proposal::V1(_) => match state.store.check_plan(&execution).await {
            Ok(plan) => (
                plan.filter(|plan| plan.repository.eq_ignore_ascii_case(&p.repository))
                    .map(Plan::V1),
                true,
            ),
            Err(_) => (None, false),
        },
        Proposal::V2(bound) => match state.store.bound_check_plan(&execution).await {
            Ok(plan) => (
                plan.filter(|plan| {
                    plan.instance == bound.instance && plan.repository_id == bound.repository_id
                })
                .map(Plan::V2),
                true,
            ),
            Err(_) => (None, false),
        },
    };
    let mut items = Vec::new();
    if let Some(plan) = &plan {
        let reports = state
            .store
            .execution_checks(auth.org_id, execution.id)
            .await?;
        let required = match plan {
            Plan::V1(plan) => &plan.required,
            Plan::V2(plan) => &plan.required,
        };
        let proves = |report: &orbit_contracts::checks::CheckReport| match plan {
            Plan::V1(plan) => report.proves(plan, &p.head, &p.tree),
            // Rows of this execution were stored for this attempt's digest.
            Plan::V2(plan) => orbit_contracts::checks::BoundCheckReport::new(plan, report.clone())
                .proves(plan, &p.head, &p.tree),
        };
        for check in required {
            let report = reports.iter().map(|(_, report)| &report.0).find(|report| {
                &report.check == check
                    && report.phase == Phase::Final
                    && report.dispatched_at == p.dispatched_at
            });
            let state = match report {
                None => "missing".to_owned(),
                Some(report) if !commit && proves(report) => "passed".into(),
                Some(report) if report.result == orbit_contracts::checks::ResultKind::Passed => {
                    "other_revision".into()
                }
                Some(report) => serde_json::to_value(report.result)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "missing".into()),
            };
            items.push(ReviewCheck {
                check: check.clone(),
                command: command(check).map(|argv| argv.iter().map(|a| a.to_string()).collect()),
                state,
                commit: report.and_then(|r| r.commit.clone()),
                exit_code: report.and_then(|r| r.exit_code),
                finished_at: report.map(|r| r.finished_at),
            });
        }
    }

    let source_issue = match execution.team_run_id {
        Some(run) => source_issue(&state, auth.org_id, run).await,
        None => None,
    };
    let requested_by = match execution.requested_by {
        // As in the list and on the run itself.
        Some(user) if auth.can(Permission::MembersRead) => state
            .store
            .get_user(auth.org_id, user)
            .await
            .ok()
            .map(|user| user.email),
        _ => None,
    };
    Ok(Json(ApprovalReview {
        approval_id: approval.id,
        execution_id: execution.id,
        status: approval.status.clone(),
        operation: p.operation.clone(),
        code_host: proposal.connector().into(),
        instance: match &proposal {
            Proposal::V2(bound) => Some(bound.instance.origin.clone()),
            Proposal::V1(_) => None,
        },
        repository_id: match &proposal {
            Proposal::V2(bound) => Some(bound.repository_id),
            Proposal::V1(_) => None,
        },
        effect: action["effect"].as_str().map(str::to_owned),
        agent_name: execution.agent_name.clone(),
        requested_by,
        connection_name: action["connectionName"].as_str().map(str::to_owned),
        repository: p.repository.clone(),
        source_issue,
        branch: p.branch.clone(),
        base: p.base.clone(),
        base_sha: p.base_sha.clone(),
        head: p.head.clone(),
        tree: p.tree.clone(),
        reviewed_kind: if commit { "tree" } else { "commit" }.into(),
        reviewed_object: ReviewEvidence::target_of(p).to_owned(),
        digest,
        stale_reason,
        superseded_by: state.store.approval_superseded_by(&approval).await?,
        consumed_at: action["consumedAt"]
            .as_str()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&chrono::Utc)),
        evidence_complete: evidence.as_ref().is_some_and(ReviewEvidence::complete),
        evidence: evidence.filter(|_| query.evidence != Some(false)),
        checks: ReviewChecks {
            policy: match (&plan, plan_known) {
                (Some(_), _) => "required",
                (None, true) => "none",
                (None, false) => "unavailable",
            }
            .into(),
            // No required check vouches for a commit, or for a change that carries its own
            // evidence and is pushed only with this approval.
            applicable: !commit && p.operation != orbit_contracts::proposal::DELIVER,
            items,
        },
    }))
}

/// The issue a team run works on: from its completion snapshot, else from the key of the
/// queue item it was started for (`owner/repo#number`).
async fn source_issue(state: &AppState, org: Uuid, run: Uuid) -> Option<SourceIssue> {
    let snapshot = state
        .store
        .get_team_run(org, run)
        .await
        .ok()
        .and_then(|run| {
            orbit_contracts::completion::GithubCompletionSnapshot::from_run_input(&run.input)
                .ok()
                .flatten()
        });
    if let Some(snapshot) = snapshot {
        return Some(SourceIssue {
            repository: snapshot.repository,
            number: snapshot.issue,
        });
    }
    let item = state.store.get_team_queue_item_by_run(run).await.ok()??;
    if item.org_id != org {
        return None;
    }
    let (repository, number) = item.external_key.rsplit_once('#')?;
    Some(SourceIssue {
        repository: repository.to_owned(),
        number: number.parse().ok()?,
    })
}

/// What happened to a request someone tried to decide after it was no longer pending.
async fn no_longer_pending(state: &AppState, approval: &Approval) -> ApiError {
    use orbit_domain::ValidationIssue;
    let superseded = state
        .store
        .approval_superseded_by(approval)
        .await
        .ok()
        .flatten();
    let who = approval
        .decided_by_email
        .as_deref()
        .unwrap_or("someone else");
    let (status, message) = match (approval.status.as_str(), superseded) {
        ("expired", Some(_)) => (
            "superseded",
            "the agent changed this proposal; decide the newer request instead".to_owned(),
        ),
        ("expired", None) => ("expired", "approval expired".to_owned()),
        (status, _) => (status, format!("approval was already {status} by {who}")),
    };
    let mut error = ApiError::conflict(message);
    error.details.push(ValidationIssue::new("status", status));
    if let Some(id) = superseded {
        error
            .details
            .push(ValidationIssue::new("supersededBy", id.to_string()));
    }
    if let Some(email) = &approval.decided_by_email {
        error.details.push(ValidationIssue::new("decidedBy", email));
    }
    if let Some(at) = approval.decided_at {
        error
            .details
            .push(ValidationIssue::new("decidedAt", at.to_rfc3339()));
    }
    error
}

#[utoipa::path(post, path = "/api/v1/approvals/{approval_id}/approve", tag = "approvals", request_body = ApprovalDecisionRequest, responses((status = 200, body = Approval)))]
pub async fn approve(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(approval_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ApprovalDecisionRequest>,
) -> Result<Json<Approval>, ApiError> {
    decide(state, auth, approval_id, "approved", body).await
}

#[utoipa::path(post, path = "/api/v1/approvals/{approval_id}/reject", tag = "approvals", request_body = ApprovalDecisionRequest, responses((status = 200, body = Approval)))]
pub async fn reject(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(approval_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ApprovalDecisionRequest>,
) -> Result<Json<Approval>, ApiError> {
    decide(state, auth, approval_id, "rejected", body).await
}

async fn decide(
    state: AppState,
    auth: AuthContext,
    approval_id: Uuid,
    decision: &str,
    body: ApprovalDecisionRequest,
) -> Result<Json<Approval>, ApiError> {
    auth.require(Permission::ApprovalsDecide)?;
    let comment = body.comment;
    let note = body
        .note
        .map(|note| note.trim().to_owned())
        .filter(|note| !note.is_empty());
    if note
        .as_ref()
        .is_some_and(|note| note.chars().count() > 2000)
    {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new("note", "must be at most 2000 characters"),
        ]));
    }
    let existing = state.store.get_approval(auth.org_id, approval_id).await?;
    let execution = require_decider(&state, &auth, &existing).await?;
    // Someone else was first, or the agent replaced the proposal: say what happened.
    if existing.status != "pending" {
        return Err(no_longer_pending(&state, &existing).await);
    }
    // An expired approval is reported as expired even when four-eyes would also refuse
    // it; the row is marked expired by the same conditional update.
    if existing
        .expires_at
        .is_some_and(|expires_at| expires_at <= chrono::Utc::now())
    {
        let _ = state
            .store
            .decide_approval(
                auth.org_id,
                approval_id,
                decision,
                auth.user_id,
                comment.as_deref(),
            )
            .await;
        return Err(ApiError::conflict("approval expired"));
    }
    let settings = super::settings::load_approvals_settings(&state.store).await?;
    if needs_other_approver(&auth, execution.requested_by, &settings) {
        return Err(ApiError::forbidden(
            "approvals require a different approver than the user who requested the execution",
        ));
    }
    if decision == "approved" {
        if let Some(proposal) =
            super::worker_api::validate_git_proposal(&state, &execution, &existing.requested_action)
                .await?
        {
            if comment.as_deref() != Some(proposal.review_comment().as_str()) {
                return Err(ApiError::conflict(
                    "review the complete Git change and confirm the exact object ID",
                ));
            }
        }
    }
    let approval = match state
        .store
        .decide_approval_noted(
            auth.org_id,
            approval_id,
            decision,
            auth.user_id,
            comment.as_deref(),
            note.as_deref(),
        )
        .await
    {
        Ok(approval) => approval,
        // Lost a race with another reviewer, the deadline or a changed proposal.
        Err(orbit_store::StoreError::Conflict(message)) => {
            let current = state.store.get_approval(auth.org_id, approval_id).await?;
            return Err(if current.status == "pending" {
                ApiError::conflict(message)
            } else {
                no_longer_pending(&state, &current).await
            });
        }
        Err(error) => return Err(error.into()),
    };
    audit::record(
        &state,
        &auth,
        if decision == "approved" {
            "approval.approved"
        } else {
            "approval.rejected"
        },
        Some("approval"),
        Some(approval.id),
        serde_json::json!({
            "executionId": approval.execution_id,
            "comment": comment,
            "note": note,
        }),
    )
    .await;
    Ok(Json(approval))
}
