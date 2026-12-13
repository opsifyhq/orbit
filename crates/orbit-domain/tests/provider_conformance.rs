//! The rules that must be the same on every code host (#704), each run over
//! `CodeHostKind::ALL` from one table.
//!
//! The scenario table against real Git, worker, broker, API and PostgreSQL is
//! `scripts/review/conformance.cjs`. This file holds the part that needs no process:
//! the one evaluator, the cap, identity, and what is asked of a worker.

use orbit_domain::completion::{
    cap, evaluate_goal, CheckReceipt, ConfirmedPull, Delivery, DeliveryEvidence, GoalRef,
};
use orbit_domain::guarantees::{
    adapter_guarantees, negotiate, required, worker_requirement, ContractVersion, GoalKind,
    Guarantee, MissingGuarantee, WorkerGuarantees,
};
use orbit_domain::work::{CodeHost, CodeHostKind, RepositoryRef, Sameness, WorkItemRef};
use orbit_domain::ExecutionStatus;
use uuid::Uuid;

const SHA: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "2222222222222222222222222222222222222222";

/// A change that is proven in every respect: reviewed, pushed, tested and linked.
fn proven() -> DeliveryEvidence<'static> {
    DeliveryEvidence {
        result_recorded: true,
        writes_accounted_for: true,
        write_observed: true,
        approved_head: Some("orbit/task"),
        approved_sha: Some(SHA),
        pushed_sha: Some(SHA),
        checks: vec![CheckReceipt {
            id: "unit",
            sha: SHA,
            passed: true,
        }],
        pull: Some(ConfirmedPull {
            repository: "acme/app",
            linked_issue: 12,
            base: "main",
            head: "orbit/task",
            sha: SHA,
        }),
        ..Default::default()
    }
}

/// Evidence by name, with the execution's end. `None` where the suite only asks that
/// both code hosts decide the same; a result where the rule is fixed.
fn cases() -> Vec<(
    &'static str,
    ExecutionStatus,
    DeliveryEvidence<'static>,
    Option<Delivery>,
)> {
    use ExecutionStatus::{Failed, Succeeded};
    vec![
        ("proven", Succeeded, proven(), Some(Delivery::Completed)),
        (
            "an exit without any record",
            Succeeded,
            DeliveryEvidence::default(),
            None,
        ),
        (
            "an answer and no change",
            Succeeded,
            DeliveryEvidence {
                result_recorded: true,
                writes_accounted_for: true,
                ..Default::default()
            },
            None,
        ),
        (
            "no change request",
            Succeeded,
            DeliveryEvidence {
                pull: None,
                pull_note: Some("the change request closes no issue"),
                ..proven()
            },
            None,
        ),
        (
            "the code host has not been read yet",
            Succeeded,
            DeliveryEvidence {
                pull: None,
                remote_unread: true,
                ..proven()
            },
            None,
        ),
        (
            "a failed check",
            Succeeded,
            DeliveryEvidence {
                checks: vec![CheckReceipt {
                    id: "unit",
                    sha: SHA,
                    passed: false,
                }],
                ..proven()
            },
            None,
        ),
        (
            "a check of another commit",
            Succeeded,
            DeliveryEvidence {
                checks: vec![CheckReceipt {
                    id: "unit",
                    sha: OTHER,
                    passed: true,
                }],
                ..proven()
            },
            None,
        ),
        (
            "a push of another commit than the reviewed one",
            Succeeded,
            DeliveryEvidence {
                pushed_sha: Some(OTHER),
                ..proven()
            },
            None,
        ),
        (
            "a write without a confirmed result",
            Succeeded,
            DeliveryEvidence {
                uncertain_write: true,
                writes_accounted_for: false,
                ..proven()
            },
            Some(Delivery::Uncertain),
        ),
        (
            "a required write the reviewer rejected",
            Failed,
            DeliveryEvidence {
                required_rejected: true,
                pull: None,
                pushed_sha: None,
                write_observed: false,
                ..proven()
            },
            Some(Delivery::Rejected),
        ),
        ("a failed run with every record", Failed, proven(), None),
    ]
}

fn goal(checks: &[String]) -> GoalRef<'_> {
    GoalRef::TestedChange {
        base_branch: "main",
        head_prefix: "orbit/",
        required_checks: checks,
    }
}

/// What the build's adapter for a code host leaves unguaranteed for a tested change,
/// with a worker that declares everything.
fn adapter_gap(host: CodeHostKind) -> Vec<MissingGuarantee> {
    let version = match host {
        CodeHostKind::Github => ContractVersion::V1,
        CodeHostKind::Gitlab => ContractVersion::V2,
    };
    let worker = WorkerGuarantees::of_this_build(CodeHostKind::ALL);
    negotiate(
        host,
        &required(version, GoalKind::TestedChange),
        &adapter_guarantees(host),
        Some(&worker),
    )
    .err()
    .map(|refusal| refusal.missing)
    .unwrap_or_default()
}

#[test]
fn the_same_evidence_is_decided_the_same_on_every_code_host() {
    let checks = vec!["unit".to_string()];
    for (name, status, facts, fixed) in cases() {
        let decided: Vec<(Delivery, Vec<String>)> = CodeHostKind::ALL
            .into_iter()
            .map(|host| {
                let assessment = evaluate_goal(host, goal(&checks), "acme/app", 12, status, &facts);
                (
                    assessment.delivery,
                    assessment
                        .requirements
                        .iter()
                        .map(|r| format!("{} {:?}", r.id, r.state))
                        .collect(),
                )
            })
            .collect();
        assert!(decided.windows(2).all(|pair| pair[0] == pair[1]), "{name}");
        if let Some(expected) = fixed {
            assert_eq!(decided[0].0, expected, "{name}");
        } else {
            // Only the proven change completes. An exit code never does.
            assert_ne!(decided[0].0, Delivery::Completed, "{name}");
        }
    }
    // A read-only task is the same: an exit without a recorded answer completes nothing.
    for host in CodeHostKind::ALL {
        let silent = evaluate_goal(
            host,
            GoalRef::ReadOnly,
            "acme/app",
            12,
            ExecutionStatus::Succeeded,
            &DeliveryEvidence::default(),
        );
        assert_ne!(silent.delivery, Delivery::Completed, "{host:?}");
    }
}

#[test]
fn a_code_host_whose_adapter_is_short_never_completes_and_one_that_is_not_is_untouched() {
    let checks = vec!["unit".to_string()];
    // What this build declares: GitHub's adapter covers a version 1 change, GitLab's
    // covers nothing. A stand-in pass does not change either; a live run does (#679).
    assert!(adapter_gap(CodeHostKind::Github).is_empty());
    let gitlab = adapter_gap(CodeHostKind::Gitlab);
    assert!(!gitlab.is_empty());
    assert!(gitlab
        .iter()
        .all(|missing| missing.guarantee != Guarantee::BrokerOnlyWrites));

    for (name, status, facts, _) in cases() {
        for host in CodeHostKind::ALL {
            let judged = evaluate_goal(host, goal(&checks), "acme/app", 12, status, &facts);
            let before = judged.delivery;
            let after = cap(judged, &adapter_gap(host));
            match host {
                CodeHostKind::Github => assert_eq!(after.delivery, before, "{name}"),
                CodeHostKind::Gitlab => {
                    assert_ne!(after.delivery, Delivery::Completed, "{name}");
                    // The cap lowers a result to `unverified` or leaves it alone. It
                    // never invents another one, and it always says what is missing.
                    assert!(
                        after.delivery == before || after.delivery == Delivery::Unverified,
                        "{name}: {before:?} became {:?}",
                        after.delivery
                    );
                    assert!(
                        after.requirements.iter().any(|r| r.id == "guarantees"),
                        "{name}"
                    );
                    if before == Delivery::Completed {
                        assert_eq!(after.delivery, Delivery::Unverified, "{name}");
                    }
                }
            }
        }
    }
}

#[test]
fn work_is_the_same_or_not_by_one_rule_for_every_code_host() {
    let tenant = Uuid::now_v7();
    for kind in CodeHostKind::ALL {
        let (here, there) = match kind {
            CodeHostKind::Github => (
                "https://github.one.example/api/v3",
                "https://github.two.example/api/v3",
            ),
            CodeHostKind::Gitlab => (
                "https://gitlab.one.example/api/v4",
                "https://gitlab.two.example/api/v4",
            ),
        };
        let here = CodeHost::from_api_base(kind, here).unwrap();
        let there = CodeHost::from_api_base(kind, there).unwrap();
        let repo = |host: &CodeHost, id: Option<u64>, path: &str| {
            RepositoryRef::new(host.clone(), id, path).unwrap()
        };
        let work = |tenant: Uuid, repository: RepositoryRef, issue: u64| {
            WorkItemRef::new(tenant, repository, issue).unwrap()
        };
        let base = work(tenant, repo(&here, Some(7), "acme/app"), 12);

        // The same path, id and number on another instance is other work.
        let twin = work(tenant, repo(&there, Some(7), "acme/app"), 12);
        assert_eq!(base.same(&twin), Sameness::Different, "{kind:?}");
        // Renamed or moved on the same instance: the id decides.
        let renamed = work(tenant, repo(&here, Some(7), "acme/handbook"), 12);
        assert_eq!(base.same(&renamed), Sameness::Same, "{kind:?}");
        // Deleted and created again under the same path: another id, other work.
        let recreated = work(tenant, repo(&here, Some(8), "acme/app"), 12);
        assert_eq!(base.same(&recreated), Sameness::Different, "{kind:?}");
        // Another issue, and another tenant reaching the same repository.
        let other_issue = work(tenant, repo(&here, Some(7), "acme/app"), 13);
        assert_eq!(base.same(&other_issue), Sameness::Different, "{kind:?}");
        let other_tenant = work(Uuid::now_v7(), repo(&here, Some(7), "acme/app"), 12);
        assert_eq!(base.same(&other_tenant), Sameness::Different, "{kind:?}");
        // Without a stable id on one side the platform cannot say, and says so.
        let unidentified = work(tenant, repo(&here, None, "acme/app"), 12);
        assert_eq!(base.same(&unidentified), Sameness::Unknown, "{kind:?}");

        // One owner per issue: the key follows the id across a rename, and differs
        // across instances, tenants and issues. Without an id there is no key.
        let key = base.ownership_key().unwrap();
        assert_eq!(renamed.ownership_key().unwrap(), key, "{kind:?}");
        for different in [&twin, &recreated, &other_issue, &other_tenant] {
            assert_ne!(different.ownership_key().unwrap(), key, "{kind:?}");
        }
        assert_eq!(unidentified.ownership_key(), None, "{kind:?}");
    }
}

#[test]
fn every_policy_on_every_code_host_asks_the_worker_for_broker_only_access() {
    let broker_only = |host: CodeHostKind| format!("{}:broker_only_writes", host.as_str());
    for host in CodeHostKind::ALL {
        for version in [ContractVersion::V1, ContractVersion::V2] {
            for goal in [GoalKind::ReadOnly, GoalKind::TestedChange] {
                let asked = worker_requirement(host, version, goal);
                assert!(asked.contains(&broker_only(host)), "{host:?} {goal:?}");
                // A worker that declares nothing covers no policy.
                let nothing = WorkerGuarantees::entries(None);
                assert!(
                    asked.iter().any(|entry| !nothing.contains(entry)),
                    "{host:?} {goal:?}"
                );
                // One of this build covers every policy of the code hosts it declares for.
                let build = WorkerGuarantees::of_this_build(CodeHostKind::ALL);
                let declared = WorkerGuarantees::entries(Some(&build));
                assert!(
                    asked.iter().all(|entry| declared.contains(entry)),
                    "{host:?} {goal:?}"
                );
            }
        }
    }
}
