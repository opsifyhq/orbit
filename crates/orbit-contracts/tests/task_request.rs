//! A one-off task (#739): what is asked once, and the work contract an attempt gets.

use orbit_contracts::responsibility::SpecRefusal;
use orbit_contracts::task_request::TaskRequest;
use orbit_contracts::work_contract::{admit, SourceRef, SubjectRef, Support};
use serde_json::{json, Value};
use uuid::Uuid;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn asked() -> Value {
    json!({
        "contract": 1,
        "tenant": id(1),
        "name": "Failed runs since Friday",
        "requestedBy": id(2),
        "actor": { "kind": "agent", "id": id(3) },
        "goal": {
            "kind": "report",
            "title": "Failed runs since Friday",
            "sections": ["Failed runs"],
            "windowHours": 72
        },
        "evidence": [{ "id": "delivery", "evaluator": "output_delivered.v1" }],
        "attempts": 2,
        "minutesPerAttempt": 15
    })
}

fn with(mut value: Value, pointer: &str, to: Value) -> Value {
    *value.pointer_mut(pointer).unwrap() = to;
    value
}

#[test]
fn a_request_gives_each_attempt_a_contract_this_build_runs_with_no_responsibility() {
    let request = TaskRequest::parse(&asked()).unwrap();
    assert_eq!(request.subject, SubjectRef::None {});
    let contract = request.contract(id(9));
    assert_eq!(
        contract.source,
        SourceRef::Manual {
            requested_by: id(2)
        }
    );
    assert_eq!(contract.authority.owner, id(2));
    assert_eq!(contract.authority.responsibility, None);
    assert_eq!(contract.attempt, id(9));
    // It is the contract of ADR 0023, and one this build dispatches.
    let admitted = admit(&json!(contract), &Support::of_this_build()).unwrap();
    assert_eq!(admitted, contract);
    assert!(json!(contract)["authority"].get("responsibility").is_none());
}

#[test]
fn the_same_request_has_the_same_digest_and_any_change_another() {
    let request = TaskRequest::parse(&asked()).unwrap();
    assert_eq!(
        request.digest(),
        TaskRequest::parse(&asked()).unwrap().digest()
    );
    for (pointer, to) in [
        ("/name", json!("Another name")),
        ("/attempts", json!(3)),
        ("/goal/windowHours", json!(24)),
        ("/actor/id", json!(id(4))),
    ] {
        let other = TaskRequest::parse(&with(asked(), pointer, to)).unwrap();
        assert_ne!(other.digest(), request.digest(), "{pointer}");
    }
}

#[test]
fn a_request_is_refused_by_what_is_wrong_with_it() {
    let field = |value: Value| match TaskRequest::parse(&value) {
        Err(refusal @ SpecRefusal::Invalid { .. }) => refusal.field(),
        other => panic!("{other:?}"),
    };
    assert_eq!(field(with(asked(), "/name", json!(" padded "))), "name");
    assert_eq!(field(with(asked(), "/name", json!(""))), "name");
    assert_eq!(field(with(asked(), "/attempts", json!(0))), "attempts");
    assert_eq!(field(with(asked(), "/attempts", json!(11))), "attempts");
    assert_eq!(
        field(with(asked(), "/minutesPerAttempt", json!(0))),
        "minutesPerAttempt"
    );
    assert_eq!(
        field(with(asked(), "/minutesPerAttempt", json!(1441))),
        "minutesPerAttempt"
    );
    // A report with nothing to show for it is not a work contract.
    assert_eq!(field(with(asked(), "/evidence", json!([]))), "goal");
    // A later contract is unsupported, not broken; an unknown field is broken.
    assert!(matches!(
        TaskRequest::parse(&with(asked(), "/contract", json!(2))),
        Err(SpecRefusal::Unsupported(_))
    ));
    let mut extra = asked();
    extra["cron"] = json!("0 * * * *");
    assert!(matches!(
        TaskRequest::parse(&extra),
        Err(SpecRefusal::Malformed(_))
    ));
    let mut none = asked();
    none.as_object_mut().unwrap().remove("contract");
    assert!(matches!(
        TaskRequest::parse(&none),
        Err(SpecRefusal::Malformed(_))
    ));
}
