//! Executable contract for ADR 0020: shared work identity, guarantees and versioned
//! delivery records. Adapters are changed against these tests (#695 to #704).
use orbit_contracts::binding::{
    contract_version, evidence_basis, policy_hash, BoundChange, DeliveryBinding, Goal, RunContract,
    V1Binding, BINDING_VERSION,
};
use orbit_contracts::checks::{
    BoundCheckPlan, BoundCheckReport, CheckPlan, CheckReport, Phase, ResultKind,
    BOUND_CHECKS_VERSION,
};
use orbit_contracts::completion::GithubCompletionSnapshot;
use orbit_contracts::delivery::{DeliveryResult, GithubWriteReceipt};
use orbit_contracts::proposal::GitProposal;
use orbit_contracts::review::ReviewEvidence;
use orbit_domain::guarantees::{
    adapter_guarantees, negotiate, required, ContractVersion, EvidenceBasis, GoalKind, Guarantee,
    Party, StoredStatus,
};
use orbit_domain::work::{
    ChangeRequestRef, CodeHost, CodeHostKind, IdentityStrength, RepositoryRef, Revision, Sameness,
    WorkItemRef,
};
use serde_json::{json, Value};
use uuid::Uuid;

const HEAD: &str = "4f2c1d9a8b7e6f5a4d3c2b1a0f9e8d7c6b5a4f3e";
const BASE: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567";
const POLICY_HASH: &str = "9d5ed678fe57bcca610140957afab571e6b7c0a6a1c5a8b3f0f2d4c6e8a0b2c4";

fn fixture(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/github-v1/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn tenant() -> Uuid {
    Uuid::from_u128(0x7e)
}

fn gitlab(base: &str) -> CodeHost {
    CodeHost::from_api_base(CodeHostKind::Gitlab, base).unwrap()
}

fn project(host: &CodeHost, id: u64, path: &str) -> RepositoryRef {
    RepositoryRef::new(host.clone(), Some(id), path).unwrap()
}

fn goal() -> Goal {
    Goal::TestedChange {
        base_branch: "main".into(),
        head_prefix: "orbit/".into(),
        required_checks: vec!["node-test-v1".into()],
    }
}

fn binding(tenant: Uuid, repository: RepositoryRef, issue: u64, attempt: u128) -> DeliveryBinding {
    DeliveryBinding::capture(
        WorkItemRef::new(tenant, repository, issue).unwrap(),
        goal(),
        "v2",
        POLICY_HASH,
        Uuid::from_u128(attempt),
        Uuid::from_u128(0xc1),
    )
    .unwrap()
}

fn internal() -> CodeHost {
    gitlab("https://git.internal/api/v4")
}

fn reference() -> DeliveryBinding {
    binding(
        tenant(),
        project(&internal(), 42, "acme/platform/app"),
        7,
        1,
    )
}

// ---------------------------------------------------------------------------
// Version 1 stays readable, unchanged, and gains nothing.
// ---------------------------------------------------------------------------

#[test]
fn version_1_records_are_read_and_written_back_unchanged() {
    for name in [
        "write-intent-push.json",
        "write-intent-pull.json",
        "write-confirmation-pull.json",
    ] {
        let stored = fixture(name);
        let receipt: GithubWriteReceipt = serde_json::from_value(stored.clone()).unwrap();
        if let GithubWriteReceipt::Intent(intent) = &receipt {
            assert!(intent.valid(), "{name}");
        }
        assert_eq!(serde_json::to_value(&receipt).unwrap(), stored, "{name}");
    }
    let stored = fixture("check-report.json");
    let report: CheckReport = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(serde_json::to_value(&report).unwrap(), stored);
    let stored = fixture("delivery-result.json");
    let result: DeliveryResult = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(result.version, DeliveryResult::VERSION);
    assert_eq!(serde_json::to_value(&result).unwrap(), stored);
    // An approval stores the digest of its proposal. A reordered or renamed field
    // would change it and orphan every stored approval.
    let stored = fixture("proposal.json");
    let proposal: GitProposal = serde_json::from_value(stored.clone()).unwrap();
    assert!(proposal.valid());
    assert_eq!(serde_json::to_value(&proposal).unwrap(), stored);
    assert_eq!(
        proposal.digest(),
        "80ce69f91b0456691f1fdba8947f42dc202d1de6702f56cc73b6f1cfe1b93370"
    );
    let stored = fixture("review-evidence.json");
    let review: ReviewEvidence = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(review.digest, proposal.digest());
    assert!(review.valid_for(&proposal));
    assert_eq!(serde_json::to_value(&review).unwrap(), stored);
    for name in ["run-input.json", "run-input-read-only.json"] {
        let input = fixture(name);
        let snapshot = GithubCompletionSnapshot::from_run_input(&input)
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(&snapshot).unwrap(),
            input["completionSnapshot"],
            "{name}"
        );
    }
}

#[test]
fn version_1_types_take_no_new_fields() {
    // The reason version 2 is a record beside version 1 and not an extension of it:
    // a stored snapshot with one more field is refused, and a worker that sent a
    // receipt with one more field would be refused by an API that has not been
    // upgraded yet.
    let mut input = fixture("run-input.json");
    input["completionSnapshot"]["repositoryId"] = json!(42);
    assert!(GithubCompletionSnapshot::from_run_input(&input).is_err());
    let mut input = fixture("run-input.json");
    input["completionSnapshot"]["policy"]["version"] = json!("v2");
    assert!(GithubCompletionSnapshot::from_run_input(&input).is_err());
    let mut intent = fixture("write-intent-push.json");
    intent["attemptDigest"] = json!("00");
    assert!(serde_json::from_value::<GithubWriteReceipt>(intent).is_err());
    let mut report = fixture("check-report.json");
    report["attemptDigest"] = json!("00");
    assert!(serde_json::from_value::<CheckReport>(report).is_err());
    let mut proposal = fixture("proposal.json");
    proposal["repositoryId"] = json!(42);
    assert!(serde_json::from_value::<GitProposal>(proposal).is_err());
    let mut review = fixture("review-evidence.json");
    review["attemptDigest"] = json!("00");
    assert!(serde_json::from_value::<ReviewEvidence>(review).is_err());
}

#[test]
fn version_1_identity_is_a_path_on_one_instance_and_nothing_more() {
    let input = fixture("run-input.json");
    let snapshot = GithubCompletionSnapshot::from_run_input(&input)
        .unwrap()
        .unwrap();
    let mapped = V1Binding::from_v1(tenant(), &snapshot, Some("https://api.github.com")).unwrap();
    assert_eq!(mapped.work.repository.instance.origin, "https://github.com");
    assert_eq!(mapped.work.repository.path, "acme/app");
    assert_eq!(
        mapped.work.repository.strength(),
        IdentityStrength::PathOnly
    );
    assert_eq!(mapped.work.issue, 12);
    assert_eq!(mapped.work.ownership_key(), None);
    assert_eq!(mapped.goal, goal());
    assert_eq!(mapped.connection_id, snapshot.connection_id);

    // The same record on a GitHub Enterprise Server is other work.
    let enterprise =
        V1Binding::from_v1(tenant(), &snapshot, Some("https://ghe.example/api/v3")).unwrap();
    assert_eq!(mapped.work.same(&enterprise.work), Sameness::Different);
    // Against a stable reference to what is probably the same repository, the
    // platform cannot say, and says so.
    let stable = WorkItemRef::new(
        tenant(),
        RepositoryRef::new(
            mapped.work.repository.instance.clone(),
            Some(99),
            "acme/app",
        )
        .unwrap(),
        12,
    )
    .unwrap();
    assert_eq!(mapped.work.same(&stable), Sameness::Unknown);
    // Version 1 did not store the instance. With the connection gone it is unknown.
    assert!(V1Binding::from_v1(tenant(), &snapshot, None).is_err());
    // A version 1 identity cannot be stored as a version 2 binding.
    assert!(DeliveryBinding::capture(
        mapped.work,
        mapped.goal,
        "v1",
        POLICY_HASH,
        Uuid::from_u128(1),
        mapped.connection_id
    )
    .unwrap_err()
    .contains("stable repository id"));
}

#[test]
fn stored_runs_keep_their_status_and_gain_none() {
    use orbit_domain::completion::Delivery;
    let completed: DeliveryResult =
        serde_json::from_value(fixture("delivery-result.json")).unwrap();
    let v1 = evidence_basis(&fixture("run-input.json")).unwrap();
    assert_eq!(v1, EvidenceBasis::GithubV1);
    // The stored result decides, as version 1.
    assert_eq!(
        v1.status(Some(completed.result), false),
        StoredStatus::Verified(ContractVersion::V1)
    );
    // The same snapshot from a worker that sent no receipts: no result was stored.
    assert_eq!(v1.status(None, false), StoredStatus::NotVerified);
    assert_eq!(
        v1.status(Some(Delivery::Uncertain), false),
        StoredStatus::NotVerified
    );
    // An uncertain attempt an operator reconciled (#663) is accepted, not verified.
    assert_eq!(
        v1.status(Some(Delivery::Uncertain), true),
        StoredStatus::AcceptedByOperator
    );
    // A run without a frozen policy is legacy, and legacy is never verified.
    let legacy = evidence_basis(&fixture("run-input-legacy.json")).unwrap();
    assert_eq!(legacy, EvidenceBasis::Legacy);
    assert_eq!(
        legacy.status(Some(Delivery::Completed), true),
        StoredStatus::NotVerified
    );
    // A corrupt snapshot is an error. It never falls back to legacy.
    for broken in [json!(null), json!({}), json!("acme/app#12")] {
        let mut input = fixture("run-input.json");
        input["completionSnapshot"] = broken;
        assert!(evidence_basis(&input).is_err());
    }
    let mut moved = fixture("run-input.json");
    moved["externalKey"] = json!("acme/other#12");
    assert!(evidence_basis(&moved).is_err());
    // A run is held to one contract.
    assert_eq!(
        contract_version(&fixture("run-input.json")),
        Ok(Some(ContractVersion::V1))
    );
    assert_eq!(
        contract_version(&fixture("run-input-legacy.json")),
        Ok(None)
    );
    let mut both = fixture("run-input.json");
    both["deliveryBinding"] = serde_json::to_value(reference()).unwrap();
    assert!(contract_version(&both).is_err());
    assert!(evidence_basis(&both).is_err());
    let only_v2 = json!({ "deliveryBinding": reference() });
    assert_eq!(contract_version(&only_v2), Ok(Some(ContractVersion::V2)));
    assert!(evidence_basis(&only_v2).is_err());
}

// ---------------------------------------------------------------------------
// Version 2 binding: what an attempt is tied to.
// ---------------------------------------------------------------------------

#[test]
fn a_binding_has_a_pinned_wire_form() {
    let binding = reference();
    let stored = json!({
        "version": 2,
        "work": {
            "tenant": tenant(),
            "repository": {
                "instance": { "kind": "gitlab", "origin": "https://git.internal" },
                "id": 42,
                "path": "acme/platform/app"
            },
            "issue": 7
        },
        "goal": {
            "kind": "tested_change",
            "baseBranch": "main",
            "headPrefix": "orbit/",
            "requiredChecks": ["node-test-v1"]
        },
        "policyVersion": "v2",
        "policyHash": POLICY_HASH,
        "attempt": Uuid::from_u128(1),
        "connectionId": Uuid::from_u128(0xc1)
    });
    assert_eq!(serde_json::to_value(&binding).unwrap(), stored);
    let read: DeliveryBinding = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(read, binding);
    assert_eq!(read.validate(), Ok(()));
    // The digests are part of the contract: evidence stores them.
    assert_eq!(
        binding.resource_digest(),
        "72e933a6e7a4f8afe8c897c9611c49d4e2e6282972e5aca6ea8555e7853f25e5",
        "resource digest changed: stored evidence would no longer match"
    );
    assert_eq!(
        binding.attempt_digest(),
        "ecdb84e9abebf0e69105fb8f9a0e3f530585d84c9a5d90eaa586caf416e1d6d8"
    );
    assert_eq!(
        binding.work.ownership_key().as_deref(),
        Some("00000000-0000-0000-0000-00000000007e:gitlab:https://git.internal:42#7")
    );
    // Unknown fields and other versions are refused, not ignored.
    let mut extra = stored.clone();
    extra["mergeWhenGreen"] = json!(true);
    assert!(serde_json::from_value::<DeliveryBinding>(extra).is_err());
    let mut future = stored;
    future["version"] = json!(3);
    assert!(serde_json::from_value::<DeliveryBinding>(future)
        .unwrap()
        .validate()
        .is_err());
}

#[test]
fn the_binding_follows_the_repository_not_its_name_or_its_credential() {
    let original = reference();
    // Renamed, and transferred to another group.
    for path in ["acme/platform/app-renamed", "other-group/app"] {
        let moved = binding(tenant(), project(&internal(), 42, path), 7, 1);
        assert_eq!(
            moved.resource_digest(),
            original.resource_digest(),
            "{path}"
        );
        assert_eq!(moved.attempt_digest(), original.attempt_digest(), "{path}");
    }
    // Read through another connection after the first was replaced or deleted.
    let other_credential = DeliveryBinding {
        connection_id: Uuid::from_u128(0xc2),
        ..original.clone()
    };
    assert_ne!(other_credential.connection_id, original.connection_id);
    assert_eq!(
        other_credential.resource_digest(),
        original.resource_digest()
    );
    assert_eq!(other_credential.attempt_digest(), original.attempt_digest());
    assert_eq!(other_credential.validate(), Ok(()));

    let differs = |other: &DeliveryBinding| {
        assert_ne!(other.attempt_digest(), original.attempt_digest());
        assert!(!other.owns(&original.attempt_digest()));
    };
    // A project created later under the same path.
    differs(&binding(
        tenant(),
        project(&internal(), 43, "acme/platform/app"),
        7,
        1,
    ));
    // The same project id and IID on another instance.
    let partner = gitlab("https://git.partner.example/api/v4");
    differs(&binding(
        tenant(),
        project(&partner, 42, "acme/platform/app"),
        7,
        1,
    ));
    // The same IID in a sibling project.
    differs(&binding(
        tenant(),
        project(&internal(), 44, "acme/platform/api"),
        7,
        1,
    ));
    // Another tenant with access to the same project.
    differs(&binding(
        Uuid::from_u128(0x7f),
        project(&internal(), 42, "acme/platform/app"),
        7,
        1,
    ));
    // Another issue, and another attempt at the same issue.
    differs(&binding(
        tenant(),
        project(&internal(), 42, "acme/platform/app"),
        8,
        1,
    ));
    let retry = binding(
        tenant(),
        project(&internal(), 42, "acme/platform/app"),
        7,
        2,
    );
    differs(&retry);
    assert_eq!(retry.resource_digest(), original.resource_digest());
    // Another policy: a later edit of the team is not this run's policy.
    let mut edited = original.clone();
    edited.policy_hash = POLICY_HASH.replace('9', "8");
    differs(&edited);
    let mut other_goal = original.clone();
    other_goal.goal = Goal::ReadOnly {};
    differs(&other_goal);
}

#[test]
fn a_binding_is_refused_when_it_is_incomplete() {
    let good = reference();
    let broken = |change: &dyn Fn(&mut DeliveryBinding)| {
        let mut binding = good.clone();
        change(&mut binding);
        binding.validate().is_err()
    };
    assert!(broken(&|b| b.work.repository.id = None));
    assert!(broken(&|b| b.work.repository.path = "app".into()));
    assert!(broken(&|b| b.work.issue = 0));
    assert!(broken(&|b| b.policy_hash = "abc".into()));
    assert!(broken(&|b| b.policy_version.clear()));
    assert!(broken(&|b| b.attempt = Uuid::nil()));
    assert!(broken(&|b| b.connection_id = Uuid::nil()));
    // A GitHub repository has exactly owner and name; a GitLab project may be nested.
    let github = CodeHost::from_api_base(CodeHostKind::Github, "https://api.github.com").unwrap();
    assert!(RepositoryRef::new(github, Some(1), "acme/platform/app").is_err());
    assert!(RepositoryRef::new(internal(), Some(1), "acme/platform/payments/app").is_ok());
}

// ---------------------------------------------------------------------------
// Evidence names its attempt.
// ---------------------------------------------------------------------------

fn change(binding: &DeliveryBinding, target: RepositoryRef, source: RepositoryRef) -> BoundChange {
    BoundChange {
        version: BINDING_VERSION,
        attempt_digest: binding.attempt_digest(),
        change: ChangeRequestRef {
            target,
            source,
            number: 31,
        },
        revision: Revision {
            base_ref: "main".into(),
            base_sha: BASE.into(),
            head_ref: "orbit/issue-7".into(),
            head_sha: HEAD.into(),
        },
    }
}

#[test]
fn evidence_cannot_move_to_another_attempt_project_or_instance() {
    let binding = reference();
    let repository = binding.work.repository.clone();
    let good = change(&binding, repository.clone(), repository.clone());
    assert_eq!(good.belongs_to(&binding), Ok(()));
    // The same merge request seen after the project was renamed.
    let renamed = project(&internal(), 42, "acme/platform/app-renamed");
    assert_eq!(
        change(&binding, renamed.clone(), renamed).belongs_to(&binding),
        Ok(())
    );

    // Offered to a retry of the same issue.
    let retry = self::binding(tenant(), repository.clone(), 7, 2);
    assert!(good
        .belongs_to(&retry)
        .unwrap_err()
        .contains("another attempt"));
    // Offered to the same IID in a sibling project, on another instance, and to
    // another tenant: the digest was made for none of them.
    let sibling = self::binding(
        tenant(),
        project(&internal(), 44, "acme/platform/api"),
        7,
        1,
    );
    let partner = gitlab("https://git.partner.example");
    let elsewhere = self::binding(tenant(), project(&partner, 42, "acme/platform/app"), 7, 1);
    let foreign = self::binding(Uuid::from_u128(0x7f), repository.clone(), 7, 1);
    for other in [&sibling, &elsewhere, &foreign] {
        assert!(good.belongs_to(other).is_err());
    }
    // A record that claims this attempt's digest and names another project's merge
    // request with the same IID.
    let other_project = project(&internal(), 44, "acme/platform/api");
    assert!(change(&binding, other_project.clone(), other_project)
        .belongs_to(&binding)
        .unwrap_err()
        .contains("another repository"));
    // From a fork.
    let fork = project(&internal(), 77, "contributor/app");
    assert!(change(&binding, repository.clone(), fork)
        .belongs_to(&binding)
        .unwrap_err()
        .contains("fork"));
    // Not on the branches the policy names, or not a full object id.
    let mut wrong_base = good.clone();
    wrong_base.revision.base_ref = "release".into();
    let mut wrong_head = good.clone();
    wrong_head.revision.head_ref = "feature/issue-7".into();
    let mut short = good.clone();
    short.revision.head_sha = "4f2c1d9".into();
    for record in [&wrong_base, &wrong_head, &short] {
        assert!(record.belongs_to(&binding).is_err());
    }
    // A read-only task has no change request to credit.
    let mut read_only = binding.clone();
    read_only.goal = Goal::ReadOnly {};
    let mut for_read_only = good.clone();
    for_read_only.attempt_digest = read_only.attempt_digest();
    assert!(for_read_only.belongs_to(&read_only).is_err());
    // Version 1 evidence is not version 2 evidence.
    let mut old = good;
    old.version = 1;
    assert!(old.belongs_to(&binding).is_err());
}

// ---------------------------------------------------------------------------
// Guarantees: one decision for both providers, before dispatch.
// ---------------------------------------------------------------------------

#[test]
fn a_gitlab_item_that_needs_verified_delivery_is_refused_before_dispatch() {
    let binding = reference();
    assert_eq!(binding.goal.kind(), GoalKind::TestedChange);
    let needs = required(ContractVersion::V2, binding.goal.kind());
    let kind = binding.work.repository.instance.kind;
    let refusal = negotiate(kind, &needs, &adapter_guarantees(kind), None).unwrap_err();
    // Nothing is guaranteed for GitLab yet, by the adapter or by any worker.
    assert_eq!(refusal.missing.len(), needs.iter().count());
    assert!(!refusal.another_worker_may_do());
    assert!(refusal
        .missing
        .iter()
        .any(|m| m.guarantee == Guarantee::RemoteVerification && m.party == Party::Adapter));
    // The refusal is a record the API can return as it is.
    let wire = serde_json::to_value(&refusal).unwrap();
    assert_eq!(wire["codeHost"], "gitlab");
    assert!(wire["missing"]
        .as_array()
        .unwrap()
        .contains(&json!({"guarantee": "write_receipts", "party": "worker"})));
}

#[test]
fn github_version_1_work_needs_a_worker_that_declares_its_receipts() {
    let input = fixture("run-input.json");
    let snapshot = GithubCompletionSnapshot::from_run_input(&input)
        .unwrap()
        .unwrap();
    let needs = required(ContractVersion::V1, GoalKind::of_v1(&snapshot.policy));
    let provided = adapter_guarantees(CodeHostKind::Github);
    // A worker from before the declaration existed: the work waits for another one.
    let waiting = negotiate(CodeHostKind::Github, &needs, &provided, None).unwrap_err();
    assert!(waiting.another_worker_may_do());
    // A worker that declares its receipts and not that its harness is kept from the
    // code host (#703): the work still waits.
    let receipts_only = serde_json::from_value(json!({
        "version": 2,
        "codeHosts": { "github": ["check_receipts", "exact_review", "write_receipts"] }
    }))
    .unwrap();
    let waiting = negotiate(
        CodeHostKind::Github,
        &needs,
        &provided,
        Some(&receipts_only),
    )
    .unwrap_err();
    assert!(waiting.another_worker_may_do());
    assert_eq!(waiting.missing.len(), 1);
    let declared = serde_json::from_value(json!({
        "version": 2,
        "codeHosts": { "github": [
            "check_receipts", "exact_review", "write_receipts", "broker_only_writes"
        ] }
    }))
    .unwrap();
    assert_eq!(
        negotiate(CodeHostKind::Github, &needs, &provided, Some(&declared)),
        Ok(())
    );
    // The read-only fixture needs one thing from a worker (#703): that its harness
    // cannot write to the code host past the broker.
    let read_only = GithubCompletionSnapshot::from_run_input(&fixture("run-input-read-only.json"))
        .unwrap()
        .unwrap();
    let needs = required(ContractVersion::V1, GoalKind::of_v1(&read_only.policy));
    let waiting = negotiate(CodeHostKind::Github, &needs, &provided, None).unwrap_err();
    assert!(waiting.another_worker_may_do());
    assert_eq!(
        negotiate(
            CodeHostKind::Github,
            &needs,
            &provided,
            Some(&receipts_only)
        )
        .unwrap_err(),
        waiting
    );
    assert_eq!(
        negotiate(CodeHostKind::Github, &needs, &provided, Some(&declared)),
        Ok(())
    );
}

/// #695: a GitLab item with a policy is frozen as a version 2 binding. The item, its
/// payload and the resolved project must name one project, and what is read back from
/// a run must be exactly what was frozen for that run.
#[test]
fn a_gitlab_policy_is_frozen_for_one_project_issue_and_attempt() {
    let host = gitlab("https://gitlab.internal.example/api/v4");
    let repository = project(&host, 4711, "platform/tools/cli");
    let policy: orbit_domain::completion::GithubCompletionPolicy = serde_json::from_value(json!({
        "version": "v1",
        "goal": {"kind": "tested_pull_request", "baseBranch": "main",
                 "headPrefix": "orbit/", "requiredChecks": ["node-test-v1"]}
    }))
    .unwrap();
    let attempt = Uuid::from_u128(0xa1);
    let connection = Uuid::from_u128(0xc1);
    let freeze = |key: &str, item: Option<&str>, payload: Option<&str>| {
        DeliveryBinding::freeze(
            tenant(),
            repository.clone(),
            key,
            item,
            payload,
            &policy,
            attempt,
            connection,
        )
    };
    let frozen = freeze(
        "platform/tools/cli#7",
        Some("Platform/Tools/CLI"),
        Some("platform/tools/cli"),
    )
    .unwrap();
    assert_eq!(frozen.version, BINDING_VERSION);
    assert_eq!(frozen.work.issue, 7);
    assert_eq!(frozen.work.repository.id, Some(4711));
    assert_eq!(frozen.goal, goal());
    assert_eq!(frozen.policy_hash, policy_hash(&policy));
    assert_eq!(
        (frozen.attempt, frozen.connection_id),
        (attempt, connection)
    );
    // A source configured with the project's id names it by id.
    assert_eq!(freeze("4711#7", Some("4711"), None).unwrap(), frozen);
    // Unresolvable intent and overrides are refused, never ignored.
    for (key, item, payload) in [
        ("platform/tools/cli", None, None),
        ("platform/tools/cli#0", None, None),
        ("platform/tools/cli#07", None, None),
        ("platform/tools/api#7", None, None),
        ("4712#7", None, None),
        ("platform/tools/cli#7", Some("platform/tools/api"), None),
        ("platform/tools/cli#7", None, Some("platform/other")),
        ("platform/tools/cli#7", None, Some("4712")),
    ] {
        assert!(
            freeze(key, item, payload).is_err(),
            "{key} {item:?} {payload:?}"
        );
    }
    // An invalid policy freezes nothing.
    let invalid: orbit_domain::completion::GithubCompletionPolicy = serde_json::from_value(json!({
        "version": "v1",
        "goal": {"kind": "tested_pull_request", "baseBranch": "main",
                 "headPrefix": "orbit", "requiredChecks": ["node-test-v1"]}
    }))
    .unwrap();
    assert!(DeliveryBinding::freeze(
        tenant(),
        repository.clone(),
        "platform/tools/cli#7",
        None,
        None,
        &invalid,
        attempt,
        connection
    )
    .is_err());

    // The run input, as the control plane stores it.
    let input = json!({
        "task": "Fix the parser",
        "externalKey": "platform/tools/cli#7",
        "definition": {"workSource": {"provider": "gitlab", "completionPolicy": policy}},
        "deliveryBinding": frozen,
    });
    assert_eq!(
        RunContract::of_run(attempt, &input),
        Ok(RunContract::V2(Box::new(frozen.clone())))
    );
    assert_eq!(contract_version(&input), Ok(Some(ContractVersion::V2)));
    // Not this run's binding.
    assert!(RunContract::of_run(Uuid::from_u128(0xa2), &input).is_err());
    // Every edit of the stored record or of what it was frozen from is an error and
    // never a run without a policy.
    // (The project's id has no second copy in the input: the binding is where it is
    // frozen. Evidence is tied to it through the attempt digest.)
    let edits: [(&str, Value); 6] = [
        ("/deliveryBinding/work/issue", json!(8)),
        (
            "/deliveryBinding/work/repository/path",
            json!("platform/tools/api"),
        ),
        ("/deliveryBinding/goal/baseBranch", json!("release")),
        ("/deliveryBinding/policyHash", json!("0".repeat(64))),
        (
            "/definition/workSource/completionPolicy/goal/requiredChecks",
            json!(["other-v1"]),
        ),
        ("/externalKey", json!("platform/tools/cli#8")),
    ];
    for (pointer, value) in edits {
        let mut edited = input.clone();
        *edited.pointer_mut(pointer).unwrap() = value;
        assert!(RunContract::of_run(attempt, &edited).is_err(), "{pointer}");
    }
    let mut unknown = input.clone();
    unknown["deliveryBinding"]["verified"] = json!(true);
    assert!(RunContract::of_run(attempt, &unknown).is_err());
    let mut no_policy = input.clone();
    no_policy["definition"]["workSource"]
        .as_object_mut()
        .unwrap()
        .remove("completionPolicy");
    assert!(RunContract::of_run(attempt, &no_policy).is_err());
    let mut both = input.clone();
    both["completionSnapshot"] = fixture("run-input.json")["completionSnapshot"].clone();
    assert!(RunContract::of_run(attempt, &both).is_err());
    assert!(RunContract::declared(&both));

    // A rerun is another attempt on the same work: same resource, other evidence.
    let mut other_id = frozen.clone();
    other_id.work.repository.id = Some(4712);
    assert_ne!(other_id.attempt_digest(), frozen.attempt_digest());
    let rerun = frozen.for_attempt(Uuid::from_u128(0xa2));
    assert_eq!(rerun.resource_digest(), frozen.resource_digest());
    assert_ne!(rerun.attempt_digest(), frozen.attempt_digest());

    // Version 1 and legacy inputs classify as before, whatever run reads them.
    let v1 = fixture("run-input.json");
    assert!(matches!(
        RunContract::of_run(attempt, &v1),
        Ok(RunContract::V1(snapshot)) if snapshot.repository == "acme/app" && snapshot.issue == 12
    ));
    assert_eq!(
        RunContract::of_run(attempt, &fixture("run-input-legacy.json")),
        Ok(RunContract::Legacy)
    );
    assert!(!RunContract::declared(&fixture("run-input-legacy.json")));
    let mut corrupt = v1.clone();
    corrupt["completionSnapshot"]["issue"] = json!(13);
    assert!(RunContract::of_run(attempt, &corrupt).is_err());
}

/// #696: a version 2 check receipt proves one check, for one attempt on one project
/// of one instance, on one commit and tree. Everything else proves nothing.
#[test]
fn check_receipts_prove_one_attempt_project_commit_and_tree() {
    use chrono::Utc;
    let host = gitlab("https://gitlab.example.com/api/v4");
    let api = project(&host, 4711, "acme/platform/api");
    let bound = binding(tenant(), api.clone(), 7, 1);
    let plan = BoundCheckPlan::of(&bound, true).unwrap().unwrap();
    assert_eq!(
        (
            plan.version,
            plan.attempt_digest.as_str(),
            plan.repository_id,
            plan.repository.as_str(),
            plan.instance.origin.as_str(),
            plan.connection_id
        ),
        (
            BOUND_CHECKS_VERSION,
            bound.attempt_digest().as_str(),
            4711,
            "acme/platform/api",
            "https://gitlab.example.com",
            bound.connection_id
        )
    );
    assert_eq!(plan.required, ["node-test-v1"]);
    let tree = "c".repeat(40);
    let report = |phase, result, commit: &str, exit| CheckReport {
        dispatched_at: Utc::now(),
        check: "node-test-v1".into(),
        phase,
        started_at: Utc::now(),
        finished_at: Utc::now(),
        commit: Some(commit.into()),
        tree: Some(tree.clone()),
        exit_code: exit,
        result,
    };
    let passed = |plan: &BoundCheckPlan, commit: &str| {
        BoundCheckReport::new(
            plan,
            report(Phase::Final, ResultKind::Passed, commit, Some(0)),
        )
    };
    let on = |plan: &BoundCheckPlan, receipts: &[BoundCheckReport]| {
        plan.results_on(receipts, HEAD, &tree)
    };
    let good = passed(&plan, HEAD);
    assert!(good.proves(&plan, HEAD, &tree));
    assert_eq!(
        on(&plan, std::slice::from_ref(&good)),
        [("node-test-v1".to_string(), true)]
    );

    // A passing result on another commit, or on this commit with another tree.
    assert!(!good.proves(&plan, BASE, &tree));
    assert!(!good.proves(&plan, HEAD, &"d".repeat(40)));
    assert!(on(&plan, &[passed(&plan, BASE)]).is_empty());

    // The same commit in another project, in a project with the same path on another
    // instance, in another tenant, for another issue, and in another attempt on the
    // same work (a rerun, or a replay of the first run's receipt).
    let elsewhere = [
        binding(tenant(), project(&host, 4712, "acme/platform/web"), 7, 1),
        binding(
            tenant(),
            project(
                &gitlab("https://gitlab.other.example/api/v4"),
                4711,
                "acme/platform/api",
            ),
            7,
            1,
        ),
        binding(Uuid::from_u128(0x7f), api.clone(), 7, 1),
        binding(tenant(), api.clone(), 8, 1),
        binding(tenant(), api.clone(), 7, 2),
    ];
    for other in &elsewhere {
        let other_plan = BoundCheckPlan::of(other, true).unwrap().unwrap();
        assert_ne!(other_plan.attempt_digest, plan.attempt_digest);
        let foreign = passed(&other_plan, HEAD);
        assert!(foreign.proves(&other_plan, HEAD, &tree));
        assert!(!foreign.valid_for(&plan) && !foreign.proves(&plan, HEAD, &tree));
        assert!(on(&plan, &[foreign]).is_empty());
    }
    // A renamed project and a replaced connection are the same attempt.
    let renamed = BoundCheckPlan::of(
        &binding(tenant(), project(&host, 4711, "acme/core/api"), 7, 1),
        true,
    )
    .unwrap()
    .unwrap();
    assert!(good.proves(&renamed, HEAD, &tree));

    // The baseline, and results that are neither a pass nor a failure.
    let baseline = BoundCheckReport::new(
        &plan,
        report(Phase::Baseline, ResultKind::Passed, HEAD, Some(0)),
    );
    assert!(baseline.valid_for(&plan) && !baseline.proves(&plan, HEAD, &tree));
    let mut proves_nothing = vec![baseline];
    for result in [
        ResultKind::Stale,
        ResultKind::Skipped,
        ResultKind::Missing,
        ResultKind::TimedOut,
        ResultKind::Cancelled,
        ResultKind::Terminated,
    ] {
        let receipt = BoundCheckReport::new(&plan, report(Phase::Final, result, HEAD, None));
        assert!(receipt.valid_for(&plan), "{result:?}");
        proves_nothing.push(receipt);
    }
    assert!(on(&plan, &proves_nothing).is_empty());
    // Without a baseline in the plan, a baseline receipt is not even expected.
    let no_baseline = BoundCheckPlan::of(&bound, false).unwrap().unwrap();
    assert!(!proves_nothing[0].valid_for(&no_baseline));

    // The newest final receipt on the delivered commit decides, whichever step sent
    // it, as in version 1: a later failure withdraws an earlier pass, a later pass
    // replaces a failure, and a later run that gave no result (stale, timed out)
    // leaves the check without one. A receipt on another commit changes nothing.
    let failed = BoundCheckReport::new(
        &plan,
        report(Phase::Final, ResultKind::Failed, HEAD, Some(1)),
    );
    let stale = BoundCheckReport::new(&plan, report(Phase::Final, ResultKind::Stale, HEAD, None));
    let no = [("node-test-v1".to_string(), false)];
    let yes = [("node-test-v1".to_string(), true)];
    assert_eq!(on(&plan, &[good.clone(), failed.clone()]), no);
    assert_eq!(on(&plan, &[failed.clone(), good.clone()]), yes);
    assert!(on(&plan, &[good.clone(), stale.clone()]).is_empty());
    assert!(on(&plan, &[failed.clone(), stale.clone()]).is_empty());
    assert_eq!(on(&plan, &[stale.clone(), good.clone()]), yes);
    assert_eq!(on(&plan, &[failed.clone(), passed(&plan, BASE)]), no);

    // Forged or malformed: a check the plan does not require, an unknown check, a pass
    // with a failing exit code, an abbreviated commit, a version it is not, a digest
    // swapped for another attempt's.
    let mut forged = good.clone();
    forged.report.check = "cargo-test-v1".into();
    assert!(!forged.valid_for(&plan));
    let mut forged = good.clone();
    forged.report.exit_code = Some(1);
    assert!(!forged.valid_for(&plan));
    let mut forged = good.clone();
    forged.report.commit = Some(HEAD[..12].into());
    assert!(!forged.valid_for(&plan));
    let mut forged = good.clone();
    forged.version = 1;
    assert!(!forged.valid_for(&plan));
    let mut forged = good.clone();
    forged.attempt_digest = BoundCheckPlan::of(&elsewhere[4], true)
        .unwrap()
        .unwrap()
        .attempt_digest;
    assert!(!forged.valid_for(&plan));

    // The two versions do not read as each other, and neither takes unknown fields
    // such as a worker's own verdict.
    let wire = serde_json::to_value(&good).unwrap();
    assert_eq!(wire["version"], json!(2));
    assert_eq!(wire["attemptDigest"], json!(plan.attempt_digest));
    assert_eq!(wire["report"]["commit"], json!(HEAD));
    assert!(serde_json::from_value::<CheckReport>(wire.clone()).is_err());
    assert!(serde_json::from_value::<BoundCheckReport>(wire["report"].clone()).is_err());
    let mut claimed = wire.clone();
    claimed["verified"] = json!(true);
    assert!(serde_json::from_value::<BoundCheckReport>(claimed).is_err());
    let mut claimed = wire.clone();
    claimed["report"]["pipeline"] = json!("passed");
    assert!(serde_json::from_value::<BoundCheckReport>(claimed).is_err());
    let plan_wire = serde_json::to_value(&plan).unwrap();
    assert!(serde_json::from_value::<CheckPlan>(plan_wire).is_err());

    // No plan for a read-only goal, and none without the project's stable id.
    let read_only = DeliveryBinding::capture(
        WorkItemRef::new(tenant(), api.clone(), 7).unwrap(),
        Goal::ReadOnly {},
        "v2",
        POLICY_HASH,
        Uuid::from_u128(1),
        bound.connection_id,
    )
    .unwrap();
    assert_eq!(BoundCheckPlan::of(&read_only, true), Ok(None));
    let mut without_id = bound.clone();
    without_id.work.repository.id = None;
    assert!(BoundCheckPlan::of(&without_id, true).is_err());
}
