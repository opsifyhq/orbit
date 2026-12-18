//! Executable contract for ADR 0024: how a change outside ORBIT is handed over and
//! admitted. Every descriptor and batch that is accepted or refused is a file under
//! `tests/fixtures/intake-v1`, so the wire form is what is checked in.
use std::collections::BTreeMap;
use std::path::PathBuf;

use orbit_contracts::intake::testing::{shapes, FakeLog, Lossy, OtherSide, ReferenceAdmission};
use orbit_contracts::intake::{
    turn, Admission, Admitted, Batch, BatchRefusal, SourceDescriptor, Turn, MAX_BATCH_RECORDS,
};
use serde_json::Value;
use uuid::Uuid;

const TENANT: &str = "018f3c1e-7b2a-7c44-9d2e-3a5b6c7d8e9f";

fn fixtures(dir: &str) -> BTreeMap<String, Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/intake-v1")
        .join(dir);
    std::fs::read_dir(&path)
        .unwrap_or_else(|_| panic!("{}", path.display()))
        .map(|entry| entry.unwrap().path())
        .map(|file| {
            let name = file.file_stem().unwrap().to_string_lossy().into_owned();
            let value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap())
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            (name, value)
        })
        .collect()
}

fn shape(kind: &str) -> SourceDescriptor {
    shapes::all()
        .into_iter()
        .find(|shape| shape.kind == kind)
        .unwrap_or_else(|| panic!("no shape {kind}"))
}

/// The checked-in descriptors are the shapes the fakes implement, field for field.
#[test]
fn the_accepted_descriptors_are_the_shapes_the_contract_was_tested_with() {
    let files = fixtures("descriptors/accepted");
    assert_eq!(files.len(), shapes::all().len());
    for (name, value) in files {
        let parsed = SourceDescriptor::parse(&value).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(parsed.kind, name);
        assert_eq!(parsed, shape(&name), "{name}");
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value, "{name}");
    }
}

#[test]
fn every_rejected_descriptor_is_refused_for_its_own_reason() {
    let files = fixtures("descriptors/rejected");
    assert_eq!(
        files.len(),
        20,
        "a fixture was added or removed: update this count"
    );
    for (name, value) in files {
        let expected = value["refusal"].as_str().unwrap();
        let error = SourceDescriptor::parse(&value["descriptor"])
            .err()
            .unwrap_or_else(|| panic!("{name} was accepted"));
        assert!(
            error.to_string().starts_with(expected),
            "{name}: {error} (expected: {expected})"
        );
    }
}

/// A batch fixture names the shape of the source it is for. It is admitted for a
/// source of the fixtures' organization.
fn check(value: &Value) -> Result<Batch, BatchRefusal> {
    let batch = Batch::parse(&value["batch"])?;
    let descriptor = shape(value["source"].as_str().unwrap());
    match batch.refusal(TENANT.parse().unwrap(), &descriptor) {
        Some(refusal) => Err(refusal),
        None => Ok(batch),
    }
}

#[test]
fn every_accepted_batch_fits_its_source_and_keeps_its_wire_form() {
    let files = fixtures("batches/accepted");
    assert_eq!(
        files.len(),
        10,
        "a fixture was added or removed: update this count"
    );
    for (name, value) in files {
        let batch = check(&value).unwrap_or_else(|e| panic!("{name}: {e}"));
        let descriptor = shape(value["source"].as_str().unwrap());
        for record in &batch.records {
            assert_eq!(
                record.refusal(&descriptor),
                None,
                "{name}: {}",
                record.key()
            );
        }
        // What is written is what was read, apart from defaults that were left out.
        let again = Batch::parse(&serde_json::to_value(&batch).unwrap()).unwrap();
        assert_eq!(again, batch, "{name}");
    }
}

#[test]
fn every_rejected_batch_is_refused_for_its_own_reason() {
    let files = fixtures("batches/rejected");
    assert_eq!(
        files.len(),
        18,
        "a fixture was added or removed: update this count"
    );
    for (name, value) in files {
        let expected = value["refusal"].as_str().unwrap();
        let refusal = check(&value)
            .err()
            .unwrap_or_else(|| panic!("{name} was accepted"));
        assert!(
            refusal.to_string().starts_with(expected),
            "{name}: {refusal} (expected: {expected})"
        );
    }
}

/// The accepted batches of one source are admitted in the order of their checkpoint,
/// by the reference admission, and a refusal reaches the reader as a refusal: nothing
/// is stored and nothing is acknowledged.
#[tokio::test]
async fn a_refused_batch_is_neither_stored_nor_acknowledged() {
    let admission = ReferenceAdmission::new();
    let tenant = Uuid::now_v7();
    // The source is registered as a webhook, and somebody runs a log reader on it.
    let source = admission.add_source(tenant, shapes::webhook()).unwrap();
    let lease = admission.take_lease(source);
    let log = FakeLog::with(20);
    let mut reader = Lossy::new(log.connect(), 0);
    let answer = turn(&mut reader, &admission, &lease, 5).await.unwrap();
    assert!(
        matches!(answer, Turn::Refused(BatchRefusal::NotDeclared { .. })),
        "{answer:?}"
    );
    assert_eq!((reader.asked, log.committed()), (0, 0));
    assert_eq!(admission.admitted(), 0);
    assert!(admission.picture(source).events.is_empty());
}

#[tokio::test]
async fn the_limits_of_a_batch_are_enforced_by_admission() {
    let admission = ReferenceAdmission::new();
    let tenant: Uuid = TENANT.parse().unwrap();
    let source = admission.add_source(tenant, shapes::webhook()).unwrap();
    let mut value = fixtures("batches/accepted")["webhook-delivery"]["batch"].clone();
    value["source"] = serde_json::json!(source);
    let record = value["records"][0].clone();
    let many = |count: usize| -> Value {
        let mut value = value.clone();
        value["records"] = (0..count)
            .map(|n| {
                let mut record = record.clone();
                record["key"] = format!("evt-{n}").into();
                record
            })
            .collect();
        value
    };
    let at_limit = Batch::parse(&many(MAX_BATCH_RECORDS)).unwrap();
    assert!(matches!(
        admission.admit(at_limit).await.unwrap(),
        Admitted::Stored(stored) if stored.changed == MAX_BATCH_RECORDS
    ));
    let mut over = many(MAX_BATCH_RECORDS + 1);
    over["order"]["id"] = "dlv-over".into();
    assert_eq!(
        admission.admit(Batch::parse(&over).unwrap()).await.unwrap(),
        Admitted::Refused(BatchRefusal::TooManyRecords)
    );
    // Payloads that each fit and together do not.
    let mut heavy = many(20);
    heavy["order"]["id"] = "dlv-heavy".into();
    for record in heavy["records"].as_array_mut().unwrap() {
        record["payload"] = "x".repeat(250 * 1024).into();
    }
    assert_eq!(
        admission
            .admit(Batch::parse(&heavy).unwrap())
            .await
            .unwrap(),
        Admitted::Refused(BatchRefusal::TooLarge)
    );
    assert_eq!(admission.picture(source).events.len(), MAX_BATCH_RECORDS);
}
