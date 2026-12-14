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
