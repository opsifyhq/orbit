//! The delivery result of a queue-started run (#658, ADR 0019; GitLab: ADR 0020).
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

const WRITES: [&str; 4] = [
    "repo.commit",
    "repo.push",
    "pulls.create",
    orbit_contracts::proposal::DELIVER,
];

/// Whether an approval of `approved` takes back an earlier refusal of `refused` on the
/// same connector: the same action, or the combined delivery (ADR 0034) on one side.
/// An approved combined delivery covers the commit, push and change request refused
/// before it. A refused one is taken back by a later approved push, the step that
/// publishes the change; a change request refused after that still stands by itself.
fn lifts(approved: &str, refused: &str) -> bool {
    use orbit_contracts::proposal::DELIVER;
    approved == refused
        || (approved == DELIVER && (WRITES.contains(&refused) || BOUND_WRITES.contains(&refused)))
        || (refused == DELIVER && approved == "repo.push")
}

/// What the outcome writer needs besides the stored result.
pub(crate) struct Decided {
    pub result: DeliveryResult,
    /// The verified pull request, for the completion comment.
    pub pull: Option<u64>,
}

/// Whether the run is an attempt at assigned work under a contract this build runs. The
/// work's own decision (ADR 0028) says whether it was delivered: the run claims nothing.
pub(crate) fn decided_by_its_work(run: &TeamRun) -> bool {
    use orbit_contracts::work_contract::{admit, Support, RUN_INPUT_KEY};
    run.input
        .get(RUN_INPUT_KEY)
        .is_some_and(|value| admit(value, &Support::of_this_build()).is_ok())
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
/// run has no completion snapshot, or its work decides ([`decided_by_its_work`]): legacy
/// behaviour applies and no result is claimed.
pub(crate) async fn decide(
    state: &AppState,
    run: &TeamRun,
    item: Option<&TeamQueueItem>,
    retry_allowed: bool,
) -> anyhow::Result<Option<Decided>> {
    decide_with(state, run, item, retry_allowed, false).await
}

/// Whether a delivery under this binding can be verified at all in this build: the
/// code host's adapter guarantees everything the goal requires. While it does not,
/// every result is capped, whatever the code host shows (#695), and no change request
/// can be accepted as the delivery (#702).
pub(crate) async fn verifiable(state: &AppState, run: &TeamRun, binding: &DeliveryBinding) -> bool {
    use orbit_domain::guarantees::{negotiate, required, ContractVersion};
    let host = binding.work.repository.instance.kind;
    negotiate(
        host,
        &required(ContractVersion::V2, binding.goal.kind()),
        &crate::gitlab_profile::guarantees(state, run, binding).await,
        None,
    )
    // Only the adapter is asked here: what a worker owes is settled per attempt,
    // at dispatch (#703).
    .map_or_else(|refusal| refusal.another_worker_may_do(), |()| true)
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
    // Before the stored result: earlier releases stored a wrong one for such a run.
    if decided_by_its_work(run) {
        return Ok(None);
    }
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
                .any(|(s, c, k)| s == "approved" && c == connector && lifts(k, capability))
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
                reason: if run
                    .input
                    .get(orbit_contracts::work_contract::RUN_INPUT_KEY)
                    .is_some()
                {
                    "This run carries a work contract, which this release does not run, so nothing can be verified."
                } else if run.input.get("deliveryBinding").is_some() {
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
/// The evidence is the run's version 2 write receipts, the stored comparison of
/// those receipts with the code host (#698), and the check receipts of this attempt
/// on the commit the code host confirmed (#696). A GitLab result is a verified
/// completion only with the qualified project profile (#762). Without it the result
/// names the guarantees that are missing, and every requirement shows what the records
/// prove.
async fn decide_bound(
    state: &AppState,
    run: &TeamRun,
    binding: &DeliveryBinding,
    persist: bool,
) -> anyhow::Result<Option<Decided>> {
    use orbit_domain::guarantees::{negotiate, required, ContractVersion};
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
                .any(|(s, c, k)| s == "approved" && c == connector && lifts(k, capability))
    };
    let standing: Vec<&str> = (0..decisions.len())
        .filter(|at| stands(*at))
        .map(|at| decisions[at].2.as_str())
        .collect();
    let refused_write = (0..decisions.len()).any(|at| stands(at) && task_write(at));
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
    let all = store.bound_write_receipts(run.id).await?;
    let receipts = crate::gitlab_delivery::own_receipts(binding, &all);
    // A push or change request that was approved and handed to a worker without a
    // receipt, as a worker from before version 2 receipts does: nothing records what
    // became of it.
    let unrecorded = store.unrecorded_bound_writes(run.id, host.as_str()).await?;
    let verification = if tested {
        settle_bound(state, run, binding).await?
    } else {
        None
    };
    // The one change request the code host shows for this attempt, when the read
    // verified it.
    let request_json = verification
        .as_ref()
        .filter(|v| v.status == DeliveryVerification::Verified.as_str())
        .and_then(|v| {
            let number = v.observed["pull"].as_u64()?;
            v.observed["remote"]["requests"]
                .as_array()?
                .iter()
                .find(|r| r["number"].as_u64() == Some(number))
                .cloned()
        });
    // A write whose answer was lost, or that failed outright, leaves an intent without
    // a confirmation. It stops being uncertain once the control plane has the answer
    // from elsewhere: the code host shows the verified change request, the verified
    // head is the commit that push named, or a later push of the branch was confirmed.
    let settled = |at: usize| {
        let intent = &receipts[at].intent;
        let shown = |with_sha: bool| {
            request_json.as_ref().is_some_and(|r| {
                r["head"].as_str() == Some(intent.branch.as_str())
                    && (!with_sha || r["sha"].as_str() == Some(intent.sha.as_str()))
            })
        };
        if intent.opens_change_request() {
            return shown(false);
        }
        receipts[at + 1..].iter().any(|r| {
            r.confirmation.is_some()
                && r.intent.capability == intent.capability
                && r.intent.branch == intent.branch
        }) || shown(true)
    };
    let open: Vec<usize> = (0..receipts.len())
        .filter(|at| receipts[*at].confirmation.is_none())
        .collect();
    let unconfirmed = open.iter().filter(|at| !settled(**at)).count();
    let confirmed = receipts.len() - open.len();
    let mut facts = DeliveryEvidence {
        result_recorded: run.output.as_ref().is_some_and(|o| !o.is_null()),
        // A lost worker is part of how the run ended. Its intents were recorded before
        // each write, so a later reconciliation judges the receipts as they stand.
        writes_accounted_for: unconfirmed == 0 && unrecorded == 0 && !(lost && persist),
        write_observed: confirmed > 0 || open.len() > unconfirmed || unrecorded > 0,
        uncertain_write: unconfirmed > 0 || unrecorded > 0,
        required_rejected: tested && refused_write,
        optional_refused: standing.len() > usize::from(tested && refused_write),
        ..Default::default()
    };
    let missing = negotiate(
        host,
        &required(ContractVersion::V2, binding.goal.kind()),
        &crate::gitlab_profile::guarantees(state, run, binding).await,
        // What every worker that took part was credited with when it took its
        // execution (#703). A run from before that has none on record.
        crate::broker_only::of_run(&store.team_run_worker_guarantees(run.id).await?).as_ref(),
    )
    .err()
    .map(|refusal| refusal.missing)
    .unwrap_or_default();

    // The authorized revision: the last push on the branch the verification looked at.
    let branch = verification
        .as_ref()
        .and_then(|v| v.observed["branch"].as_str())
        .map(str::to_owned);
    let push = receipts.iter().rev().find(|r| {
        r.intent.capability == "repo.push" && branch.as_deref().is_none_or(|b| b == r.intent.branch)
    });
    let mut evidence_push = json!({});
    if let Some(push) = push {
        facts.approved_head = Some(&push.intent.branch);
        facts.approved_sha = Some(&push.intent.sha);
        // Confirmed by the branch read after the push, or by the verified head when
        // that read was lost.
        facts.pushed_sha = match &push.confirmation {
            Some(confirmation) => Some(confirmation.sha.as_str()),
            None => request_json
                .as_ref()
                .filter(|r| {
                    r["head"].as_str() == Some(push.intent.branch.as_str())
                        && r["sha"].as_str() == Some(push.intent.sha.as_str())
                })
                .map(|_| push.intent.sha.as_str()),
        };
        evidence_push = json!({
            "approvedHead": push.intent.branch,
            "approvedSha": push.intent.sha,
            "pushedSha": facts.pushed_sha,
            "approvalId": push.intent.approval_id,
        });
    }
    // Check receipts of this attempt (#696). A receipt proves a commit. It counts
    // only on the commit the code host confirmed as pushed, which is never taken from
    // the newest receipt or from the run's output. All receipts are listed.
    let plan = orbit_contracts::checks::BoundCheckPlan::of(binding, false)
        .map_err(|e| anyhow::anyhow!("check plan: {e}"))?;
    let check_receipts: Vec<_> = match &plan {
        Some(plan) => store
            .team_run_bound_checks(run.id)
            .await?
            .into_iter()
            .filter(|receipt| receipt.attempt_digest == plan.attempt_digest)
            .collect(),
        None => Vec::new(),
    };
    let mut counted = vec![];
    if let (Some(plan), Some(sha)) = (&plan, facts.pushed_sha) {
        // The newest final result of each check on the delivered commit counts,
        // whichever step of the run reported it.
        let mut seen: Vec<&str> = vec![];
        for receipt in check_receipts.iter().rev() {
            let report = &receipt.report;
            if report.phase != Phase::Final
                || !receipt.valid_for(plan)
                || report.commit.as_deref() != Some(sha)
                || seen.contains(&report.check.as_str())
            {
                continue;
            }
            seen.push(&report.check);
            counted.push(json!({"id": report.check, "commit": sha, "result": report.result}));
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
    }
    let closes = format!(
        "{}#{}",
        repository.id.unwrap_or_default(),
        binding.work.issue
    );
    let mut evidence_remote = json!({});
    let note;
    if let Some(v) = &verification {
        evidence_remote["verification"] =
            json!({"status": v.status, "reason": v.reason, "checkedAt": v.checked_at});
        if let Some(request) = &request_json {
            let linked = request["closes"]
                .as_array()
                .is_some_and(|all| all.iter().any(|c| c.as_str() == Some(closes.as_str())));
            // The verification compared project ids. The evaluator is told the path
            // the run is bound to, for both sides.
            facts.pull = Some(ConfirmedPull {
                repository: &repository.path,
                linked_issue: if linked { binding.work.issue } else { 0 },
                base: request["base"].as_str().unwrap_or_default(),
                head: request["head"].as_str().unwrap_or_default(),
                sha: request["sha"].as_str().unwrap_or_default(),
            });
            evidence_remote["pull"] = json!({
                "number": request["number"], "id": request["id"], "base": request["base"],
                "head": request["head"], "sha": request["sha"],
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
    // A reassessment asks what the evidence proves about the work, however the run
    // itself ended, as for version 1.
    let judged =
        if !persist && matches!(status, ExecutionStatus::Failed | ExecutionStatus::Cancelled) {
            ExecutionStatus::Succeeded
        } else {
            status
        };
    let mut assessment = orbit_domain::completion::cap(
        orbit_domain::completion::evaluate_goal(
            host,
            binding.goal.as_ref(),
            &repository.path,
            binding.work.issue,
            judged,
            &facts,
        ),
        &missing,
    );
    // A read of the code host that is still due may settle a write whose answer was
    // lost.
    if assessment.delivery == Delivery::Uncertain && facts.remote_unread {
        assessment.delivery = Delivery::Pending;
        assessment.reason = format!(
            "A {} write has no confirmed result yet. ORBIT reads the code host again before deciding.",
            if host == orbit_domain::work::CodeHostKind::Gitlab { "GitLab" } else { "GitHub" }
        );
    }
    if let (ExecutionStatus::Failed, Some(error)) = (status, run.error.as_deref()) {
        if assessment.delivery == Delivery::Incomplete {
            assessment.reason = format!("The run failed: {error}");
        }
    }
    // Not under `checks` alone: version 1 evidence has only the counted results there.
    let mut evidence = json!({
        "checkReceipts": {
            "required": plan.as_ref().map(|p| p.required.clone()).unwrap_or_default(),
            "kind": "local_worker_checks",
            "deliveredRevision": facts.pushed_sha,
            "receipts": check_receipts.iter().map(|r| json!({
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
        "writes": {
            "recorded": receipts.len(), "confirmed": confirmed, "unconfirmed": unconfirmed,
            "settledByCodeHost": open.len() - unconfirmed,
            "approvedWithoutRecord": unrecorded,
        },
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
    // Counted results exist only for a commit the code host confirmed.
    if facts.pushed_sha.is_some() {
        evidence["checks"] = json!(counted);
    }
    for extra in [evidence_push, evidence_remote] {
        if let (Some(target), Some(source)) = (evidence.as_object_mut(), extra.as_object()) {
            target.extend(source.clone());
        }
    }
    // Never started again on its own: nothing proves that no write reached the code
    // host while a guarantee is missing. With every guarantee present the ordinary
    // rule applies.
    let next = if missing.is_empty() {
        assessment.delivery.next_action(facts.write_observed)
    } else {
        assessment.delivery.next_action_unproven()
    };
    let pull = request_json.as_ref().and_then(|r| r["number"].as_u64());
    save(state, run, assessment, evidence, false, next, pull, persist).await
}

/// The stored verification of a version 2 run, read again when a fresh mismatch may
/// only be the code host catching up. The same pacing as [`settle`].
async fn settle_bound(
    state: &AppState,
    run: &TeamRun,
    binding: &DeliveryBinding,
) -> anyhow::Result<Option<orbit_store::github_delivery::GithubDeliveryVerification>> {
    let known = state
        .store
        .get_bound_delivery_verification(run.org_id, run.id)
        .await?;
    let Some(v) = known else {
        return crate::gitlab_delivery::verify_run(state, run, binding).await;
    };
    let now = Utc::now();
    let fresh = run
        .finished_at
        .is_some_and(|at| (now - at).num_seconds() < SETTLE_SECS);
    if fresh
        && v.status == DeliveryVerification::Mismatched.as_str()
        && (now - v.checked_at).num_seconds() >= SETTLE_REREAD_SECS
    {
        return crate::gitlab_delivery::verify_run(state, run, binding).await;
    }
    Ok(Some(v))
}

/// Writes that are the task itself, on a code host whose runs carry a version 2
/// binding. The GitLab connector's names for committing, pushing and opening the
/// merge request, and for the three as one reviewed call.
const BOUND_WRITES: [&str; 4] = [
    "repo.commit",
    "repo.push",
    "merge_requests.create",
    orbit_contracts::proposal::DELIVER,
];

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
