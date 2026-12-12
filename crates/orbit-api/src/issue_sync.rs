//! Showing a finished run's outcome on its GitHub issue (#662, ADR 0019).
//!
//! `plan` records what the issue should show when the delivery result is decided.
//! `attempt` then brings the issue there, one operation at a time: it reads GitHub
//! first, writes only what is missing, and records how far it got. Nothing here starts
//! an execution, pushes a branch or opens a pull request.
use orbit_contracts::issue_sync::{comment_marker, label_plan, marker_in, SyncOperation};
use orbit_store::issue_sync::{IssueSyncRow, IssueSyncTarget, NewIssueSync, SyncAttempt};
use orbit_store::team_queue::TeamQueueItem;
use orbit_store::TeamRun;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::state::AppState;
use crate::team_outcomes::WorkSourceConnector;
use crate::work_sources::WorkSourceDefinition;

/// Operations attempted per scheduled pass, and the time after which a pass stops
/// starting new ones.
const DUE_BATCH: i64 = 20;
const DUE_BUDGET: std::time::Duration = std::time::Duration::from_secs(20);

/// Pages of 100 comments read when looking for the completion comment.
const COMMENT_PAGES: u32 = 10;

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
    let Some(repository) = item
        .repository
        .clone()
        .or_else(|| source.repository.clone())
    else {
        return Ok(());
    };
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

/// Attempt the operations whose scheduled time has come. Bounded per call, because
/// the caller's tick also drives team runs: what is left stays due for the next call.
pub async fn run_due(state: &AppState) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    for (run_id, operation) in state.store.due_issue_sync(DUE_BATCH).await? {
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
    /// `settled`: GitHub's answer shows nothing of this operation is in flight.
    Retry {
        reason: String,
        settled: bool,
    },
    Stop(&'static str),
}

fn done() -> Ended {
    Ended::Synchronized {
        remote_id: None,
        note: None,
    }
}

/// A request that failed. Only the status is kept: never a body, a URL or a token.
enum Failed {
    /// GitHub answered and refused: the request changed nothing.
    Refused(StatusCode),
    /// No answer, or a server error: a write may or may not have happened.
    Unknown(Option<StatusCode>),
}

impl Failed {
    fn ended(self, what: &str) -> Ended {
        match self {
            Self::Refused(status) => Ended::Retry {
                reason: format!("GitHub answered {} to {what}.", status.as_u16()),
                settled: true,
            },
            Self::Unknown(Some(status)) => Ended::Retry {
                reason: format!("GitHub answered {} to {what}.", status.as_u16()),
                settled: false,
            },
            Self::Unknown(None) => Ended::Retry {
                reason: format!("GitHub did not answer {what}."),
                settled: false,
            },
        }
    }

    /// For a read: nothing was sent, so nothing new is in flight, but an earlier
    /// write is not settled either.
    fn read(self, what: &str) -> Ended {
        match self.ended(what) {
            Ended::Retry { reason, .. } => Ended::Retry {
                reason,
                settled: false,
            },
            other => other,
        }
    }
}

struct Github<'a> {
    connector: &'a WorkSourceConnector,
    issue: String,
}

impl Github<'_> {
    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Failed> {
        let mut request = self
            .connector
            .client
            .request(method, format!("{}{path}", self.issue))
            .header(reqwest::header::USER_AGENT, "orbit-agent-platform")
            .header(reqwest::header::ACCEPT, "application/vnd.github+json");
        if let Some(token) = &self.connector.token {
            request = request.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|_| Failed::Unknown(None))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response.json().await.unwrap_or(Value::Null));
        }
        Err(
            if status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT {
                Failed::Refused(status)
            } else {
                Failed::Unknown(Some(status))
            },
        )
    }
}

async fn attempt(state: &AppState, row: &IssueSyncRow) -> Ended {
    let run = match state.store.get_team_run(row.org_id, row.team_run_id).await {
        Ok(run) => run,
        Err(_) => return Ended::Stop("The run no longer exists."),
    };
    let source = crate::team_outcomes::definition_for_run(state, &run)
        .await
        .and_then(|definition| definition.work_source)
        .filter(|source| source.provider == "github");
    let Some(source) = source else {
        return Ended::Stop("The team has no GitHub work source.");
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
    if crate::team_outcomes::ensure_target_allowed(&connector, &row.repository).is_err() {
        return Ended::Stop("The issue's repository is outside the work source.");
    }
    let Ok((owner, repo)) = crate::work_sources::github_repo_segments(&row.repository) else {
        return Ended::Stop("The issue's repository name is not valid.");
    };
    let github = Github {
        connector: &connector,
        issue: format!(
            "{}/repos/{owner}/{repo}/issues/{}",
            connector.base_url, row.issue
        ),
    };
    if row.operation == "comment" {
        comment(state, row, &github).await
    } else {
        labels(state, row, &github).await
    }
}

/// Post the completion comment unless the issue already has it. The marker is random
/// and known only to ORBIT until the comment exists, so finding it means an earlier
/// request arrived, whatever happened to its answer.
async fn comment(state: &AppState, row: &IssueSyncRow, github: &Github<'_>) -> Ended {
    let Some(body) = &row.body else {
        return done();
    };
    // Ours cannot be older than its plan. Five minutes allow for clock difference.
    let since = (row.created_at - chrono::Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    for page in 1..=COMMENT_PAGES {
        let listed = match github
            .send(
                Method::GET,
                &format!("/comments?per_page=100&page={page}&since={since}"),
                None,
            )
            .await
        {
            Ok(listed) => listed,
            Err(failed) => return failed.read("the comment list"),
        };
        let comments = listed.as_array().cloned().unwrap_or_default();
        for found in &comments {
            let text = found["body"].as_str().unwrap_or_default();
            if marker_in(text).any(|token| token == row.marker) {
                return Ended::Synchronized {
                    remote_id: found["id"].as_u64(),
                    note: None,
                };
            }
        }
        if comments.len() < 100 {
            break;
        }
        if page == COMMENT_PAGES && row.write_sent_at.is_some() {
            // Too many comments to be sure an earlier request did not arrive.
            return Ended::Stop("The issue has too many comments to tell whether the completion comment was posted.");
        }
    }
    match state.store.mark_issue_sync_write(row).await {
        Ok(true) => {}
        _ => {
            return Ended::Retry {
                reason: "Another attempt took over.".into(),
                settled: false,
            }
        }
    }
    match github
        .send(Method::POST, "/comments", Some(json!({ "body": body })))
        .await
    {
        Ok(created) => Ended::Synchronized {
            remote_id: created["id"].as_u64(),
            note: None,
        },
        Err(failed) => failed.ended("the comment"),
    }
}

/// Add and remove only the work source's own labels, and only those the issue does not
/// already show correctly. Labels a person added are never sent.
async fn labels(state: &AppState, row: &IssueSyncRow, github: &Github<'_>) -> Ended {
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
    // GitHub compares label names without regard to case.
    let has = |current: &[&str], label: &str| current.iter().any(|c| c.eq_ignore_ascii_case(label));
    let outstanding = |issue: &Value| {
        let current: Vec<&str> = issue["labels"]
            .as_array()
            .map(|labels| {
                labels
                    .iter()
                    .filter_map(|label| label["name"].as_str().or(label.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        let add: Vec<String> = row
            .add_labels
            .iter()
            .filter(|label| !has(&current, label))
            .cloned()
            .collect();
        let remove: Vec<String> = row
            .remove_labels
            .iter()
            .filter(|label| has(&current, label))
            .cloned()
            .collect();
        (add, remove)
    };
    let issue = match github.send(Method::GET, "", None).await {
        Ok(issue) => issue,
        Err(failed) => return failed.read("the issue read"),
    };
    let (add, remove) = outstanding(&issue);
    if add.is_empty() && remove.is_empty() {
        return done();
    }
    match state.store.mark_issue_sync_write(row).await {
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
    let mut wrote = false;
    if !add.is_empty() {
        if let Err(failed) = github
            .send(Method::POST, "/labels", Some(json!({ "labels": add })))
            .await
        {
            return failed.ended("the label update");
        }
        wrote = true;
    }
    for label in &remove {
        let path = format!("/labels/{}", crate::work_sources::encode_segment(label));
        match github.send(Method::DELETE, &path, None).await {
            // Already gone: someone removed it first.
            Ok(_) => wrote = true,
            Err(Failed::Refused(StatusCode::NOT_FOUND)) => {}
            Err(failed) => {
                return match failed.ended("the label update") {
                    Ended::Retry { reason, settled } => Ended::Retry {
                        reason,
                        settled: settled && !wrote,
                    },
                    other => other,
                }
            }
        }
    }
    // Confirmed by a read, not by the answers.
    match github.send(Method::GET, "", None).await {
        Ok(issue) if outstanding(&issue) == (vec![], vec![]) => done(),
        Ok(_) => Ended::Retry {
            reason: "The issue's labels changed while they were updated.".into(),
            settled: true,
        },
        Err(failed) => failed.read("the issue read"),
    }
}
