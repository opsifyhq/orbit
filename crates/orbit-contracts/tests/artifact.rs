//! Executable contract for ADR 0029: typed artifacts. Every example and every
//! refusal is a file under `tests/fixtures/artifact-v1/`.
use orbit_contracts::artifact::{
    admit, digest_of, valid_name, ArtifactKind, StoreArtifact, MAX_CONTENT_BYTES,
};
use serde_json::{json, Value};

const EXAMPLES: [&str; 5] = [
    "finding-set",
    "inventory",
    "report",
    "plan",
    "verification-result",
];

fn file(path: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/artifact-v1/{path}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("{path}")))
        .unwrap()
}

fn admit_file(
    value: &Value,
) -> Result<orbit_contracts::artifact::Admitted, orbit_contracts::artifact::Refusal> {
    admit(
        value["kind"].as_str().unwrap(),
        value["version"].as_u64().unwrap() as u16,
        &value["content"],
    )
}

#[test]
fn every_kind_has_an_example_that_is_admitted_and_stored_in_one_form() {
    let mut kinds = Vec::new();
    for name in EXAMPLES {
        let example = file(name);
        let admitted = admit_file(&example).unwrap_or_else(|e| panic!("{name}: {e}"));
        kinds.push(admitted.kind);
        // The digest is of exactly the stored bytes.
        assert_eq!(admitted.digest, digest_of(&admitted.content), "{name}");
        assert_eq!(admitted.digest.len(), 64);
        assert!(admitted.size() <= MAX_CONTENT_BYTES);
        // The stored form is the content, and admitting it again changes nothing.
        let stored: Value = serde_json::from_str(&admitted.content).unwrap();
        assert_eq!(stored, example["content"], "{name}");
        let again = admit(admitted.kind.as_str(), admitted.version, &stored).unwrap();
        assert_eq!(again, admitted, "{name}");
    }
    assert_eq!(kinds, ArtifactKind::ALL);
}

/// The stored form is part of the contract: a field that moves in a type would
/// change the digest of every artifact of that kind. Version 1 is pinned here.
#[test]
fn the_digest_of_each_example_is_pinned() {
    let pinned = [
        (
            "finding-set",
            "180747b7fbfdb58e9a8af68ca47af862a4473c758859025986d2f65d63e28d2c",
        ),
        (
            "inventory",
            "a825a37f7f0522e1460be49668b48fe2055ee69e3dbe3c935081ca5fa336ee1b",
        ),
        (
            "report",
            "7fe706ee9cbe9ab5acbd7810fbe1b43d2c6024f93841bb038c8dd6efc9359985",
        ),
        (
            "plan",
            "36fa5e0a337f50f3523e9fb530b232e6a1be00c5c43197da4a91c473275ad945",
        ),
        (
            "verification-result",
            "035eb0b92622714b81a0abdad2dc2f77371b193fe2cd1cfb5a62a8c900d6b9e9",
        ),
    ];
    for (name, digest) in pinned {
        assert_eq!(admit_file(&file(name)).unwrap().digest, digest, "{name}");
    }
}

#[test]
fn the_same_content_has_one_digest_however_it_was_written() {
    let a = json!({ "items": [
        { "kind": "deployment", "name": "shop/web", "attributes": { "replicas": "3", "image": "web:1.4.2" } }
    ]});
    // Other key order, in the item and in the map.
    let b: Value = serde_json::from_str(
        r#"{ "items": [ { "attributes": { "image": "web:1.4.2", "replicas": "3" },
                          "name": "shop/web",   "kind": "deployment" } ] }"#,
    )
    .unwrap();
    let first = admit("inventory", 1, &a).unwrap();
    let second = admit("inventory", 1, &b).unwrap();
    assert_eq!(first.content, second.content);
    assert_eq!(first.digest, second.digest);
    assert_eq!(
        first.content,
        r#"{"items":[{"kind":"deployment","name":"shop/web","attributes":{"image":"web:1.4.2","replicas":"3"}}]}"#
    );
    // Other content, another digest.
    let other = admit(
        "inventory",
        1,
        &json!({ "items": [{ "kind": "deployment", "name": "shop/api" }] }),
    )
    .unwrap();
    assert_ne!(other.digest, first.digest);
}

#[test]
fn what_is_not_an_artifact_is_refused_with_the_reason() {
    let dir = format!(
        "{}/tests/fixtures/artifact-v1/refused",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let name = name.trim_end_matches(".json");
        let case = file(&format!("refused/{name}"));
        let refusal = admit_file(&case).expect_err(name);
        assert_eq!(refusal.code(), case["refusedAs"], "{name}: {refusal}");
        assert!(!refusal.to_string().is_empty());
        seen += 1;
    }
    assert_eq!(seen, 12);
}

#[test]
fn a_request_cannot_say_where_an_artifact_came_from() {
    let example = file("report");
    let request = json!({
        "name": "weekly",
        "kind": example["kind"],
        "version": example["version"],
        "content": example["content"],
    });
    serde_json::from_value::<StoreArtifact>(request.clone()).unwrap();
    for field in [
        "tenant",
        "execution",
        "agent",
        "step",
        "work",
        "workAttempt",
        "digest",
    ] {
        let mut with = request.clone();
        with[field] = json!("0196f6a0-0000-7000-8000-000000000001");
        assert!(
            serde_json::from_value::<StoreArtifact>(with).is_err(),
            "{field} was accepted"
        );
    }
}

#[test]
fn a_name_is_short_and_plain() {
    for name in ["weekly", "findings-1", "a", "0_inventory", &"a".repeat(64)] {
        assert!(valid_name(name), "{name}");
    }
    for name in [
        "",
        "Weekly",
        "-x",
        "_x",
        "a b",
        "a/b",
        "../x",
        "a.json",
        &"a".repeat(65),
        "ä",
    ] {
        assert!(!valid_name(name), "{name}");
    }
}

/// #740: what a run stores is read from its step or from its work contract, and the
/// agent is told which of the two it is for.
#[test]
fn a_run_stores_what_its_step_declares_or_its_contract_requires() {
    use orbit_contracts::artifact::{
        run_artifacts, store_tool_description, tools_directive, Purpose,
    };
    let contract = |name: &str| -> Value {
        let path = format!(
            "{}/tests/fixtures/work-v1/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let of = |contract: &Value| run_artifacts(&json!({ "task": "t", "workContract": contract })).0;

    let report = contract("scheduled-report");
    let (required, purpose) = run_artifacts(&json!({ "task": "t", "workContract": report }));
    assert_eq!(purpose, Purpose::Evidence);
    assert_eq!(
        json!(required),
        json!([{ "name": "report", "kind": "report" }])
    );
    let told = store_tool_description(&required, purpose);
    assert!(told.contains("The work is not complete without it"));
    assert!(!told.contains("next agent"), "{told}");
    let told = tools_directive(&required, purpose, &[]);
    assert!(told.contains("'report' (report)"), "{told}");
    assert!(
        told.contains("The work is not complete without it"),
        "{told}"
    );

    // Nothing is required: a delivery only, another goal, a team's work, a contract
    // that does not parse, and an id no artifact can have as its name.
    assert!(of(&contract("delivered-report")).is_empty());
    assert!(of(&contract("health-investigation")).is_empty());
    let mut team = report.clone();
    team["authority"]["actor"]["kind"] = json!("team");
    assert!(of(&team).is_empty());
    let mut unknown = report.clone();
    unknown["later"] = json!(true);
    assert!(of(&unknown).is_empty());
    let mut dotted = report.clone();
    dotted["evidence"][0]["id"] = json!("weekly.report");
    assert!(of(&dotted).is_empty());

    // A step stores what it declares, whatever contract its team's run carries.
    let step = json!({
        "workContract": report,
        "team": { "step": { "artifacts": [{ "name": "plan", "kind": "plan" }] } },
    });
    let (declared, purpose) = run_artifacts(&step);
    assert_eq!(purpose, Purpose::Handoff);
    assert_eq!(declared[0].name, "plan");
    let (none, _) = run_artifacts(&json!({ "workContract": report, "team": { "step": {} } }));
    assert!(none.is_empty());
}

#[test]
fn the_investigation_limit_applies_to_the_bytes_being_stored() {
    use orbit_contracts::work_contract::GoalSpec;
    let mut example = file("finding-set");
    let entries = example["content"]["findings"].as_array_mut().unwrap();
    entries.truncate(1);
    let goal = GoalSpec::HealthInvestigation {
        question: "Readiness?".into(),
        max_findings: 1,
    };
    admit_file(&example).unwrap().check_goal(&goal).unwrap();
    example["content"]["findings"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"extra","title":"CANARY","severity":"high"}));
    let refused = admit_file(&example).unwrap().check_goal(&goal).unwrap_err();
    assert!(!refused.to_string().contains("CANARY"));
}
