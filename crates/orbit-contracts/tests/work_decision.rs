//! Executable contract for ADR 0028: whether an attempt met its work contract is
//! decided from records, the same way every time, and wrong evidence decides nothing.
use chrono::{DateTime, Duration, Utc};
use orbit_contracts::artifact::ArtifactKind;
use orbit_contracts::work_contract::{admit, Evaluator, Support, WorkContract};
use orbit_contracts::work_decision::{
    decide, ArtifactCondition, Bound, Decision, DeliveryStatus, EvidenceState, Fact, Finding,
    Outcome, RunRef, Verdict,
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
    // An investigation is decided by the platform's own read of the subject, a
    // recovery by approval, receipt and read-back, and a code goal by the delivery
    // evaluator: none of which is here yet.
    for name in [
        "health-investigation",
        "approved-recovery",
        "code-tested-change",
    ] {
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
