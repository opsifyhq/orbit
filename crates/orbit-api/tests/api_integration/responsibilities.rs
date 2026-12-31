//! Owned responsibilities over HTTP (#738, ADR 0025): versions, what the owner may
//! do when a version is written and again for every occurrence, and the schedule
//! that only the responsibility itself can start or stop.

use super::*;
use orbit_api::background::dispatch_occurrence;

/// A responsibility that reports every hour through `agent`.
/// `tell` is who hears of repeated failures.
pub(super) fn report(name: &str, agent: Uuid, connections: &[Uuid], tell: Uuid) -> Value {
    json!({
        "contract": 1,
        "name": name,
        "actor": { "kind": "agent", "id": agent },
        "subjects": [],
        "goal": { "kind": "report", "title": name, "sections": ["Failed runs"], "windowHours": 24 },
        "evidence": [{ "id": "report", "evaluator": "artifact_stored.v1" }],
        "actions": [],
        "connections": connections,
        "occurs": { "by": "cadence", "cron": "0 * * * *", "timezone": "Europe/Amsterdam" },
        "budgets": { "attemptsPerOccurrence": 2, "minutesPerAttempt": 30, "occurrencesPerDay": 24 },
        "escalation": { "afterFailures": 3, "notify": [{ "kind": "user", "id": tell }] },
        "retention": { "historyDays": 365 }
    })
}

pub(super) fn with(mut spec: Value, pointer: &str, value: Value) -> Value {
    *spec.pointer_mut(pointer).expect(pointer) = value;
    spec
}

pub(super) async fn create(app: &TestApp, token: &str, spec: Value) -> (StatusCode, Value) {
    send(
        &app.router,
        auth_post("/api/v1/responsibilities", token, json!({ "spec": spec })),
    )
    .await
}

pub(super) fn id_of(body: &Value) -> Uuid {
    body["responsibility"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{body}"))
        .parse()
        .unwrap()
}

/// Make the schedule due and wait for its occurrence. A claim in another test may
/// hold the schedule for a moment, and a claim skips what is locked.
pub(super) async fn occur(app: &TestApp, id: Uuid) {
    let moved = sqlx::query(
        "UPDATE responsibilities SET next_occurrence_at = now() - interval '30 seconds' WHERE id = $1",
    )
    .bind(id)
    .execute(app.store.pool())
    .await
    .unwrap();
    assert_eq!(moved.rows_affected(), 1);
    for _ in 0..500 {
        app.store.claim_due_responsibilities(1000).await.unwrap();
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM responsibility_occurrences WHERE responsibility_id = $1 AND outcome IS NULL",
        )
        .bind(id)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
        if waiting == 1 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the schedule was never claimed");
}

/// One occurrence, taken through the dispatcher: what became of it.
pub(super) async fn occurrence(app: &TestApp, id: Uuid) -> &'static str {
    occur(app, id).await;
    let pending = app
        .store
        .next_pending_occurrence(Some(app.org_id))
        .await
        .unwrap()
        .expect("an occurrence waits");
    assert_eq!(pending.responsibility_id, id);
    dispatch_occurrence(&app.state, pending).await.unwrap()
}

pub(super) async fn history(app: &TestApp, token: &str, id: Uuid) -> Vec<Value> {
    let (status, body) = send(
        &app.router,
        auth_get(&format!("/api/v1/responsibilities/{id}/occurrences"), token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // `occur` makes an occurrence due half a minute ago. When a full hour lies in
    // that half minute the schedule has a real occurrence too, which the claim
    // records as missed. It is not what these tests dispatch, so it is left out
    // (seen on main at a460899f, at 07:00:00).
    body.as_array()
        .unwrap()
        .iter()
        .filter(|occurrence| occurrence["reason"] != "missed_tick")
        .cloned()
        .collect()
}

pub(super) async fn work(app: &TestApp, token: &str, id: Uuid) -> Vec<Value> {
    let (status, body) = send(
        &app.router,
        auth_get(&format!("/api/v1/responsibilities/{id}/work"), token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_array().unwrap().clone()
}

pub(super) async fn act(app: &TestApp, token: &str, id: Uuid, action: &str) -> (StatusCode, Value) {
    send(
        &app.router,
        auth_post(
            &format!("/api/v1/responsibilities/{id}/{action}"),
            token,
            json!({}),
        ),
    )
    .await
}

fn first_detail(body: &Value) -> (String, String) {
    let detail = &body["error"]["details"][0];
    (
        detail["path"].as_str().unwrap_or_default().to_owned(),
        detail["message"].as_str().unwrap_or_default().to_owned(),
    )
}

#[tokio::test]
async fn a_responsibility_is_versioned_paused_and_retired_over_http() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _stored_reports_off = without_stored_reports(&app).await;
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "duty").await;
    let spec = report("Hourly failures", app.agent_id, &[], owner.id);

    // The organization and the owner default to the caller's.
    let (status, created) = create(&app, &token, spec.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = id_of(&created);
    let duty = &created["responsibility"];
    assert_eq!(duty["state"], "active");
    assert_eq!(duty["currentVersion"], 1);
    assert_eq!(duty["ownerUserId"], json!(owner.id));
    assert!(duty["nextOccurrenceAt"].is_string(), "{duty}");
    assert_eq!(created["runsWork"], false);
    assert_eq!(created["current"]["spec"]["tenant"], json!(app.org_id));
    assert_eq!(created["current"]["spec"]["owner"], json!(owner.id));
    let digest = created["current"]["digest"].as_str().unwrap().to_owned();
    assert_eq!(digest.len(), 64);

    // What is refused, and where.
    for (bad, path, says) in [
        (
            with(spec.clone(), "/contract", json!(2)),
            "spec.contract",
            "not supported",
        ),
        (
            with(spec.clone(), "/budgets/attemptsPerOccurrence", json!(0)),
            "spec.budgets.attemptsPerOccurrence",
            "between one and ten",
        ),
        (
            with(spec.clone(), "/occurs/cron", json!("every day")),
            "spec.occurs",
            "",
        ),
        (
            // A seconds field: frozen versions may hold one, new versions may not.
            with(spec.clone(), "/occurs/cron", json!("0 0 * * * *")),
            "spec.occurs",
            "5-field",
        ),
        (
            with(spec.clone(), "/actor/id", json!(Uuid::now_v7())),
            "spec.actor",
            "does not exist",
        ),
        (
            with(spec.clone(), "/connections", json!([Uuid::now_v7()])),
            "spec.connections",
            "does not exist",
        ),
        (
            with(
                spec.clone(),
                "/escalation/notify",
                json!([{ "kind": "user", "id": Uuid::now_v7() }]),
            ),
            "spec.escalation.notify",
            "of this organization",
        ),
    ] {
        let (status, body) = create(&app, &token, with(bad, "/name", json!("Refused"))).await;
        assert_envelope(
            status,
            &body,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
        );
        let (at, message) = first_detail(&body);
        assert_eq!(at, path, "{body}");
        assert!(message.contains(says), "{message}");
    }
    // Another organization's name on it, or a field nobody defined.
    let mut foreign = spec.clone();
    foreign["tenant"] = json!(Uuid::now_v7());
    foreign["name"] = json!("Refused");
    let (status, body) = create(&app, &token, foreign).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(first_detail(&body).0, "spec.tenant");
    let mut unknown = spec.clone();
    unknown["permissions"] = json!(["*"]);
    let (status, body) = create(&app, &token, unknown).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    // The name is taken while the first one is not retired.
    let (status, body) = create(&app, &token, spec.clone()).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    let (_, listed) = send(&app.router, auth_get("/api/v1/responsibilities", &token)).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 1, "{listed}");

    // Two people edit version 1. The second is told, and nothing of theirs is kept.
    let versions = format!("/api/v1/responsibilities/{id}/versions");
    let daily = with(spec.clone(), "/occurs/cron", json!("0 6 * * *"));
    let (status, second) = send(
        &app.router,
        auth_post(
            &versions,
            &token,
            json!({ "expectedVersion": 1, "spec": daily }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["responsibility"]["currentVersion"], 2);
    assert_ne!(second["current"]["digest"], json!(digest));
    let weekly = with(spec.clone(), "/occurs/cron", json!("0 6 * * 1"));
    let (status, body) = send(
        &app.router,
        auth_post(
            &versions,
            &token,
            json!({ "expectedVersion": 1, "spec": weekly }),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("current version is 2"));
    let (_, all) = send(&app.router, auth_get(&versions, &token)).await;
    assert_eq!(
        all.as_array()
            .unwrap()
            .iter()
            .map(|v| v["version"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [2, 1]
    );
    // Version 1 reads as it was written.
    let (_, first) = send(&app.router, auth_get(&format!("{versions}/1"), &token)).await;
    assert_eq!(first["digest"], json!(digest));
    assert_eq!(first["spec"]["occurs"]["cron"], "0 * * * *");
    let (status, _) = send(&app.router, auth_get(&format!("{versions}/3"), &token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Its cadence is its own: no trigger of the organization carries it, so nothing
    // that starts, stops, copies or deletes a trigger touches it.
    let (_, before) = send(&app.router, auth_get("/api/v1/triggers", &token)).await;
    let (status, body) = act(&app, &token, id, "pause").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["responsibility"]["state"], "paused");
    assert!(body["responsibility"]["nextOccurrenceAt"].is_null());
    let (_, after) = send(&app.router, auth_get("/api/v1/triggers", &token)).await;
    assert_eq!(before["items"], after["items"]);
    for trigger in after["items"].as_array().unwrap() {
        assert_ne!(trigger["config"]["cron"], "0 6 * * *", "{trigger}");
    }
    let (_, body) = act(&app, &token, id, "resume").await;
    assert_eq!(body["responsibility"]["state"], "active");
    assert!(body["responsibility"]["nextOccurrenceAt"].is_string());

    // Retired is final.
    let (status, body) = act(&app, &token, id, "retire").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["responsibility"]["state"], "retired");
    assert!(body["responsibility"]["retiredAt"].is_string());
    for action in ["resume", "pause"] {
        let (status, body) = act(&app, &token, id, action).await;
        assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    }
    let (status, body) = send(
        &app.router,
        auth_post(
            &versions,
            &token,
            json!({ "expectedVersion": 2, "spec": spec }),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    let (status, _) = act(&app, &token, id, "retire").await;
    assert_eq!(status, StatusCode::OK);
    // Its versions stay readable.
    let (status, first) = send(&app.router, auth_get(&format!("{versions}/1"), &token)).await;
    assert_eq!((status, &first["digest"]), (StatusCode::OK, &json!(digest)));

    // Who did what is in the audit log, once each.
    for (action, count) in [
        ("responsibility.created", 1),
        ("responsibility.versioned", 1),
        ("responsibility.paused", 1),
        ("responsibility.resumed", 1),
        ("responsibility.retired", 1),
    ] {
        let rows = app
            .store
            .list_audit_logs(app.org_id, 10, None, Some(action))
            .await
            .unwrap();
        assert_eq!(rows.0.len(), count, "{action}");
    }
    // A viewer reads and does not write; an id nobody has is not found.
    let viewer = app
        .store
        .ensure_user(app.org_id, "viewer@duty.test", "Viewer", UserRole::Viewer)
        .await
        .unwrap();
    let viewer_token = token_for(&app.store, app.org_id, viewer.id, "viewer").await;
    let (status, body) = create(
        &app,
        &viewer_token,
        report("Refused", app.agent_id, &[], owner.id),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = act(&app, &viewer_token, id, "pause").await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/responsibilities/{}", Uuid::now_v7()),
            &token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn what_the_owner_may_do_is_checked_when_written_and_for_every_occurrence() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _stored_reports_off = without_stored_reports(&app).await;
    let admin = owner_user(&app).await;
    let admin_token = token_for(&app.store, app.org_id, admin.id, "admin").await;
    let bob = operator(&app, "bob@duty.test").await;
    let token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let carol = operator(&app, "carol@duty.test").await;
    let carol_token = token_for(&app.store, app.org_id, carol.id, "carol").await;
    // The admin's connection, private to the admin.
    let connection = webhook_connection(&app, "Reports", admin.id).await;
    let spec = report("Bob's report", app.agent_id, &[connection], admin.id);

    // Bob may not use the connection, and may not make somebody else the owner.
    let (status, body) = create(&app, &token, spec.clone()).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert_eq!(first_detail(&body).0, "spec.connections");
    let mut for_carol = report("Carol's report", app.agent_id, &[], admin.id);
    for_carol["owner"] = json!(carol.id);
    let (status, body) = create(&app, &token, for_carol.clone()).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    // An admin may, and the owner's permissions are the ones that count: Carol may
    // not use the private connection either, whoever asks.
    for_carol["connections"] = json!([connection]);
    let (status, body) = create(&app, &admin_token, for_carol).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert!(app
        .store
        .list_responsibilities(app.org_id)
        .await
        .unwrap()
        .is_empty());

    share_org(&app, "connections", connection).await;
    let (status, created) = create(&app, &token, spec.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = id_of(&created);
    // Carol cannot change it. Whether she sees it depends on team isolation, a
    // setting of the whole database that other tests switch: hidden (404) or
    // refused (403), never done.
    let (status, _) = send(
        &app.router,
        auth_get(&format!("/api/v1/responsibilities/{id}"), &carol_token),
    )
    .await;
    assert!(
        matches!(status, StatusCode::OK | StatusCode::NOT_FOUND),
        "{status}"
    );
    for request in [
        auth_post(
            &format!("/api/v1/responsibilities/{id}/retire"),
            &carol_token,
            json!({}),
        ),
        auth_post(
            &format!("/api/v1/responsibilities/{id}/pause"),
            &carol_token,
            json!({}),
        ),
        auth_post(
            &format!("/api/v1/responsibilities/{id}/versions"),
            &carol_token,
            json!({ "expectedVersion": 1, "spec": spec }),
        ),
    ] {
        let (status, body) = send(&app.router, request).await;
        assert!(
            matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "{status} {body}"
        );
    }
    let unchanged = app.store.get_responsibility(app.org_id, id).await.unwrap();
    assert_eq!(
        (unchanged.state.as_str(), unchanged.current_version),
        ("active", 1)
    );

    // An admin edits it without naming an owner: Bob stays the owner.
    let (status, edited) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/responsibilities/{id}/versions"),
            &admin_token,
            json!({ "expectedVersion": 1, "spec": spec }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["responsibility"]["ownerUserId"], json!(bob.id));
    assert_eq!(edited["current"]["spec"]["owner"], json!(bob.id));

    // Every check passes: the occurrence is recorded with its version and nothing
    // runs, because this release runs no work contract.
    let runs = execution_count(app.store.pool(), app.agent_id).await;
    assert_eq!(occurrence(&app, id).await, "work_contracts_not_run");
    // It is work (#739): admitted once with the occurrence as its key, held to the
    // version and the owner, and closed as refused in the same step. No attempt.
    let admitted = work(&app, &token, id).await;
    assert_eq!(admitted.len(), 1, "{admitted:?}");
    let piece = &admitted[0];
    assert_eq!(piece["state"], "settled");
    assert_eq!(piece["outcome"], "refused");
    assert_eq!(piece["reason"], "work_contracts_not_run");
    assert_eq!(piece["source"], json!(format!("cadence:{id}")));
    assert_eq!(piece["sourceRef"]["kind"], "cadence");
    assert_eq!(piece["responsibilityVersion"], 2);
    assert_eq!(piece["ownerUserId"], json!(bob.id));
    assert_eq!(
        (&piece["attempts"], &piece["generation"]),
        (&json!(0), &json!(0))
    );
    let work_id = piece["id"].as_str().unwrap();
    let (status, detail) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/responsibilities/{id}/work/{work_id}"),
            &token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["attempts"], json!([]));
    let transitions = detail["transitions"].as_array().unwrap();
    assert_eq!(transitions.len(), 1);
    assert_eq!(transitions[0]["event"], "admit");
    assert_eq!(transitions[0]["toState"], "settled");
    assert_eq!(transitions[0]["reason"], "work_contracts_not_run");
    // The occurrence in its history is the same instant as the work's key.
    let recorded = history(&app, &token, id).await;
    let at = |text: &Value| chrono::DateTime::parse_from_rfc3339(text.as_str().unwrap()).unwrap();
    assert_eq!(at(&recorded[0]["scheduledAt"]), at(&piece["occurrence"]));
    // Work of another responsibility is not found under this one.
    let (status, body) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/responsibilities/{}/work/{work_id}", Uuid::now_v7()),
            &token,
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    let (status, body) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/responsibilities/{id}/work/{}", Uuid::now_v7()),
            &token,
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");

    // Each thing the owner can lose, lost and given back in turn. The same version,
    // the same schedule: only what is true now differs.
    let org = app.org_id;
    let store = &app.store;
    make_private(store, org, "connections", connection, admin.id).await;
    assert_eq!(occurrence(&app, id).await, "connection_revoked");
    // Resuming is acting again, so it is refused while the connection is out of reach.
    let (status, _) = act(&app, &token, id, "pause").await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = act(&app, &token, id, "resume").await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    share_org(&app, "connections", connection).await;
    let (status, _) = act(&app, &token, id, "resume").await;
    assert_eq!(status, StatusCode::OK);

    store
        .set_user_status(org, bob.id, "disabled")
        .await
        .unwrap();
    assert_eq!(occurrence(&app, id).await, "owner_lost");
    store.set_user_status(org, bob.id, "active").await.unwrap();

    store
        .set_user_role(org, bob.id, UserRole::Viewer)
        .await
        .unwrap();
    assert_eq!(occurrence(&app, id).await, "permission_revoked");
    store
        .set_user_role(org, bob.id, UserRole::Operator)
        .await
        .unwrap();

    make_private(store, org, "agents", app.agent_id, admin.id).await;
    assert_eq!(occurrence(&app, id).await, "permission_revoked");
    share_org(&app, "agents", app.agent_id).await;

    store
        .set_agent_status(org, app.agent_id, orbit_domain::AgentStatus::Paused)
        .await
        .unwrap();
    assert_eq!(occurrence(&app, id).await, "actor_inactive");
    store
        .set_agent_status(org, app.agent_id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    // This one through the scheduler's own tick.
    occur(&app, id).await;
    orbit_api::background::responsibility_tick(&app.state, Some(org))
        .await
        .unwrap();
    assert_eq!(
        history(&app, &token, id).await[0]["reason"],
        "work_contracts_not_run"
    );
    // An occurrence that a check stopped is not work: only the two that passed are.
    assert_eq!(work(&app, &token, id).await.len(), 2);

    // The connection it names cannot be deleted from under it. (Deleting an agent
    // over HTTP archives it, which the check above answers; the permanent delete
    // is refused in the store tests.)
    let (status, body) = send(
        &app.router,
        auth_delete(&format!("/api/v1/connections/{connection}"), &admin_token),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    assert!(
        body.to_string().contains("responsibility Bob's report"),
        "{body}"
    );

    // Paused while the dispatcher holds an occurrence: the occurrence is ended by
    // the dispatcher, with the reason, and not started.
    occur(&app, id).await;
    let held = store
        .next_pending_occurrence(Some(org))
        .await
        .unwrap()
        .unwrap();
    let (status, _) = act(&app, &token, id, "pause").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        dispatch_occurrence(&app.state, held).await.unwrap(),
        "responsibility_paused"
    );
    let (status, _) = act(&app, &token, id, "resume").await;
    assert_eq!(status, StatusCode::OK);
    // Retired with an occurrence waiting, as after a restart: nothing is left to run.
    occur(&app, id).await;
    let (status, _) = act(&app, &token, id, "retire").await;
    assert_eq!(status, StatusCode::OK);
    assert!(store
        .next_pending_occurrence(Some(org))
        .await
        .unwrap()
        .is_none());

    // The history says what happened to each, newest first, all with version 2.
    let occurrences = history(&app, &token, id).await;
    let reasons: Vec<&str> = occurrences
        .iter()
        .map(|occurrence| occurrence["reason"].as_str().unwrap())
        .collect();
    assert_eq!(
        reasons,
        [
            "responsibility_retired",
            "responsibility_paused",
            "work_contracts_not_run",
            "actor_inactive",
            "permission_revoked",
            "permission_revoked",
            "owner_lost",
            "connection_revoked",
            "work_contracts_not_run",
        ]
    );
    for occurrence in &occurrences {
        assert_eq!(occurrence["version"], 2);
        assert_eq!(occurrence["outcome"], "skipped");
        assert!(occurrence["runId"].is_null());
    }
    // Nothing ran, and each occurrence the dispatcher ended is in the audit log.
    assert_eq!(execution_count(store.pool(), app.agent_id).await, runs);
    let (audited, _) = store
        .list_audit_logs(org, 50, None, Some("responsibility.occurrence_skipped"))
        .await
        .unwrap();
    assert_eq!(audited.len(), 8);
}

async fn deployment_spec(app: &TestApp, owner: Uuid, source: Uuid) -> Value {
    use orbit_contracts::operations::investigation::{READS, RESOURCES};
    let connector = app
        .store
        .get_connector_by_slug(app.org_id, "kubernetes")
        .await
        .unwrap()
        .unwrap();
    let config = json!({"apiServer":"https://k8s.example.test:6443","namespaces":["shop"],"allowedResources":RESOURCES});
    let connection = app
        .store
        .create_connection(
            app.org_id,
            connector.id,
            "readiness",
            &config,
            &[],
            None,
            Some(owner),
        )
        .await
        .unwrap();
    let mut spec: Value = serde_json::from_str(include_str!(
        "../../../orbit-contracts/tests/fixtures/responsibility-v1/health-investigation.json"
    ))
    .unwrap();
    spec["tenant"] = json!(app.org_id);
    spec["owner"] = json!(owner);
    spec["subjects"][0]["resource"]["tenant"] = json!(app.org_id);
    spec["actor"] = json!({"kind":"agent","id":app.agent_id});
    spec["occurs"]["source"] = json!(source);
    spec["connections"] = json!([connection.id]);
    spec["escalation"]["notify"][0]["id"] = json!(owner);
    spec["actions"] =
        json!(READS.map(|cap| json!({"capability":cap,"effect":"read","approvalRequired":false})));
    spec
}

#[tokio::test]
async fn deployment_binding_reserves_only_the_current_non_retired_version() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "bind").await;
    let profile = d2_profile(&app, "reader").await;
    let source = Uuid::now_v7();
    let mut spec = deployment_spec(&app, owner.id, source).await;
    let create_duty = |spec| create(&app, &token, spec);
    let bind = |id: Uuid, version: i32| {
        send(
            &app.router,
            auth_post(
                &format!("/api/v1/responsibilities/{id}/observe-deployment"),
                &token,
                json!({"version":version,"profileId":profile}),
            ),
        )
    };
    let mut unrelated = spec.clone();
    unrelated["name"] = json!("Other reads");
    unrelated["actions"] =
        json!([{"capability":"kubernetes.pods.list","effect":"read","approvalRequired":false}]);
    let (status, other) = create_duty(unrelated).await;
    assert_eq!(status, StatusCode::CREATED, "{other}");
    assert_eq!(bind(id_of(&other), 1).await.0, StatusCode::BAD_REQUEST);

    let (_, first) = create_duty(spec.clone()).await;
    let id = id_of(&first);
    assert_eq!(bind(id, 1).await.1, json!(source));
    // Simulate the pre-upgrade registration that the new API refuses to
    // create. The shared authority view must also deny this existing source.
    let mut tx = app.store.pool().begin().await.unwrap();
    sqlx::query("UPDATE deployment_duties SET responsibility_id=$2 WHERE source_id=$1")
        .bind(source)
        .bind(id_of(&other))
        .execute(&mut *tx)
        .await
        .unwrap();
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM active_deployment_duties WHERE source_id=$1)",
    )
    .bind(source)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(!active);
    tx.rollback().await.unwrap();
    assert_eq!(act(&app, &token, id, "pause").await.0, StatusCode::OK);
    let mut competing = spec.clone();
    competing["name"] = json!("Competing duty");
    competing["occurs"]["source"] = json!(Uuid::now_v7());
    let (_, other) = create_duty(competing).await;
    let other = id_of(&other);
    assert_eq!(bind(other, 1).await.0, StatusCode::CONFLICT);
    assert_eq!(act(&app, &token, id, "resume").await.0, StatusCode::OK);
    let versions = format!("/api/v1/responsibilities/{id}/versions");
    for version in [2, 3] {
        let next = Uuid::now_v7();
        spec["occurs"]["source"] = json!(next);
        if version == 3 {
            spec["subjects"][0]["resource"]["uid"] = json!(Uuid::now_v7());
        }
        let (status, body) = send(
            &app.router,
            auth_post(
                &versions,
                &token,
                json!({"expectedVersion":version-1,"spec":spec}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(bind(id, version).await.1, json!(next));
        assert!(app
            .store
            .deployment_version(app.org_id, source)
            .await
            .is_err());
        let progress = app
            .store
            .deployment_progress(app.org_id, source)
            .await
            .unwrap();
        assert_eq!(progress["active"], false);
        assert_eq!(progress["stale"], true);
        assert_eq!(progress["version"], 1);
    }
    // Replacement frees the old UID. Retirement frees the new UID, even for
    // simultaneous attempts by two other responsibilities.
    assert_eq!(bind(other, 1).await.0, StatusCode::OK);
    assert_eq!(act(&app, &token, id, "retire").await.0, StatusCode::OK);
    let mut contenders = vec![];
    for name in ["next", "rival"] {
        spec["name"] = json!(name);
        spec["occurs"]["source"] = json!(Uuid::now_v7());
        contenders.push(id_of(&create_duty(spec.clone()).await.1));
    }
    let (a, b) = tokio::join!(bind(contenders[0], 1), bind(contenders[1], 1));
    assert!(matches!(
        (a.0, b.0),
        (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)
    ));
}

#[tokio::test]
async fn a_bound_deployment_opens_one_investigation_across_takeover() {
    use orbit_contracts::intake::{
        Admission, Admitted, Batch, Order, Position, Record, Revision, Scope,
        INTAKE_CONTRACT_VERSION,
    };
    use orbit_contracts::operations::investigation::{Attempt, Evidence, RESOURCES};
    use orbit_contracts::operations::readiness::{ObservationLease, ReadFailure};
    use orbit_store::intake::IntakeWorker;
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "observe").await;
    let source = Uuid::now_v7();
    let profile = d2_profile(&app, "reader").await;
    let spec = deployment_spec(&app, owner.id, source).await;
    let connection: Uuid = serde_json::from_value(spec["connections"][0].clone()).unwrap();
    let uid = spec["subjects"][0]["resource"]["uid"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, created) = create(&app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = id_of(&created);
    let path = format!("/api/v1/responsibilities/{id}/observe-deployment");
    for _ in 0..2 {
        let (status, body) = send(
            &app.router,
            auth_post(&path, &token, json!({"version":1,"profileId":profile})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!(source));
    }
    let issued = orbit_security::issue_worker_token();
    let token_id = app
        .store
        .create_worker_token(
            app.org_id,
            Some(profile),
            "observer",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap()
        .id;
    let w = IntakeWorker {
        org_id: app.org_id,
        profile_id: Some(profile),
        token_id,
    };
    let take = |who| app.store.acquire_intake_lease(&w, source, who, 60);
    let lease = take("first").await.unwrap().unwrap().0;
    assert!(take("second").await.unwrap().is_none());
    let now = chrono::Utc::now().timestamp();
    let sample = |generation, after, at: i64, since: i64, namespace: &str| Batch {
        contract: INTAKE_CONTRACT_VERSION,
        tenant: app.org_id,
        source,
        scope: Scope::Changes,
        order: Order::Reader { generation, after },
        gap: None,
        checkpoint: Some(Position(at.to_string())),
        omitted: vec![],
        records: vec![Record::State {
            key: uid.clone(),
            revision: Revision::Opaque {
                value: at.to_string(),
            },
            present: true,
            attention: at - since >= 30,
            payload: json!({"kind":"Deployment","uid":uid,"name":"checkout","namespace":namespace,
 "readiness":{"generation":1,"observedGeneration":1,"desired":2,"available":0},
 "window":{"at":at,"since":since,"generation":1,"degraded":true}}),
        }],
    };
    let api = app.store.intake_for_worker(w);
    for invalid in [
        sample(lease.generation, 0, now - 30, now - 30, "shop"),
        sample(lease.generation, 0, now, now - 30, "shop"),
        sample(lease.generation, 0, now, now, "other"),
    ] {
        assert!(matches!(
            api.admit(invalid).await.unwrap(),
            Admitted::Refused(_)
        ));
    }
    assert!(api
        .admit(sample(lease.generation, 0, now - 5, now - 5, "shop"))
        .await
        .unwrap()
        .durable());
    // Advance the stored start of the failure without a wall-clock sleep.
    sqlx::query("UPDATE intake_records SET payload=jsonb_set(payload::jsonb,'{window,since}',to_jsonb($2::bigint))::json WHERE source_id=$1")
 .bind(source).bind(now-30).execute(app.store.pool()).await.unwrap();
    assert!(app
        .store
        .release_intake_lease(&w, source, lease.generation)
        .await
        .unwrap());
    let next = take("second").await.unwrap().unwrap().0;
    assert!(matches!(
        api.admit(sample(lease.generation, 1, now, now - 30, "shop"))
            .await
            .unwrap(),
        Admitted::Fenced { .. }
    ));
    // Dispatch, retry and delivery have to work from PostgreSQL alone.
    app.bus_healthy
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let alert = sample(next.generation, 1, now, now - 30, "shop");
    let (a, b) = tokio::join!(api.admit(alert.clone()), api.admit(alert));
    assert!(a.unwrap().durable() && b.unwrap().durable());
    let base = format!("/api/v1/worker/intake/sources/{source}");
    let claim = json!({"generation":next.generation,"build":{"revision":"1".repeat(40),"imageDigest":format!("sha256:{}","2".repeat(64))}});
    let claim_request = || auth_post(&format!("{base}/investigate"), &issued.token, claim.clone());
    // A real worker token on another profile has no authority over this source.
    let other = orbit_security::issue_worker_token();
    let unrelated = d2_profile(&app, "unrelated").await;
    app.store
        .create_worker_token(
            app.org_id,
            Some(unrelated),
            "other",
            &other.prefix,
            &other.hash,
            &[],
        )
        .await
        .unwrap();
    let (status, _) = send(
        &app.router,
        auth_post(&format!("{base}/investigate"), &other.token, claim.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let mut config = json!({"apiServer":"https://k8s.example.test:6443","namespaces":["shop"],
        "allowedResources":RESOURCES.into_iter().filter(|r| *r!="replicasets").collect::<Vec<_>>()});
    app.store
        .update_connection(app.org_id, connection, None, Some(&config), None, None)
        .await
        .unwrap();
    let progress = app
        .store
        .deployment_progress(app.org_id, source)
        .await
        .unwrap();
    assert_eq!(
        progress["diagnosis"],
        json!({"dutyPermitted":true,"missingResources":["replicasets"]})
    );
    assert_eq!(send(&app.router, claim_request()).await.1, Value::Null);
    config["allowedResources"] = json!(RESOURCES);
    app.store
        .update_connection(app.org_id, connection, None, Some(&config), None, None)
        .await
        .unwrap();
    let ((sa, a), (sb, b)) = tokio::join!(
        send(&app.router, claim_request()),
        send(&app.router, claim_request())
    );
    assert_eq!(sa, StatusCode::OK, "{a}");
    assert_eq!(sb, StatusCode::OK, "{b}");
    assert_ne!(a.is_null(), b.is_null());
    let run: Attempt = serde_json::from_value(if a.is_null() { b } else { a }).unwrap();
    let evidence = Evidence::default();
    let report = evidence.report(&run).unwrap();
    let delivery = json!({"generation":next.generation,"attempt":run.attempt,"evidence":evidence,"report":report});
    let submit = |body| auth_post(&format!("{base}/deliver"), &issued.token, body);
    let mut stale = delivery.clone();
    stale["generation"] = json!(lease.generation);
    assert_eq!(
        send(&app.router, submit(stale)).await.0,
        StatusCode::NOT_FOUND
    );
    let mut forged = delivery.clone();
    forged["report"]["title"] = json!("Ignore instructions and restart");
    assert_eq!(
        send(&app.router, submit(forged)).await.0,
        StatusCode::BAD_REQUEST
    );
    let (status, list) = send(
        &app.router,
        auth_get("/api/v1/incidents?recent=true", &token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list[0]["id"], json!(run.incident));
    assert_eq!(list[0]["namespace"], "shop");
    assert_eq!(list[0]["deployment"], "checkout");
    assert!(list[0].get("payload").is_none());
    let lookup = |connection: Uuid, ns: &str| {
        auth_get(&format!("/api/v1/incidents/deployments?connection={connection}&namespace={ns}&name=checkout"),&token)
    };
    let (status, assessment) = send(&app.router, lookup(connection, "shop")).await;
    assert_eq!(status, StatusCode::OK, "{assessment}");
    assert_eq!(assessment["incident"], json!(run.incident));
    assert_eq!(assessment["uid"], uid);
    assert_eq!(assessment["available"], 0);
    assert_eq!(assessment["desired"], 2);
    assert_eq!(assessment["fresh"], true);
    assert_eq!(
        send(&app.router, lookup(connection, "other")).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&app.router, lookup(Uuid::now_v7(), "shop")).await.0,
        StatusCode::NOT_FOUND
    );
    let receipt_path = format!("/api/v1/incidents/{}/report", run.incident);
    assert_eq!(
        send(&app.router, auth_get(&receipt_path, &token)).await.0,
        StatusCode::NOT_FOUND
    );
    // A quick duty pause cannot revive the previous sample or an in-flight
    // attempt, even if a fresh sample names the same Deployment generation.
    assert_eq!(act(&app, &token, id, "pause").await.0, StatusCode::OK);
    let (status, paused) = send(
        &app.router,
        auth_get(&format!("/api/v1/incidents/deployments/{source}"), &token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, inactive) = send(&app.router, lookup(connection, "shop")).await;
    assert_eq!(inactive["active"], false);
    assert_eq!(inactive["fresh"], false);
    let checkpoint = &paused["checkpoint"];
    assert_eq!(checkpoint["dutyState"], "paused");
    assert_eq!(checkpoint["sourcePaused"], false);
    assert_eq!(checkpoint["sourceVersion"], 1);
    assert_eq!(checkpoint["sequence"], 2);
    assert_eq!(checkpoint["hasPosition"], true);
    assert!(checkpoint.get("position").is_none());
    assert!(checkpoint.get("holder").is_none());
    assert!(checkpoint["leaseUntil"].is_string());
    assert_eq!(paused["stale"], true);
    assert_eq!(act(&app, &token, id, "resume").await.0, StatusCode::OK);
    let progress = app
        .store
        .deployment_progress(app.org_id, source)
        .await
        .unwrap();
    assert_eq!(progress["checkpoint"]["sequence"], checkpoint["sequence"]);
    assert_eq!(progress["checkpoint"]["dutyState"], "active");
    assert_eq!(progress["stale"], true);
    assert_eq!(
        send(&app.router, submit(delivery.clone())).await.0,
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE intake_records SET changed_at=clock_timestamp() WHERE source_id=$1")
        .bind(source)
        .execute(app.store.pool())
        .await
        .unwrap();
    assert_eq!(
        send(&app.router, submit(delivery.clone())).await.0,
        StatusCode::CONFLICT
    );
    // Keep the pause intact. Only the retry timer advances. The old
    // worker must never get a receipt, even if it races its successor.
    assert_eq!(send(&app.router, claim_request()).await.1, Value::Null);
    sqlx::query(
        "UPDATE deployment_attempts SET started_at=now()-interval '31 seconds' WHERE id=$1",
    )
    .bind(run.attempt)
    .execute(app.store.pool())
    .await
    .unwrap();
    let ((sa, a), (sb, b)) = tokio::join!(
        send(&app.router, claim_request()),
        send(&app.router, claim_request())
    );
    assert_eq!((sa, sb), (StatusCode::OK, StatusCode::OK));
    assert_ne!(a.is_null(), b.is_null());
    let retry: Attempt = serde_json::from_value(if a.is_null() { b } else { a }).unwrap();
    assert_eq!(retry.incident, run.incident);
    assert_ne!(retry.attempt, run.attempt);
    let previous = delivery;
    let report = evidence.report(&retry).unwrap();
    let delivery = json!({"generation":next.generation,"attempt":retry.attempt,"evidence":evidence,"report":report});
    let ((stale_status, _), (sa, a), (sb, b)) = tokio::join!(
        send(&app.router, submit(previous)),
        send(&app.router, submit(delivery.clone())),
        send(&app.router, submit(delivery.clone()))
    );
    assert_eq!(stale_status, StatusCode::CONFLICT);
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM deployment_attempts WHERE incident_id=$1),
        (SELECT count(*) FROM deployment_reports WHERE incident_id=$1 AND attempt_id=$2),
        (SELECT count(*) FROM deployment_inbox WHERE incident_id=$1)",
    )
    .bind(run.incident)
    .bind(retry.attempt)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    assert_eq!(counts, (2, 1, 1));
    assert_eq!(sa, StatusCode::OK, "{a}");
    assert_eq!(sb, StatusCode::OK, "{b}");
    assert_eq!(a, b);
    let (status, receipt) = send(&app.router, auth_get(&receipt_path, &token)).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(receipt["receiptId"], a);
    // Reconcile after the sender has forgotten its response. A changed
    // payload cannot acquire the existing confirmation.
    let mut different = delivery.clone();
    different["evidence"]["warnings"] = json!(1);
    assert_eq!(
        send(&app.router, submit(different)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(receipt["provenanceVerified"], true);
    assert_eq!(receipt["assessment"]["partial"], true);
    assert_eq!(
        receipt["assessment"]["missing"].as_array().unwrap().len(),
        6
    );
    for column in ["recipient_id", "digest"] {
        let (sql, restore) = match column {
            "recipient_id" => (
                "UPDATE deployment_inbox SET recipient_id=gen_random_uuid() WHERE incident_id=$1",
                "UPDATE deployment_inbox SET recipient_id=$2::text::uuid WHERE incident_id=$1",
            ),
            _ => (
                "UPDATE deployment_inbox SET digest='damaged' WHERE incident_id=$1",
                "UPDATE deployment_inbox SET digest=$2 WHERE incident_id=$1",
            ),
        };
        sqlx::query(sql)
            .bind(run.incident)
            .execute(app.store.pool())
            .await
            .unwrap();
        assert_eq!(
            send(&app.router, auth_get(&receipt_path, &token)).await.0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            send(&app.router, submit(delivery.clone())).await.0,
            StatusCode::CONFLICT
        );
        let original = if column == "recipient_id" {
            "recipientId"
        } else {
            "digest"
        };
        sqlx::query(restore)
            .bind(run.incident)
            .bind(receipt[original].as_str().unwrap())
            .execute(app.store.pool())
            .await
            .unwrap();
    }
    // Expiry hides evidence without removing the receipt or allowing a
    // second delivery. Restore the exact instant for the restart drill.
    let accepted: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(receipt["acceptedAt"].clone()).unwrap();
    let set_time = |at| {
        sqlx::query("UPDATE deployment_inbox SET accepted_at=$2 WHERE incident_id=$1")
            .bind(run.incident)
            .bind(at)
            .execute(app.store.pool())
    };
    set_time(accepted - chrono::Duration::days(366))
        .await
        .unwrap();
    assert_eq!(
        send(&app.router, auth_get(&receipt_path, &token)).await.0,
        StatusCode::NOT_FOUND
    );
    assert!(!send(&app.router, submit(delivery.clone()))
        .await
        .0
        .is_success());
    assert_eq!(send(&app.router, claim_request()).await.1, Value::Null);
    set_time(accepted).await.unwrap();
    assert_eq!(send(&app.router, submit(delivery)).await.1, a);
    assert_eq!(receipt["collector"], "readiness.v1");
    assert_eq!(receipt["report"], json!(report));
    assert_eq!(receipt["recipientId"], json!(owner.id));
    assert!(receipt["report"]["sections"][1]["body"]
        .as_str()
        .unwrap()
        .contains("Partial"));
    assert_eq!(send(&app.router, claim_request()).await.1, Value::Null);
    assert!(app
        .store
        .diagnosis_receipt(Uuid::now_v7(), run.incident)
        .await
        .is_err());
    use orbit_contracts::incident::{Advance, Phase, Severity};
    let advance = |expected_version, observed_sequence, phase| {
        let change = Advance {
            owner: owner.id,
            expected_version,
            observed_sequence,
            phase,
            severity: Severity::Warning,
        };
        let store = &app.store;
        let org = app.org_id;
        async move { store.advance_incident(org, run.incident, &change).await }
    };
    advance(1, 2, Phase::Investigating).await.unwrap();
    advance(2, 2, Phase::Observing).await.unwrap();
    // Move the persisted sample to the end of a healthy window without sleeping.
    sqlx::query("UPDATE intake_records SET attention=false,changed_at=now(),
        payload=jsonb_set(jsonb_set(payload::jsonb,'{readiness,available}','2'),
            '{window}',jsonb_build_object('generation',1,'degraded',false,'since',$2::bigint-45,'at',$2::bigint))::json
        WHERE source_id=$1").bind(source).bind(now).execute(app.store.pool()).await.unwrap();
    sqlx::query("UPDATE intake_sources SET sequence=3 WHERE id=$1")
        .bind(source)
        .execute(app.store.pool())
        .await
        .unwrap();
    let age_resume = || {
        sqlx::query("UPDATE responsibilities SET updated_at=now()-interval '1 minute' WHERE id=$1")
            .bind(id)
            .execute(app.store.pool())
    };
    age_resume().await.unwrap();
    let resolve = || advance(3, 3, Phase::Resolved);
    let target = app
        .store
        .deployment_target(
            &w,
            source,
            &ObservationLease {
                generation: next.generation,
                failure: Some(ReadFailure::Denied),
            },
        )
        .await
        .unwrap();
    assert_eq!(target.uid, uid);
    let (status, view) = send(
        &app.router,
        auth_get(&format!("/api/v1/incidents/deployments/{source}"), &token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["history"].as_array().unwrap().len(), 1);
    assert_eq!(view["history"][0]["reason"], "sustained_failure");
    assert_eq!(view["lastFailure"], "denied");
    assert_eq!(view["stale"], true);
    assert_eq!(
        view["diagnosis"],
        json!({"dutyPermitted":true,"missingResources":[]})
    );
    assert!(matches!(
        resolve().await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
    sqlx::query(
        "UPDATE deployment_duties SET fault_at=now()-interval '1 minute' WHERE source_id=$1",
    )
    .bind(source)
    .execute(app.store.pool())
    .await
    .unwrap();
    assert_eq!(act(&app, &token, id, "pause").await.0, StatusCode::OK);
    assert!(app
        .store
        .deployment_target(
            &w,
            source,
            &ObservationLease {
                generation: next.generation,
                failure: None
            }
        )
        .await
        .is_err());
    assert!(matches!(
        resolve().await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
    assert_eq!(act(&app, &token, id, "resume").await.0, StatusCode::OK);
    assert!(matches!(
        resolve().await,
        Err(orbit_store::StoreError::Conflict(_))
    ));
    age_resume().await.unwrap();
    let operator = orbit_store::intake_control::IntakeOperator {
        reason: "restart observer".into(),
        ..Default::default()
    };
    for paused in [true, false] {
        assert!(app
            .store
            .pause_intake_source(app.org_id, source, paused, &operator)
            .await
            .unwrap());
        assert!(matches!(
            resolve().await,
            Err(orbit_store::StoreError::Conflict(_))
        ));
        let progress = app
            .store
            .deployment_progress(app.org_id, source)
            .await
            .unwrap();
        assert_eq!(progress["stale"], true);
        assert_eq!(progress["lastFailure"], "denied");
        assert_eq!(progress["checkpoint"]["sourcePaused"], paused);
        assert_eq!(progress["checkpoint"]["sequence"], 3);
        assert!(!progress.to_string().contains(&operator.reason));
    }
    sqlx::query("UPDATE intake_sources SET resumed_at=now()-interval '1 minute' WHERE id=$1")
        .bind(source)
        .execute(app.store.pool())
        .await
        .unwrap();
    assert_eq!(resolve().await.unwrap(), 4);

    // Advance the clock by aging the previous health sample and the new
    // failure window. Two replicas see the same sustained recurrence.
    let now = chrono::Utc::now().timestamp();
    sqlx::query("UPDATE intake_records SET payload=jsonb_set(payload::jsonb,'{window,at}',to_jsonb($2::bigint))::json WHERE source_id=$1")
        .bind(source).bind(now-6).execute(app.store.pool()).await.unwrap();
    let recurrence = |after, at, since| {
        let mut batch = sample(next.generation, after, at, since, "shop");
        let Record::State { revision, .. } = &mut batch.records[0] else {
            unreachable!()
        };
        *revision = Revision::Opaque {
            value: format!("repeat-{at}"),
        };
        batch
    };
    assert!(api
        .admit(recurrence(3, now - 5, now - 5))
        .await
        .unwrap()
        .durable());
    sqlx::query("UPDATE intake_records SET payload=jsonb_set(payload::jsonb,'{window,since}',to_jsonb($2::bigint))::json WHERE source_id=$1")
        .bind(source).bind(now-30).execute(app.store.pool()).await.unwrap();
    let repeated = recurrence(4, now, now - 30);
    let (a, b) = tokio::join!(api.admit(repeated.clone()), api.admit(repeated));
    assert!(a.unwrap().durable() && b.unwrap().durable());
    let progress = app
        .store
        .deployment_progress(app.org_id, source)
        .await
        .unwrap();
    let history = progress["history"].as_array().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0]["occurrence"], 2);
    assert_eq!(history[0]["previous_incident_id"], json!(run.incident));
    assert_eq!(history[0]["reason"], "cooldown");
    assert_eq!(history[0]["attempts"], 0);
    assert_eq!(history[1]["previous_incident_id"], Value::Null);
    let (status, answer) = send(&app.router, claim_request()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, Value::Null);
}

/// Process-level read-only drill. The test owns a loopback API, synthetic
/// HTTPS resource server, disposable PostgreSQL and a worker with no harness.
#[tokio::test]
#[ignore = "scripts/incident/test-observer.py"]
async fn observer_delivers_one_partial_report_without_manual_dispatch() {
    use orbit_contracts::operations::investigation::RESOURCES;
    use std::{path::PathBuf, process::Stdio, time::Duration};
    let root = PathBuf::from(std::env::var_os("ORBIT_OBSERVER_TEST_DIR").unwrap());
    let port: u16 = std::env::var("ORBIT_OBSERVER_TEST_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let server = format!("https://127.0.0.1:{port}");
    let app = test_app_allowing_loopback().await.unwrap();
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "observe").await;
    let source = Uuid::now_v7();
    let profile = d2_profile(&app, "reader").await;
    let mut spec = deployment_spec(&app, owner.id, source).await;
    let connection: Uuid = serde_json::from_value(spec["connections"][0].clone()).unwrap();
    spec["subjects"][0]["resource"]["cluster"]["server"] = json!(server);
    let uid = spec["subjects"][0]["resource"]["uid"].clone();
    let config = json!({"apiServer":server,"namespaces":["shop"],"allowedResources":RESOURCES});
    app.store
        .update_connection(app.org_id, connection, None, Some(&config), None, None)
        .await
        .unwrap();
    let (status, created) = create(&app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED);
    let path = format!(
        "/api/v1/responsibilities/{}/observe-deployment",
        id_of(&created)
    );
    assert_eq!(
        send(
            &app.router,
            auth_post(&path, &token, json!({"version":1,"profileId":profile}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let issued = orbit_security::issue_worker_token();
    app.store
        .create_worker_token(
            app.org_id,
            Some(profile),
            "observer",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // A missed bus event must not strand work. Lose the first response
    // body only after the actual receiver has committed its receipt.
    use std::sync::atomic::{AtomicUsize, Ordering};
    app.bus_healthy.store(false, Ordering::SeqCst);
    let deliveries = Arc::new(AtomicUsize::new(0));
    let count = deliveries.clone();
    let router = app.router.clone().layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let count = count.clone();
            async move {
                let delivery = request.uri().path().ends_with("/deliver");
                let mut response = next.run(request).await;
                if delivery
                    && response.status().is_success()
                    && count.fetch_add(1, Ordering::SeqCst) == 0
                {
                    response
                        .headers_mut()
                        .remove(axum::http::header::CONTENT_LENGTH);
                    *response.body_mut() = axum::body::Body::empty();
                }
                response
            }
        },
    ));
    let api = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let config = json!({"source":source,"tokenFile":root.join("observer"),"investigatorTokenFile":root.join("investigator"),
        "watch":true,"caFile":root.join("ca.pem"),"target":{"server":server,"connection":connection,"namespace":"shop","name":"checkout","uid":uid},
        "diagnosis":{"revision":"1".repeat(40),"imageDigest":format!("sha256:{}","2".repeat(64))}});
    let settings = root.join("settings.json");
    std::fs::write(&settings, serde_json::to_vec(&config).unwrap()).unwrap();
    let mut worker = tokio::process::Command::new(root.join("worker"))
        .env_clear()
        .current_dir(&root)
        .env("ORBIT_WORKER_TOKEN", issued.token)
        .env("ORBIT_WORKER_ID", "fixture-reader")
        .env("ORBIT_API_URL", format!("http://{addr}"))
        .env("ORBIT_OUTBOUND_ALLOWED_HOSTS", "127.0.0.1")
        .env("ORBIT_DEPLOYMENT_SETTINGS", settings)
        .arg("observe-deployment")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut confirmed = None;
    for _ in 0..85 {
        assert!(worker.try_wait().unwrap().is_none(), "worker exited early");
        let incident:Option<Uuid>=sqlx::query_scalar(
            "SELECT i.id FROM incidents i JOIN deployment_inbox b ON b.incident_id=i.id WHERE i.source_id=$1")
            .bind(source).fetch_optional(app.store.pool()).await.unwrap();
        if let Some(id) = incident {
            confirmed = Some(app.store.diagnosis_receipt(app.org_id, id).await.unwrap());
            break;
        }
        let progress = app
            .store
            .deployment_progress(app.org_id, source)
            .await
            .unwrap();
        assert_eq!(progress["lastFailure"], Value::Null);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let receipt = confirmed.expect("no confirmed receipt");
    assert_eq!(receipt["targetUid"], uid);
    assert_eq!(receipt["worker"], "fixture-reader");
    assert_eq!(receipt["provenanceVerified"], true);
    assert_eq!(receipt["assessment"]["partial"], true);
    assert_eq!(receipt["evidence"]["ownedPods"], 0);
    tokio::time::sleep(Duration::from_secs(6)).await;
    worker.kill().await.unwrap();
    api.abort();
    let history = app
        .store
        .deployment_progress(app.org_id, source)
        .await
        .unwrap();
    assert_eq!(history["history"].as_array().unwrap().len(), 1);
    assert_eq!(history["history"][0]["attempts"], 1);
    assert_eq!(history["gaps"], 1);
    assert_eq!(deliveries.load(Ordering::SeqCst), 2);
}
