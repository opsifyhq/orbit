//! Independent verification of a GitHub delivery (#657, ADR 0019).
//!
//! Compares a team run's broker receipts with what GitHub reports and stores the
//! result. Performs one read-only GraphQL query per check, never a write, and
//! never trusts agent output. The stored result is one input of the delivery
//! result (`delivery_result`, #658), which decides labels and retries.
use std::time::Duration;

use chrono::{DateTime, Utc};
use orbit_contracts::completion::GithubCompletionSnapshot;
use orbit_domain::completion::{GithubCompletionPolicy, GithubGoal};
use orbit_domain::delivery::{
    attempt_writes, verify_delivery, ConfirmedWrite, DeliveryVerdict, DeliveryVerification,
    ExpectedDelivery, RemotePull, WriteFact,
};
use orbit_security::body::BodyError;
use orbit_store::github_delivery::{GithubDeliveryVerification, GithubWriteRow};
use orbit_store::TeamRun;
use serde_json::{json, Value};

use crate::state::AppState;

/// Pull requests compared per head branch. More than this is ambiguous.
const PULL_LIMIT: usize = 50;
const CLOSES_LIMIT: usize = 25;

const QUERY: &str = "query($owner:String!,$name:String!,$branch:String!,$ref:String!){\
repository(owner:$owner,name:$name){nameWithOwner \
branch:ref(qualifiedName:$ref){target{oid}} \
pullRequests(headRefName:$branch,states:[OPEN,CLOSED,MERGED],first:50,\
orderBy:{field:CREATED_AT,direction:DESC}){totalCount nodes{\
number fullDatabaseId state createdAt baseRefName headRefName headRefOid \
baseRepository{nameWithOwner} headRepository{nameWithOwner} \
closingIssuesReferences(first:25){totalCount nodes{number repository{nameWithOwner}}}}}}}";

/// What one read of GitHub produced.
enum Read {
    Pulls {
        pulls: Vec<RemotePull>,
        total: u64,
        /// Head of the attempt's branch, when the branch exists (#663).
        branch_sha: Option<String>,
    },
    Final(DeliveryVerification, String),
}

fn unreadable(reason: &str) -> Read {
    Read::Final(DeliveryVerification::Unreadable, reason.into())
}

/// GitHub.com serves GraphQL next to REST. GitHub Enterprise Server serves REST
/// under `/api/v3` and GraphQL under `/api/graphql`.
fn graphql_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    match base.strip_suffix("/api/v3") {
        Some(host) => format!("{host}/api/graphql"),
        None => format!("{base}/graphql"),
    }
}

fn name(value: &Value) -> Option<String> {
    value["nameWithOwner"].as_str().map(str::to_owned)
}

fn parse_pull(node: &Value) -> Option<RemotePull> {
    let state = node["state"].as_str()?;
    let closes = &node["closingIssuesReferences"];
    let nodes = closes["nodes"].as_array()?;
    Some(RemotePull {
        number: node["number"].as_u64()?,
        id: node["fullDatabaseId"].as_str()?.parse().ok()?,
        open: state == "OPEN",
        merged: state == "MERGED",
        created_at: node["createdAt"].as_str()?.parse::<DateTime<Utc>>().ok()?,
        base_repository: name(&node["baseRepository"])?,
        base: node["baseRefName"].as_str()?.to_owned(),
        head_repository: name(&node["headRepository"]),
        head: node["headRefName"].as_str()?.to_owned(),
        sha: node["headRefOid"].as_str()?.to_owned(),
        closes: nodes
            .iter()
            .filter_map(|issue| Some((name(&issue["repository"])?, issue["number"].as_u64()?)))
            .collect(),
        closes_complete: closes["totalCount"].as_u64()? as usize <= nodes.len()
            && nodes.len() <= CLOSES_LIMIT,
    })
}

/// Map GitHub's answer. Anything that may be a lost permission, a rate limit or
/// an outage is unreadable, never missing: a repository the token cannot see
/// looks exactly like one that does not exist.
fn interpret(status: reqwest::StatusCode, body: &Value, repository: &str) -> Read {
    use DeliveryVerification::*;
    if matches!(status.as_u16(), 404 | 405 | 410) {
        return Read::Final(
            Unsupported,
            "This host does not answer GitHub GraphQL queries.".into(),
        );
    }
    if !status.is_success() {
        return unreadable(&format!("GitHub answered {}.", status.as_u16()));
    }
    if let Some(errors) = body["errors"].as_array().filter(|e| !e.is_empty()) {
        // Schema errors carry no type: the host predates a field this check needs.
        let schema = errors.iter().all(|e| {
            e.get("type").is_none()
                && matches!(
                    e.pointer("/extensions/code").and_then(Value::as_str),
                    Some("undefinedField" | "argumentNotAccepted" | "undefinedType")
                )
        });
        return if schema {
            Read::Final(
                Unsupported,
                "This host does not report closing references for pull requests.".into(),
            )
        } else {
            unreadable("GitHub refused the query or the repository is not visible.")
        };
    }
    let repo = &body["data"]["repository"];
    let Some(actual) = name(repo) else {
        return unreadable("The repository is not visible to this connection.");
    };
    if !actual.eq_ignore_ascii_case(repository) {
        return Read::Final(
            Ambiguous,
            "The repository now resolves to a different name.".into(),
        );
    }
    let list = &repo["pullRequests"];
    let (Some(total), Some(nodes)) = (list["totalCount"].as_u64(), list["nodes"].as_array()) else {
        return unreadable("GitHub returned an incomplete answer.");
    };
    let pulls: Option<Vec<RemotePull>> = nodes.iter().map(parse_pull).collect();
    match pulls {
        Some(pulls) => Read::Pulls {
            pulls,
            total,
            branch_sha: repo["branch"]["target"]["oid"].as_str().map(str::to_owned),
        },
        None => unreadable("GitHub returned an incomplete answer."),
    }
}

async fn read_pulls(
    state: &AppState,
    run: &TeamRun,
    snapshot: &GithubCompletionSnapshot,
    branch: &str,
) -> Read {
    let Ok(team) = state.store.get_agent_team(run.org_id, run.team_id).await else {
        return unreadable("The team is unavailable.");
    };
    let connection =
        match crate::work_sources::work_source_connection(state, &team, snapshot.connection_id)
            .await
        {
            Ok(connection) => connection,
            Err(error) if error.is::<crate::work_sources::WorkSourceAccessLost>() => {
                return unreadable("The team owner can no longer use the connection.")
            }
            Err(_) => return unreadable("The connection is unavailable."),
        };
    if !crate::work_sources::connection_allows_target(&connection.config, &snapshot.repository) {
        return unreadable("The connection no longer allows this repository.");
    }
    let token = match &connection.credential_ref {
        Some(reference) => match state.store.get_secret_value(reference).await {
            Ok(Some(secret)) => secret.expose().to_string(),
            _ => return unreadable("The connection has no usable credential."),
        },
        None => return unreadable("The connection has no usable credential."),
    };
    let url = graphql_url(
        connection
            .config
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("https://api.github.com"),
    );
    if orbit_security::check_outbound_url(&url, &state.outbound)
        .await
        .is_err()
    {
        return unreadable("The outbound policy refuses this host.");
    }
    let Some((owner, repo)) = snapshot.repository.split_once('/') else {
        return unreadable("The repository name is invalid.");
    };
    let client =
        orbit_security::guarded_client_with_policy(Duration::from_secs(20), state.outbound.clone());
    let response = client
        .post(&url)
        .bearer_auth(token)
        .header(reqwest::header::USER_AGENT, "orbit-agent-platform")
        .json(
            &json!({"query": QUERY, "variables": {"owner": owner, "name": repo, "branch": branch,
                "ref": format!("refs/heads/{branch}")}}),
        )
        .send()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(_) => return unreadable("GitHub did not answer in time."),
    };
    let status = response.status();
    let body: Value = match orbit_security::body::json(response).await {
        Err(error @ BodyError::TooLarge) => return unreadable(&format!("GitHub: {error}.")),
        body => body.unwrap_or(Value::Null),
    };
    interpret(status, &body, &snapshot.repository)
}

/// What GitHub holds for one branch an attempt wrote to.
pub(crate) struct BranchState {
    pub branch: String,
    /// Open or merged pull requests of the branch: work that exists.
    pub live: Vec<u64>,
    /// Closed without a merge: what is left of work someone discarded.
    pub closed: Vec<u64>,
    pub sha: Option<String>,
}

/// Read every branch the run's receipts name, for a resolution that claims nothing
/// of the attempt exists (#663). `Err` carries why GitHub could not be read.
pub(crate) async fn read_branches(
    state: &AppState,
    run: &TeamRun,
) -> anyhow::Result<Result<Vec<BranchState>, String>> {
    let Ok(Some(snapshot)) = GithubCompletionSnapshot::from_run_input(&run.input) else {
        return Ok(Err("This attempt has no completion snapshot.".into()));
    };
    let receipts = state.store.github_write_receipts(run.id).await?;
    if receipts.iter().any(|row| {
        row.intent.connection_id != snapshot.connection_id
            || !row
                .intent
                .repository
                .eq_ignore_ascii_case(&snapshot.repository)
    }) {
        return Ok(Err(
            "This attempt also wrote to another repository, which cannot be read here.".into(),
        ));
    }
    let mut branches: Vec<&str> = receipts
        .iter()
        .map(|row| row.intent.branch.as_str())
        .collect();
    branches.sort_unstable();
    branches.dedup();
    if branches.len() > 5 {
        return Ok(Err(
            "This attempt wrote to too many branches to read.".into()
        ));
    }
    let mut found = vec![];
    for branch in branches {
        match read_pulls(state, run, &snapshot, branch).await {
            Read::Pulls {
                pulls,
                total,
                branch_sha,
            } => {
                if total as usize > pulls.len() {
                    return Ok(Err(format!(
                        "GitHub lists more pull requests for {branch} than can be read."
                    )));
                }
                // A pull request from a fork that uses the same branch name is not this
                // attempt's.
                let numbers = |live: bool| {
                    pulls
                        .iter()
                        .filter(|pull| {
                            pull.head_repository
                                .as_deref()
                                .is_some_and(|head| head.eq_ignore_ascii_case(&snapshot.repository))
                        })
                        .filter(|pull| (pull.open || pull.merged) == live)
                        .map(|pull| pull.number)
                        .collect()
                };
                found.push(BranchState {
                    branch: branch.to_owned(),
                    live: numbers(true),
                    closed: numbers(false),
                    sha: branch_sha,
                })
            }
            Read::Final(_, reason) => return Ok(Err(reason)),
        }
    }
    Ok(Ok(found))
}

fn receipt_json(row: &GithubWriteRow) -> Value {
    let intent = &row.intent.0;
    let confirmation = row.confirmation.as_ref().map(|c| &c.0);
    json!({
        "executionId": row.execution_id,
        "writeId": intent.write_id,
        "capability": intent.capability,
        "approvalId": intent.approval_id,
        "repository": intent.repository,
        "branch": intent.branch,
        "base": intent.base,
        "intendedSha": intent.sha,
        "startedAt": row.started_at,
        "confirmedAt": row.confirmed_at,
        "sha": confirmation.map(|c| &c.sha),
        "pull": confirmation.and_then(|c| c.pull.as_ref()),
    })
}

fn pull_json(pull: &RemotePull) -> Value {
    json!({
        "number": pull.number,
        "id": pull.id,
        "state": if pull.merged { "merged" } else if pull.open { "open" } else { "closed" },
        "createdAt": pull.created_at,
        "baseRepository": pull.base_repository,
        "base": pull.base,
        "headRepository": pull.head_repository,
        "head": pull.head,
        "sha": pull.sha,
        "closes": pull.closes.iter().map(|(r, n)| format!("{r}#{n}")).collect::<Vec<_>>(),
    })
}

/// Compare the run's receipts with GitHub and store the result. `None` means the
/// run declares no pull request to verify: no snapshot (legacy, GitLab, direct
/// starts, assigned work) or a read-only goal.
pub(crate) async fn verify_run(
    state: &AppState,
    run: &TeamRun,
) -> anyhow::Result<Option<GithubDeliveryVerification>> {
    use DeliveryVerification::*;
    if crate::delivery_result::decided_by_its_work(run) {
        return Ok(None);
    }
    let save = |status: DeliveryVerification, reason: String, observed: Value| async move {
        state
            .store
            .save_delivery_verification(run.org_id, run.id, status, &reason, &observed)
            .await
            .map(Some)
            .map_err(anyhow::Error::from)
    };
    let snapshot = match GithubCompletionSnapshot::from_run_input(&run.input) {
        // No version 1 snapshot: a run without a policy, or one bound to another code
        // host (ADR 0020), whose change request is not GitHub's to show:
        // `gitlab_delivery` reads a GitLab merge request back.
        Ok(None) => return Ok(None),
        Ok(Some(snapshot)) => snapshot,
        Err(_) => {
            return save(
                Unsupported,
                "The completion snapshot is invalid.".into(),
                json!({}),
            )
            .await
        }
    };
    let GithubCompletionPolicy::V1 { goal } = &snapshot.policy;
    let GithubGoal::TestedPullRequest {
        base_branch,
        head_prefix,
        ..
    } = goal
    else {
        return Ok(None);
    };
    let all = state.store.github_write_receipts(run.id).await?;
    // Writes to another repository or through another connection are not this task's delivery.
    let rows: Vec<&GithubWriteRow> = all
        .iter()
        .filter(|row| {
            row.intent.connection_id == snapshot.connection_id
                && row
                    .intent
                    .repository
                    .eq_ignore_ascii_case(&snapshot.repository)
        })
        .collect();
    let mut observed = json!({
        "repository": snapshot.repository,
        "issue": snapshot.issue,
        "base": base_branch,
        "headPrefix": head_prefix,
        "receipts": rows.iter().map(|row| receipt_json(row)).collect::<Vec<_>>(),
        "excludedReceipts": all.len() - rows.len(),
    });
    if all.is_empty() && state.store.github_write_uncertain(run.id).await?.is_some() {
        return save(
            Unsupported,
            "The worker recorded writes without identities. Inspect the repository manually."
                .into(),
            observed,
        )
        .await;
    }
    let facts: Vec<WriteFact<'_>> = rows
        .iter()
        .map(|row| {
            let intent = &row.intent.0;
            WriteFact {
                pull: intent.capability == "pulls.create",
                branch: &intent.branch,
                base: intent.base.as_deref(),
                sha: intent.sha.as_deref(),
                confirmed: row.confirmation.as_ref().map(|c| ConfirmedWrite {
                    sha: &c.sha,
                    pull: c.pull.as_ref().map(|p| (p.number, p.id)),
                }),
            }
        })
        .collect();
    let writes = match attempt_writes(&facts) {
        Ok(writes) => writes,
        Err(early) => {
            // No comparison is possible, but an operator recovering the item still
            // needs to see what the attempt's branch holds (#663).
            let mut branches: Vec<&str> = facts.iter().map(|f| f.branch).collect();
            branches.sort_unstable();
            branches.dedup();
            if let [branch] = branches[..] {
                if let Read::Pulls {
                    pulls,
                    total,
                    branch_sha,
                } = read_pulls(state, run, &snapshot, branch).await
                {
                    observed["branch"] = json!(branch);
                    observed["pushedSha"] = json!(facts
                        .iter()
                        .rev()
                        .find(|f| !f.pull)
                        .and_then(|f| f.confirmed.as_ref().map(|c| c.sha).or(f.sha)));
                    observed["remote"] = json!({
                        "pullRequests": total,
                        "pulls": pulls.iter().map(pull_json).collect::<Vec<_>>(),
                        "branchSha": branch_sha,
                    });
                }
            }
            return save(early.status, early.reason, observed).await;
        }
    };
    observed["branch"] = json!(writes.branch);
    observed["pushedSha"] = json!(writes.pushed_sha);
    let (pulls, total, branch_sha) = match read_pulls(state, run, &snapshot, writes.branch).await {
        Read::Pulls {
            pulls,
            total,
            branch_sha,
        } => (pulls, total, branch_sha),
        Read::Final(status, reason) => return save(status, reason, observed).await,
    };
    observed["remote"] = json!({
        "pullRequests": total,
        "pulls": pulls.iter().map(pull_json).collect::<Vec<_>>(),
        "branchSha": branch_sha,
    });
    let DeliveryVerdict {
        status,
        reason,
        pull,
    } = verify_delivery(
        &ExpectedDelivery {
            repository: &snapshot.repository,
            issue: snapshot.issue,
            base: base_branch,
            head_prefix,
            since: run.created_at,
        },
        &writes,
        &pulls,
        total as usize <= pulls.len() && pulls.len() <= PULL_LIMIT,
    );
    observed["pull"] = json!(pull);
    save(status, reason, observed).await
}

/// First verification of a finished run. Later reads belong to the retry loop or
/// an operator, so a reconciled outcome never re-reads GitHub on every tick.
pub async fn verify_finished_run(state: &AppState, run: &TeamRun) {
    let known = state
        .store
        .get_delivery_verification(run.org_id, run.id)
        .await;
    if !matches!(known, Ok(None)) {
        return;
    }
    if let Err(error) = verify_run(state, run).await {
        tracing::warn!(%error, run_id = %run.id, "delivery verification failed");
    }
}

/// Re-read GitHub for results that were unreadable. Bounded by the store's backoff.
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
            .claim_due_delivery_verifications(1, org_id)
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
        if let Err(error) = verify_run(state, &run).await {
            tracing::warn!(%error, %run_id, "delivery verification retry failed");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphql_endpoint_follows_the_rest_base() {
        for (base, expected) in [
            ("https://api.github.com", "https://api.github.com/graphql"),
            ("https://api.github.com/", "https://api.github.com/graphql"),
            (
                "https://ghe.example/api/v3",
                "https://ghe.example/api/graphql",
            ),
            (
                "https://ghe.example/api/v3/",
                "https://ghe.example/api/graphql",
            ),
        ] {
            assert_eq!(graphql_url(base), expected);
        }
    }

    #[test]
    fn unclear_answers_are_never_reported_as_missing() {
        let ok = reqwest::StatusCode::OK;
        let status = |code: u16, body: Value| match interpret(
            reqwest::StatusCode::from_u16(code).unwrap(),
            &body,
            "acme/app",
        ) {
            Read::Final(status, _) => Some(status),
            Read::Pulls { .. } => None,
        };
        use DeliveryVerification::*;
        for code in [401, 403, 429, 500, 502, 503] {
            assert_eq!(status(code, Value::Null), Some(Unreadable));
        }
        assert_eq!(status(404, Value::Null), Some(Unsupported));
        for body in [
            Value::Null,
            json!({"data":{"repository":null},"errors":[{"type":"NOT_FOUND"}]}),
            json!({"data":{"repository":null}}),
            json!({"errors":[{"type":"RATE_LIMITED"}]}),
            json!({"errors":[{"type":"FORBIDDEN"}]}),
            json!({"data":{"repository":{"nameWithOwner":"acme/app"}}}),
            json!({"data":{"repository":{"nameWithOwner":"acme/app","pullRequests":
                {"totalCount":1,"nodes":[{"number":1}]}}}}),
        ] {
            assert_eq!(status(200, body.clone()), Some(Unreadable), "{body}");
        }
        assert_eq!(
            status(
                200,
                json!({"errors":[{"extensions":{"code":"undefinedField"}}]})
            ),
            Some(Unsupported)
        );
        assert_eq!(
            status(
                200,
                json!({"data":{"repository":{"nameWithOwner":"acme/renamed",
                "pullRequests":{"totalCount":0,"nodes":[]}}}})
            ),
            Some(Ambiguous)
        );
        let empty = json!({"data":{"repository":{"nameWithOwner":"Acme/App",
            "pullRequests":{"totalCount":0,"nodes":[]}}}});
        assert!(matches!(
            interpret(ok, &empty, "acme/app"),
            Read::Pulls { total: 0, .. }
        ));
    }

    /// The answer GitHub gave for this query on 12 December 2026, for a merged
    /// pull request of this repository that closed its issue by keyword. Its
    /// `fullDatabaseId` is the `id` REST returns, which the broker records.
    #[test]
    fn a_recorded_github_answer_verifies() {
        let body: Value = serde_json::from_str(r#"{"data":{"repository":{"nameWithOwner":"opsifyhq/orbit","pullRequests":{"totalCount":1,"nodes":[{"number":642,"fullDatabaseId":"5790413900","state":"MERGED","createdAt":"2026-12-12T09:42:46Z","baseRefName":"main","headRefName":"codex/630-github-release-gate","headRefOid":"9bfb74e50f7f736125336a9c3d9472d9c940c930","baseRepository":{"nameWithOwner":"opsifyhq/orbit"},"headRepository":{"nameWithOwner":"opsifyhq/orbit"},"closingIssuesReferences":{"totalCount":1,"nodes":[{"number":630,"repository":{"nameWithOwner":"opsifyhq/orbit"}}]}}]}}}}"#).unwrap();
        let Read::Pulls { pulls, total, .. } =
            interpret(reqwest::StatusCode::OK, &body, "opsifyhq/orbit")
        else {
            panic!("unreadable")
        };
        assert_eq!((total, pulls.len(), pulls[0].id), (1, 1, 5_790_413_900));
        let sha = "9bfb74e50f7f736125336a9c3d9472d9c940c930";
        let branch = "codex/630-github-release-gate";
        let facts = [
            WriteFact {
                pull: false,
                branch,
                base: None,
                sha: Some(sha),
                confirmed: Some(ConfirmedWrite { sha, pull: None }),
            },
            WriteFact {
                pull: true,
                branch,
                base: Some("main"),
                sha: None,
                confirmed: Some(ConfirmedWrite {
                    sha,
                    pull: Some((642, 5_790_413_900)),
                }),
            },
        ];
        let writes = attempt_writes(&facts).unwrap();
        let mut expected = ExpectedDelivery {
            repository: "opsifyhq/orbit",
            issue: 630,
            base: "main",
            head_prefix: "codex/",
            since: "2026-12-12T09:00:00Z".parse().unwrap(),
        };
        assert_eq!(
            verify_delivery(&expected, &writes, &pulls, true).status,
            DeliveryVerification::Verified
        );
        expected.issue = 631;
        assert_eq!(
            verify_delivery(&expected, &writes, &pulls, true).status,
            DeliveryVerification::Mismatched
        );
    }
}
