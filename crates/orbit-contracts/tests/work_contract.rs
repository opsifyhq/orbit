//! Executable contract for ADR 0023: work, goals, actions and evidence that do not
//! have to be a change in a repository. Every example and every refusal is a file
//! under `tests/fixtures/`, so what is accepted is what is checked in, not what the
//! types happen to produce.
use orbit_contracts::binding::{
    contract_version, evidence_basis, DeliveryBinding, RunContract, V1Binding,
};
use orbit_contracts::completion::GithubCompletionSnapshot;
use orbit_contracts::work_contract::{
    admit, Actor, ClusterResourceRef, Evaluator, EvidenceParty, GoalSpec, Refusal, SourceRef,
    SubjectRef, Support, WorkContract, NOT_RUN, RUN_INPUT_KEY,
};
use orbit_domain::guarantees::{ContractVersion, EvidenceBasis};
use orbit_domain::work::{IdentityStrength, Sameness, WorkItemRef};
use orbit_domain::CapabilityEffect;
use serde_json::{json, Value};
use uuid::Uuid;

const EXAMPLES: [&str; 8] = [
    "scheduled-report",
    "delivered-report",
    "asked-report",
    "trigger-report",
    "health-investigation",
    "approved-recovery",
    "code-read-only",
    "code-tested-change",
];

fn file(path: &str) -> Value {
    let path = format!("{}/tests/fixtures/{path}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("{path}")))
        .unwrap()
}

fn example(name: &str) -> Value {
    file(&format!("work-v1/{name}.json"))
}

fn accepted(name: &str) -> WorkContract {
    admit(&example(name), &Support::of_contract_v1()).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn refused(name: &str) -> Refusal {
    let value = file(&format!("work-v1/rejected/{name}.json"));
    admit(&value, &Support::of_contract_v1()).expect_err(name)
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

#[test]
fn every_example_is_accepted_and_written_back_as_it_was_read() {
    for name in EXAMPLES {
        let stored = example(name);
        let contract = accepted(name);
        assert_eq!(serde_json::to_value(&contract).unwrap(), stored, "{name}");
        // And once more through text, as a database column would hold it.
        let text = serde_json::to_string(&contract).unwrap();
        assert_eq!(
            serde_json::from_str::<WorkContract>(&text).unwrap(),
            contract
        );
    }
}

#[test]
fn generic_work_needs_no_repository_issue_text_convention_or_harness() {
    for name in [
        "scheduled-report",
        "health-investigation",
        "approved-recovery",
    ] {
        let text = serde_json::to_string(&example(name)).unwrap();
        for word in [
            "repository",
            "issue",
            "harness",
            "branch",
            "externalKey",
            "closes",
        ] {
            assert!(!text.contains(word), "{name} mentions {word}");
        }
        assert!(accepted(name).code().is_none());
    }
    // A report is about nothing outside ORBIT, and still has work and attempt identity.
    let report = accepted("scheduled-report");
    assert_eq!(report.subject, SubjectRef::None {});
    assert_eq!(report.subject.strength(), None);
    assert!(matches!(report.source, SourceRef::Cadence { .. }));
    // The same report from a schedule trigger is the same kind of work.
    assert!(matches!(
        accepted("trigger-report").source,
        SourceRef::Schedule { .. }
    ));
    // Work from a responsibility's cadence is held to that responsibility, not to
    // another one.
    assert_eq!(
        refused("cadence-of-another-responsibility"),
        Refusal::Invalid("work from a responsibility's cadence is held to that responsibility")
    );
    // No field anywhere names a harness: the type refuses one.
    assert!(matches!(refused("harness-field"), Refusal::Malformed(_)));
    assert!(matches!(
        refused("repository-on-a-report"),
        Refusal::Malformed(_)
    ));
}

#[test]
fn the_four_kinds_of_work_say_what_they_may_do_and_what_proves_them() {
    let report = accepted("scheduled-report");
    assert!(report.actions.is_empty());
    assert!(matches!(
        report.goal,
        GoalSpec::Report {
            window_hours: 168,
            ..
        }
    ));

    let look = accepted("health-investigation");
    assert!(look
        .actions
        .iter()
        .all(|a| a.effect == CapabilityEffect::Read));
    assert!(look
        .evidence
        .iter()
        .any(|e| e.evaluator == Evaluator::ResourceRead));

    // A recovery is one approved action. Its own receipt does not complete it: the
    // approval, the receipt and a read of the subject afterwards are all required.
    let recovery = accepted("approved-recovery");
    let changing: Vec<_> = recovery
        .actions
        .iter()
        .filter(|a| a.effect != CapabilityEffect::Read)
        .collect();
    assert_eq!(changing.len(), 1);
    assert!(changing[0].approval_required);
    assert_eq!(changing[0].capability, "kubernetes.deployments.restart");
    let evaluators: Vec<_> = recovery.evidence.iter().map(|e| e.evaluator).collect();
    assert_eq!(
        evaluators,
        [
            Evaluator::ApprovalRecorded,
            Evaluator::EffectReceipt,
            Evaluator::ResourceRead
        ]
    );
    assert!(matches!(
        refused("recovery-without-read-back"),
        Refusal::Invalid(_)
    ));
    assert!(matches!(
        refused("recovery-without-approval"),
        Refusal::Invalid(_)
    ));
    assert!(matches!(
        refused("recovery-action-not-permitted"),
        Refusal::Invalid(_)
    ));

    assert!(matches!(
        refused("investigation-that-writes"),
        Refusal::Invalid(_)
    ));
    assert!(matches!(refused("report-that-writes"), Refusal::Invalid(_)));
    assert!(matches!(
        refused("report-out-of-bounds"),
        Refusal::Invalid(_)
    ));
    assert!(matches!(refused("oversized"), Refusal::Invalid(_)));

    // Code goals keep their one evaluator and their issue.
    assert!(matches!(
        refused("code-goal-with-other-evidence"),
        Refusal::Invalid(_)
    ));
    assert!(matches!(
        refused("code-goal-without-an-issue"),
        Refusal::Invalid(_)
    ));
}

#[test]
fn evaluators_are_the_platforms_and_none_reads_the_agent() {
    assert_eq!(Evaluator::ALL.len(), 6);
    for evaluator in Evaluator::ALL {
        // The name carries its version, and reads back as itself.
        assert!(evaluator.as_str().ends_with(".v1"));
        assert_eq!(
            serde_json::from_value::<Evaluator>(json!(evaluator.as_str())).unwrap(),
            evaluator
        );
        assert!(matches!(
            evaluator.produced_by(),
            EvidenceParty::ControlPlane | EvidenceParty::Broker
        ));
    }
    // Only a look at the outside system counts as reading back; the broker's own
    // record of a write does not.
    assert!(Evaluator::ResourceRead.reads_back() && Evaluator::CodeDelivery.reads_back());
    assert!(!Evaluator::EffectReceipt.reads_back());

    // A name that is not on the list is unsupported, whatever comes with it. A
    // command beside a known evaluator is not a field of the contract.
    assert_eq!(
        refused("unsupported-evaluator"),
        Refusal::Unsupported {
            what: "evaluator",
            value: "llm_judge.v1".into()
        }
    );
    assert_eq!(
        refused("executable-evaluator"),
        Refusal::Unsupported {
            what: "evaluator",
            value: "script.v1".into()
        }
    );
    assert!(matches!(
        refused("evaluator-with-a-command"),
        Refusal::Malformed(_)
    ));
}

#[test]
fn unknown_versions_and_kinds_are_unsupported_and_broken_contracts_are_malformed() {
    assert_eq!(
        refused("unknown-version"),
        Refusal::UnsupportedVersion("2".into())
    );
    assert_eq!(
        refused("unknown-goal"),
        Refusal::Unsupported {
            what: "goal",
            value: "database_migration".into()
        }
    );
    assert_eq!(
        refused("unknown-subject"),
        Refusal::Unsupported {
            what: "subject",
            value: "mailbox".into()
        }
    );
    assert!(matches!(refused("missing-attempt"), Refusal::Malformed(_)));
    for broken in [
        json!(null),
        json!([]),
        json!("contract"),
        json!({}),
        json!({"version": "1"}),
    ] {
        assert!(
            matches!(
                admit(&broken, &Support::of_contract_v1()),
                Err(Refusal::Malformed(_))
            ),
            "{broken}"
        );
    }
    // A version is checked before anything else is looked at.
    assert_eq!(
        admit(
            &json!({"version": 9, "goal": 7}),
            &Support::of_contract_v1()
        ),
        Err(Refusal::UnsupportedVersion("9".into()))
    );
}

#[test]
fn a_build_accepts_only_what_it_declares_and_this_one_runs_a_delivered_report() {
    // This build runs one thing: a report whose evidence is a delivered output or its
    // stored artifact (#740), on a responsibility's cadence or asked for once (#739). Every other example is
    // refused by the name of the first thing the build does not know.
    let this_build = Support::of_this_build();
    for name in EXAMPLES {
        let admitted = admit(&example(name), &this_build);
        if ["delivered-report", "asked-report", "scheduled-report"].contains(&name) {
            assert!(admitted.is_ok(), "{name}: {admitted:?}");
        } else {
            assert!(
                matches!(admitted, Err(Refusal::Unsupported { .. })),
                "{name}: {admitted:?}"
            );
        }
    }
    // An evaluator with no code is refused by its name.
    let mut read = example("scheduled-report");
    read["evidence"][0]["evaluator"] = json!("resource_read.v1");
    assert_eq!(
        admit(&read, &this_build),
        Err(Refusal::Unsupported {
            what: "evaluator",
            value: "resource_read.v1".into()
        })
    );
    // The same report asked for by a schedule trigger is not run either.
    assert_eq!(
        admit(&example("trigger-report"), &this_build),
        Err(Refusal::Unsupported {
            what: "source",
            value: "schedule".into()
        })
    );
    // A build that runs reports and nothing else refuses the rest by name.
    let mut reports = Support::of_contract_v1();
    reports.goals.retain(|goal| *goal == "report");
    assert!(admit(&example("scheduled-report"), &reports).is_ok());
    assert_eq!(
        admit(&example("approved-recovery"), &reports),
        Err(Refusal::Unsupported {
            what: "goal",
            value: "approved_recovery".into()
        })
    );
    let mut blind = Support::of_contract_v1();
    blind.evaluators.remove(&Evaluator::ResourceRead);
    assert_eq!(
        admit(&example("health-investigation"), &blind),
        Err(Refusal::Unsupported {
            what: "evaluator",
            value: "resource_read.v1".into()
        })
    );
}

#[test]
fn a_reference_to_another_organization_is_refused() {
    assert_eq!(
        refused("cross-tenant-subject"),
        Refusal::CrossTenant("the subject")
    );
    assert_eq!(
        refused("cross-tenant-code-item"),
        Refusal::CrossTenant("the subject")
    );
    assert_eq!(
        refused("cross-tenant-authority"),
        Refusal::CrossTenant("the authority")
    );
}

#[test]
fn tenant_authority_resource_and_attempt_are_separate() {
    let base = accepted("approved-recovery");
    let digests = |c: &WorkContract| {
        (
            c.resource_digest(),
            c.work_digest(),
            c.authority_digest(),
            c.attempt_digest(),
        )
    };
    let (resource, work, authority, attempt) = digests(&base);

    // Another attempt at the same work.
    let mut again = base.clone();
    again.attempt = id(0x99);
    let d = digests(&again);
    assert_eq!((&d.0, &d.1, &d.2), (&resource, &work, &authority));
    assert_ne!(d.3, attempt);

    // Another credential, another owner, another agent: the same work.
    let mut other_hands = base.clone();
    other_hands.authority.connections = vec![id(0x77)];
    other_hands.authority.owner = id(0x78);
    other_hands.authority.actor = Actor::Team { id: id(0x79) };
    let d = digests(&other_hands);
    assert_eq!((&d.0, &d.1), (&resource, &work));
    assert_ne!(d.2, authority);

    // Another way it started: the same work and the same authority.
    let mut scheduled = base.clone();
    scheduled.source = SourceRef::Schedule {
        trigger: id(0x51),
        occurrence: "2026-12-14T06:00:00Z".into(),
    };
    let d = digests(&scheduled);
    assert_eq!((&d.0, &d.1, &d.2), (&resource, &work, &authority));

    // Another goal on the same resource is other work on the same resource.
    let look = accepted("health-investigation");
    assert_eq!(look.resource_digest(), resource);
    assert_ne!(look.work_digest(), work);

    // How the subject is addressed is not what it is: the cluster reached at another
    // address, with the same UIDs, is the same resource.
    let cluster = |contract: &mut WorkContract, change: &dyn Fn(&mut ClusterResourceRef)| {
        let SubjectRef::ClusterResource { resource } = &mut contract.subject else {
            panic!("a cluster resource");
        };
        change(resource);
    };
    let mut moved = base.clone();
    cluster(&mut moved, &|r| {
        r.cluster.server = "https://10.0.0.6:16443".into()
    });
    assert_eq!(moved.resource_digest(), resource);
    // Without UIDs the place is all there is, so another place is another resource.
    cluster(&mut moved, &|r| r.uid = None);
    let by_place = moved.resource_digest();
    assert_ne!(by_place, resource);
    cluster(&mut moved, &|r| r.name = "payments".into());
    assert_ne!(moved.resource_digest(), by_place);

    // A renamed project with the same id is the same resource and the same work. A
    // version 1 item, named by path only, is another one under another path.
    let code = accepted("code-tested-change");
    let item = |contract: &mut WorkContract, change: &dyn Fn(&mut WorkItemRef)| {
        let SubjectRef::CodeHostItem { item } = &mut contract.subject else {
            panic!("a code host item");
        };
        change(item);
    };
    let mut renamed = code.clone();
    item(&mut renamed, &|i| {
        i.repository.path = "acme/platform/renamed".into()
    });
    assert_eq!(renamed.resource_digest(), code.resource_digest());
    assert_eq!(renamed.work_digest(), code.work_digest());
    item(&mut renamed, &|i| i.repository.id = None);
    let by_path = renamed.resource_digest();
    assert_ne!(by_path, code.resource_digest());
    item(&mut renamed, &|i| {
        i.repository.path = "acme/platform/api".into()
    });
    assert_ne!(renamed.resource_digest(), by_path);

    // Another organization is another resource, whatever else is equal.
    let mut elsewhere = base.clone();
    elsewhere.tenant = id(0xff);
    assert_ne!(elsewhere.resource_digest(), resource);
}

#[test]
fn a_cluster_object_is_the_same_only_by_its_uids() {
    let SubjectRef::ClusterResource { resource } = accepted("approved-recovery").subject else {
        panic!("a cluster resource");
    };
    assert_eq!(resource.strength(), IdentityStrength::Stable);
    assert_eq!(resource.same(&resource), Sameness::Same);

    // Deleted and created again under the same name: another object.
    let mut recreated = resource.clone();
    recreated.uid = Some("00000000-0000-4000-8000-000000000001".into());
    assert_eq!(resource.same(&recreated), Sameness::Different);

    // The same name and UID in another cluster: another object.
    let mut other_cluster = resource.clone();
    other_cluster.cluster.uid = Some("00000000-0000-4000-8000-000000000002".into());
    assert_eq!(resource.same(&other_cluster), Sameness::Different);

    // Named only by where it is: not known to be the same, and not stable.
    let mut by_name = resource.clone();
    by_name.uid = None;
    assert_eq!(by_name.strength(), IdentityStrength::PathOnly);
    assert_eq!(resource.same(&by_name), Sameness::Unknown);
    assert_eq!(by_name.same(&by_name), Sameness::Unknown);
    let mut other_name = by_name.clone();
    other_name.name = "payments".into();
    assert_eq!(by_name.same(&other_name), Sameness::Different);

    // The same cluster reached at another address is not known to be another one
    // until its UID was read.
    let mut moved = resource.clone();
    moved.cluster.server = "https://10.0.0.6:16443".into();
    assert_eq!(resource.same(&moved), Sameness::Same);
    moved.cluster.uid = None;
    assert_eq!(resource.same(&moved), Sameness::Unknown);

    let mut theirs = resource.clone();
    theirs.tenant = id(0xff);
    assert_eq!(resource.same(&theirs), Sameness::Different);
}

/// GitLab, version 2: a stored run input with its binding, read as a work contract.
#[test]
fn a_gitlab_version_2_run_reads_as_a_work_contract_and_stays_what_it_was() {
    let input = file("gitlab-v2/run-input.json");
    let run: Uuid = serde_json::from_value(input["deliveryBinding"]["attempt"].clone()).unwrap();
    let RunContract::V2(binding) = RunContract::of_run(run, &input).unwrap() else {
        panic!("a version 2 run");
    };
    let source = SourceRef::Queue {
        item: serde_json::from_value(input["queueItemId"].clone()).unwrap(),
        external_key: input["externalKey"].as_str().unwrap().into(),
    };
    // Who owns the work and who acts are not in a binding; they come from the run.
    let stored = example("code-tested-change");
    let owner: Uuid = serde_json::from_value(stored["authority"]["owner"].clone()).unwrap();
    let actor: Actor = serde_json::from_value(stored["authority"]["actor"].clone()).unwrap();
    let view = WorkContract::of_binding(&binding, source, owner, actor).unwrap();

    // The same work, goal, attempt and credential, and nothing else.
    let (item, goal) = view.code().unwrap();
    assert_eq!((item, goal), (&binding.work, &binding.goal));
    assert_eq!(view.attempt, binding.attempt);
    assert_eq!(view.authority.connections, [binding.connection_id]);
    assert_eq!(view.subject.strength(), Some(IdentityStrength::Stable));
    // It is the checked-in example, field for field.
    assert_eq!(serde_json::to_value(&view).unwrap(), stored);
    // Through the schema and back, the binding is still the binding.
    let read = admit(
        &serde_json::to_value(&view).unwrap(),
        &Support::of_contract_v1(),
    )
    .unwrap();
    assert_eq!(read.code().unwrap(), (&binding.work, &binding.goal));

    // The run is held to what it was held to, and the fixture is as it was stored.
    assert_eq!(contract_version(&input), Ok(Some(ContractVersion::V2)));
    assert_eq!(
        serde_json::to_value(&*binding).unwrap(),
        input["deliveryBinding"],
        "the stored binding is written back unchanged"
    );
}

/// GitHub, version 1: a snapshot named by path, read as a work contract.
#[test]
fn a_github_version_1_run_reads_as_a_work_contract_and_gains_nothing() {
    let input = file("github-v1/run-input.json");
    let snapshot = GithubCompletionSnapshot::from_run_input(&input)
        .unwrap()
        .unwrap();
    let tenant = id(0x7e);
    let v1 = V1Binding::from_v1(tenant, &snapshot, Some("https://api.github.com")).unwrap();
    let run = id(0xa1);
    let source = SourceRef::Queue {
        item: serde_json::from_value(input["queueItemId"].clone()).unwrap(),
        external_key: input["externalKey"].as_str().unwrap().into(),
    };
    let view = WorkContract::of_v1(&v1, run, source, id(1), Actor::Team { id: id(0xb1) }).unwrap();

    let (item, goal) = view.code().unwrap();
    assert_eq!((item, goal), (&v1.work, &v1.goal));
    // Version 1 never resolved a stable id, and reading it as a work contract does
    // not invent one.
    assert_eq!(view.subject.strength(), Some(IdentityStrength::PathOnly));
    assert_eq!(item.ownership_key(), None);
    let written = serde_json::to_value(&view).unwrap();
    assert!(written["subject"]["item"]["repository"].get("id").is_none());
    assert_eq!(
        admit(&written, &Support::of_contract_v1())
            .unwrap()
            .code()
            .unwrap(),
        (&v1.work, &v1.goal)
    );
    let capabilities: Vec<_> = view.actions.iter().map(|a| a.capability.as_str()).collect();
    assert_eq!(capabilities, ["github.repo.push", "github.pulls.create"]);
    let effects: Vec<_> = view.actions.iter().map(|a| a.effect).collect();
    assert_eq!(
        effects,
        [
            CapabilityEffect::ExternalSideEffect,
            CapabilityEffect::Write
        ]
    );

    // The stored run is still version 1 evidence with version 1 requirements, and the
    // snapshot is written back as it was stored.
    assert_eq!(evidence_basis(&input), Ok(EvidenceBasis::GithubV1));
    assert_eq!(contract_version(&input), Ok(Some(ContractVersion::V1)));
    assert_eq!(
        serde_json::to_value(&snapshot).unwrap(),
        input["completionSnapshot"]
    );
    assert!(matches!(
        RunContract::of_run(run, &input),
        Ok(RunContract::V1(_))
    ));

    // Without its connection the instance is unknown, and no contract is made up.
    assert!(V1Binding::from_v1(tenant, &snapshot, None).is_err());
}

/// Rolling upgrade: code that only knows the delivery contracts must refuse a run
/// that carries a work contract. It must never read it as a run without a policy,
/// which closes on how the process ended.
#[test]
fn todays_readers_refuse_a_run_that_carries_a_work_contract() {
    for name in EXAMPLES {
        let input = json!({"task": "do it", RUN_INPUT_KEY: example(name)});
        assert!(RunContract::declared(&input), "{name}");
        assert!(RunContract::of_run(id(1), &input).is_err(), "{name}");
        assert!(contract_version(&input).is_err(), "{name}");
        assert!(evidence_basis(&input).is_err(), "{name}");
    }
    // Beside a delivery contract it is refused as well: neither escapes the other.
    let mut both = file("gitlab-v2/run-input.json");
    both[RUN_INPUT_KEY] = example("code-tested-change");
    let run: Uuid = serde_json::from_value(both["deliveryBinding"]["attempt"].clone()).unwrap();
    assert!(RunContract::of_run(run, &both).is_err());
    // The two readers the API calls directly refuse it as well.
    let carried = json!({"task": "do it", RUN_INPUT_KEY: example("scheduled-report")});
    assert_eq!(
        GithubCompletionSnapshot::from_run_input(&carried),
        Err(NOT_RUN)
    );
    assert_eq!(
        DeliveryBinding::from_run_input(id(1), &carried),
        Err(NOT_RUN)
    );
    // A contract that does not parse is refused the same way, not ignored.
    let broken = json!({"task": "do it", RUN_INPUT_KEY: {"verified": true}});
    assert!(RunContract::of_run(id(1), &broken).is_err());
    // And a run that carries none is what it was before.
    assert_eq!(
        RunContract::of_run(id(1), &json!({"task": "do it"})),
        Ok(RunContract::Legacy)
    );
}

#[test]
fn the_task_of_a_report_is_derived_from_its_goal_and_nothing_else() {
    let contract = admit(&example("delivered-report"), &Support::of_contract_v1()).unwrap();
    let task = contract.task().expect("a report says what to do");
    assert_eq!(
        task,
        "Write the report \"Daily failed runs\" about the last 24 hours.\n\n\
         Use exactly these sections, in this order, each under its own heading:\n\
         1. Failed runs\n\
         2. Runs waiting for a person\n\n\
         Report only what you read during this run and say where a section has nothing \
         to report. Change nothing: this run may only read. Your final answer is the \
         report; it is delivered as written."
    );
    // One that has to be stored says so, and says "delivered" only when it is.
    let mut stored = admit(&example("scheduled-report"), &Support::of_contract_v1()).unwrap();
    assert!(stored.task().unwrap().ends_with(
        "it is delivered as written. Before that, store the same report as the artifact 'report'."
    ));
    stored.evidence.truncate(1);
    assert!(stored.task().unwrap().ends_with(
        "Your final answer is the report. Before that, store the same report as the artifact 'report'."
    ));
    // The same goal gives the same task; no other goal kind gives one.
    assert_eq!(contract.task(), Some(task));
    for name in [
        "health-investigation",
        "approved-recovery",
        "code-tested-change",
    ] {
        let other = admit(&example(name), &Support::of_contract_v1()).unwrap();
        assert_eq!(other.task(), None, "{name}");
    }
}

#[test]
fn deployment_investigations_do_not_trust_the_declared_effect() {
    let contract = accepted("health-investigation");
    for capability in [
        "kubernetes.deployments.inventory",
        "kubernetes.workloads.inventory",
        "kubernetes.pods.revision_signals",
    ] {
        let mut changed = contract.clone();
        changed.actions[0].capability = capability.into();
        changed.validate().unwrap();
    }
    for capability in [
        "kubernetes.deployments.restart",
        "kubernetes.pods.delete",
        "kubernetes.secrets.get",
        "kubernetes.secrets.list",
        "kubernetes.pods.exec",
        "kubernetes.configmaps.get",
        "kubernetes.namespaces.list",
        "github.issues.create",
    ] {
        let mut changed = contract.clone();
        changed.actions[0].capability = capability.into();
        assert_eq!(changed.actions[0].effect, CapabilityEffect::Read);
        assert!(
            matches!(changed.validate(), Err(Refusal::Invalid(_))),
            "{capability}"
        );
    }
}
