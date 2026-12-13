//! The delivery result of a queue-started GitHub run (#658, ADR 0019).
//!
//! Collects control-plane records for one attempt (write receipts, the remote
//! verification, check receipts, reviewer decisions) and hands them to the one
//! evaluator in `orbit_domain::completion`. The result is stored on the run before
//! any label or comment is written; replay reads the stored result. Nothing here
//! reads agent output, and nothing here writes to GitHub.
use chrono::Utc;
use orbit_contracts::binding::{DeliveryBinding, RunContract};
use orbit_contracts::checks::{CheckPlan, Phase, ResultKind};
use orbit_contracts::completion::GithubCompletionSnapshot;
use orbit_contracts::delivery::{DeliveryResult, DeliveryVerification};
use orbit_domain::completion::{
    Assessment, CheckReceipt, ConfirmedPull, Delivery, DeliveryEvidence, GithubCompletionPolicy,
    GithubGoal, NextAction,
};
use orbit_domain::ExecutionStatus;
use orbit_store::team_queue::TeamQueueItem;
use orbit_store::TeamRun;
use serde_json::{json, Value};

use crate::state::AppState;

/// GitHub lists closing references a moment after a pull request is created. A
/// mismatch this soon after the run finished is read again before it counts.
const SETTLE_SECS: i64 = 120;
const SETTLE_REREAD_SECS: i64 = 15;

const WRITES: [&str; 3] = ["repo.commit", "repo.push", "pulls.create"];

/// What the outcome writer needs besides the stored result.
pub(crate) struct Decided {
    pub result: DeliveryResult,
    /// The verified pull request, for the completion comment.
    pub pull: Option<u64>,
}

fn stored(run: &TeamRun) -> Option<DeliveryResult> {
    serde_json::from_value(run.delivery.clone()?).ok()
}

fn run_status(status: &str) -> ExecutionStatus {
    match status {
        "succeeded" => ExecutionStatus::Succeeded,
        "failed" => ExecutionStatus::Failed,
        "cancelled" => ExecutionStatus::Cancelled,
        _ => ExecutionStatus::Running,
    }
}

/// Decide, store and return the delivery result of a terminal run. `None` means the
/// run has no completion snapshot: legacy behaviour applies and no result is claimed.
pub(crate) async fn decide(
    state: &AppState,
    run: &TeamRun,
    item: Option<&TeamQueueItem>,
    retry_allowed: bool,
) -> anyhow::Result<Option<Decided>> {
    decide_with(state, run, item, retry_allowed, false).await
}

/// The result the evidence gives now, computed again and not stored (#663). The
/// stored result of the run is left as it is. Used when an operator reconciles an
/// attempt with what GitHub holds by then.
pub(crate) async fn reassess(state: &AppState, run: &TeamRun) -> anyhow::Result<Option<Decided>> {
    decide_with(state, run, None, false, true).await
}

async fn decide_with(
    state: &AppState,
    run: &TeamRun,
    item: Option<&TeamQueueItem>,
    retry_allowed: bool,
    fresh: bool,
) -> anyhow::Result<Option<Decided>> {
    // One classifier for every reader of a run's contract (#695): a version 2 run is
    // never taken for a run without a policy.
    let contract = RunContract::of_run(run.id, &run.input);
    if matches!(contract, Ok(RunContract::Legacy)) {
        return Ok(None);
    }
    if let Some(result) = stored(run).filter(|r| !r.pending() && !fresh) {
        let pull = result.evidence["pull"]["number"].as_u64();
        return Ok(Some(Decided { result, pull }));
    }
    let snapshot = match contract {
        Ok(RunContract::V2(binding)) => {
            return decide_bound(state, run, &binding, !fresh).await;
        }
        Ok(RunContract::V1(snapshot)) => Ok(Some(snapshot)),
        Ok(RunContract::Legacy) => Ok(None),
        Err(reason) => Err(reason),
    };
    let store = &state.store;
    let receipts = store.github_write_receipts(run.id).await?;
    // Events of a worker that predates receipts. A current worker writes both, and
    // its events cannot tell a failed write from a lost answer, so receipts win.
    let legacy = if receipts.is_empty() {
        store.github_write_uncertain(run.id).await?
    } else {
        None
    };
    let task = snapshot.as_ref().ok().and_then(|s| s.as_ref());
    let tested = matches!(
        &snapshot,
        Ok(Some(GithubCompletionSnapshot {
            policy: GithubCompletionPolicy::V1 {
                goal: GithubGoal::TestedPullRequest { .. }
            },
            ..
        }))
    );
    let verification = if tested {
        settle(state, run).await?
    } else {
        None
    };
    // The one pull request GitHub shows for this attempt, when the read verified it.
    let pull_json = verification
        .as_ref()
        .filter(|v| v.status == DeliveryVerification::Verified.as_str())
        .and_then(|v| {
            let number = v.observed["pull"].as_u64()?;
            v.observed["remote"]["pulls"]
                .as_array()?
                .iter()
                .find(|p| p["number"].as_u64() == Some(number))
                .cloned()
        });
    // A write whose answer was lost, or that failed outright, leaves an intent without
    // a confirmation. It stops being uncertain once the control plane has the answer
    // from elsewhere: GitHub shows the verified pull request, the verified head is the
    // commit that push named, or a later push to the same branch was confirmed.
    let settled = |at: usize| {
        let intent = &receipts[at].intent;
        if intent.capability == "pulls.create" {
            // Only this task's own pull request answers for a lost creation.
            return task.is_some_and(|task| {
                intent.connection_id == task.connection_id
                    && intent.repository.eq_ignore_ascii_case(&task.repository)
                    && pull_json
                        .as_ref()
                        .is_some_and(|p| p["head"].as_str() == Some(intent.branch.as_str()))
            });
        }
        let later = receipts[at + 1..].iter().any(|r| {
            r.confirmation.is_some()
                && r.intent.capability == intent.capability
                && r.intent.connection_id == intent.connection_id
                && r.intent.repository.eq_ignore_ascii_case(&intent.repository)
                && r.intent.branch == intent.branch
        });
        later
            || pull_json.as_ref().is_some_and(|p| {
                p["head"].as_str() == Some(intent.branch.as_str())
                    && p["sha"].as_str().is_some()
                    && p["sha"].as_str() == intent.sha.as_deref()
            })
    };
    let open: Vec<usize> = (0..receipts.len())
        .filter(|at| receipts[*at].confirmation.is_none())
        .collect();
    let unconfirmed = open.iter().filter(|at| !settled(**at)).count();
    let confirmed = receipts.len() - open.len();
    let write_attempted = !receipts.is_empty() || legacy.is_some();
    let lost = store
        .team_run_execution_failed_with(run.id, &crate::team_runs::ended_without_retry_codes())
        .await?
        .is_some();
    let decisions = store.team_run_decisions(run.id).await?;
    // A refusal stands unless the same action was approved afterwards.
    let stands = |at: usize| {
        let (status, connector, capability) = &decisions[at];
        status == "rejected"
            && !decisions[at + 1..]
                .iter()
                .any(|(s, c, k)| s == "approved" && c == connector && k == capability)
    };
    let standing: Vec<&str> = (0..decisions.len())
        .filter(|at| stands(*at))
        .map(|at| decisions[at].2.as_str())
        .collect();
    let refused_write = (0..decisions.len()).any(|at| {
        stands(at) && decisions[at].1 == "github" && WRITES.contains(&decisions[at].2.as_str())
    });
    let executions = store.team_run_execution_statuses(run.id).await?;
    let status = if executions.iter().any(|s| s == "rejected") && run.status != "cancelled" {
        ExecutionStatus::Rejected
    } else {
        run_status(&run.status)
    };
    let mut evidence = json!({
        "writes": {
            "recorded": receipts.len(), "confirmed": confirmed, "unconfirmed": unconfirmed,
            "settledByGithub": open.len() - unconfirmed,
        },
        "refused": standing,
        "workerLost": lost,
    });
    let mut facts = DeliveryEvidence {
        result_recorded: run.output.as_ref().is_some_and(|o| !o.is_null()),
        // A lost worker is part of how the run ended. Its intents were recorded before
        // each write, so a reconciliation (#663) judges the receipts as they stand.
        writes_accounted_for: unconfirmed == 0 && legacy != Some(true) && !(lost && !fresh),
        write_observed: confirmed > 0 || open.len() > unconfirmed || legacy.is_some(),
        uncertain_write: unconfirmed > 0 || legacy == Some(true),
        ..Default::default()
    };
    let snapshot = match snapshot {
        Ok(Some(snapshot)) => snapshot,
        // Unknown intent: nothing can be proven and nothing is repeated.
        _ => {
            let delivery = if facts.uncertain_write {
                Delivery::Uncertain
            } else if facts.write_observed {
                Delivery::Partial
            } else {
                Delivery::Incomplete
            };
            let assessment = Assessment {
                delivery,
                reason: if run.input.get("deliveryBinding").is_some() {
                    "The delivery binding of this run is invalid, so nothing can be verified."
                } else {
                    "The completion snapshot of this run is invalid, so nothing can be verified."
                }
                .into(),
                requirements: vec![],
            };
            return save(
                state,
                run,
                assessment,
                evidence,
                false,
                NextAction::InspectRemote,
                None,
                !fresh,
            )
            .await;
        }
    };
    evidence["repository"] = json!(snapshot.repository);
    evidence["issue"] = json!(snapshot.issue);
    evidence["goal"] = json!(if tested {
        "tested_pull_request"
    } else {
        "read_only"
    });
    if tested {
        facts.required_rejected = refused_write;
        facts.optional_refused = standing.len() > usize::from(refused_write);
    } else {
        facts.optional_refused = !standing.is_empty();
    }

    // The authorized revision: the last push of this task's repository on the branch
    // the verification looked at.
    let branch = verification
        .as_ref()
        .and_then(|v| v.observed["branch"].as_str())
        .map(str::to_owned);
    let push = receipts.iter().rev().find(|r| {
        r.intent.capability == "repo.push"
            && r.intent.connection_id == snapshot.connection_id
            && r.intent
                .repository
                .eq_ignore_ascii_case(&snapshot.repository)
            && branch.as_deref().is_none_or(|b| b == r.intent.branch)
    });
    let checks = if tested {
        store.team_run_checks(run.id).await?
    } else {
        vec![]
    };
    let plan = CheckPlan::from_run(&run.input).ok().flatten();
    let closes = format!("{}#{}", snapshot.repository, snapshot.issue);
    let note;
    if let Some(push) = push {
        facts.approved_head = Some(&push.intent.branch);
        facts.approved_sha = push.intent.sha.as_deref();
        // Confirmed by GitHub's answer to the push, or by the verified head when that
        // answer was lost.
        facts.pushed_sha = match &push.confirmation {
            Some(confirmation) => Some(confirmation.sha.as_str()),
            None => pull_json
                .as_ref()
                .filter(|p| {
                    p["head"].as_str() == Some(push.intent.branch.as_str())
                        && p["sha"].as_str().is_some()
                        && p["sha"].as_str() == push.intent.sha.as_deref()
                })
                .and(push.intent.sha.as_deref()),
        };
        evidence["approvedHead"] = json!(push.intent.branch);
        evidence["approvedSha"] = json!(push.intent.sha);
        evidence["pushedSha"] = json!(facts.pushed_sha);
        evidence["approvalId"] = json!(push.intent.approval_id);
    }
    if let (Some(plan), Some(sha)) = (&plan, facts.approved_sha) {
        // The newest final result of each check on the authorized commit counts,
        // whichever step of the run reported it.
        let mut seen: Vec<&str> = vec![];
        let mut listed = vec![];
        for report in checks.iter().rev() {
            let report = &report.0;
            if report.phase != Phase::Final
                || !report.valid_for(plan)
                || report.commit.as_deref() != Some(sha)
                || seen.contains(&report.check.as_str())
            {
                continue;
            }
            seen.push(&report.check);
            listed.push(json!({"id": report.check, "commit": sha, "result": report.result}));
            match report.result {
                ResultKind::Passed | ResultKind::Failed => facts.checks.push(CheckReceipt {
                    id: &report.check,
                    sha,
                    passed: report.result == ResultKind::Passed,
                }),
                // Skipped, stale, timed out and the like prove nothing either way.
                _ => {}
            }
        }
        evidence["checks"] = json!(listed);
    }
    if let Some(v) = &verification {
        evidence["verification"] =
            json!({"status": v.status, "reason": v.reason, "checkedAt": v.checked_at});
        if let Some(pull) = &pull_json {
            let linked = pull["closes"].as_array().is_some_and(|all| {
                all.iter()
                    .any(|c| c.as_str().is_some_and(|c| c.eq_ignore_ascii_case(&closes)))
            });
            facts.pull = Some(ConfirmedPull {
                repository: pull["baseRepository"].as_str().unwrap_or_default(),
                linked_issue: if linked { snapshot.issue } else { 0 },
                base: pull["base"].as_str().unwrap_or_default(),
                head: pull["head"].as_str().unwrap_or_default(),
                sha: pull["sha"].as_str().unwrap_or_default(),
            });
            evidence["pull"] = json!({
                "number": pull["number"], "base": pull["base"], "head": pull["head"], "sha": pull["sha"],
            });
        } else {
            note = v.reason.clone();
            facts.pull_note = Some(&note);
            let settling = v.status == DeliveryVerification::Mismatched.as_str()
                && run
                    .finished_at
                    .is_some_and(|at| (Utc::now() - at).num_seconds() < SETTLE_SECS);
            facts.remote_unread = settling
                || (v.status == DeliveryVerification::Unreadable.as_str()
                    && v.next_check_at.is_some());
        }
    }
    // A reconciliation asks what the evidence proves about the work, however the run
    // itself ended (#663): a run that failed or was cancelled after its pull request
    // was created is judged as one that finished. A reviewer's rejection still counts,
    // and so does every requirement about the commit, its checks and its pull request.
    let judged = if fresh && matches!(status, ExecutionStatus::Failed | ExecutionStatus::Cancelled)
    {
        ExecutionStatus::Succeeded
    } else {
        status
    };
    let mut assessment =
        snapshot
            .policy
            .evaluate(&snapshot.repository, snapshot.issue, judged, &facts);
    // A read of GitHub that is still due may settle a write whose answer was lost.
    if assessment.delivery == Delivery::Uncertain && facts.remote_unread {
        assessment.delivery = Delivery::Pending;
        assessment.reason =
            "A GitHub write has no confirmed result yet. ORBIT reads GitHub again before deciding."
                .into();
    }
    // Keep the run's own error, such as a launch or preflight message, in the reason.
    if let (ExecutionStatus::Failed, Some(error)) = (status, run.error.as_deref()) {
        if matches!(
            assessment.delivery,
            Delivery::Incomplete | Delivery::Partial
        ) {
            assessment.reason = format!("The run failed: {error}");
        }
    }
    let retry = assessment.delivery.may_retry(write_attempted)
        && standing.is_empty()
        && !lost
        && retry_allowed
        && item.is_some_and(|item| item.max_attempts > item.attempts + 1);
    let next = if retry {
        NextAction::None
    } else {
        assessment.delivery.next_action(facts.write_observed)
    };
    let pull = pull_json.as_ref().and_then(|p| p["number"].as_u64());
    save(state, run, assessment, evidence, retry, next, pull, !fresh).await
}

/// The result of a run held to a version 2 binding (#695, ADR 0020): the same
/// evaluator, with the evidence the control plane has for that code host, lowered to
/// what the code host's adapter and the worker guarantee.
///
/// For GitLab that evidence is small today. Write receipts, check receipts bound to
/// the attempt and the read of the merge request arrive with #696 to #698, so no
/// GitLab result is a verified completion yet, and the result says which guarantees
/// are missing. What is known is used: how the run ended, whether an answer was
/// stored, a reviewer's refusal, and an approved write that has no recorded result.
async fn decide_bound(
    state: &AppState,
    run: &TeamRun,
    binding: &DeliveryBinding,
    persist: bool,
) -> anyhow::Result<Option<Decided>> {
    use orbit_domain::guarantees::{adapter_guarantees, negotiate, required, ContractVersion};
    let store = &state.store;
    let repository = &binding.work.repository;
    let host = repository.instance.kind;
    let lost = store
        .team_run_execution_failed_with(run.id, &crate::team_runs::ended_without_retry_codes())
        .await?
        .is_some();
    let decisions = store.team_run_decisions(run.id).await?;
    let task_write = |at: usize| {
        decisions[at].1 == host.as_str() && BOUND_WRITES.contains(&decisions[at].2.as_str())
    };
    // A refusal stands unless the same action was approved afterwards.
    let stands = |at: usize| {
        let (status, connector, capability) = &decisions[at];
        status == "rejected"
            && !decisions[at + 1..]
                .iter()
                .any(|(s, c, k)| s == "approved" && c == connector && k == capability)
    };
    let standing: Vec<&str> = (0..decisions.len())
        .filter(|at| stands(*at))
        .map(|at| decisions[at].2.as_str())
        .collect();
    let refused_write = (0..decisions.len()).any(|at| stands(at) && task_write(at));
    // An approved write was handed to the worker. Nothing records what became of it.
    let approved_writes = (0..decisions.len())
        .filter(|at| decisions[*at].0 == "approved" && task_write(*at))
        .count();
    let executions = store.team_run_execution_statuses(run.id).await?;
    let status = if executions.iter().any(|s| s == "rejected") && run.status != "cancelled" {
        ExecutionStatus::Rejected
    } else {
        run_status(&run.status)
    };
    let tested = matches!(
        binding.goal,
        orbit_contracts::binding::Goal::TestedChange { .. }
    );
    let facts = DeliveryEvidence {
        result_recorded: run.output.as_ref().is_some_and(|o| !o.is_null()),
        uncertain_write: approved_writes > 0,
        required_rejected: tested && refused_write,
        optional_refused: standing.len() > usize::from(tested && refused_write),
        ..Default::default()
    };
    let missing = negotiate(
        host,
        &required(ContractVersion::V2, binding.goal.kind()),
        &adapter_guarantees(host),
        // Workers declare their guarantees from #703 on. Until then none is declared.
        None,
    )
    .err()
    .map(|refusal| refusal.missing)
    .unwrap_or_default();
    let mut assessment = orbit_domain::completion::cap(
        orbit_domain::completion::evaluate_goal(
            host,
            binding.goal.as_ref(),
            &repository.path,
            binding.work.issue,
            status,
            &facts,
        ),
        &missing,
    );
    if let (ExecutionStatus::Failed, Some(error)) = (status, run.error.as_deref()) {
        if assessment.delivery == Delivery::Incomplete {
            assessment.reason = format!("The run failed: {error}");
        }
    }
    // Check receipts of this attempt, as reported (#696). They are listed, not
    // counted: a receipt proves a commit, and which commit the run delivered is not
    // known from anything a worker says. Until the delivered revision is read from the
    // code host (#698) no check is satisfied, whatever passed. It is never taken from
    // the newest receipt or from the run's output.
    let plan = orbit_contracts::checks::BoundCheckPlan::of(binding, false)
        .map_err(|e| anyhow::anyhow!("check plan: {e}"))?;
    let receipts: Vec<_> = match &plan {
        Some(plan) => store
            .team_run_bound_checks(run.id)
            .await?
            .into_iter()
            .filter(|receipt| receipt.attempt_digest == plan.attempt_digest)
            .collect(),
        None => Vec::new(),
    };
    // Not under `checks`: version 1 evidence has a list of counted results there.
    let evidence = json!({
        "checkReceipts": {
            "required": plan.as_ref().map(|p| p.required.clone()).unwrap_or_default(),
            "kind": "local_worker_checks",
            "deliveredRevision": Value::Null,
            "receipts": receipts.iter().map(|r| json!({
                "check": r.report.check,
                "phase": r.report.phase,
                "commit": r.report.commit,
                "tree": r.report.tree,
                "result": r.report.result,
                "exitCode": r.report.exit_code,
                "finishedAt": r.report.finished_at,
            })).collect::<Vec<_>>(),
        },
        "contract": orbit_contracts::binding::BINDING_VERSION,
        "codeHost": host.as_str(),
        "instance": repository.instance.origin,
        "repository": repository.path,
        "repositoryId": repository.id,
        "issue": binding.work.issue,
        "goal": if tested { "tested_change" } else { "read_only" },
        "attemptDigest": binding.attempt_digest(),
        "writes": { "approvedWithoutRecord": approved_writes },
        "refused": standing,
        "workerLost": lost,
        "missingGuarantees": missing
            .iter()
            .map(|m| json!({"guarantee": m.guarantee.as_str(), "owedBy": match m.party {
                orbit_domain::guarantees::Party::Adapter => "adapter",
                orbit_domain::guarantees::Party::Worker => "worker",
            }}))
            .collect::<Vec<_>>(),
    });
    // Never started again on its own: nothing proves that no write reached the code
    // host. With every guarantee present the ordinary rule would apply; it cannot
    // today, and the change that completes the list (#698) wires it.
    let next = if missing.is_empty() {
        assessment.delivery.next_action(facts.write_observed)
    } else {
        assessment.delivery.next_action_unproven()
    };
    save(state, run, assessment, evidence, false, next, None, persist).await
}

/// Writes that are the task itself, on a code host whose runs carry a version 2
/// binding. The GitLab connector's names for committing, pushing and opening the
/// merge request.
const BOUND_WRITES: [&str; 3] = ["repo.commit", "repo.push", "merge_requests.create"];

/// The stored verification, read again when a fresh mismatch may only be GitHub
/// catching up. At most one extra read per `SETTLE_REREAD_SECS`, for `SETTLE_SECS`.
async fn settle(
    state: &AppState,
    run: &TeamRun,
) -> anyhow::Result<Option<orbit_store::github_delivery::GithubDeliveryVerification>> {
    let known = state
        .store
        .get_delivery_verification(run.org_id, run.id)
        .await?;
    let Some(v) = known else {
        return crate::github_delivery::verify_run(state, run).await;
    };
    let now = Utc::now();
    let fresh = run
        .finished_at
        .is_some_and(|at| (now - at).num_seconds() < SETTLE_SECS);
    if fresh
        && v.status == DeliveryVerification::Mismatched.as_str()
        && (now - v.checked_at).num_seconds() >= SETTLE_REREAD_SECS
    {
        return crate::github_delivery::verify_run(state, run).await;
    }
    Ok(Some(v))
}

#[allow(clippy::too_many_arguments)]
async fn save(
    state: &AppState,
    run: &TeamRun,
    assessment: Assessment,
    evidence: Value,
    retry: bool,
    next_action: NextAction,
    pull: Option<u64>,
    persist: bool,
) -> anyhow::Result<Option<Decided>> {
    let result = DeliveryResult {
        version: DeliveryResult::VERSION,
        result: assessment.delivery,
        reason: assessment.reason,
        next_action,
        retry,
        execution_status: run.status.clone(),
        requirements: assessment.requirements,
        evidence,
        decided_at: Utc::now(),
    };
    if !persist {
        let pull = result.evidence["pull"]["number"].as_u64().or(pull);
        return Ok(Some(Decided { result, pull }));
    }
    // Another replica may have decided first: its stored result wins.
    let result = state.store.save_team_run_delivery(run.id, &result).await?;
    let pull = result.evidence["pull"]["number"].as_u64().or(pull);
    Ok(Some(Decided { result, pull }))
}
