//! Executable contract for ADR 0028: whether an attempt met its work contract is
//! decided from records, the same way every time, and wrong evidence decides nothing.
use chrono::{DateTime, Duration, Utc};
use orbit_contracts::artifact::ArtifactKind;
use orbit_contracts::work_contract::{admit, Evaluator, SubjectRef, Support, WorkContract};
use orbit_contracts::work_decision::{
    decide, ArtifactCondition, Bound, Decision, DeliveryStatus, EvidenceState, Fact, Finding,
    Outcome, ReadAnswer, RunRef, Verdict,
};
use serde_json::Value;
use uuid::Uuid;

fn contract(name: &str) -> WorkContract {
    let path = format!(
        "{}/tests/fixtures/work-v1/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    admit(&value, &Support::of_contract_v1()).unwrap()
}

fn at(minute: i64) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-14T06:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
        + Duration::minutes(minute)
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// The attempt of the delivered report: its run was written at minute 0 and evidence
/// that is not there may still come until minute 5.
fn bound(contract: &WorkContract) -> Bound {
    Bound {
        tenant: contract.tenant,
        work: id(1),
        attempt: contract.attempt,
        run: RunRef::Execution { id: id(2) },
        from: at(0),
        quiet_until: at(5),
    }
}

fn delivery(contract: &WorkContract, n: u128, status: DeliveryStatus, minute: i64) -> Fact {
    let bound = bound(contract);
    Fact {
        tenant: bound.tenant,
        work: bound.work,
        attempt: bound.attempt,
        run: bound.run,
        subject: contract.subject.clone(),
        observed_at: at(minute),
        finding: Finding::Delivery {
            delivery: id(100 + n),
            output: id(200 + n),
            status,
            response_status: match status {
                DeliveryStatus::Succeeded => Some(204),
                DeliveryStatus::Failed => Some(403),
                _ => None,
            },
        },
    }
}

fn final_of(verdict: Verdict) -> Decision {
    match verdict {
        Verdict::Final(decision) => *decision,
        Verdict::Pending(why) => panic!("pending: {why}"),
    }
}

#[test]
fn a_delivered_report_is_completed_and_the_same_inputs_decide_the_same_bytes() {
    let contract = contract("delivered-report");
    let bound = bound(&contract);
    let facts = [
        delivery(&contract, 1, DeliveryStatus::Failed, 2),
        delivery(&contract, 2, DeliveryStatus::Succeeded, 3),
    ];
    let decision = final_of(decide(&contract, &bound, &facts, at(4)));
    assert_eq!(decision.outcome, Outcome::Completed);
    assert_eq!(decision.requirements.len(), 1);
    assert_eq!(
        decision.requirements[0].evaluator,
        Evaluator::OutputDelivered
    );
    assert_eq!(decision.requirements[0].state, EvidenceState::Satisfied);
    // It rests on the delivery that succeeded, not on the one that failed.
    assert_eq!(
        decision.requirements[0].evidence,
        [format!("output_delivery:{}", id(102))]
    );
    assert_eq!(decision.authority, contract.authority);
    assert_eq!(decision.goal, "report");
    assert_eq!(decision.decided_at, at(4));

    // Deterministic: decided again, and from its own stored facts and clock after a
    // round trip through JSON, it is the same record byte for byte.
    let bytes = serde_json::to_string(&decision).unwrap();
    let again = final_of(decide(&contract, &bound, &facts, at(4)));
    assert_eq!(serde_json::to_string(&again).unwrap(), bytes);
    let stored: Decision = serde_json::from_str(&bytes).unwrap();
    let replayed = final_of(stored.replay(&contract));
    assert_eq!(serde_json::to_string(&replayed).unwrap(), bytes);
}

#[test]
fn evidence_that_may_still_come_is_waited_for_and_its_absence_is_not_a_completion() {
    let contract = contract("delivered-report");
    let bound = bound(&contract);
    // Nothing recorded yet, inside the quiet time: not decided.
    assert!(matches!(
        decide(&contract, &bound, &[], at(4)),
        Verdict::Pending(_)
    ));
    // A delivery still being made: not decided, however late.
    let sending = [delivery(&contract, 1, DeliveryStatus::Sending, 2)];
    assert!(matches!(
        decide(&contract, &bound, &sending, at(60)),
        Verdict::Pending(_)
    ));
    // Nothing recorded after the quiet time: insufficient, whatever the run said.
    let decision = final_of(decide(&contract, &bound, &[], at(6)));
    assert_eq!(decision.outcome, Outcome::NotCompleted);
    assert_eq!(decision.requirements[0].state, EvidenceState::Insufficient);
    assert_eq!(
        decision.reason,
        "the report was written and no enabled output delivered it"
    );
    // A receiver answered and refused: denied, also beside one that never answered.
    let refused = [
        delivery(&contract, 1, DeliveryStatus::Failed, 2),
        delivery(&contract, 2, DeliveryStatus::Dead, 3),
    ];
    let decision = final_of(decide(&contract, &bound, &refused, at(4)));
    assert_eq!(decision.outcome, Outcome::NotCompleted);
    assert_eq!(decision.requirements[0].state, EvidenceState::Denied);
    assert_eq!(
        decision.reason,
        "the report was written and its delivery did not succeed (failed, dead)"
    );
    // The delivery gave up with no answer from the receiver: it may have arrived.
    // That is not known, and it is not called a refusal.
    let unanswered = [delivery(&contract, 1, DeliveryStatus::Dead, 2)];
    let decision = final_of(decide(&contract, &bound, &unanswered, at(4)));
    assert_eq!(decision.outcome, Outcome::Uncertain);
    assert_eq!(decision.requirements[0].state, EvidenceState::Uncertain);
    assert_eq!(
        decision.reason,
        "the report was written and its delivery did not succeed (dead)"
    );
    // Deliveries nobody sent are no evidence.
    let skipped = [delivery(&contract, 1, DeliveryStatus::Skipped, 2)];
    let decision = final_of(decide(&contract, &bound, &skipped, at(4)));
    assert_eq!(decision.outcome, Outcome::NotCompleted);
    assert_eq!(decision.requirements[0].state, EvidenceState::Insufficient);
}

#[test]
fn a_fact_about_anything_else_decides_nothing() {
    let contract = contract("delivered-report");
    let bound = bound(&contract);
    let good = delivery(&contract, 1, DeliveryStatus::Succeeded, 2);
    let wrong: Vec<(&str, Fact)> = vec![
        (
            "it belongs to another organization",
            Fact {
                tenant: id(9),
                ..good.clone()
            },
        ),
        (
            "it belongs to another piece of work",
            Fact {
                work: id(9),
                ..good.clone()
            },
        ),
        (
            "it belongs to another attempt",
            Fact {
                attempt: id(9),
                ..good.clone()
            },
        ),
        (
            "it belongs to another run",
            Fact {
                run: RunRef::Execution { id: id(9) },
                ..good.clone()
            },
        ),
        // The same id as a team's run is not the execution.
        (
            "it belongs to another run",
            Fact {
                run: RunRef::TeamRun { id: id(2) },
                ..good.clone()
            },
        ),
        (
            "it is about another subject",
            Fact {
                subject: contract_subject_of("health-investigation"),
                ..good.clone()
            },
        ),
        (
            "it is dated after the decision",
            Fact {
                observed_at: at(30),
                ..good.clone()
            },
        ),
    ];
    for (reason, fact) in wrong {
        let decision = final_of(decide(&contract, &bound, &[fact], at(6)));
        assert_eq!(decision.outcome, Outcome::NotCompleted, "{reason}");
        assert_eq!(
            decision.requirements[0].state,
            EvidenceState::Insufficient,
            "{reason}"
        );
        assert!(decision.facts.is_empty(), "{reason}");
        assert_eq!(decision.rejected.len(), 1, "{reason}");
        assert_eq!(decision.rejected[0].reason, reason);
    }
    // A delivery from before the attempt's run existed is stale, and says so.
    let stale = [delivery(&contract, 1, DeliveryStatus::Succeeded, -10)];
    let decision = final_of(decide(&contract, &bound, &stale, at(6)));
    assert_eq!(decision.outcome, Outcome::NotCompleted);
    assert_eq!(decision.requirements[0].state, EvidenceState::Expired);
    // A later success of another run beside this run's failure does not rescue it.
    let mixed = [
        delivery(&contract, 1, DeliveryStatus::Failed, 2),
        Fact {
            run: RunRef::Execution { id: id(9) },
            ..delivery(&contract, 2, DeliveryStatus::Succeeded, 3)
        },
    ];
    let decision = final_of(decide(&contract, &bound, &mixed, at(6)));
    assert_eq!(decision.outcome, Outcome::NotCompleted);
    assert_eq!(decision.requirements[0].state, EvidenceState::Denied);
    assert_eq!(decision.facts.len(), 1);
    assert_eq!(decision.rejected.len(), 1);
}

fn contract_subject_of(name: &str) -> orbit_contracts::work_contract::SubjectRef {
    contract(name).subject
}

#[test]
fn a_requirement_this_build_has_no_code_for_is_unsupported_and_completes_nothing() {
    // A recovery is decided by approval, receipt and a read after the change, and a
    // code goal by the delivery evaluator: neither is here yet.
    for name in ["approved-recovery", "code-tested-change"] {
        let contract = contract(name);
        let bound = bound(&contract);
        // Even with a delivery that succeeded.
        let facts = [delivery(&contract, 1, DeliveryStatus::Succeeded, 2)];
        let decision = final_of(decide(&contract, &bound, &facts, at(6)));
        assert_eq!(decision.outcome, Outcome::Unsupported, "{name}");
        assert!(
            decision
                .requirements
                .iter()
                .any(|r| r.state == EvidenceState::Unsupported
                    && r.reason.starts_with("this build has no code for ")),
            "{name}: {:?}",
            decision.requirements
        );
        assert_eq!(
            decision.requirements.len(),
            contract.evidence.len(),
            "{name}"
        );
    }
}

/// The report the run stored under the name the contract's requirement has.
fn stored(contract: &WorkContract, n: u128, condition: ArtifactCondition, minute: i64) -> Fact {
    Fact {
        finding: Finding::Artifact {
            artifact: id(300 + n),
            name: contract.evidence[0].id.clone(),
            artifact_kind: ArtifactKind::Report,
            version: 1,
            digest: "a".repeat(64),
            size: 120,
            condition,
        },
        ..delivery(contract, n, DeliveryStatus::Succeeded, minute)
    }
}

/// `fact` with another name or kind of artifact.
fn relabelled(fact: &Fact, as_name: Option<&str>, as_kind: Option<ArtifactKind>) -> Fact {
    let mut fact = fact.clone();
    if let Finding::Artifact {
        name,
        artifact_kind,
        ..
    } = &mut fact.finding
    {
        if let Some(as_name) = as_name {
            *name = as_name.to_owned();
        }
        if let Some(as_kind) = as_kind {
            *artifact_kind = as_kind;
        }
    }
    fact
}

#[test]
fn a_stored_report_is_completed_by_the_artifact_its_contract_names() {
    let mut contract = contract("scheduled-report");
    assert_eq!(contract.evidence[0].evaluator, Evaluator::ArtifactStored);
    // The artifact alone; with the delivery it also asks for, below.
    contract.evidence.truncate(1);
    let bound = bound(&contract);
    let good = stored(&contract, 1, ArtifactCondition::Intact, 2);
    let decision = final_of(decide(
        &contract,
        &bound,
        std::slice::from_ref(&good),
        at(3),
    ));
    assert_eq!(decision.outcome, Outcome::Completed);
    assert_eq!(decision.requirements[0].state, EvidenceState::Satisfied);
    assert_eq!(
        decision.requirements[0].evidence,
        [format!("artifact:{}", id(301))]
    );
    let bytes = serde_json::to_string(&decision).unwrap();
    let kept: Decision = serde_json::from_str(&bytes).unwrap();
    let replayed = final_of(kept.replay(&contract));
    assert_eq!(serde_json::to_string(&replayed).unwrap(), bytes);

    // What is not there when the run has ended does not come: nothing is waited for.
    let state = |facts: &[Fact]| {
        let decision = final_of(decide(&contract, &bound, facts, at(3)));
        (decision.outcome, decision.requirements[0].state)
    };
    let nothing = (Outcome::NotCompleted, EvidenceState::Insufficient);
    assert_eq!(state(&[]), nothing);
    // Another name or kind is not the report, and a delivery is not an artifact.
    assert_eq!(state(&[relabelled(&good, Some("draft"), None)]), nothing);
    assert_eq!(
        state(&[relabelled(&good, None, Some(ArtifactKind::Plan))]),
        nothing
    );
    assert_eq!(
        state(&[delivery(&contract, 1, DeliveryStatus::Succeeded, 2)]),
        nothing
    );
    // A revoked report is a person's refusal. One whose bytes changed is not known.
    let revoked = stored(&contract, 2, ArtifactCondition::Revoked, 2);
    let damaged = stored(&contract, 3, ArtifactCondition::Damaged, 2);
    assert_eq!(
        state(std::slice::from_ref(&revoked)),
        (Outcome::NotCompleted, EvidenceState::Denied)
    );
    assert_eq!(
        state(&[revoked.clone(), damaged]),
        (Outcome::Uncertain, EvidenceState::Uncertain)
    );
    assert_eq!(
        state(&[revoked, good.clone()]),
        (Outcome::Completed, EvidenceState::Satisfied)
    );
    assert_eq!(
        state(&[stored(&contract, 1, ArtifactCondition::Intact, -10)]),
        (Outcome::NotCompleted, EvidenceState::Expired)
    );
    // An artifact of another attempt, run, work or organization decides nothing.
    for fact in [
        Fact {
            tenant: id(9),
            ..good.clone()
        },
        Fact {
            work: id(9),
            ..good.clone()
        },
        Fact {
            attempt: id(9),
            ..good.clone()
        },
        Fact {
            run: RunRef::Execution { id: id(9) },
            ..good.clone()
        },
    ] {
        let decision = final_of(decide(&contract, &bound, &[fact], at(3)));
        assert_eq!(decision.outcome, Outcome::NotCompleted);
        assert_eq!(decision.rejected.len(), 1);
    }
}

#[test]
fn a_report_that_needs_both_its_artifact_and_its_delivery_is_not_completed_by_one() {
    let contract = contract("scheduled-report");
    assert_eq!(contract.evidence.len(), 2);
    let bound = bound(&contract);
    let artifact = stored(&contract, 1, ArtifactCondition::Intact, 2);
    let sent = delivery(&contract, 2, DeliveryStatus::Succeeded, 3);
    let one = final_of(decide(
        &contract,
        &bound,
        std::slice::from_ref(&artifact),
        at(6),
    ));
    assert_eq!(one.outcome, Outcome::NotCompleted);
    let other = final_of(decide(
        &contract,
        &bound,
        std::slice::from_ref(&sent),
        at(6),
    ));
    assert_eq!(other.outcome, Outcome::NotCompleted);
    let both = final_of(decide(&contract, &bound, &[artifact, sent], at(6)));
    assert_eq!(both.outcome, Outcome::Completed);
}

#[test]
fn this_build_names_exactly_the_evaluators_it_has_code_for() {
    // Every evaluator this build says it can decide has a rule: none of them answers
    // "unsupported" for the goal it runs.
    let named = Support::of_this_build().evaluators;
    let contract = contract("scheduled-report");
    let decided: Vec<_> = contract.evidence.iter().map(|r| r.evaluator).collect();
    assert_eq!(named.len(), decided.len());
    assert!(decided.iter().all(|evaluator| named.contains(evaluator)));
    let none = final_of(decide(&contract, &bound(&contract), &[], at(300)));
    assert!(none
        .requirements
        .iter()
        .all(|requirement| requirement.state != EvidenceState::Unsupported));
}

/// A read by the control plane for the contract's subject.
fn read(contract: &WorkContract, n: u128, answer: ReadAnswer, minute: i64) -> Fact {
    Fact {
        finding: Finding::Read {
            read: id(400 + n),
            answer,
        },
        ..delivery(contract, n, DeliveryStatus::Succeeded, minute)
    }
}

/// The contract's subject as a server would return it, changed by `change`.
fn object(
    contract: &WorkContract,
    change: impl FnOnce(&mut orbit_contracts::work_contract::ClusterResourceRef),
) -> ReadAnswer {
    let SubjectRef::ClusterResource { mut resource } = contract.subject.clone() else {
        panic!("a cluster resource");
    };
    change(&mut resource);
    ReadAnswer::Found {
        observed: Box::new(SubjectRef::ClusterResource { resource }),
        revision: Some("48211".into()),
    }
}

/// The investigation with only the read required of it.
fn investigation() -> WorkContract {
    let mut contract = contract("health-investigation");
    assert_eq!(contract.evidence[0].evaluator, Evaluator::ResourceRead);
    contract.evidence.truncate(1);
    contract
}

#[test]
fn an_investigation_needs_the_control_planes_read_of_the_subject_and_its_findings() {
    let contract = contract("health-investigation");
    assert_eq!(contract.evidence[1].evaluator, Evaluator::ArtifactStored);
    let bound = bound(&contract);
    let seen = read(&contract, 1, object(&contract, |_| {}), 2);
    let mut findings = relabelled(
        &stored(&contract, 2, ArtifactCondition::Intact, 3),
        Some(&contract.evidence[1].id),
        Some(ArtifactKind::FindingSet),
    );
    let decision = final_of(decide(
        &contract,
        &bound,
        &[seen.clone(), findings.clone()],
        at(6),
    ));
    assert_eq!(decision.outcome, Outcome::Completed);
    assert_eq!(decision.goal, "health_investigation");
    assert_eq!(
        decision.requirements[0].evidence,
        [format!("resource_read:{}", id(401))]
    );
    let bytes = serde_json::to_string(&decision).unwrap();
    let kept: Decision = serde_json::from_str(&bytes).unwrap();
    let replayed = final_of(kept.replay(&contract));
    assert_eq!(serde_json::to_string(&replayed).unwrap(), bytes);

    // What the agent stored does not stand in for the read, nor the read for it.
    for (facts, missing) in [(vec![findings.clone()], 0), (vec![seen.clone()], 1)] {
        let decision = final_of(decide(&contract, &bound, &facts, at(6)));
        assert_eq!(decision.outcome, Outcome::NotCompleted);
        assert_eq!(
            decision.requirements[missing].state,
            EvidenceState::Insufficient
        );
        assert_eq!(
            decision.requirements[1 - missing].state,
            EvidenceState::Satisfied
        );
    }
    // A report under the findings' name is not a set of findings.
    findings = relabelled(&findings, None, Some(ArtifactKind::Report));
    let decision = final_of(decide(&contract, &bound, &[seen, findings], at(6)));
    assert_eq!(decision.outcome, Outcome::NotCompleted);
}

#[test]
fn a_read_counts_for_the_object_that_answered_and_not_for_its_name() {
    let contract = investigation();
    let bound = bound(&contract);
    let decide_at = |facts: &[Fact], minute| final_of(decide(&contract, &bound, facts, at(minute)));
    let subject = |minute| read(&contract, 1, object(&contract, |_| {}), minute);
    // The same name, deleted and created again; and the same place in another cluster.
    let recreated = object(&contract, |r| {
        r.uid = Some("0a0a0a0a-51c3-4e0f-8a77-64c1d2e9f003".into())
    });
    let elsewhere = object(&contract, |r| {
        r.cluster.uid = Some("0b0b0b0b-2b9d-4c55-9a51-0d3b6f1e2a10".into())
    });
    // The server did not say which object, or which cluster, it is.
    let no_uid = object(&contract, |r| r.uid = None);
    let no_cluster = object(&contract, |r| r.cluster.uid = None);
    // The same object, reached at another address.
    let moved = object(&contract, |r| {
        r.cluster.server = "https://other.example.test:6443".into()
    });
    use EvidenceState::*;
    for (name, answer, state, reason) in [
        ("moved", moved, Satisfied, "read the subject during"),
        (
            "recreated",
            recreated.clone(),
            Insufficient,
            "another object",
        ),
        ("elsewhere", elsewhere, Insufficient, "another object"),
        ("absent", ReadAnswer::Absent, Insufficient, "was not there"),
        ("no uid", no_uid, Uncertain, "cannot be established"),
        (
            "no cluster uid",
            no_cluster,
            Uncertain,
            "cannot be established",
        ),
        ("refused", ReadAnswer::Refused, Denied, "was refused"),
        (
            "unanswered",
            ReadAnswer::Unanswered,
            Uncertain,
            "no usable answer",
        ),
    ] {
        let decision = decide_at(&[read(&contract, 1, answer, 2)], 6);
        assert_eq!(decision.requirements[0].state, state, "{name}");
        assert!(decision.reason.contains(reason), "{name}: {decision:?}");
        // The read is kept with the decision, also when it shows something else.
        assert_eq!(decision.requirements[0].evidence.len(), 1, "{name}");
        assert_eq!(decision.facts.len(), 1, "{name}");
    }
    // A request without an answer says nothing about the subject beside one with it.
    for answer in [ReadAnswer::Refused, ReadAnswer::Unanswered] {
        let decision = decide_at(&[subject(2), read(&contract, 2, answer, 3)], 6);
        assert_eq!(decision.outcome, Outcome::Completed);
        assert_eq!(decision.requirements[0].evidence.len(), 1);
    }
    // Answers that contradict each other are not settled by picking one, in any order.
    for other in [recreated, ReadAnswer::Absent] {
        let mut facts = vec![subject(2), read(&contract, 2, other, 3)];
        for _ in 0..2 {
            let decision = decide_at(&facts, 6);
            assert_eq!(decision.requirements[0].state, Uncertain);
            assert!(decision.reason.contains("disagree"), "{decision:?}");
            assert_eq!(decision.requirements[0].evidence.len(), 2);
            facts.reverse();
        }
    }
    // A read from before the attempt is stale, and one of another run or of another
    // object is not this attempt's.
    assert_eq!(decide_at(&[subject(-1)], 6).requirements[0].state, Expired);
    // The moment the attempt's run was written counts.
    assert_eq!(decide_at(&[subject(0)], 6).outcome, Outcome::Completed);
    let mut asked = subject(2);
    if let ReadAnswer::Found { observed, .. } = object(&contract, |r| r.uid = Some("0c".into())) {
        asked.subject = *observed;
    }
    let run = RunRef::Execution { id: id(9) };
    for fact in [asked, Fact { run, ..subject(2) }] {
        let decision = decide_at(&[fact], 6);
        assert_eq!(decision.requirements[0].state, Insufficient);
        assert_eq!(decision.rejected.len(), 1);
    }
}

#[test]
fn a_read_that_may_still_be_made_is_waited_for() {
    let contract = investigation();
    let bound = bound(&contract);
    let pending = |facts: &[Fact], minute| {
        matches!(
            decide(&contract, &bound, facts, at(minute)),
            Verdict::Pending(_)
        )
    };
    // Not read yet, refused once or unanswered once: it may be asked again until the
    // quiet time is over.
    assert!(pending(&[], 4));
    assert!(!pending(&[], 5));
    for answer in [ReadAnswer::Refused, ReadAnswer::Unanswered] {
        let facts = [read(&contract, 1, answer, 2)];
        assert!(pending(&facts, 4));
        assert!(!pending(&facts, 5));
    }
    // An answer about the subject is not waited past.
    assert!(!pending(&[read(&contract, 1, ReadAnswer::Absent, 2)], 4));
    assert!(!pending(
        &[read(&contract, 1, object(&contract, |_| {}), 2)],
        4
    ));
}

#[test]
fn a_subject_known_only_by_its_place_is_never_shown_to_have_been_read() {
    let mut contract = investigation();
    if let SubjectRef::ClusterResource { resource } = &mut contract.subject {
        resource.uid = None;
    }
    let decision = final_of(decide(
        &contract,
        &bound(&contract),
        &[read(&contract, 1, object(&contract, |_| {}), 2)],
        at(3),
    ));
    assert_eq!(decision.outcome, Outcome::Uncertain);
    assert!(decision.reason.contains("by place only"), "{decision:?}");
}

#[test]
fn a_read_does_not_show_that_a_recovery_worked() {
    // The read may be from before the restart; nothing here says which came first.
    let contract = contract("approved-recovery");
    let decision = final_of(decide(
        &contract,
        &bound(&contract),
        &[read(&contract, 1, object(&contract, |_| {}), 2)],
        at(6),
    ));
    assert_eq!(decision.outcome, Outcome::Unsupported);
    let after = &decision.requirements[2];
    assert_eq!(after.evaluator, Evaluator::ResourceRead);
    assert_eq!(after.state, EvidenceState::Unsupported);
    assert!(after.reason.contains("approved_recovery"), "{after:?}");
}

#[test]
fn a_delivered_investigation_requires_the_exact_read_findings_and_receipt() {
    let mut duty = contract("health-investigation");
    duty.evidence
        .push(contract("delivered-report").evidence[0].clone());
    duty.validate().unwrap();
    let bound = bound(&duty);
    let seen = read(&duty, 1, object(&duty, |_| {}), 1);
    let findings = relabelled(
        &stored(&duty, 2, ArtifactCondition::Intact, 2),
        Some(&duty.evidence[1].id),
        Some(ArtifactKind::FindingSet),
    );
    let receipt = delivery(&duty, 3, DeliveryStatus::Succeeded, 3);
    let complete = |facts: &[Fact]| {
        final_of(decide(&duty, &bound, facts, at(6))).outcome == Outcome::Completed
    };
    let facts = [seen, findings, receipt];
    assert!(complete(&facts));
    for skip in 0..3 {
        let mut missing = facts.to_vec();
        missing.remove(skip);
        assert!(!complete(&missing));
        let mut foreign = facts.clone();
        foreign[skip].attempt = id(999);
        assert!(!complete(&foreign));
    }
    let mut wrong = facts.clone();
    wrong[0] = read(
        &duty,
        1,
        object(&duty, |r| r.namespace = Some("elsewhere".into())),
        1,
    );
    assert!(!complete(&wrong));
    let mut other = facts;
    let SubjectRef::ClusterResource { resource } = &mut other[2].subject else {
        panic!()
    };
    resource.name = "other".into();
    assert!(!complete(&other));
}
