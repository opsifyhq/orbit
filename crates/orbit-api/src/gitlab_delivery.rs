//! Independent verification of a GitLab delivery (#698, ADR 0019 and 0020).
//!
//! Compares a team run's version 2 write receipts with what the configured GitLab
//! instance reports, and stores the result. Every request is a `GET` against the
//! REST API of the instance the run is bound to, addressed by the project's numeric
//! id. Nothing here writes to GitLab, and nothing trusts agent output, a URL or a
//! merge request number by itself: the project ids, the branches, the head commit,
//! the lifecycle and the issue relation all come from the instance.
//!
//! The comparison itself is `orbit_domain::delivery`, the same rules as for GitHub.
//! This module is the adapter: which endpoints answer, and what an answer means.
//!
//! The issue relation is `GET /projects/:id/merge_requests/:iid/closes_issues`,
//! documented as the "issues that would close when a merge request is merged". It
//! counts only when GitLab would act on it: the merge request targets the project's
//! default branch and the project closes referenced issues automatically
//! (`autoclose_referenced_issues`). The documentation does not say what the list
//! holds after the merge, so an empty list of a merged merge request is unknown, not
//! a missing link. An entry of an external issue tracker has no project and number
//! and is unknown too.
use std::time::Duration;

use chrono::{DateTime, Utc};
use orbit_contracts::binding::{DeliveryBinding, Goal};
use orbit_domain::delivery::{
    attempt_writes_on, verify_delivery_on, ConfirmedWrite, DeliveryVerdict, DeliveryVerification,
    ExpectedDelivery, RemotePull, WriteFact,
};
use orbit_domain::work::{CodeHost, CodeHostKind};
use orbit_security::body::BodyError;
use orbit_store::bound_delivery::BoundWriteRow;
use orbit_store::github_delivery::GithubDeliveryVerification;
use orbit_store::TeamRun;
use serde_json::{json, Value};

use crate::state::AppState;
use crate::work_sources::encode_segment as encode;

/// Merge requests read per source branch: this many pages of 100. More is ambiguous.
const PAGES: usize = 3;
/// Candidates whose issue relation is read. More is ambiguous.
const CANDIDATES: usize = 5;

/// What one read of the instance produced.
struct Remote {
    requests: Vec<RemotePull>,
    /// Every merge request of the branch was read and every candidate's issue
    /// relation was asked for.
    complete: bool,
    /// Head of the attempt's branch, when the branch exists.
    branch_sha: Option<String>,
    /// What the project says about itself: path now, default branch, auto-close.
    project: Value,
    /// Why an issue relation that GitLab lists does not count, when it does not.
    link_note: Option<String>,
    /// Merge requests of the branch that GitLab is still changing: being merged, or
    /// without a head yet. Their state is not an answer.
    unsettled: Vec<u64>,
}

enum Read {
    Remote(Box<Remote>),
    Final(DeliveryVerification, String),
}

fn unreadable(reason: impl Into<String>) -> Read {
    Read::Final(DeliveryVerification::Unreadable, reason.into())
}

/// One `GET`. `Err` carries why the instance could not be read: a refusal, an
/// outage and a timeout all look the same from here, and none of them says that
/// something is absent.
struct Answer {
    status: reqwest::StatusCode,
    next_page: bool,
    body: Value,
}

async fn get(client: &reqwest::Client, url: &str, token: &str) -> Result<Answer, String> {
    let response = client
        .get(url)
        .header("PRIVATE-TOKEN", token)
        .header(reqwest::header::USER_AGENT, "orbit-agent-platform")
        .send()
        .await
        .map_err(|_| "GitLab did not answer in time.".to_owned())?;
    let status = response.status();
    let next_page = response
        .headers()
        .get("x-next-page")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| !value.trim().is_empty());
    let body = match orbit_security::body::json(response).await {
        Err(error @ BodyError::TooLarge) => return Err(format!("GitLab: {error}.")),
        body => body.unwrap_or(Value::Null),
    };
    Ok(Answer {
        status,
        next_page,
        body,
    })
}

/// A merge request as the list reports it. `None` when a field this check needs is
/// absent, which makes the whole answer incomplete.
struct Listed {
    request: RemotePull,
    state: String,
    settled: bool,
}

fn parse_request(node: &Value) -> Option<Listed> {
    let state = node["state"].as_str()?;
    // `locked` is the state while GitLab merges. The head is absent while a new
    // merge request is still being prepared. Neither is a final answer. A closed
    // merge request is one whatever else it shows: nothing about it is still to
    // come, and it is never a delivery, so its head is not needed (#702).
    let sha = node["sha"].as_str();
    Some(Listed {
        request: RemotePull {
            number: node["iid"].as_u64()?,
            id: node["id"].as_u64()?,
            open: state == "opened",
            merged: state == "merged",
            created_at: node["created_at"].as_str()?.parse::<DateTime<Utc>>().ok()?,
            base_repository: node["target_project_id"].as_u64()?.to_string(),
            base: node["target_branch"].as_str()?.to_owned(),
            head_repository: node["source_project_id"].as_u64().map(|id| id.to_string()),
            head: node["source_branch"].as_str()?.to_owned(),
            sha: sha.unwrap_or_default().to_owned(),
            closes: vec![],
            closes_complete: true,
        },
        state: state.to_owned(),
        settled: state == "closed" || (sha.is_some() && matches!(state, "opened" | "merged")),
    })
}

/// Read the project, the branch and the merge requests of one source branch.
/// `confirmed` are the merge request numbers this attempt's receipts name.
async fn read(
    state: &AppState,
    run: &TeamRun,
    binding: &DeliveryBinding,
    branch: &str,
    confirmed: &[u64],
) -> Read {
    use DeliveryVerification::*;
    let repository = &binding.work.repository;
    let Some(id) = repository.id else {
        return Read::Final(Unsupported, "The run names no project id.".into());
    };
    let Ok(team) = state.store.get_agent_team(run.org_id, run.team_id).await else {
        return unreadable("The team is unavailable.");
    };
    let connection = match crate::work_sources::work_source_connection(
        state,
        &team,
        binding.connection_id,
    )
    .await
    {
        Ok(connection) => connection,
        Err(error) if error.is::<crate::work_sources::WorkSourceAccessLost>() => {
            return unreadable("The team owner can no longer use the connection.")
        }
        Err(_) => return unreadable("The connection is unavailable."),
    };
    let base = connection
        .config
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("https://gitlab.com/api/v4")
        .trim_end_matches('/')
        .to_owned();
    // The same connection may have been pointed at another instance since the run
    // started. A project id means nothing there.
    if CodeHost::from_api_base(CodeHostKind::Gitlab, &base)
        .ok()
        .as_ref()
        != Some(&repository.instance)
    {
        return unreadable("The connection now points at another GitLab instance.");
    }
    let token = match &connection.credential_ref {
        Some(reference) => match state.store.get_secret_value(reference).await {
            Ok(Some(secret)) => secret.expose().to_string(),
            _ => return unreadable("The connection has no usable credential."),
        },
        // Never read anonymously: an instance that hides merge requests from the
        // public would answer with an empty list, which reads as an absence.
        None => return unreadable("The connection has no usable credential."),
    };
    let token = token.as_str();
    if orbit_security::check_outbound_url(&base, &state.outbound)
        .await
        .is_err()
    {
        return unreadable("The outbound policy refuses this host.");
    }
    let client =
        orbit_security::guarded_client_with_policy(Duration::from_secs(20), state.outbound.clone());
    let refused = |what: &str, status: reqwest::StatusCode| {
        unreadable(format!("GitLab answered {} for {what}.", status.as_u16()))
    };
    macro_rules! fetch {
        ($url:expr) => {
            match get(&client, &$url, token).await {
                Ok(answer) => answer,
                Err(reason) => return unreadable(reason),
            }
        };
    }

    // The project, by id. A project the token cannot see answers like one that does
    // not exist, so nothing but a success says anything.
    let project = fetch!(format!("{base}/projects/{id}"));
    if !project.status.is_success() {
        return refused("the project", project.status);
    }
    let (Some(actual), Some(path)) = (
        project.body["id"].as_u64(),
        project.body["path_with_namespace"].as_str(),
    ) else {
        return unreadable("GitLab returned an incomplete answer for the project.");
    };
    if actual != id {
        return Read::Final(
            Ambiguous,
            "The project id now resolves to another project.".into(),
        );
    }
    if !crate::work_sources::connection_allows_target(&connection.config, path)
        && !crate::work_sources::connection_allows_target(&connection.config, &id.to_string())
    {
        return unreadable("The connection no longer allows this project.");
    }
    let default_branch = project.body["default_branch"].as_str();
    let auto_close = project.body["autoclose_referenced_issues"].as_bool();
    let version = match get(&client, &format!("{base}/version"), token).await {
        Ok(answer) if answer.status.is_success() => answer.body["version"].clone(),
        _ => Value::Null,
    };
    let about = json!({
        "id": id,
        "path": path,
        "defaultBranch": default_branch,
        "autoCloseReferencedIssues": auto_close,
        "instanceVersion": version,
    });

    // The branch. Missing is an answer here only because the project was just read.
    let head = fetch!(format!(
        "{base}/projects/{id}/repository/branches/{}",
        encode(branch)
    ));
    let branch_sha = match head.status.as_u16() {
        404 => None,
        _ if head.status.is_success() => match head.body["commit"]["id"].as_str() {
            Some(sha) => Some(sha.to_owned()),
            None => return unreadable("GitLab returned an incomplete answer for the branch."),
        },
        _ => return refused("the branch", head.status),
    };

    // Every merge request of the source branch, in every state. Completeness is read
    // from `x-next-page`: totals are not always sent.
    let mut listed: Vec<Listed> = vec![];
    let mut complete = false;
    for page in 1..=PAGES {
        let answer = fetch!(format!(
            "{base}/projects/{id}/merge_requests?state=all&source_branch={}&order_by=created_at&sort=desc&per_page=100&page={page}",
            encode(branch)
        ));
        if !answer.status.is_success() {
            return refused("the merge requests", answer.status);
        }
        let Some(nodes) = answer.body.as_array() else {
            return unreadable("GitLab returned an incomplete answer for the merge requests.");
        };
        for node in nodes {
            match parse_request(node) {
                Some(entry) => listed.push(entry),
                None => {
                    return unreadable(
                        "GitLab returned an incomplete answer for the merge requests.",
                    )
                }
            }
        }
        if !answer.next_page {
            complete = true;
            break;
        }
    }

    // The merge requests that can be this attempt's: same branch and project on both
    // sides, and either named by a receipt or opened since the attempt started.
    let project_name = id.to_string();
    let candidate = |entry: &Listed| {
        let request = &entry.request;
        request.head == branch
            && request.base_repository == project_name
            && request.head_repository.as_deref() == Some(project_name.as_str())
            && (confirmed.contains(&request.number) || request.created_at >= run.created_at)
    };
    let candidates = listed.iter().filter(|entry| candidate(entry)).count();
    if let Some(entry) = listed
        .iter()
        .find(|entry| candidate(entry) && !entry.settled)
    {
        return unreadable(format!(
            "GitLab has not finished updating merge request !{} ({}).",
            entry.request.number, entry.state
        ));
    }
    if candidates > CANDIDATES {
        complete = false;
    }
    let unsettled: Vec<u64> = listed
        .iter()
        .filter(|entry| !entry.settled)
        .map(|entry| entry.request.number)
        .collect();
    let mut link_note = None;
    let mut requests = Vec::with_capacity(listed.len());
    for entry in listed {
        let is_candidate = candidate(&entry);
        let mut request = entry.request;
        if !is_candidate || candidates > CANDIDATES {
            requests.push(request);
            continue;
        }
        let answer = fetch!(format!(
            "{base}/projects/{id}/merge_requests/{}/closes_issues?per_page=100",
            request.number
        ));
        if !answer.status.is_success() {
            return refused("the issues a merge request closes", answer.status);
        }
        let Some(nodes) = answer.body.as_array() else {
            return unreadable("GitLab returned an incomplete answer for the closing issues.");
        };
        let issues: Vec<Option<(String, u64)>> = nodes
            .iter()
            .map(|issue| {
                Some((
                    issue["project_id"].as_u64()?.to_string(),
                    issue["iid"].as_u64()?,
                ))
            })
            .collect();
        // What makes the list something GitLab will act on. `Err` carries why it is
        // not, and whether that is a definite answer or something GitLab did not say.
        let counts = match (default_branch, auto_close) {
            (None, _) => Err((
                "GitLab did not name the project's default branch.".to_owned(),
                false,
            )),
            (Some(default), _) if default != request.base => Err((
                format!(
                    "GitLab closes issues only from merge requests into the default branch ({default}); this one targets {}.",
                    request.base
                ),
                true,
            )),
            (_, Some(true)) => Ok(()),
            (_, Some(false)) => Err((
                "The project does not close referenced issues automatically, so a merge closes no issue."
                    .to_owned(),
                true,
            )),
            (_, None) => Err((
                "GitLab did not say whether the project closes referenced issues automatically."
                    .to_owned(),
                false,
            )),
        };
        match counts {
            Ok(()) => {
                request.closes = issues.iter().flatten().cloned().collect();
                // Unknown: more than one page, an entry without a project and number
                // (an external tracker), or the list of a merge request that is merged,
                // which the documentation does not define.
                request.closes_complete = !answer.next_page
                    && issues.iter().all(Option::is_some)
                    && !(request.merged && nodes.is_empty());
                if request.merged && nodes.is_empty() {
                    link_note = Some(
                        "GitLab documents the closing issues of a merge request only before it is merged."
                            .to_owned(),
                    );
                }
            }
            Err((note, definite)) => {
                // Nothing is listed as closing. That is the answer when GitLab said it
                // will not close, and unknown when it did not say.
                request.closes_complete = definite;
                link_note = Some(note);
            }
        }
        requests.push(request);
    }
    Read::Remote(Box::new(Remote {
        requests,
        complete,
        branch_sha,
        project: about,
        link_note,
        unsettled,
    }))
}

/// Read every branch the run's receipts name, for a resolution that claims nothing of
/// the attempt exists (#702). The project is read by id first, so a missing branch
/// and an empty list are answers; a refusal, an outage, a timeout, an incomplete
/// list and a merge request GitLab is still changing are not. `Err` carries why
/// GitLab could not be read.
pub(crate) async fn read_branches(
    state: &AppState,
    run: &TeamRun,
    binding: &DeliveryBinding,
) -> anyhow::Result<Result<Vec<crate::github_delivery::BranchState>, String>> {
    let all = state.store.bound_write_receipts(run.id).await?;
    let own = own_receipts(binding, &all);
    if own.len() != all.len() {
        return Ok(Err(
            "This attempt also wrote to another project, which cannot be read here.".into(),
        ));
    }
    let mut branches: Vec<&str> = own.iter().map(|row| row.intent.branch.as_str()).collect();
    branches.sort_unstable();
    branches.dedup();
    if branches.len() > 5 {
        return Ok(Err(
            "This attempt wrote to too many branches to read.".into()
        ));
    }
    let project = binding.work.repository.id.map(|id| id.to_string());
    let mut found = vec![];
    for branch in branches {
        let numbers: Vec<u64> = own
            .iter()
            .filter(|row| row.intent.branch == branch)
            .filter_map(|row| row.confirmation.as_ref()?.change_request.as_ref())
            .map(|request| request.number)
            .collect();
        let remote = match read(state, run, binding, branch, &numbers).await {
            Read::Remote(remote) => remote,
            Read::Final(_, reason) => return Ok(Err(reason)),
        };
        if !remote.complete {
            return Ok(Err(format!(
                "GitLab lists more merge requests for {branch} than can be read."
            )));
        }
        if let Some(number) = remote.unsettled.first() {
            return Ok(Err(format!(
                "GitLab has not finished updating merge request !{number}."
            )));
        }
        // A merge request from another project that happens to use the same branch
        // name is not this attempt's.
        let numbers = |live: bool| {
            remote
                .requests
                .iter()
                .filter(|request| request.head_repository == project)
                .filter(|request| (request.open || request.merged) == live)
                .map(|request| request.number)
                .collect()
        };
        found.push(crate::github_delivery::BranchState {
            branch: branch.to_owned(),
            live: numbers(true),
            closed: numbers(false),
            sha: remote.branch_sha.clone(),
        });
    }
    Ok(Ok(found))
}

fn receipt_json(row: &BoundWriteRow) -> Value {
    let intent = &row.intent.0;
    let confirmation = row.confirmation.as_ref().map(|c| &c.0);
    json!({
        "executionId": row.execution_id,
        "writeId": intent.write_id,
        "capability": intent.capability,
        "approvalId": intent.approval_id,
        "repositoryId": intent.repository_id,
        "repository": intent.repository,
        "branch": intent.branch,
        "base": intent.base,
        "intendedSha": intent.sha,
        "startedAt": row.started_at,
        "confirmedAt": row.confirmed_at,
        "sha": confirmation.map(|c| &c.sha),
        "changeRequest": confirmation.and_then(|c| c.change_request.as_ref()),
    })
}

fn request_json(request: &RemotePull) -> Value {
    json!({
        "number": request.number,
        "id": request.id,
        "state": if request.merged { "merged" } else if request.open { "open" } else { "closed" },
        "createdAt": request.created_at,
        "baseRepository": request.base_repository,
        "base": request.base,
        "headRepository": request.head_repository,
        "head": request.head,
        "sha": request.sha,
        "closes": request.closes.iter().map(|(r, n)| format!("{r}#{n}")).collect::<Vec<_>>(),
        "closesComplete": request.closes_complete,
    })
}

/// The receipts of this attempt on this project. A row of another attempt or project
/// cannot exist for a bound run (the store refuses it), but nothing here assumes so.
pub(crate) fn own_receipts<'a>(
    binding: &DeliveryBinding,
    all: &'a [BoundWriteRow],
) -> Vec<&'a BoundWriteRow> {
    let repository = &binding.work.repository;
    let digest = binding.attempt_digest();
    all.iter()
        .filter(|row| {
            row.intent.attempt_digest.as_deref() == Some(digest.as_str())
                && row.intent.instance == repository.instance
                && Some(row.intent.repository_id) == repository.id
                && row.intent.connection_id == binding.connection_id
        })
        .collect()
}

/// Compare the run's version 2 receipts with GitLab and store the result. `None`
/// means the run declares no merge request to verify: a read-only goal, or a code
/// host this module does not read.
pub(crate) async fn verify_run(
    state: &AppState,
    run: &TeamRun,
    binding: &DeliveryBinding,
) -> anyhow::Result<Option<GithubDeliveryVerification>> {
    use DeliveryVerification::*;
    let repository = &binding.work.repository;
    if repository.instance.kind != CodeHostKind::Gitlab {
        return Ok(None);
    }
    let Goal::TestedChange {
        base_branch,
        head_prefix,
        ..
    } = &binding.goal
    else {
        return Ok(None);
    };
    let digest = binding.attempt_digest();
    let save = |status: DeliveryVerification, reason: String, observed: Value| {
        let digest = digest.clone();
        async move {
            state
                .store
                .save_bound_delivery_verification(
                    run.org_id, run.id, &digest, status, &reason, &observed,
                )
                .await
                .map(Some)
                .map_err(anyhow::Error::from)
        }
    };
    let all = state.store.bound_write_receipts(run.id).await?;
    let rows = own_receipts(binding, &all);
    let mut observed = json!({
        "codeHost": "gitlab",
        "instance": repository.instance.origin,
        "repositoryId": repository.id,
        "repository": repository.path,
        "issue": binding.work.issue,
        "base": base_branch,
        "headPrefix": head_prefix,
        "attemptDigest": digest,
        "receipts": rows.iter().map(|row| receipt_json(row)).collect::<Vec<_>>(),
        "excludedReceipts": all.len() - rows.len(),
    });
    // A worker from before version 2 receipts wrote after an approval and left no
    // identities. Nothing can be compared.
    if all.is_empty()
        && state
            .store
            .unrecorded_bound_writes(run.id, "gitlab")
            .await?
            > 0
    {
        return save(
            Unsupported,
            "The worker recorded writes without identities. Inspect the project manually.".into(),
            observed,
        )
        .await;
    }
    let facts: Vec<WriteFact<'_>> = rows
        .iter()
        .map(|row| {
            let intent = &row.intent.0;
            WriteFact {
                pull: intent.opens_change_request(),
                branch: &intent.branch,
                base: intent.base.as_deref(),
                sha: Some(&intent.sha),
                confirmed: row.confirmation.as_ref().map(|c| ConfirmedWrite {
                    sha: &c.sha,
                    pull: c.change_request.as_ref().map(|r| (r.number, r.id)),
                }),
            }
        })
        .collect();
    let numbers: Vec<u64> = facts
        .iter()
        .filter_map(|fact| fact.confirmed.as_ref()?.pull.map(|(number, _)| number))
        .collect();
    let remote_json = |remote: &Remote| {
        json!({
            "mergeRequests": remote.requests.len(),
            "complete": remote.complete,
            "requests": remote.requests.iter().map(request_json).collect::<Vec<_>>(),
            "branchSha": remote.branch_sha,
            "project": remote.project,
            "linkNote": remote.link_note,
        })
    };
    let writes = match attempt_writes_on(CodeHostKind::Gitlab, &facts) {
        Ok(writes) => writes,
        Err(early) => {
            // No comparison is possible, but an operator still needs to see what the
            // attempt's branch holds.
            let mut branches: Vec<&str> = facts.iter().map(|f| f.branch).collect();
            branches.sort_unstable();
            branches.dedup();
            if let [branch] = branches[..] {
                if let Read::Remote(remote) = read(state, run, binding, branch, &numbers).await {
                    observed["branch"] = json!(branch);
                    observed["pushedSha"] = json!(facts
                        .iter()
                        .rev()
                        .find(|f| !f.pull)
                        .and_then(|f| f.confirmed.as_ref().map(|c| c.sha).or(f.sha)));
                    observed["remote"] = remote_json(&remote);
                }
            }
            return save(early.status, early.reason, observed).await;
        }
    };
    observed["branch"] = json!(writes.branch);
    observed["pushedSha"] = json!(writes.pushed_sha);
    let remote = match read(state, run, binding, writes.branch, &numbers).await {
        Read::Remote(remote) => remote,
        Read::Final(status, reason) => return save(status, reason, observed).await,
    };
    observed["remote"] = remote_json(&remote);
    let project = repository.id.unwrap_or_default().to_string();
    let DeliveryVerdict {
        status,
        mut reason,
        pull,
    } = verify_delivery_on(
        CodeHostKind::Gitlab,
        &ExpectedDelivery {
            repository: &project,
            issue: binding.work.issue,
            base: base_branch,
            head_prefix,
            since: run.created_at,
        },
        &writes,
        &remote.requests,
        remote.complete,
    );
    // The rule says that the link is not listed. The adapter knows why GitLab's own
    // list does not count, and says so.
    if let Some(note) = &remote.link_note {
        if matches!(status, Mismatched | Ambiguous) && reason.contains("as closed by this") {
            reason = note.clone();
        }
    }
    observed["pull"] = json!(pull);
    save(status, reason, observed).await
}

/// How a run's delivery is read back. One classifier for every caller, the one the
/// delivery decision uses: a run whose version 2 binding does not parse is not read
/// as a version 1 run.
pub(crate) enum Reader {
    Bound(Box<DeliveryBinding>),
    /// A version 1 snapshot, or no contract: the GitHub path, as before #698.
    Github,
    /// A delivery binding that cannot be read. Nothing is compared.
    Invalid(&'static str),
}

pub(crate) fn reader(run: &TeamRun) -> Reader {
    use orbit_contracts::binding::RunContract;
    match RunContract::of_run(run.id, &run.input) {
        Ok(RunContract::V2(binding)) => Reader::Bound(binding),
        Err(reason) if run.input.get("deliveryBinding").is_some() => Reader::Invalid(reason),
        _ => Reader::Github,
    }
}

/// First verification of a finished run held to a GitLab binding. Later reads belong
/// to the retry loop or an operator.
pub(crate) async fn verify_finished_run(
    state: &AppState,
    run: &TeamRun,
    binding: &DeliveryBinding,
) {
    let known = state
        .store
        .get_bound_delivery_verification(run.org_id, run.id)
        .await;
    if !matches!(known, Ok(None)) {
        return;
    }
    if let Err(error) = verify_run(state, run, binding).await {
        tracing::warn!(%error, run_id = %run.id, "delivery verification failed");
    }
}

/// Re-read GitLab for results that were unreadable. Bounded by the store's backoff.
pub async fn retry_unreadable(state: &AppState) -> anyhow::Result<()> {
    retry_unreadable_in(state, None).await
}

/// `retry_unreadable` for one organization's results. Tests that share a database use
/// it, so one test's pass does not read another test's run.
pub async fn retry_unreadable_in(
    state: &AppState,
    org_id: Option<uuid::Uuid>,
) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    // Claimed one by one: a claim moves the next check, so one that is claimed and then
    // left by the budget would wait for nothing.
    for _ in 0..20 {
        if started.elapsed() > crate::issue_sync::DUE_BUDGET {
            break;
        }
        let Some((run_org, run_id)) = state
            .store
            .claim_due_bound_delivery_verifications(1, org_id)
            .await?
            .pop()
        else {
            break;
        };
        let run = match state.store.get_team_run(run_org, run_id).await {
            Ok(run) => run,
            Err(error) => {
                tracing::warn!(%error, %run_id, "delivery verification lost its run");
                continue;
            }
        };
        // The classifier every other caller uses. A binding that no longer parses is
        // not read; the row comes up again at the claim's interval and stays as it is.
        let Reader::Bound(binding) = reader(&run) else {
            tracing::warn!(%run_id, "delivery verification is due for a run without a readable binding");
            continue;
        };
        if let Err(error) = verify_run(state, &run, &binding).await {
            tracing::warn!(%error, %run_id, "delivery verification retry failed");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_merge_request_is_read_by_ids_and_is_settled_only_in_a_final_state() {
        let node = json!({"id": 9007, "iid": 7, "project_id": 4711, "source_project_id": 4711,
            "target_project_id": 4711, "source_branch": "orbit/12", "target_branch": "main",
            "state": "opened", "sha": "a".repeat(40), "created_at": "2026-12-12T10:00:00.000Z"});
        let entry = parse_request(&node).unwrap();
        assert!(entry.settled && entry.request.open && !entry.request.merged);
        assert_eq!(
            (
                entry.request.number,
                entry.request.id,
                entry.request.base_repository.as_str(),
                entry.request.head_repository.as_deref()
            ),
            (7, 9007, "4711", Some("4711"))
        );
        // While GitLab merges, or before it knows the head: not an answer yet.
        for (key, value) in [("state", json!("locked")), ("sha", Value::Null)] {
            let mut other = node.clone();
            other[key] = value;
            assert!(!parse_request(&other).unwrap().settled, "{key}");
        }
        // A deleted fork has no source project. The request is read, and is not ours.
        let mut gone = node.clone();
        gone["source_project_id"] = Value::Null;
        assert_eq!(parse_request(&gone).unwrap().request.head_repository, None);
        // A field the comparison needs is missing: the answer is incomplete.
        for key in [
            "id",
            "iid",
            "target_project_id",
            "source_branch",
            "target_branch",
            "state",
            "created_at",
        ] {
            let mut other = node.clone();
            other.as_object_mut().unwrap().remove(key);
            assert!(parse_request(&other).is_none(), "{key}");
        }
    }

    #[test]
    fn branch_names_are_encoded_into_one_path_segment() {
        assert_eq!(encode("orbit/issue-12"), "orbit%2Fissue-12");
        assert_eq!(encode("a b#c?d"), "a%20b%23c%3Fd");
    }
}
