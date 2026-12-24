//! Executable contract for ADR 0025: a responsibility, its versions, and the work
//! contract an occurrence freezes. The accepted specifications are derived from the
//! work contracts of ADR 0023 (`tests/fixtures/work-v1`), so the two cannot drift.
use std::collections::BTreeMap;
use std::path::PathBuf;

use orbit_contracts::responsibility::{Occurs, ResponsibilitySpec, SpecRefusal};
use orbit_contracts::work_contract::{admit, ResponsibilityRef, SourceRef, SubjectRef, Support};
use serde_json::{json, Value};
use uuid::Uuid;

fn dir(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path)
}

fn file(path: &str) -> Value {
    let path = dir(path);
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("{path:?}")))
        .unwrap()
}

fn accepted(name: &str) -> ResponsibilitySpec {
    ResponsibilitySpec::parse(&file(&format!("responsibility-v1/{name}.json")))
        .unwrap_or_else(|refusal| panic!("{name}: {refusal}"))
}

/// The occurrence of a responsibility is the work contract that ADR 0023 checked in,
/// byte for byte, with the responsibility and its version in the authority.
#[test]
fn an_occurrence_freezes_the_work_contract_of_adr_0023() {
    for name in ["scheduled-report", "health-investigation"] {
        let example = file(&format!("work-v1/{name}.json"));
        let spec = accepted(name);
        let responsibility: ResponsibilityRef =
            serde_json::from_value(example["authority"]["responsibility"].clone()).unwrap();
        let source: SourceRef = serde_json::from_value(example["source"].clone()).unwrap();
        let subject: SubjectRef = serde_json::from_value(example["subject"].clone()).unwrap();
        let attempt: Uuid = serde_json::from_value(example["attempt"].clone()).unwrap();
        let contract = spec
            .occurrence(responsibility, source, subject, attempt)
            .unwrap_or_else(|refusal| panic!("{name}: {refusal}"));
        assert_eq!(serde_json::to_value(&contract).unwrap(), example, "{name}");
        // And it is a contract the work contract's own admission accepts.
        let admitted = admit(&example, &Support::of_contract_v1()).unwrap();
        assert_eq!(admitted, contract, "{name}");
    }
}

#[test]
fn a_specification_keeps_its_wire_form_and_its_digest() {
    for name in [
        "scheduled-report",
        "health-investigation",
        "approved-recovery",
    ] {
        let value = file(&format!("responsibility-v1/{name}.json"));
        let spec = accepted(name);
        assert_eq!(serde_json::to_value(&spec).unwrap(), value, "{name}");
        let again = ResponsibilitySpec::parse(&serde_json::to_value(&spec).unwrap()).unwrap();
        assert_eq!(again.digest(), spec.digest());
        // Any change is another digest.
        let mut edited = spec.clone();
        edited.budgets.minutes_per_attempt += 1;
        assert_ne!(edited.digest(), spec.digest());
    }
    assert_eq!(
        accepted("scheduled-report").cadence(),
        Some(("0 6 * * 1", Some("Europe/Amsterdam")))
    );
    assert_eq!(accepted("health-investigation").cadence(), None);
}

#[test]
fn every_rejected_specification_is_refused_for_its_own_reason() {
    let files: BTreeMap<String, Value> = std::fs::read_dir(dir("responsibility-v1/rejected"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            (name, value)
        })
        .collect();
    assert_eq!(
        files.len(),
        23,
        "a fixture was added or removed: update this count"
    );
    for (name, value) in files {
        let refusal = ResponsibilitySpec::parse(&value["spec"])
            .err()
            .unwrap_or_else(|| panic!("{name} was accepted"));
        let expected = value["refusal"].as_str().unwrap();
        assert!(!expected.is_empty(), "{name}: say why it is refused");
        assert!(
            refusal.to_string().contains(expected),
            "{name}: {refusal} (expected: {expected})"
        );
        match name.as_str() {
            "later-contract" => assert!(matches!(refusal, SpecRefusal::Unsupported(_))),
            "no-contract"
            | "unknown-field"
            | "credential-in-a-connection"
            | "no-owner"
            | "unknown-occurs" => {
                assert!(
                    matches!(refusal, SpecRefusal::Malformed(_)),
                    "{name}: {refusal:?}"
                )
            }
            _ => assert!(
                matches!(refusal, SpecRefusal::Invalid { .. }),
                "{name}: {refusal:?}"
            ),
        }
    }
}

/// What an occurrence may be about and come from is the version's, nothing else.
#[test]
fn an_occurrence_stays_inside_its_version() {
    let spec = accepted("health-investigation");
    let example = file("work-v1/health-investigation.json");
    let responsibility = ResponsibilityRef {
        id: Uuid::now_v7(),
        version: 2,
    };
    let source: SourceRef = serde_json::from_value(example["source"].clone()).unwrap();
    let subject: SubjectRef = serde_json::from_value(example["subject"].clone()).unwrap();
    let attempt = Uuid::now_v7();
    let contract = spec
        .occurrence(
            responsibility.clone(),
            source.clone(),
            subject.clone(),
            attempt,
        )
        .unwrap();
    assert_eq!(
        contract.authority.responsibility,
        Some(responsibility.clone())
    );
    assert_eq!(contract.authority.owner, spec.owner);
    assert_eq!(contract.actions, spec.actions);

    // Another resource of the same cluster is outside the scope.
    let mut elsewhere = example["subject"].clone();
    elsewhere["resource"]["name"] = json!("payments");
    elsewhere["resource"]["uid"] = Value::Null;
    elsewhere["resource"].as_object_mut().unwrap().remove("uid");
    let elsewhere: SubjectRef = serde_json::from_value(elsewhere).unwrap();
    let outside = spec.occurrence(responsibility.clone(), source.clone(), elsewhere, attempt);
    assert!(
        matches!(
            &outside,
            Err(SpecRefusal::Invalid {
                field: "subjects",
                ..
            })
        ),
        "{outside:?}"
    );
    // Nothing at all is outside the scope of a duty that names resources.
    let nothing = spec.occurrence(
        responsibility.clone(),
        source.clone(),
        SubjectRef::None {},
        attempt,
    );
    assert!(matches!(
        nothing,
        Err(SpecRefusal::Invalid {
            field: "subjects",
            ..
        })
    ));
    for (field, value) in [
        ("namespace", "elsewhere"),
        ("name", "replacement"),
        ("group", "other"),
        ("kind", "StatefulSet"),
        ("uid", "replacement-uid"),
    ] {
        let mut changed = example["subject"].clone();
        changed["resource"][field] = json!(value);
        let changed = serde_json::from_value(changed).unwrap();
        assert!(
            matches!(
                spec.occurrence(responsibility.clone(), source.clone(), changed, attempt),
                Err(SpecRefusal::Invalid {
                    field: "subjects",
                    ..
                })
            ),
            "{field}"
        );
    }
    // A replay from a different event source is outside the frozen duty,
    // even for the same tenant, Deployment and occurrence.
    let mut foreign = source.clone();
    let SourceRef::Event { source: id, .. } = &mut foreign else {
        panic!("expected an event")
    };
    *id = Uuid::now_v7();
    assert!(matches!(
        spec.occurrence(responsibility.clone(), foreign, subject.clone(), attempt),
        Err(SpecRefusal::Invalid {
            field: "occurs",
            ..
        })
    ));
    // A duty that occurs by a source does not occur by a schedule.
    let schedule = SourceRef::Schedule {
        trigger: Uuid::now_v7(),
        occurrence: "2026-12-14T06:00:00Z".into(),
    };
    let wrong = spec.occurrence(responsibility.clone(), schedule, subject.clone(), attempt);
    assert!(matches!(
        wrong,
        Err(SpecRefusal::Invalid {
            field: "occurs",
            ..
        })
    ));
    // Nor by the cadence of a responsibility, its own or another's.
    for named in [responsibility.id, Uuid::now_v7()] {
        let cadence = SourceRef::Cadence {
            responsibility: named,
            occurrence: "2026-12-14T06:00:00Z".into(),
        };
        let wrong = spec.occurrence(responsibility.clone(), cadence, subject.clone(), attempt);
        assert!(matches!(
            wrong,
            Err(SpecRefusal::Invalid {
                field: "occurs",
                ..
            })
        ));
    }
    // A duty with a cadence does not take the cadence of another responsibility.
    let report = accepted("scheduled-report");
    let own = ResponsibilityRef {
        id: Uuid::now_v7(),
        version: 1,
    };
    let at = |id| SourceRef::Cadence {
        responsibility: id,
        occurrence: "2026-12-14T06:00:00Z".into(),
    };
    let none = SubjectRef::None {};
    assert!(report
        .occurrence(own.clone(), at(own.id), none.clone(), attempt)
        .is_ok());
    let other = report.occurrence(own.clone(), at(Uuid::now_v7()), none, attempt);
    assert!(
        matches!(&other, Err(SpecRefusal::Invalid { field: "occurs", reason }) if reason.contains("another responsibility")),
        "{other:?}"
    );
    // Version 0 does not exist.
    let zero = ResponsibilityRef {
        version: 0,
        ..responsibility
    };
    assert!(spec.occurrence(zero, source, subject, attempt).is_err());
    assert!(matches!(spec.occurs, Occurs::Source { .. }));
}

/// Frozen versions are parsed again when an occurrence runs. Older validation stored
/// cadences with a seconds field; they must keep parsing (the API refuses them in new
/// versions, and they run at most once a minute).
#[test]
fn a_frozen_cadence_with_seconds_still_parses() {
    let mut spec = file("responsibility-v1/scheduled-report.json");
    spec["occurs"]["cron"] = json!("0 0 * * * *");
    let parsed = ResponsibilitySpec::parse(&spec).unwrap_or_else(|refusal| panic!("{refusal}"));
    assert_eq!(parsed.cadence().map(|(cron, _)| cron), Some("0 0 * * * *"));
    spec["occurs"]["cron"] = json!("every day");
    assert!(ResponsibilitySpec::parse(&spec).is_err());
}
