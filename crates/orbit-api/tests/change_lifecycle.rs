//! Change lifecycle (#86): version restore and comparison, change proposals with review,
//! the review policy and skill versions. Skipped unless `ORBIT_TEST_DATABASE_URL` is set.
//! Every test builds its own organisation.
//!
//! The dev identity (the organisation owner, signed in without a token) is the "human";
//! API tokens act as "automation".

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use orbit_api::{
    build_router, config::DEFAULT_ANON_RATE_LIMIT_PER_MINUTE, rate_limit::RateLimiter, AppState,
    DevIdentity,
};
use orbit_domain::UserRole;
use orbit_events::MemoryEventBus;
use orbit_harness::HarnessRegistry;
use orbit_security::{AuthConfig, AuthMode, DevAuthConfig, SecretCipher};
use orbit_store::Store;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const HUMAN: &str = "test-token";

struct Env {
    router: axum::Router,
    store: Store,
    org_id: Uuid,
}

async fn env() -> Option<Env> {
    let url = orbit_store::test_database_url()?;
    let key = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
    let cipher = Arc::new(SecretCipher::from_base64_key(&key).unwrap());
    let store = Store::connect(&url, 5)
        .await
        .expect("connect")
        .with_cipher(cipher);
    store.migrate().await.expect("migrate");
    store
        .upsert_harness_descriptor(
            &HarnessRegistry::builtin()
                .descriptors()
                .into_iter()
                .find(|d| d.kind == orbit_domain::HarnessKind::Mock)
                .unwrap(),
        )
        .await
        .unwrap();
    let org = store
        .create_organization(
            &format!("changes-{}", Uuid::now_v7()),
            "Changes",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap();
    let user = store
        .ensure_user(org.id, "human@changes.test", "Human", UserRole::Owner)
        .await
        .unwrap();
    let auth_config = AuthConfig {
        mode: AuthMode::Dev,
        dev: DevAuthConfig {
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            org_slug: org.slug.clone(),
            org_name: org.name.clone(),
            role: UserRole::Owner,
            allow_anonymous: false,
            dev_token: HUMAN.into(),
        },
        oidc: None,
        allow_api_tokens: true,
    };
    let state = AppState {
        store: store.clone(),
        bus: Arc::new(MemoryEventBus::new(128)),
        registry: Arc::new(HarnessRegistry::builtin()),
        auth: Arc::new(auth_config),
        jwt: None,
        default_org_id: org.id,
        dev_identity: Some(Arc::new(DevIdentity {
            user_id: user.id,
            org_id: org.id,
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            role: UserRole::Owner,
        })),
        environment: "test".into(),
        events_driver: "memory".into(),
        public_base_url: "http://localhost".into(),
        metrics: Arc::new(orbit_api::metrics::Metrics::new()),
        metrics_access: orbit_api::MetricsAccess::default(),
        max_body_bytes: 2 * 1024 * 1024,
        rate_limiter: Arc::new(RateLimiter::new(DEFAULT_ANON_RATE_LIMIT_PER_MINUTE)),
        cors_origins: vec!["*".into()],
        launcher_url: None,
        launcher_token: None,
        launcher_target: None,
        worker_api_url: "http://localhost:8080".into(),
        ca_secret_name: None,
        ca_secret_key: "ca-bundle.crt".into(),
        archive_after_days: None,
        output_delivery_retention_days: None,
        license: orbit_security::LicenseHandle::load(orbit_security::LicenseSource {
            token: None,
            file: None,
        }),
        shutdown: tokio_util::sync::CancellationToken::new(),
        outbound: orbit_security::OutboundPolicy::default(),
    };
    Some(Env {
        router: build_router(state),
        store,
        org_id: org.id,
    })
}

/// An API token for a new user of the test organisation.
async fn token(env: &Env, label: &str, role: UserRole) -> String {
    let user = env
        .store
        .ensure_user(env.org_id, &format!("{label}@changes.test"), label, role)
        .await
        .unwrap();
    let issued = orbit_security::issue_api_token();
    env.store
        .create_api_token(
            env.org_id,
            user.id,
            label,
            &issued.prefix,
            &issued.hash,
            &[],
            None,
        )
        .await
        .unwrap();
    issued.token
}

async fn call(
    env: &Env,
    method: &str,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("user-agent", "change-tests/1");
    let body = match body {
        Some(body) => {
            request = request.header("content-type", "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    let response = env
        .router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn definition(system: &str) -> Value {
    json!({
        "apiVersion": "orbit.io/v1",
        "kind": "Agent",
        "metadata": { "name": "Change Agent", "description": "for change tests" },
        "spec": {
            "harness": { "type": "mock", "executionMode": "on_demand", "config": {} },
            "model": { "management": "harness" },
            "instructions": { "system": system },
            "connectors": [],
            "triggers": [],
            "autonomy": { "level": 2 },
            "resources": { "timeoutSeconds": 30, "maxConcurrentExecutions": 1 }
        }
    })
}

async fn create_agent(env: &Env, system: &str) -> String {
    let (status, body) = call(
        env,
        "POST",
        "/api/v1/agents",
        HUMAN,
        Some(definition(system)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["id"].as_str().unwrap().to_string()
}

async fn agent_version(env: &Env, id: &str) -> i64 {
    let (status, body) = call(env, "GET", &format!("/api/v1/agents/{id}"), HUMAN, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["currentVersion"].as_i64().unwrap()
}

async fn agent_system(env: &Env, id: &str) -> String {
    let (status, body) = call(env, "GET", &format!("/api/v1/agents/{id}"), HUMAN, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["spec"]["instructions"]["system"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn set_policy(env: &Env, mode: &str, different_reviewer: bool) {
    let (status, body) = call(
        env,
        "PUT",
        "/api/v1/settings/change-review",
        HUMAN,
        Some(json!({ "mode": mode, "requireDifferentReviewer": different_reviewer })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn audit_actions(env: &Env) -> Vec<String> {
    let (status, body) = call(env, "GET", "/api/v1/audit-logs?limit=200", HUMAN, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["action"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[tokio::test]
async fn agent_versions_compare_and_restore() {
    let Some(env) = env().await else {
        return;
    };
    let id = create_agent(&env, "first").await;
    let (status, body) = call(
        &env,
        "PATCH",
        &format!("/api/v1/agents/{id}"),
        HUMAN,
        Some(json!({ "definition": definition("second"), "expectedVersion": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(agent_version(&env, &id).await, 2);

    let (status, diff) = call(
        &env,
        "GET",
        &format!("/api/v1/agents/{id}/versions/compare?from=1&to=2"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{diff}");
    assert_eq!(diff["files"][0]["path"], "agent.yaml");
    assert_eq!(diff["files"][0]["status"], "modified");
    let lines = diff["files"][0]["lines"].as_array().unwrap();
    assert!(lines
        .iter()
        .any(|line| line["op"] == "delete" && line["text"].as_str().unwrap().contains("first")));
    assert!(lines
        .iter()
        .any(|line| line["op"] == "insert" && line["text"].as_str().unwrap().contains("second")));

    // A restore against a version the caller did not see is refused.
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/versions/1/restore"),
        HUMAN,
        Some(json!({ "expectedVersion": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(agent_version(&env, &id).await, 2);

    // Restoring appends the old configuration as a new version; history is kept.
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/versions/1/restore"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(agent_version(&env, &id).await, 3);
    assert_eq!(agent_system(&env, &id).await, "first");
    let (_, versions) = call(
        &env,
        "GET",
        &format!("/api/v1/agents/{id}/versions"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(versions["items"].as_array().unwrap().len(), 3);
    assert!(audit_actions(&env)
        .await
        .contains(&"agent.version_restored".to_string()));

    // Unknown versions are 404.
    let (status, _) = call(
        &env,
        "GET",
        &format!("/api/v1/agents/{id}/versions/compare?from=9"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The automation-vs-human case from #86: an automation's proposal written against an
/// older version can never overwrite a newer human change.
#[tokio::test]
async fn automation_proposals_never_overwrite_newer_human_changes() {
    let Some(env) = env().await else {
        return;
    };
    let id = create_agent(&env, "human v1").await;
    let bot = token(&env, "bot", UserRole::Admin).await;
    set_policy(&env, "api_tokens", true).await;

    let (status, settings) = call(&env, "GET", "/api/v1/settings/change-review", &bot, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["reviewRequiredForMe"], true);
    let (_, settings) = call(&env, "GET", "/api/v1/settings/change-review", HUMAN, None).await;
    assert_eq!(settings["reviewRequiredForMe"], false);

    // The token may not change the definition or restore directly...
    let (status, body) = call(
        &env,
        "PATCH",
        &format!("/api/v1/agents/{id}"),
        &bot,
        Some(json!({ "definition": definition("bot edit") })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "review_required");
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/versions/1/restore"),
        &bot,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // ...but metadata stays editable.
    let (status, body) = call(
        &env,
        "PATCH",
        &format!("/api/v1/agents/{id}"),
        &bot,
        Some(json!({ "description": "renamed by bot" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The token proposes against version 1.
    let (status, stale) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        &bot,
        Some(json!({ "definition": definition("bot edit"), "reason": "tune prompt" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{stale}");
    assert_eq!(stale["status"], "pending");
    assert_eq!(stale["baseVersion"], 1);
    assert_eq!(stale["authorType"], "api_token");
    assert_eq!(stale["client"], "change-tests/1");
    let stale_id = stale["id"].as_str().unwrap().to_string();

    let (_, dashboard) = call(&env, "GET", "/api/v1/dashboard/summary", HUMAN, None).await;
    assert_eq!(dashboard["summary"]["pendingChanges"], 1, "{dashboard}");

    // Meanwhile a human saves version 2 directly.
    let (status, body) = call(
        &env,
        "PATCH",
        &format!("/api/v1/agents/{id}"),
        HUMAN,
        Some(json!({ "definition": definition("human v2"), "expectedVersion": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Approving the old proposal is refused and changes nothing; it stays pending.
    let (_, detail) = call(
        &env,
        "GET",
        &format!("/api/v1/change-proposals/{stale_id}"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(detail["stale"], true, "{detail}");
    assert_eq!(detail["canDecide"], true);
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{stale_id}/approve"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(agent_version(&env, &id).await, 2);
    assert_eq!(agent_system(&env, &id).await, "human v2");
    let (_, detail) = call(
        &env,
        "GET",
        &format!("/api/v1/change-proposals/{stale_id}"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(detail["proposal"]["status"], "pending");

    // A proposal against an old base is refused at submit time too.
    let (status, _) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        &bot,
        Some(json!({ "definition": definition("x"), "baseVersion": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A fresh proposal: the token cannot approve it, a human can.
    let (status, fresh) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        &bot,
        Some(json!({ "definition": definition("bot v3"), "baseVersion": 2 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{fresh}");
    let fresh_id = fresh["id"].as_str().unwrap().to_string();
    let (status, _) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{fresh_id}/approve"),
        &bot,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, approved) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{fresh_id}/approve"),
        HUMAN,
        Some(json!({ "note": "looks good" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["proposal"]["status"], "approved");
    assert_eq!(approved["proposal"]["resultVersion"], 3);
    assert_eq!(approved["proposal"]["decisionNote"], "looks good");
    assert_eq!(agent_system(&env, &id).await, "bot v3");

    // Other pending proposals for the agent are superseded.
    let (_, detail) = call(
        &env,
        "GET",
        &format!("/api/v1/change-proposals/{stale_id}"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(detail["proposal"]["status"], "superseded");
    let (_, dashboard) = call(&env, "GET", "/api/v1/dashboard/summary", HUMAN, None).await;
    assert_eq!(dashboard["summary"]["pendingChanges"], 0);

    let actions = audit_actions(&env).await;
    for action in [
        "agent.change_proposed",
        "agent.change_approved",
        "settings.change_review.updated",
    ] {
        assert!(actions.contains(&action.to_string()), "missing {action}");
    }

    let (_, list) = call(
        &env,
        "GET",
        &format!("/api/v1/change-proposals?resourceId={id}"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(list["total"], 2, "{list}");
    assert_eq!(list["items"][0]["resourceName"], "Change Agent");
}

#[tokio::test]
async fn review_for_everyone_and_different_reviewer() {
    let Some(env) = env().await else {
        return;
    };
    let id = create_agent(&env, "v1").await;
    set_policy(&env, "all", true).await;
    let (status, body) = call(
        &env,
        "PATCH",
        &format!("/api/v1/agents/{id}"),
        HUMAN,
        Some(json!({ "definition": definition("v2") })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "review_required");

    let (status, proposal) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        HUMAN,
        Some(json!({ "definition": definition("v2") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{proposal}");
    let pid = proposal["id"].as_str().unwrap().to_string();
    let (_, detail) = call(
        &env,
        "GET",
        &format!("/api/v1/change-proposals/{pid}"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(detail["canDecide"], false);
    assert_eq!(detail["canWithdraw"], true);
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{pid}/approve"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // An identical proposal is refused.
    let (status, _) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        HUMAN,
        Some(json!({ "definition": definition("v1") })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Without the different-reviewer rule the author may approve.
    set_policy(&env, "all", false).await;
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{pid}/approve"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(agent_system(&env, &id).await, "v2");

    // A restore under review is proposed as a restore.
    let (status, restore) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        HUMAN,
        Some(json!({ "restoreFrom": 1, "reason": "roll back" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{restore}");
    assert_eq!(restore["kind"], "restore");
    assert_eq!(restore["restoreFrom"], 1);
    let rid = restore["id"].as_str().unwrap();
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{rid}/approve"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(agent_system(&env, &id).await, "v1");
    assert_eq!(agent_version(&env, &id).await, 3);

    // Turning review off restores direct saves.
    set_policy(&env, "off", true).await;
    let (status, body) = call(
        &env,
        "PATCH",
        &format!("/api/v1/agents/{id}"),
        HUMAN,
        Some(json!({ "definition": definition("v4") })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Only owners change the policy, and unknown modes are refused.
    let (status, _) = call(
        &env,
        "PUT",
        "/api/v1/settings/change-review",
        HUMAN,
        Some(json!({ "mode": "sometimes" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let admin = token(&env, "policy-admin", UserRole::Admin).await;
    let (status, _) = call(
        &env,
        "PUT",
        "/api/v1/settings/change-review",
        &admin,
        Some(json!({ "mode": "off" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn concurrent_approvals_create_one_version() {
    let Some(env) = env().await else {
        return;
    };
    let id = create_agent(&env, "v1").await;
    let bot = token(&env, "racer", UserRole::Admin).await;
    let mut ids = Vec::new();
    for system in ["a", "b", "c", "d"] {
        let (status, body) = call(
            &env,
            "POST",
            &format!("/api/v1/agents/{id}/proposals"),
            &bot,
            Some(json!({ "definition": definition(system) })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        ids.push(body["id"].as_str().unwrap().to_string());
    }
    // Approving one supersedes the rest, so exactly one wins and nothing deadlocks.
    let paths: Vec<String> = ids
        .iter()
        .map(|id| format!("/api/v1/change-proposals/{id}/approve"))
        .collect();
    let (a, b, c, d) = tokio::join!(
        call(&env, "POST", &paths[0], HUMAN, None),
        call(&env, "POST", &paths[1], HUMAN, None),
        call(&env, "POST", &paths[2], HUMAN, None),
        call(&env, "POST", &paths[3], HUMAN, None),
    );
    let statuses = [a.0, b.0, c.0, d.0];
    let won = statuses
        .iter()
        .filter(|status| **status == StatusCode::OK)
        .count();
    let lost = statuses
        .iter()
        .filter(|status| **status == StatusCode::CONFLICT)
        .count();
    assert_eq!((won, lost), (1, 3), "{statuses:?}");
    assert_eq!(agent_version(&env, &id).await, 2);
}

#[tokio::test]
async fn skill_versions_proposals_and_rollback() {
    let Some(env) = env().await else {
        return;
    };
    let (status, skill) = call(
        &env,
        "POST",
        "/api/v1/skills",
        HUMAN,
        Some(json!({ "name": "Deploy", "slug": "deploy", "content": "one\n", "files": { "scripts/a.sh": "echo 1\n" } })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{skill}");
    let id = skill["id"].as_str().unwrap().to_string();
    let path = format!("/api/v1/skills/{id}");

    let (status, skill) = call(
        &env,
        "PATCH",
        &path,
        HUMAN,
        Some(json!({ "content": "two\n", "expectedVersion": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{skill}");
    assert_eq!(skill["version"], 2);
    // Saving the same content does not create a version.
    let (_, skill) = call(
        &env,
        "PATCH",
        &path,
        HUMAN,
        Some(json!({ "content": "two\n" })),
    )
    .await;
    assert_eq!(skill["version"], 2);
    // A save against an older version is refused.
    let (status, _) = call(
        &env,
        "PATCH",
        &path,
        HUMAN,
        Some(json!({ "content": "three\n", "expectedVersion": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (_, versions) = call(&env, "GET", &format!("{path}/versions"), HUMAN, None).await;
    let versions = versions.as_array().unwrap();
    assert_eq!(versions.len(), 2);
    assert!(
        versions[0].get("content").is_none(),
        "summaries carry no content"
    );
    let (_, v1) = call(&env, "GET", &format!("{path}/versions/1"), HUMAN, None).await;
    assert_eq!(v1["content"], "one\n");
    assert_eq!(v1["files"]["scripts/a.sh"], "echo 1\n");
    let (_, diff) = call(
        &env,
        "GET",
        &format!("{path}/versions/compare?from=1"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(diff["toLabel"], "version 2");
    assert_eq!(diff["files"][1]["path"], "SKILL.md");
    assert_eq!(diff["files"][1]["status"], "modified");
    assert_eq!(diff["files"][2]["status"], "unchanged");

    let (status, restored) = call(
        &env,
        "POST",
        &format!("{path}/versions/1/restore"),
        HUMAN,
        Some(json!({ "expectedVersion": 2 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["version"], 3);
    assert_eq!(restored["content"], "one\n");
    // Restoring what is already current changes nothing.
    let (status, _) = call(
        &env,
        "POST",
        &format!("{path}/versions/3/restore"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Under review, tokens propose; reviewers reject, approve; authors withdraw.
    set_policy(&env, "api_tokens", true).await;
    let bot = token(&env, "skill-bot", UserRole::Admin).await;
    let (status, body) = call(
        &env,
        "PATCH",
        &path,
        &bot,
        Some(json!({ "content": "bot\n" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = call(
        &env,
        "POST",
        &format!("{path}/versions/2/restore"),
        &bot,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let propose = |content: &'static str| {
        let env = &env;
        let bot = bot.clone();
        let path = path.clone();
        async move {
            let (status, body) = call(
                env,
                "POST",
                &format!("{path}/proposals"),
                &bot,
                Some(json!({ "content": content, "reason": "bot" })),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            body["id"].as_str().unwrap().to_string()
        }
    };
    let rejected = propose("rejected\n").await;
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{rejected}/reject"),
        HUMAN,
        Some(json!({ "note": "no" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["proposal"]["status"], "rejected");
    let (status, _) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{rejected}/withdraw"),
        &bot,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let withdrawn = propose("withdrawn\n").await;
    let (status, _) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{withdrawn}/withdraw"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "only the author withdraws");
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{withdrawn}/withdraw"),
        &bot,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["proposal"]["status"], "withdrawn");

    let approved = propose("approved\n").await;
    let (_, detail) = call(
        &env,
        "GET",
        &format!("/api/v1/change-proposals/{approved}"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(detail["resourceName"], "Deploy");
    assert_eq!(detail["diff"]["files"][1]["path"], "SKILL.md");
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{approved}/approve"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, skill) = call(&env, "GET", &path, HUMAN, None).await;
    assert_eq!(skill["version"], 4);
    assert_eq!(skill["content"], "approved\n");
    // Files are kept when a proposal leaves them out.
    assert_eq!(skill["files"]["scripts/a.sh"], "echo 1\n");

    let (_, pending) = call(
        &env,
        "GET",
        "/api/v1/change-proposals?status=pending&resourceType=skill",
        HUMAN,
        None,
    )
    .await;
    assert_eq!(pending["total"], 0, "{pending}");
    let actions = audit_actions(&env).await;
    for action in [
        "skill.version_restored",
        "skill.change_proposed",
        "skill.change_rejected",
        "skill.change_withdrawn",
        "skill.change_approved",
    ] {
        assert!(actions.contains(&action.to_string()), "missing {action}");
    }

    // Deleting the skill removes its proposals.
    set_policy(&env, "off", true).await;
    let (status, _) = call(&env, "DELETE", &path, HUMAN, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, all) = call(
        &env,
        "GET",
        &format!("/api/v1/change-proposals?resourceId={id}"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(all["total"], 0);
}

#[tokio::test]
async fn proposals_follow_resource_visibility() {
    let Some(env) = env().await else {
        return;
    };
    let alice = token(&env, "alice", UserRole::Operator).await;
    let bob = token(&env, "bob", UserRole::Operator).await;
    let (status, agent) = call(
        &env,
        "POST",
        "/api/v1/agents",
        &alice,
        Some(definition("alice")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let id = agent["id"].as_str().unwrap().to_string();
    let agent_id = Uuid::parse_str(&id).unwrap();
    env.store
        .set_resource_visibility(env.org_id, "agents", agent_id, "private", None)
        .await
        .unwrap();

    let (status, proposal) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        &alice,
        Some(json!({ "definition": definition("alice 2") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{proposal}");
    let pid = proposal["id"].as_str().unwrap().to_string();

    let (_, list) = call(&env, "GET", "/api/v1/change-proposals", &bob, None).await;
    assert_eq!(list["total"], 0, "{list}");
    for (method, path) in [
        ("GET", format!("/api/v1/change-proposals/{pid}")),
        ("POST", format!("/api/v1/change-proposals/{pid}/approve")),
        ("POST", format!("/api/v1/change-proposals/{pid}/reject")),
        ("POST", format!("/api/v1/agents/{id}/proposals")),
        (
            "GET",
            format!("/api/v1/agents/{id}/versions/compare?from=1"),
        ),
        ("POST", format!("/api/v1/agents/{id}/versions/1/restore")),
    ] {
        let body = (method == "POST").then(|| json!({ "definition": definition("bob") }));
        let (status, _) = call(&env, method, &path, &bob, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
    }
    let (_, dashboard) = call(&env, "GET", "/api/v1/dashboard/summary", &bob, None).await;
    assert_eq!(dashboard["summary"]["pendingChanges"], 0);

    // Alice sees it, but an operator cannot decide changes.
    let (_, list) = call(&env, "GET", "/api/v1/change-proposals", &alice, None).await;
    assert_eq!(list["total"], 1);
    let (status, _) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{pid}/approve"),
        &alice,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // The owner can.
    let (_, list) = call(&env, "GET", "/api/v1/change-proposals", HUMAN, None).await;
    assert_eq!(list["total"], 1);
}

#[tokio::test]
async fn imports_are_gated_by_the_review_policy() {
    let Some(env) = env().await else {
        return;
    };
    let id = create_agent(&env, "imported v1").await;
    let bot = token(&env, "importer", UserRole::Admin).await;
    let (status, yaml) = {
        let response = env
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/export/agents/{id}?format=yaml"))
                    .header("authorization", format!("Bearer {bot}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).to_string())
    };
    assert_eq!(status, StatusCode::OK, "{yaml}");
    assert!(yaml.contains("imported v1"));
    set_policy(&env, "api_tokens", true).await;
    let response = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/import?mode=update")
                .header("authorization", format!("Bearer {bot}"))
                .header("content-type", "application/yaml")
                .header("x-orbit-filename", "agent.yaml")
                .body(Body::from(yaml.replace("imported v1", "imported v2")))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).to_string();
    assert!(!status.is_success(), "{status}: {text}");
    assert!(text.contains("review"), "{text}");
    assert_eq!(agent_version(&env, &id).await, 1);
    assert_eq!(agent_system(&env, &id).await, "imported v1");
}

/// Name, description and labels are edited in place and never reviewed: approvals and
/// restores keep the current values instead of the ones stored with a proposal or version.
#[tokio::test]
async fn approvals_and_restores_keep_current_metadata() {
    let Some(env) = env().await else {
        return;
    };
    let id = create_agent(&env, "v1").await;
    let bot = token(&env, "meta-bot", UserRole::Admin).await;
    let (status, proposal) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        &bot,
        Some(json!({ "definition": definition("v2") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{proposal}");
    let pid = proposal["id"].as_str().unwrap().to_string();

    // A rename after the proposal...
    let (status, body) = call(
        &env,
        "PATCH",
        &format!("/api/v1/agents/{id}"),
        HUMAN,
        Some(json!({ "name": "Renamed Agent" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // ...does not show as part of the change, and survives the approval.
    let (_, detail) = call(
        &env,
        "GET",
        &format!("/api/v1/change-proposals/{pid}"),
        HUMAN,
        None,
    )
    .await;
    let changed: Vec<&str> = detail["diff"]["files"][0]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|line| line["op"] != "equal")
        .map(|line| line["text"].as_str().unwrap())
        .collect();
    assert!(
        changed.iter().all(|text| !text.contains("name:")),
        "{changed:?}"
    );
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{pid}/approve"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, agent) = call(&env, "GET", &format!("/api/v1/agents/{id}"), HUMAN, None).await;
    assert_eq!(agent["name"], "Renamed Agent");
    assert_eq!(agent["spec"]["instructions"]["system"], "v2");

    // A restore brings back the configuration, not the old name.
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/versions/1/restore"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "Renamed Agent");
    assert_eq!(agent_system(&env, &id).await, "v1");
    // Restoring what is already current changes nothing.
    let (status, body) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/versions/1/restore"),
        HUMAN,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(agent_version(&env, &id).await, 3);
}

#[tokio::test]
async fn tokens_cannot_switch_review_off_and_bad_queries_use_the_envelope() {
    let Some(env) = env().await else {
        return;
    };
    let id = create_agent(&env, "v1").await;
    // An owner's token may turn review on, but not off again.
    let owner_bot = {
        let user = env
            .store
            .ensure_user(env.org_id, "human@changes.test", "Human", UserRole::Owner)
            .await
            .unwrap();
        let issued = orbit_security::issue_api_token();
        env.store
            .create_api_token(
                env.org_id,
                user.id,
                "owner-bot",
                &issued.prefix,
                &issued.hash,
                &[],
                None,
            )
            .await
            .unwrap();
        issued.token
    };
    let (status, body) = call(
        &env,
        "PUT",
        "/api/v1/settings/change-review",
        &owner_bot,
        Some(json!({ "mode": "api_tokens" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        &env,
        "PUT",
        "/api/v1/settings/change-review",
        &owner_bot,
        Some(json!({ "mode": "off" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (_, policy) = call(&env, "GET", "/api/v1/settings/change-review", HUMAN, None).await;
    assert_eq!(policy["mode"], "api_tokens");

    for query in ["", "?from=abc"] {
        let (status, body) = call(
            &env,
            "GET",
            &format!("/api/v1/agents/{id}/versions/compare{query}"),
            HUMAN,
            None,
        )
        .await;
        assert!(status.is_client_error(), "{status}");
        assert!(body["error"]["code"].is_string(), "{body}");
    }
}

/// E15: an operator who may use a team's agent or skill (team member, agents:write) can
/// propose a change for review, but cannot decide it.
#[tokio::test]
async fn team_members_may_propose_but_not_decide() {
    let Some(env) = env().await else {
        return;
    };
    let carol = token(&env, "carol", UserRole::Operator).await;
    let carol_id = env
        .store
        .ensure_user(
            env.org_id,
            "carol@changes.test",
            "carol",
            UserRole::Operator,
        )
        .await
        .unwrap()
        .id;
    let team = env
        .store
        .ensure_default_access_team(env.org_id)
        .await
        .unwrap();
    env.store
        .upsert_team_member(team.id, carol_id, "member")
        .await
        .unwrap();

    let id = create_agent(&env, "owned by the team").await;
    env.store
        .set_resource_visibility(
            env.org_id,
            "agents",
            Uuid::parse_str(&id).unwrap(),
            "team",
            Some(team.id),
        )
        .await
        .unwrap();
    let (status, skill) = call(
        &env,
        "POST",
        "/api/v1/skills",
        HUMAN,
        Some(json!({ "name": "Team skill", "slug": "team-skill", "content": "one\n" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{skill}");
    let skill_id = skill["id"].as_str().unwrap().to_string();
    env.store
        .set_resource_visibility(
            env.org_id,
            "skills",
            Uuid::parse_str(&skill_id).unwrap(),
            "team",
            Some(team.id),
        )
        .await
        .unwrap();

    // Carol cannot edit the agent directly…
    let (status, _) = call(
        &env,
        "PATCH",
        &format!("/api/v1/agents/{id}"),
        &carol,
        Some(json!({ "definition": definition("direct edit") })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // …but may propose changes to the agent and the skill.
    let (status, proposal) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        &carol,
        Some(json!({ "definition": definition("proposed by carol") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{proposal}");
    let (status, skill_proposal) = call(
        &env,
        "POST",
        &format!("/api/v1/skills/{skill_id}/proposals"),
        &carol,
        Some(json!({ "content": "two\n" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{skill_proposal}");

    // Deciding still needs manage access and approvals:decide.
    let pid = proposal["id"].as_str().unwrap();
    let (status, _) = call(
        &env,
        "POST",
        &format!("/api/v1/change-proposals/{pid}/approve"),
        &carol,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, detail) = call(
        &env,
        "GET",
        &format!("/api/v1/change-proposals/{pid}"),
        &carol,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["canDecide"], false);
    assert_eq!(detail["canWithdraw"], true);

    // A viewer of the team may not propose.
    let vera = token(&env, "vera", UserRole::Operator).await;
    let vera_id = env
        .store
        .ensure_user(env.org_id, "vera@changes.test", "vera", UserRole::Operator)
        .await
        .unwrap()
        .id;
    env.store
        .upsert_team_member(team.id, vera_id, "viewer")
        .await
        .unwrap();
    let (status, _) = call(
        &env,
        "POST",
        &format!("/api/v1/agents/{id}/proposals"),
        &vera,
        Some(json!({ "definition": definition("proposed by vera") })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
