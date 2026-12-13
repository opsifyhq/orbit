//! Compare one attempt's write receipts with the remote state. Pure rules for ADR
//! 0019 and 0020: inputs are control-plane records and the code host's own answers,
//! never agent output. Nothing here performs I/O or decides labels and retries (#658).
//!
//! The rules are the same for GitHub pull requests and GitLab merge requests (#698).
//! The code host only chooses the words of a reason. What a repository is named by
//! (`owner/name`, or a numeric project id written as text) is the adapter's choice;
//! this module compares the names it is given.
use crate::work::CodeHostKind;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Result of comparing one attempt's receipts with what GitHub shows now.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryVerification {
    /// Exactly one pull request by this attempt matches the frozen task.
    Verified,
    /// This attempt created no pull request that GitHub still shows.
    Missing,
    /// More than one candidate, or receipts that cannot name a single one.
    Ambiguous,
    /// The pull request exists but never matched the frozen task.
    Mismatched,
    /// The pull request matched when created and changed afterwards.
    Stale,
    /// GitHub could not be read. Retry the read later, never the write.
    Unreadable,
    /// Nothing can be verified: legacy receipts, a corrupt snapshot or a host
    /// that does not report closing references.
    Unsupported,
}

impl DeliveryVerification {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Missing => "missing",
            Self::Ambiguous => "ambiguous",
            Self::Mismatched => "mismatched",
            Self::Stale => "stale",
            Self::Unreadable => "unreadable",
            Self::Unsupported => "unsupported",
        }
    }
}

/// One recorded write of the attempt, oldest first.
#[derive(Debug, Clone)]
pub struct WriteFact<'a> {
    /// `pulls.create` when true, `repo.push` otherwise.
    pub pull: bool,
    pub branch: &'a str,
    pub base: Option<&'a str>,
    /// Commit named before the write: the pushed commit or the reviewed PR head.
    pub sha: Option<&'a str>,
    pub confirmed: Option<ConfirmedWrite<'a>>,
}

#[derive(Debug, Clone)]
pub struct ConfirmedWrite<'a> {
    pub sha: &'a str,
    /// Number and database id GitHub returned for a pull request.
    pub pull: Option<(u64, u64)>,
}

/// What the receipts say this attempt delivered, before any remote read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptWrites<'a> {
    pub branch: &'a str,
    pub base: &'a str,
    /// The last push of this branch. Unconfirmed pushes still name their commit.
    pub pushed_sha: Option<&'a str>,
    /// `(number, id, head at creation)` per confirmed pull request.
    pub confirmed: Vec<(u64, u64, &'a str)>,
    /// Head named by each `pulls.create` that GitHub never acknowledged.
    pub unconfirmed: Vec<Option<&'a str>>,
}

/// The frozen task: repository and issue from the snapshot, branches from its policy.
#[derive(Debug, Clone)]
pub struct ExpectedDelivery<'a> {
    pub repository: &'a str,
    pub issue: u64,
    pub base: &'a str,
    pub head_prefix: &'a str,
    /// Start of the attempt. Older pull requests are existing history.
    pub since: DateTime<Utc>,
}

/// A pull request as GitHub reports it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePull {
    pub number: u64,
    pub id: u64,
    pub open: bool,
    pub merged: bool,
    pub created_at: DateTime<Utc>,
    pub base_repository: String,
    pub base: String,
    /// `None` when the head repository was deleted.
    pub head_repository: Option<String>,
    pub head: String,
    pub sha: String,
    /// Issues GitHub itself lists as closed by this pull request.
    pub closes: Vec<(String, u64)>,
    pub closes_complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryVerdict {
    pub status: DeliveryVerification,
    pub reason: String,
    /// The pull request the verdict is about, when one could be named.
    pub pull: Option<u64>,
}

/// The words of one code host: its name, its change request and the mark it puts
/// before a change request's number.
fn words(host: CodeHostKind) -> (&'static str, &'static str, &'static str) {
    match host {
        CodeHostKind::Github => ("GitHub", "pull request", "#"),
        CodeHostKind::Gitlab => ("GitLab", "merge request", "!"),
    }
}

fn verdict(status: DeliveryVerification, reason: impl Into<String>) -> DeliveryVerdict {
    DeliveryVerdict {
        status,
        reason: reason.into(),
        pull: None,
    }
}

/// Reduce the receipts to one head branch. An `Err` is final and needs no read.
pub fn attempt_writes<'a>(facts: &[WriteFact<'a>]) -> Result<AttemptWrites<'a>, DeliveryVerdict> {
    attempt_writes_on(CodeHostKind::Github, facts)
}

/// [`attempt_writes`] in the words of `host`.
pub fn attempt_writes_on<'a>(
    host: CodeHostKind,
    facts: &[WriteFact<'a>],
) -> Result<AttemptWrites<'a>, DeliveryVerdict> {
    use DeliveryVerification::*;
    let (_, change, _) = words(host);
    let pulls: Vec<_> = facts.iter().filter(|f| f.pull).collect();
    let Some(first) = pulls.first() else {
        return Err(verdict(
            Missing,
            format!("This attempt recorded no {change} creation."),
        ));
    };
    let Some(base) = first.base else {
        return Err(verdict(Unsupported, "A receipt names no base branch."));
    };
    if pulls
        .iter()
        .any(|f| f.branch != first.branch || f.base != Some(base))
    {
        return Err(verdict(
            Ambiguous,
            format!("This attempt requested {change}s for more than one branch pair."),
        ));
    }
    let push = facts
        .iter()
        .rev()
        .find(|f| !f.pull && f.branch == first.branch);
    let mut writes = AttemptWrites {
        branch: first.branch,
        base,
        pushed_sha: push.and_then(|f| f.confirmed.as_ref().map(|c| c.sha).or(f.sha)),
        confirmed: vec![],
        unconfirmed: vec![],
    };
    for fact in pulls {
        match &fact.confirmed {
            Some(ConfirmedWrite {
                sha,
                pull: Some((number, id)),
            }) => {
                if !writes.confirmed.iter().any(|(n, _, _)| n == number) {
                    writes.confirmed.push((*number, *id, sha));
                }
            }
            Some(_) => {
                return Err(verdict(
                    Unsupported,
                    format!("A receipt names no {change}."),
                ))
            }
            None => writes.unconfirmed.push(fact.sha),
        }
    }
    Ok(writes)
}

/// `remote` holds every pull request GitHub lists for the head branch, open and
/// closed. `complete` is false when GitHub reported more than were read.
pub fn verify_delivery(
    expected: &ExpectedDelivery<'_>,
    writes: &AttemptWrites<'_>,
    remote: &[RemotePull],
    complete: bool,
) -> DeliveryVerdict {
    verify_delivery_on(CodeHostKind::Github, expected, writes, remote, complete)
}

/// [`verify_delivery`] in the words of `host`. Every rule is the same.
pub fn verify_delivery_on(
    host: CodeHostKind,
    expected: &ExpectedDelivery<'_>,
    writes: &AttemptWrites<'_>,
    remote: &[RemotePull],
    complete: bool,
) -> DeliveryVerdict {
    use DeliveryVerification::*;
    let (host, change, mark) = words(host);
    if !complete {
        return verdict(
            Ambiguous,
            format!(
                "{host} lists more {change}s for {} than can be compared.",
                writes.branch
            ),
        );
    }
    let same = |name: &str| name.eq_ignore_ascii_case(expected.repository);
    // A fork's branch of the same name is an unrelated pull request.
    let candidates: Vec<&RemotePull> = remote
        .iter()
        .filter(|p| {
            p.head == writes.branch
                && same(&p.base_repository)
                && p.head_repository.as_deref().is_some_and(same)
        })
        .collect();
    let target = match writes.confirmed.as_slice() {
        [(number, id, _)] => {
            match candidates
                .iter()
                .find(|p| p.number == *number && p.id == *id)
            {
                Some(pull) => *pull,
                None => {
                    return DeliveryVerdict {
                        pull: Some(*number),
                        ..verdict(
                            Missing,
                            format!(
                                "{host} no longer lists {change} {mark}{number} for {}.",
                                writes.branch
                            ),
                        )
                    }
                }
            }
        }
        [] => {
            // The response was lost. Only a pull request that matches the
            // recorded intent and postdates the attempt can be its result.
            let matching: Vec<_> = candidates
                .iter()
                .filter(|p| {
                    p.created_at >= expected.since
                        && p.base == writes.base
                        && writes
                            .unconfirmed
                            .iter()
                            .any(|sha| sha.or(writes.pushed_sha).is_none_or(|sha| sha == p.sha))
                })
                .collect();
            match matching.as_slice() {
                [pull] => **pull,
                [] => {
                    return verdict(
                        Missing,
                        format!("The unconfirmed request left no matching {change}."),
                    )
                }
                many => {
                    return verdict(
                        Ambiguous,
                        format!("{} {change}s match the unconfirmed request.", many.len()),
                    )
                }
            }
        }
        many => {
            return verdict(
                Ambiguous,
                format!("This attempt created {} {change}s.", many.len()),
            )
        }
    };
    let about = |status, reason: String| DeliveryVerdict {
        status,
        reason,
        pull: Some(target.number),
    };
    let duplicates = candidates
        .iter()
        .filter(|p| p.number != target.number && p.created_at >= expected.since)
        .count();
    if duplicates > 0 {
        return about(
            Ambiguous,
            format!(
                "{} {change}s for {} were created since this attempt started.",
                duplicates + 1,
                writes.branch
            ),
        );
    }
    if !target.head.starts_with(expected.head_prefix) {
        return about(
            Mismatched,
            format!("Head {} is outside {}.", target.head, expected.head_prefix),
        );
    }
    if writes.base != expected.base {
        return about(
            Mismatched,
            format!(
                "Created against {}, the task requires {}.",
                writes.base, expected.base
            ),
        );
    }
    if target.base != expected.base {
        return about(
            Stale,
            format!("Base changed to {} after creation.", target.base),
        );
    }
    let Some(pushed) = writes.pushed_sha else {
        return about(
            Mismatched,
            format!("This attempt recorded no push of {}.", writes.branch),
        );
    };
    if let [(_, _, created)] = writes.confirmed.as_slice() {
        if *created != pushed {
            return about(
                Mismatched,
                format!("Created at {created}, this attempt pushed {pushed}."),
            );
        }
    }
    if target.sha != pushed {
        return about(
            Stale,
            format!("Head is now {}, this attempt pushed {pushed}.", target.sha),
        );
    }
    if !target.open && !target.merged {
        return about(Stale, "Closed without a merge.".into());
    }
    if !target
        .closes
        .iter()
        .any(|(repository, issue)| same(repository) && *issue == expected.issue)
    {
        return about(
            if target.closes_complete {
                Mismatched
            } else {
                Ambiguous
            },
            format!(
                "{host} does not list issue #{} as closed by this {change}.",
                expected.issue
            ),
        );
    }
    about(
        Verified,
        if writes.confirmed.is_empty() {
            format!("Matches the recorded intent. {host}'s response was never received.")
        } else {
            "Matches the receipt, the pushed commit and the source issue.".into()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeliveryVerification::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "89abcdef0123456789abcdef0123456789abcdef";

    /// #698: the same rules decide a GitLab merge request. Only the words differ, and
    /// a repository may be named by its numeric id.
    #[test]
    fn a_merge_request_is_verified_by_the_same_rules_in_its_own_words() {
        let expected = ExpectedDelivery {
            repository: "4711",
            ..expected()
        };
        let facts = [push(true), create(Some(7))];
        let writes = attempt_writes_on(CodeHostKind::Gitlab, &facts).unwrap();
        let mut merge = remote(7);
        merge.base_repository = "4711".into();
        merge.head_repository = Some("4711".into());
        merge.closes = vec![("4711".into(), 12)];
        let verify = |remote: &[RemotePull], complete| {
            verify_delivery_on(CodeHostKind::Gitlab, &expected, &writes, remote, complete)
        };
        assert_eq!(verify(std::slice::from_ref(&merge), true).status, Verified);
        // The same number in another project is not this merge request.
        let mut elsewhere = merge.clone();
        elsewhere.base_repository = "4712".into();
        elsewhere.head_repository = Some("4712".into());
        let gone = verify(&[elsewhere], true);
        assert_eq!(gone.status, Missing);
        assert_eq!(
            gone.reason,
            "GitLab no longer lists merge request !7 for orbit/issue-12."
        );
        // From a fork: the source project is another one.
        let mut fork = merge.clone();
        fork.head_repository = Some("9000".into());
        assert_eq!(verify(&[fork], true).status, Missing);
        // The issue of another project with the same number is not the link.
        let mut other_issue = merge.clone();
        other_issue.closes = vec![("4712".into(), 12)];
        let unlinked = verify(&[other_issue], true);
        assert_eq!(unlinked.status, Mismatched);
        assert_eq!(
            unlinked.reason,
            "GitLab does not list issue #12 as closed by this merge request."
        );
        assert_eq!(
            verify(&[merge], false).reason,
            "GitLab lists more merge requests for orbit/issue-12 than can be compared."
        );
        assert_eq!(
            attempt_writes_on(CodeHostKind::Gitlab, &[push(true)])
                .unwrap_err()
                .reason,
            "This attempt recorded no merge request creation."
        );
        // GitHub's words are what they were.
        assert_eq!(
            attempt_writes(&[push(true)]).unwrap_err().reason,
            "This attempt recorded no pull request creation."
        );
    }

    fn at(minute: u32) -> DateTime<Utc> {
        format!("2026-12-12T10:{minute:02}:00Z").parse().unwrap()
    }

    fn expected() -> ExpectedDelivery<'static> {
        ExpectedDelivery {
            repository: "acme/app",
            issue: 12,
            base: "main",
            head_prefix: "orbit/",
            since: at(10),
        }
    }

    fn push(confirmed: bool) -> WriteFact<'static> {
        WriteFact {
            pull: false,
            branch: "orbit/issue-12",
            base: None,
            sha: Some(SHA),
            confirmed: confirmed.then_some(ConfirmedWrite {
                sha: SHA,
                pull: None,
            }),
        }
    }

    fn create(number: Option<u64>) -> WriteFact<'static> {
        WriteFact {
            pull: true,
            branch: "orbit/issue-12",
            base: Some("main"),
            sha: None,
            confirmed: number.map(|n| ConfirmedWrite {
                sha: SHA,
                pull: Some((n, n + 1000)),
            }),
        }
    }

    fn remote(number: u64) -> RemotePull {
        RemotePull {
            number,
            id: number + 1000,
            open: true,
            merged: false,
            created_at: at(20),
            base_repository: "acme/app".into(),
            base: "main".into(),
            head_repository: Some("Acme/App".into()),
            head: "orbit/issue-12".into(),
            sha: SHA.into(),
            closes: vec![("acme/app".into(), 12)],
            closes_complete: true,
        }
    }

    fn check(facts: &[WriteFact<'_>], pulls: &[RemotePull]) -> (DeliveryVerification, Option<u64>) {
        let result = match attempt_writes(facts) {
            Ok(writes) => verify_delivery(&expected(), &writes, pulls, true),
            Err(early) => early,
        };
        assert!(!result.reason.is_empty());
        (result.status, result.pull)
    }

    #[test]
    fn receipts_alone_decide_when_nothing_can_be_read() {
        assert_eq!(check(&[], &[remote(7)]), (Missing, None));
        assert_eq!(check(&[push(true)], &[remote(7)]), (Missing, None));
        let mut second = create(Some(8));
        second.branch = "orbit/issue-13";
        assert_eq!(
            check(&[push(true), create(Some(7)), second], &[remote(7)]),
            (Ambiguous, None)
        );
        let mut nameless = create(Some(7));
        nameless.confirmed.as_mut().unwrap().pull = None;
        assert_eq!(check(&[nameless], &[]), (Unsupported, None));
    }

    #[test]
    fn verification_table() {
        let done = [push(true), create(Some(7))];
        assert_eq!(check(&done, &[remote(7)]), (Verified, Some(7)));

        // Unrelated: another branch, a fork, or history from before the attempt.
        let mut branch = remote(3);
        branch.head = "orbit/issue-99".into();
        let mut fork = remote(4);
        fork.head_repository = Some("mallory/app".into());
        let mut gone = remote(5);
        gone.head_repository = None;
        let mut old = remote(6);
        old.created_at = at(1);
        old.open = false;
        assert_eq!(
            check(&done, &[branch, fork.clone(), gone, old, remote(7)]),
            (Verified, Some(7))
        );
        assert_eq!(check(&done, &[fork]), (Missing, Some(7)));
        assert_eq!(check(&done, &[]), (Missing, Some(7)));

        type Edit = fn(&mut RemotePull);
        let cases: [(Edit, DeliveryVerification); 9] = [
            (|p| p.base = "release".into(), Stale),
            (|p| p.sha = OTHER.into(), Stale),
            (|p| p.open = false, Stale),
            (
                |p| {
                    p.open = false;
                    p.merged = true
                },
                Verified,
            ),
            (|p| p.closes.clear(), Mismatched),
            (|p| p.closes = vec![("acme/app".into(), 13)], Mismatched),
            (|p| p.closes = vec![("other/app".into(), 12)], Mismatched),
            (
                |p| {
                    p.closes.clear();
                    p.closes_complete = false
                },
                Ambiguous,
            ),
            (|p| p.id = 1, Missing),
        ];
        for (change, status) in cases {
            let mut pull = remote(7);
            change(&mut pull);
            assert_eq!(check(&done, &[pull.clone()]), (status, Some(7)), "{pull:?}");
        }

        // Duplicate: a second pull request for the branch since the attempt began.
        let mut duplicate = remote(8);
        duplicate.base = "release".into();
        assert_eq!(check(&done, &[remote(7), duplicate]), (Ambiguous, Some(7)));
        assert_eq!(
            check(
                &[push(true), create(Some(7)), create(Some(8))],
                &[remote(7), remote(8)]
            ),
            (Ambiguous, None)
        );
        let writes = attempt_writes(&done).unwrap();
        assert_eq!(
            verify_delivery(&expected(), &writes, &[remote(7)], false).status,
            Ambiguous
        );
    }

    #[test]
    fn a_pull_request_must_match_the_task_and_the_push() {
        let mut wrong_base = create(Some(7));
        wrong_base.base = Some("release");
        let mut target = remote(7);
        target.base = "release".into();
        assert_eq!(
            check(&[push(true), wrong_base], &[target]),
            (Mismatched, Some(7))
        );

        assert_eq!(
            check(&[create(Some(7))], &[remote(7)]),
            (Mismatched, Some(7))
        );
        let mut other_branch = push(true);
        other_branch.branch = "orbit/issue-13";
        assert_eq!(
            check(&[other_branch, create(Some(7))], &[remote(7)]),
            (Mismatched, Some(7))
        );

        let mut created_elsewhere = create(Some(7));
        created_elsewhere.confirmed.as_mut().unwrap().sha = OTHER;
        assert_eq!(
            check(&[push(true), created_elsewhere], &[remote(7)]),
            (Mismatched, Some(7))
        );

        let mut prefix = expected();
        prefix.head_prefix = "bots/";
        let writes = attempt_writes(&[push(true), create(Some(7))]).unwrap();
        assert_eq!(
            verify_delivery(&prefix, &writes, &[remote(7)], true).status,
            Mismatched
        );

        // The last push of the branch is the one a pull request must show.
        let mut earlier = push(true);
        earlier.sha = Some(OTHER);
        earlier.confirmed.as_mut().unwrap().sha = OTHER;
        assert_eq!(
            check(&[earlier, push(true), create(Some(7))], &[remote(7)]),
            (Verified, Some(7))
        );
    }

    #[test]
    fn a_lost_response_is_recovered_only_from_one_matching_pull_request() {
        let lost = [push(true), create(None)];
        assert_eq!(check(&lost, &[remote(7)]), (Verified, Some(7)));
        assert_eq!(check(&lost, &[]), (Missing, None));
        assert_eq!(check(&lost, &[remote(7), remote(8)]), (Ambiguous, None));

        let mut before = remote(7);
        before.created_at = at(1);
        assert_eq!(check(&lost, &[before]), (Missing, None));
        let mut moved = remote(7);
        moved.sha = OTHER.into();
        assert_eq!(check(&lost, &[moved]), (Missing, None));
        let mut base = remote(7);
        base.base = "release".into();
        assert_eq!(check(&lost, &[base]), (Missing, None));

        // An unconfirmed push still names the commit it sent.
        assert_eq!(
            check(&[push(false), create(Some(7))], &[remote(7)]),
            (Verified, Some(7))
        );
        // A later confirmed creation makes the earlier lost one a duplicate risk.
        assert_eq!(
            check(
                &[push(true), create(None), create(Some(8))],
                &[remote(7), remote(8)]
            ),
            (Ambiguous, Some(8))
        );
    }
}
