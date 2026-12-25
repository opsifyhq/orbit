//! Showing a finished run's outcome on its source issue (#662, #701, ADR 0019).
//!
//! `plan` records what the issue should show when the delivery result is decided.
//! `attempt` then brings the issue there, one operation at a time: it reads the code
//! host first, writes only what is missing, and records how far it got. Nothing here
//! starts an execution, pushes a branch or opens a change request.
//!
//! The flow and its rules are the same for GitHub and GitLab. `Remote` holds what
//! differs: the requests, and the names of the fields in their answers.
use orbit_contracts::issue_sync::{
    classify_marked, comment_marker, label_plan, marker_in, MarkedComment, MarkerFinding,
    MarkerHold, SyncOperation, Writers,
};
use orbit_contracts::source_claim::LabelChange;
use orbit_security::body::BodyError;
use orbit_store::issue_sync::{IssueSyncRow, IssueSyncTarget, NewIssueSync, SentAs, SyncAttempt};
use orbit_store::team_queue::TeamQueueItem;
use orbit_store::TeamRun;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::state::AppState;
use crate::team_outcomes::WorkSourceConnector;
use crate::work_sources::WorkSourceDefinition;

/// Operations attempted per scheduled pass, and the time after which a pass stops
/// starting new ones. Every pass of the `team_outcomes` loop has this budget of its own, so
/// a code host that does not answer in one of them does not starve the next.
const DUE_BATCH: i64 = 20;
pub(crate) const DUE_BUDGET: std::time::Duration = std::time::Duration::from_secs(20);

/// Pages of 100 comments read when looking for the completion comment.
const COMMENT_PAGES: u32 = 10;

/// Clock difference allowed between ORBIT and the code host when deciding that a
/// comment is too old to be this operation's.
const CLOCK_SKEW_MINUTES: i64 = 5;

/// Record the operations for `outcome`. The completion comment exists only for `done`.
pub(crate) async fn plan(
    state: &AppState,
    run: &TeamRun,
    item: &TeamQueueItem,
    source: &WorkSourceDefinition,
    outcome: &str,
    comment: Option<&str>,
    replace: bool,
) -> anyhow::Result<()> {
    let configured = if source.provider == "gitlab" {
        source.project.clone()
    } else {
        source.repository.clone()
    };
    let Some(repository) = item.repository.clone().or(configured) else {
        return Ok(());
    };
    // A run bound to a repository (ADR 0020) names its instance and the repository's
    // stable id. Both were read from the code host when the run started, so they are
    // what the operation is planned for. Other runs take the connection as it is now.
    let bound = orbit_contracts::binding::DeliveryBinding::from_run_input(run.id, &run.input)
        .ok()
        .flatten()
        .map(|binding| binding.work.repository)
        .filter(|repository| repository.instance.kind.as_str() == source.provider);
    let instance = match &bound {
        Some(repository) => Some(repository.instance.origin.clone()),
        None => crate::team_outcomes::source_instance(state, run, source).await,
    };
    // GitHub answers for a renamed repository under its old name; a GitLab path can
    // come to name another project, so GitLab is addressed by id.
    let repository_id = bound
        .as_ref()
        .filter(|_| source.provider == "gitlab")
        .and_then(|repository| repository.id);
    // A policy run cannot start for a key that names no issue, so this does not
    // happen. If it ever does, there is nothing to update and the item must still close.
    let Ok(number) = crate::team_outcomes::parse_number(&item.external_key) else {
        return Ok(());
    };
    let (add, remove) = label_plan(
        outcome,
        &source.claim_label,
        &source.done_label,
        &source.failed_label,
        &source.labels,
    );
    let marker = Uuid::new_v4();
    let body = comment.map(|text| format!("{text}\n\n{}", comment_marker(marker)));
    let mut operations = vec![];
    if let Some(body) = &body {
        operations.push(NewIssueSync {
            operation: SyncOperation::Comment,
            outcome,
            marker,
            body: Some(body),
            add_labels: &[],
            remove_labels: &[],
        });
    }
    operations.push(NewIssueSync {
        operation: SyncOperation::Labels,
        outcome,
        marker,
        body: None,
        add_labels: &add,
        remove_labels: &remove,
    });
    state
        .store
        .plan_issue_sync(
            &IssueSyncTarget {
                org_id: run.org_id,
                team_id: run.team_id,
                team_run_id: run.id,
                queue_item_id: item.id,
                provider: &source.provider,
                instance: instance.as_deref(),
                repository_id,
                repository: &repository,
                issue: number,
                replace,
            },
            &operations,
        )
        .await?;
    Ok(())
}

/// Attempt every outstanding operation of one run now. Used right after planning and
/// by an operator's retry; the schedule is ignored.
pub(crate) async fn run_now(state: &AppState, run_id: Uuid) {
    for operation in ["comment", "labels"] {
        attempt_claimed(state, run_id, operation, true).await;
    }
}

/// Attempt the operations whose scheduled time has come. Bounded per call, because the
/// caller's tick has other passes to run: what is left stays due for the next call.
pub async fn run_due(state: &AppState) -> anyhow::Result<()> {
    run_due_in(state, None).await
}

/// `run_due` for one organization's operations. Tests that share a database use it,
/// so one test's pass does not take another test's operation.
pub async fn run_due_in(state: &AppState, org_id: Option<Uuid>) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    for (run_id, operation) in state.store.due_issue_sync(DUE_BATCH, org_id).await? {
        if started.elapsed() > DUE_BUDGET {
            break;
        }
        attempt_claimed(state, run_id, &operation, false).await;
    }
    Ok(())
}

async fn attempt_claimed(state: &AppState, run_id: Uuid, operation: &str, now: bool) {
    let row = match state.store.claim_issue_sync(run_id, operation, now).await {
        Ok(Some(row)) => row,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(%error, %run_id, operation, "could not claim issue synchronization");
            return;
        }
    };
    let ended = attempt(state, &row).await;
    let recorded = match &ended {
        Ended::Synchronized { remote_id, note } => SyncAttempt::Synchronized {
            remote_id: *remote_id,
            note: *note,
        },
        Ended::Retry { reason, settled } => SyncAttempt::Retry {
            reason,
            nothing_written: *settled,
        },
        Ended::Stop(reason) => SyncAttempt::Stop { reason },
        Ended::Review(hold) => SyncAttempt::Review { hold: *hold },
    };
    if let Err(error) = state.store.finish_issue_sync(&row, recorded).await {
        tracing::warn!(%error, %run_id, operation, "could not record issue synchronization");
    }
}

enum Ended {
    Synchronized {
        remote_id: Option<u64>,
        note: Option<&'static str>,
    },
    /// `settled`: the code host's answer shows nothing of this operation is in flight.
    Retry {
        reason: String,
        settled: bool,
    },
    Stop(&'static str),
    /// The issue shows something a person has to look at. Nothing is written.
    Review(MarkerHold),
}

fn done() -> Ended {
    Ended::Synchronized {
        remote_id: None,
        note: None,
    }
}

/// A request that failed. Only the status is kept: never a body, a URL or a token.
enum Failed {
    /// The code host answered and refused: the request changed nothing.
    Refused(StatusCode),
    /// No answer, or a server error: a write may or may not have happened.
    Unknown(Option<StatusCode>),
}

impl Failed {
    fn ended(self, host: &str, what: &str) -> Ended {
        match self {
            Self::Refused(status) => Ended::Retry {
                reason: format!("{host} answered {} to {what}.", status.as_u16()),
                settled: true,
            },
            Self::Unknown(Some(status)) => Ended::Retry {
                reason: format!("{host} answered {} to {what}.", status.as_u16()),
                settled: false,
            },
            Self::Unknown(None) => Ended::Retry {
                reason: format!("{host} did not answer {what}."),
                settled: false,
            },
        }
    }

    /// For a read: nothing was sent, so nothing new is in flight, but an earlier
    /// write is not settled either.
    fn read(self, host: &str, what: &str) -> Ended {
        match self.ended(host, what) {
            Ended::Retry { reason, .. } => Ended::Retry {
                reason,
                settled: false,
            },
            other => other,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Host {
    Github,
    Gitlab,
}

/// The comments that carry a marker, and whether the whole range was read.
struct Marked {
    found: Vec<MarkedComment>,
    complete: bool,
}

/// One issue at its code host. Everything provider-specific is here.
struct Remote<'a> {
    connector: &'a WorkSourceConnector,
    host: Host,
    /// The issue's URL in the code host's API.
    issue: String,
}

impl Remote<'_> {
    fn name(&self) -> &'static str {
        match self.host {
            Host::Github => "GitHub",
            Host::Gitlab => "GitLab",
        }
    }

    async fn send(
        &self,
        method: Method,
        url: String,
        body: Option<Value>,
    ) -> Result<Value, Failed> {
        let mut request = self
            .connector
            .client
            .request(method, url)
            .header(reqwest::header::USER_AGENT, "orbit-agent-platform");
        if self.host == Host::Github {
            request = request.header(reqwest::header::ACCEPT, "application/vnd.github+json");
        }
        if let Some(token) = &self.connector.token {
            request = match self.host {
                Host::Github => {
                    request.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
                }
                Host::Gitlab => request.header("PRIVATE-TOKEN", token),
            };
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|_| Failed::Unknown(None))?;
        let status = response.status();
        if status.is_success() {
            return match orbit_security::body::json(response).await {
                Err(BodyError::TooLarge) => Err(Failed::Unknown(Some(status))),
                body => Ok(body.unwrap_or(Value::Null)),
            };
        }
        Err(
            if status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT {
                Failed::Refused(status)
            } else {
                Failed::Unknown(Some(status))
            },
        )
    }

    async fn on_issue(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, Failed> {
        self.send(method, format!("{}{path}", self.issue), body)
            .await
    }

    /// The account the connection's credential writes as. `None` when the code host
    /// refuses to say, as it does for a credential that is not a user's or a bot's.
    async fn account(&self) -> Result<Option<u64>, Failed> {
        let url = format!("{}/user", self.connector.base_url);
        match self.send(Method::GET, url, None).await {
            Ok(user) => Ok(user["id"].as_u64()),
            Err(Failed::Refused(_)) => Ok(None),
            Err(failed) => Err(failed),
        }
    }

    /// Comments written since `since` whose body carries `marker`. System notes are
    /// not comments.
    async fn marked(
        &self,
        marker: Uuid,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Marked, Failed> {
        let mut found = vec![];
        for page in 1..=COMMENT_PAGES {
            let path = match self.host {
                Host::Github => format!(
                    "/comments?per_page=100&page={page}&since={}",
                    since.format("%Y-%m-%dT%H:%M:%SZ")
                ),
                // GitLab has no filter by time: newest first, and stop at the first
                // note older than the plan. `activity_filter` leaves system notes
                // out where the instance knows it; they are skipped here as well.
                Host::Gitlab => format!(
                    "/notes?sort=desc&order_by=created_at&activity_filter=only_comments&per_page=100&page={page}"
                ),
            };
            let listed = self.on_issue(Method::GET, &path, None).await?;
            let comments = listed.as_array().cloned().unwrap_or_default();
            for comment in &comments {
                if self.host == Host::Gitlab {
                    let written = comment["created_at"]
                        .as_str()
                        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
                    if written.is_some_and(|at| at < since) {
                        return Ok(Marked {
                            found,
                            complete: true,
                        });
                    }
                    if comment["system"].as_bool() == Some(true) {
                        continue;
                    }
                }
                let text = comment["body"].as_str().unwrap_or_default();
                let (Some(remote_id), true) = (
                    comment["id"].as_u64(),
                    marker_in(text).any(|token| token == marker),
                ) else {
                    continue;
                };
                let author = match self.host {
                    Host::Github => &comment["user"],
                    Host::Gitlab => &comment["author"],
                };
                found.push(MarkedComment {
                    remote_id,
                    author_id: author["id"].as_u64(),
                });
            }
            if comments.len() < 100 {
                return Ok(Marked {
                    found,
                    complete: true,
                });
            }
        }
        Ok(Marked {
            found,
            complete: false,
        })
    }

    async fn post(&self, body: &str) -> Result<Option<u64>, Failed> {
        let path = match self.host {
            Host::Github => "/comments",
            Host::Gitlab => "/notes",
        };
        let created = self
            .on_issue(Method::POST, path, Some(json!({ "body": body })))
            .await?;
        Ok(created["id"].as_u64())
    }

    async fn labels(&self) -> Result<Vec<String>, Failed> {
        let issue = self.on_issue(Method::GET, "", None).await?;
        Ok(issue["labels"]
            .as_array()
            .map(|labels| {
                labels
                    .iter()
                    // GitHub lists objects, GitLab names.
                    .filter_map(|label| label["name"].as_str().or(label.as_str()))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Add and remove labels by name. The whole set is never sent, so a label a
    /// person adds at any moment stays. The flag in an error says whether a request
    /// of this call succeeded before the one that failed.
    async fn change(&self, change: &LabelChange) -> Result<(), (Failed, bool)> {
        match self.host {
            // One request names both lists; an empty list is left out.
            Host::Gitlab => {
                let mut body = serde_json::Map::new();
                for (name, labels) in [
                    ("add_labels", &change.add),
                    ("remove_labels", &change.remove),
                ] {
                    if !labels.is_empty() {
                        body.insert(name.into(), json!(labels.join(",")));
                    }
                }
                self.on_issue(Method::PUT, "", Some(Value::Object(body)))
                    .await
                    .map(|_| ())
                    .map_err(|failed| (failed, false))
            }
            Host::Github => {
                let mut wrote = false;
                if !change.add.is_empty() {
                    self.on_issue(
                        Method::POST,
                        "/labels",
                        Some(json!({ "labels": change.add })),
                    )
                    .await
                    .map_err(|failed| (failed, false))?;
                    wrote = true;
                }
                for label in &change.remove {
                    let path = format!("/labels/{}", crate::work_sources::encode_segment(label));
                    match self.on_issue(Method::DELETE, &path, None).await {
                        Ok(_) => wrote = true,
                        // Already gone: someone removed it first.
                        Err(Failed::Refused(StatusCode::NOT_FOUND)) => {}
                        Err(failed) => return Err((failed, wrote)),
                    }
                }
                Ok(())
            }
        }
    }
}

async fn attempt(state: &AppState, row: &IssueSyncRow) -> Ended {
    // A failed read says nothing about the run or its team: only a missing row ends this.
    let unreadable = || Ended::Retry {
        reason: "The run could not be read.".into(),
        settled: false,
    };
    let run = match state.store.get_team_run(row.org_id, row.team_run_id).await {
        Ok(run) => run,
        Err(orbit_store::StoreError::NotFound(_)) => {
            return Ended::Stop("The run no longer exists.")
        }
        Err(_) => return unreadable(),
    };
    let source = match crate::team_outcomes::definition_for_run(state, &run).await {
        Ok(definition) => definition.and_then(|definition| definition.work_source),
        Err(_) => return unreadable(),
    };
    let Some(source) = source else {
        return Ended::Stop("The team has no work source.");
    };
    // An operation belongs to the code host it was planned for.
    let host = match (row.provider.as_str(), source.provider.as_str()) {
        ("github", "github") => Host::Github,
        ("gitlab", "gitlab") => Host::Gitlab,
        _ => return Ended::Stop("The team's work source now points at another code host."),
    };
    let connector = match crate::team_outcomes::connector_for_work_source(state, &run, &source)
        .await
    {
        Ok(Some(connector)) => connector,
        Ok(None) => return Ended::Stop("The team's work source is disabled or has no connection."),
        Err(error)
            if matches!(
                error.downcast_ref::<orbit_store::StoreError>(),
                Some(orbit_store::StoreError::NotFound(_))
            ) =>
        {
            return Ended::Stop("The work source connection was removed.")
        }
        Err(error) if error.is::<crate::work_sources::WorkSourceAccessLost>() => {
            return Ended::Stop("The team no longer has access to the work source connection.")
        }
        Err(_) => {
            return Ended::Retry {
                reason: "The work source connection could not be used.".into(),
                settled: false,
            }
        }
    };
    // And to the instance: a project of the same name elsewhere is another project.
    let instance = crate::team_outcomes::instance_origin(&source.provider, &connector.base_url);
    if let (Some(planned), Some(now)) = (&row.instance, &instance) {
        if planned != now {
            return Ended::Stop("The work source connection now points at another instance.");
        }
    }
    if crate::team_outcomes::ensure_target_allowed(&connector, &row.repository).is_err() {
        return Ended::Stop("The issue's repository is outside the work source.");
    }
    let issue = match host {
        Host::Github => {
            let Ok((owner, repo)) = crate::work_sources::github_repo_segments(&row.repository)
            else {
                return Ended::Stop("The issue's repository name is not valid.");
            };
            format!(
                "{}/repos/{owner}/{repo}/issues/{}",
                connector.base_url, row.issue
            )
        }
        // By id when the run was bound to the project, by path otherwise.
        Host::Gitlab => format!(
            "{}/projects/{}/issues/{}",
            connector.base_url,
            row.repository_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| crate::work_sources::encode_segment(&row.repository)),
            row.issue
        ),
    };
    let remote = Remote {
        connector: &connector,
        host,
        issue,
    };
    if row.operation == "comment" {
        comment(state, row, &remote, instance.as_deref()).await
    } else {
        labels(state, row, &remote, instance.as_deref()).await
    }
}

/// Post the completion comment unless the issue already has it.
///
/// The marker is random and known only to ORBIT until the comment exists, so finding
/// it means a request arrived at some point. It does not say whose comment carries it
/// now: a marked comment counts only when an account ORBIT sent the comment as wrote
/// it (#701). Anything else that carries the marker is held for a person.
async fn comment(
    state: &AppState,
    row: &IssueSyncRow,
    remote: &Remote<'_>,
    instance: Option<&str>,
) -> Ended {
    let Some(body) = &row.body else {
        return done();
    };
    // Ours cannot be older than its plan.
    let since = row.created_at - chrono::Duration::minutes(CLOCK_SKEW_MINUTES);
    let marked = match remote.marked(row.marker, since).await {
        Ok(marked) => marked,
        Err(failed) => return failed.read(remote.name(), "the comment list"),
    };
    let ids: Vec<u64> = row.writer_ids.iter().map(|id| *id as u64).collect();
    let writers = if row.write_sent_at.is_some() && ids.is_empty() && !row.writer_unknown {
        Writers::Unrecorded
    } else {
        Writers::Recorded {
            ids: &ids,
            unknown: row.writer_unknown,
        }
    };
    match classify_marked(&marked.found, writers) {
        MarkerFinding::Ours { remote_id, copies } => {
            return Ended::Synchronized {
                remote_id: Some(remote_id),
                note: (copies > 0)
                    .then_some("Another comment on the issue repeats this run's marker."),
            }
        }
        MarkerFinding::Hold(hold) => return Ended::Review(hold),
        MarkerFinding::Absent => {}
    }
    if !marked.complete && row.write_sent_at.is_some() {
        // Too many comments to be sure an earlier request did not arrive.
        return Ended::Stop(
            "The issue has too many comments to tell whether the completion comment was posted.",
        );
    }
    // Who the comment is about to be written as, recorded before it is sent.
    let sent_as = match remote.account().await {
        Ok(Some(id)) => SentAs::Account(id),
        Ok(None) => SentAs::Unknown,
        Err(failed) => return failed.read(remote.name(), "the account read"),
    };
    match state
        .store
        .mark_issue_sync_write(row, sent_as, instance)
        .await
    {
        Ok(true) => {}
        _ => {
            return Ended::Retry {
                reason: "Another attempt took over.".into(),
                settled: false,
            }
        }
    }
    match remote.post(body).await {
        Ok(remote_id) => Ended::Synchronized {
            remote_id,
            note: None,
        },
        Err(failed) => failed.ended(remote.name(), "the comment"),
    }
}

/// Add and remove only the work source's own labels, and only those the issue does not
/// already show correctly. Labels a person added are never sent.
async fn labels(
    state: &AppState,
    row: &IssueSyncRow,
    remote: &Remote<'_>,
    instance: Option<&str>,
) -> Ended {
    // A later attempt of the same task owns the labels now.
    match state.store.queue_item_current_run(row.queue_item_id).await {
        Ok(Some(current)) if current != row.team_run_id => {
            return Ended::Synchronized {
                remote_id: None,
                note: Some("A newer attempt of this task owns the labels."),
            }
        }
        Ok(_) => {}
        Err(_) => {
            return Ended::Retry {
                reason: "The queue item could not be read.".into(),
                settled: false,
            }
        }
    }
    let wanted = LabelChange {
        add: row.add_labels.clone(),
        remove: row.remove_labels.clone(),
    };
    // Both code hosts compare label names without regard to case.
    let outstanding = |current: &[String]| wanted.outstanding(current, true);
    let change = match remote.labels().await {
        Ok(current) => outstanding(&current),
        Err(failed) => return failed.read(remote.name(), "the issue read"),
    };
    if change.is_empty() {
        return done();
    }
    match state
        .store
        .mark_issue_sync_write(row, SentAs::NoAuthor, instance)
        .await
    {
        Ok(true) => {}
        _ => {
            return Ended::Retry {
                reason: "Another attempt took over.".into(),
                settled: false,
            }
        }
    }
    // Once one request of this attempt succeeded, a later refusal no longer means
    // that nothing was written.
    if let Err((failed, wrote)) = remote.change(&change).await {
        return match failed.ended(remote.name(), "the label update") {
            Ended::Retry { reason, settled } => Ended::Retry {
                reason,
                settled: settled && !wrote,
            },
            other => other,
        };
    }
    // Confirmed by a read, not by the answers.
    match remote.labels().await {
        Ok(current) if outstanding(&current).is_empty() => done(),
        Ok(_) => Ended::Retry {
            reason: "The issue's labels changed while they were updated.".into(),
            settled: true,
        },
        Err(failed) => failed.read(remote.name(), "the issue read"),
    }
}
