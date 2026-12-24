//! Typed artifacts (#740, ADR 0029): stored by a running execution, bound by the
//! control plane to what produced them, never changed, revoked but not rewritten.
use super::teams_workflows::{
    end_workflow_step, make_workflow_team, running_workflow_step, workflow_edge, workflow_node,
};
use super::*;

async fn store(app: &TestApp, token: &str, execution: Uuid, body: Value) -> (StatusCode, Value) {
    send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{execution}/artifacts"),
            token,
            Some(body),
        ),
    )
    .await
}

/// A workflow node that declares the artifacts it stores.
fn declaring(id: &str, agent: Uuid, artifacts: Value) -> Value {
    let mut node = workflow_node(id, agent, &[]);
    node["artifacts"] = artifacts;
    node
}

/// A run of `agent` that a worker holds and that is running.
async fn running_execution(app: &TestApp, agent: Uuid) -> Uuid {
    let execution = new_execution(app, agent).await;
    app.store
        .claim_execution(execution, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(execution, None)
        .await
        .unwrap();
    execution
}

fn findings(title: &str) -> Value {
    json!({
        "name": "findings",
        "kind": "finding_set",
        "version": 1,
        "content": { "findings": [
            { "id": "F1", "title": title, "severity": "high", "subject": "ingress/shop" }
        ]},
    })
}

/// A report of about `sections` × 20 000 bytes.
fn large(name: &str, sections: usize) -> Value {
    json!({
        "name": name,
        "kind": "report",
        "version": 1,
        "content": {
            "title": "Large",
            "sections": (0..sections)
                .map(|i| json!({ "heading": format!("Part {i}"), "body": "x".repeat(20_000) }))
                .collect::<Vec<_>>(),
        },
    })
}

#[tokio::test]
async fn a_step_stores_typed_artifacts_bound_to_what_produced_them() {
    let Some(app) = test_app(true).await else {
        return;
    };
    use orbit_domain::ExecutionStatus::Succeeded;
    let token = worker_token(&app.store, app.org_id, "artifact-worker").await;
    let owner = owner_user(&app).await;
    let user = token_for(&app.store, app.org_id, owner.id, "artifacts").await;
    let agent = app.agent_id;
    // A run of one agent, not a step of a team.
    let execution = running_execution(&app, agent).await;

    // Stored. Where it came from is read from the execution.
    let (status, body) = store(&app, &token, execution, findings("Certificate expires")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["recorded"], true);
    let reference = body["artifact"].clone();
    let id = reference["id"].as_str().unwrap().to_owned();
    let stored = r#"{"findings":[{"id":"F1","title":"Certificate expires","severity":"high","subject":"ingress/shop"}]}"#;
    assert_eq!(
        reference["digest"],
        json!(orbit_contracts::artifact::digest_of(stored))
    );
    assert_eq!(reference["size"], json!(stored.len()));
    assert_eq!(reference["kind"], "finding_set");
    let (status, detail) = send(
        &app.router,
        auth_get(&format!("/api/v1/artifacts/{id}"), &user),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let artifact = &detail["artifact"];
    assert_eq!(artifact["executionId"], json!(execution));
    assert_eq!(artifact["agentId"], json!(agent));
    assert_eq!(artifact["teamRunId"], Value::Null);
    assert_eq!(artifact["stepNode"], Value::Null);
    assert_eq!(artifact["stepAttempt"], Value::Null);
    assert_eq!(artifact["workId"], Value::Null);
    assert_eq!(artifact["revokedAt"], Value::Null);
    assert_eq!(detail["digestMatches"], true);
    assert_eq!(
        detail["content"],
        findings("Certificate expires")["content"]
    );

    // The same content again, written another way: a repeat, the same artifact.
    let again: Value = serde_json::from_str(
        r#"{ "version": 1, "kind": "finding_set", "name": "findings", "content": { "findings": [
             { "subject": "ingress/shop", "severity": "high", "title": "Certificate expires", "id": "F1" } ] } }"#,
    )
    .unwrap();
    let (status, body) = store(&app, &token, execution, again).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["recorded"], false);
    assert_eq!(body["artifact"], reference);

    // The name is taken: other content under it is refused, and nothing changes.
    let (status, body) = store(&app, &token, execution, findings("Something else")).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "artifact_name_taken");

    // A request cannot name a producer, a run or a piece of work.
    for field in [
        "execution",
        "agent",
        "teamRun",
        "work",
        "workAttempt",
        "digest",
    ] {
        let mut body = findings("Certificate expires");
        body["name"] = json!("claimed");
        body[field] = json!(Uuid::now_v7());
        let (status, body) = store(&app, &token, execution, body).await;
        assert!(status.is_client_error(), "{field}: {status} {body}");
    }

    // Not an artifact: each is refused with its reason, and nothing is stored.
    let mut bad = findings("x");
    bad["name"] = json!("Not A Name");
    let (status, body) = store(&app, &token, execution, bad).await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "artifact_invalid_name",
    );
    let (status, body) = store(
        &app,
        &token,
        execution,
        json!({ "name": "t", "kind": "transcript", "version": 1, "content": {} }),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "artifact_unknown_kind",
    );
    let mut bad = findings("x");
    bad["name"] = json!("v2");
    bad["version"] = json!(2);
    let (status, body) = store(&app, &token, execution, bad).await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "artifact_unknown_version",
    );
    let mut bad = findings("x");
    bad["name"] = json!("extra");
    bad["content"]["approved"] = json!(true);
    let (status, body) = store(&app, &token, execution, bad).await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "artifact_malformed",
    );
    let (status, body) = store(&app, &token, execution, large("big", 14)).await;
    assert_envelope(
        status,
        &body,
        StatusCode::PAYLOAD_TOO_LARGE,
        "artifact_too_large",
    );

    // Another organization's worker does not see the execution.
    let other = orbit_domain::new_id();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
        .bind(other)
        .bind("Other")
        .bind(format!("other-{other}"))
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let foreign = worker_token(&app.store, other, "foreign-artifacts").await;
    let mut body = findings("x");
    body["name"] = json!("foreign");
    let (status, body) = store(&app, &foreign, execution, body).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // An execution holds 16 artifacts and no more.
    for n in 1..16 {
        let mut body = findings("Certificate expires");
        body["name"] = json!(format!("n{n}"));
        let (status, body) = store(&app, &token, execution, body).await;
        assert_eq!(status, StatusCode::OK, "{n}: {body}");
    }
    let mut body = findings("Certificate expires");
    body["name"] = json!("n16");
    let (status, body) = store(&app, &token, execution, body).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "artifact_limit");
    let (status, listed) = send(
        &app.router,
        auth_get(&format!("/api/v1/executions/{execution}/artifacts"), &user),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 16);
    assert_eq!(listed[0]["id"], json!(id));
    assert!(listed.iter().all(|a| a.get("content").is_none()));

    // An execution that ended stores nothing more.
    app.store
        .finish_execution(
            execution,
            Succeeded,
            Some(&json!({ "text": "done" })),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let mut body = findings("x");
    body["name"] = json!("late");
    let (status, body) = store(&app, &token, execution, body).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "artifact_not_running");

    // The bytes of one execution are bounded as well.
    let second = running_execution(&app, agent).await;
    for n in 0..4 {
        let (status, body) = store(&app, &token, second, large(&format!("big{n}"), 12)).await;
        assert_eq!(status, StatusCode::OK, "{n}: {body}");
    }
    let (status, body) = store(&app, &token, second, large("big4", 12)).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "artifact_limit");

    // Two steps of the same run in parallel: each has its own artifact under the
    // same name, bound to its own step. A step stores only what it declares.
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                declaring("web", agent, json!([{ "name": "findings", "kind": "finding_set" }])),
                declaring("api", agent, json!([{ "name": "findings", "kind": "finding_set" }])),
            ],
            "edges": [
                workflow_edge("start", "web", "always", None),
                workflow_edge("start", "api", "always", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
    let web = running_workflow_step(&app, run_id, "web").await;
    let api = running_workflow_step(&app, run_id, "api").await;
    let mut undeclared = findings("x");
    undeclared["name"] = json!("other");
    let (status, body) = store(&app, &token, web.execution_id.unwrap(), undeclared).await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "artifact_not_declared",
    );
    let (status, body) = store(
        &app,
        &token,
        web.execution_id.unwrap(),
        json!({ "name": "findings", "kind": "inventory", "version": 1,
                "content": { "items": [{ "kind": "k", "name": "n" }] } }),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "artifact_not_declared",
    );
    let mut of = Vec::new();
    for step in [&web, &api] {
        let (status, body) = store(
            &app,
            &token,
            step.execution_id.unwrap(),
            findings(&format!("From {}", step.node_id.as_deref().unwrap())),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        of.push(body["artifact"]["id"].as_str().unwrap().to_owned());
    }
    assert_ne!(of[0], of[1]);
    for (artifact, node) in of.iter().zip(["web", "api"]) {
        let (_, detail) = send(
            &app.router,
            auth_get(&format!("/api/v1/artifacts/{artifact}"), &user),
        )
        .await;
        assert_eq!(detail["artifact"]["stepNode"], node, "{detail}");
        assert_eq!(detail["artifact"]["stepAttempt"], 1, "{detail}");
        assert_eq!(detail["artifact"]["teamRunId"], json!(run_id));
    }

    // A revoked name is not stored again, also not with the content it had.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/artifacts/{}/revoke", of[1]),
            &user,
            json!({ "reason": "wrong cluster" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = store(
        &app,
        &token,
        api.execution_id.unwrap(),
        findings("From api"),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "artifact_revoked");

    // An execution that was asked to stop stores nothing more.
    sqlx::query("UPDATE executions SET cancel_requested = true WHERE id = $1")
        .bind(web.execution_id.unwrap())
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, body) = store(
        &app,
        &token,
        web.execution_id.unwrap(),
        findings("after the stop"),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "artifact_not_running");

    // Who may see an artifact is who may see its execution.
    let reader = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "no-runs",
        &["agents:read"],
    )
    .await;
    let (status, body) = send(
        &app.router,
        auth_get(&format!("/api/v1/artifacts/{id}"), &reader),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(
        &app.router,
        auth_get(&format!("/api/v1/artifacts/{}", Uuid::now_v7()), &user),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Revoked: the content is gone, what it was and where it came from stay, and
    // it cannot be undone or done twice.
    let revoke = format!("/api/v1/artifacts/{id}/revoke");
    let viewer = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "viewer",
        &["executions:read"],
    )
    .await;
    let (status, body) = send(
        &app.router,
        auth_post(&revoke, &viewer, json!({ "reason": "contains a hostname" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(
        &app.router,
        auth_post(&revoke, &user, json!({ "reason": " " })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = send(
        &app.router,
        auth_post(&revoke, &user, json!({ "reason": "contains a hostname" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["revokedReason"], "contains a hostname");
    assert_eq!(body["revokedBy"], json!(owner.id));
    let first = body["revokedAt"].clone();
    assert!(first.is_string());
    let (status, body) = send(
        &app.router,
        auth_post(&revoke, &user, json!({ "reason": "another reason" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["revokedAt"], first);
    assert_eq!(body["revokedReason"], "contains a hostname");
    let (status, detail) = send(
        &app.router,
        auth_get(&format!("/api/v1/artifacts/{id}"), &user),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["content"], Value::Null);
    assert_eq!(detail["digestMatches"], Value::Null);
    assert_eq!(detail["artifact"]["digest"], reference["digest"]);
    assert_eq!(detail["artifact"]["executionId"], json!(execution));

    // A user with every permission who may not see the agent's runs is not told
    // that the artifact exists, on any route.
    make_private(&app.store, app.org_id, "agents", agent, owner.id).await;
    let stranger = operator(&app, &format!("stranger-{}@example.test", Uuid::now_v7())).await;
    let stranger = token_for(&app.store, app.org_id, stranger.id, "stranger").await;
    for request in [
        auth_get(&format!("/api/v1/artifacts/{}", of[0]), &stranger),
        auth_get(
            &format!("/api/v1/executions/{}/artifacts", web.execution_id.unwrap()),
            &stranger,
        ),
        auth_post(
            &format!("/api/v1/artifacts/{}/revoke", of[0]),
            &stranger,
            json!({ "reason": "not mine" }),
        ),
    ] {
        let (status, body) = send(&app.router, request).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
    let (status, detail) = send(
        &app.router,
        auth_get(&format!("/api/v1/artifacts/{}", of[0]), &user),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["artifact"]["revokedAt"], Value::Null);

    // An artifact of no work names no responsibility, and the database holds to it.
    let (status, body) = send(
        &app.router,
        auth_get(&format!("/api/v1/artifacts/{id}"), &user),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["artifact"]["responsibilityId"], Value::Null, "{body}");
    for columns in ["1", "NULL"] {
        let refused = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO artifacts (id, org_id, execution_id, agent_id, name, kind, version, \
                 digest, size_bytes, responsibility_id, responsibility_version) \
             SELECT gen_random_uuid(), org_id, execution_id, agent_id, 'unbound', kind, version, \
                 digest, size_bytes, gen_random_uuid(), {columns} FROM artifacts WHERE id = $1",
        )))
        .bind(id.parse::<Uuid>().unwrap())
        .execute(app.store.pool())
        .await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("artifacts_responsibility_is")),
            "{refused:?}"
        );
    }

    // The database keeps all of it as it is.
    let artifact: Uuid = id.parse().unwrap();
    let kept: Uuid = of[0].parse().unwrap();
    for (statement, target) in [
        (
            "UPDATE artifacts SET digest = repeat('0', 64) WHERE id = $1",
            artifact,
        ),
        ("DELETE FROM artifacts WHERE id = $1", artifact),
        (
            "UPDATE artifact_contents SET content = '{}' WHERE artifact_id = $1",
            kept,
        ),
        ("DELETE FROM artifact_contents WHERE artifact_id = $1", kept),
        (
            "INSERT INTO artifact_contents (artifact_id, content) VALUES ($1, '{}')",
            artifact,
        ),
        (
            "DELETE FROM artifact_revocations WHERE artifact_id = $1",
            artifact,
        ),
        (
            "UPDATE artifact_revocations SET reason = 'x' WHERE artifact_id = $1",
            artifact,
        ),
    ] {
        let refused = sqlx::query(statement)
            .bind(target)
            .execute(app.store.pool())
            .await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("artifact")
                    || error.to_string().contains("revocation")),
            "{statement}: {refused:?}"
        );
    }
    // An artifact goes with its execution, and so with its organization: content,
    // revocations and all.
    sqlx::query("DELETE FROM organizations WHERE id = $1")
        .bind(app.org_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM artifacts WHERE org_id = $1) \
              + (SELECT count(*) FROM artifact_revocations WHERE org_id = $1) \
              + (SELECT count(*) FROM artifact_contents WHERE artifact_id = $2)",
    )
    .bind(app.org_id)
    .bind(kept)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    assert_eq!(left, 0);
}

async fn read(app: &TestApp, token: &str, execution: Uuid, artifact: &str) -> (StatusCode, Value) {
    send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{execution}/artifacts/{artifact}"),
            token,
            None,
        ),
    )
    .await
}

fn inventory(name: &str) -> Value {
    json!({
        "name": "inventory",
        "kind": "inventory",
        "version": 1,
        "content": { "items": [{ "kind": "deployment", "name": name }] },
    })
}

/// `previousArtifacts` of a running step's execution, and the whole input as text.
async fn handed_to(app: &TestApp, step: &orbit_store::TeamStep) -> (Value, String) {
    let input: Value = sqlx::query_scalar("SELECT input FROM executions WHERE id = $1")
        .bind(step.execution_id.unwrap())
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    // What the worker's broker reads from this input is what the API put there.
    let read = orbit_contracts::artifact::previous_artifacts(&input);
    let handed = input["payload"]["previousArtifacts"].clone();
    let listed = match &handed {
        Value::Array(list) => list.len(),
        Value::Object(by_step) => by_step.values().map(|l| l.as_array().unwrap().len()).sum(),
        _ => 0,
    };
    assert_eq!(read.len(), listed, "{handed}");
    (handed, input.to_string())
}

/// #740: a step hands the next one references to what it stored, and the next step
/// reads exactly those: not a sibling's, not another run's, not a step's further
/// back, not a revoked one, and nothing once it was asked to stop.
#[tokio::test]
async fn a_step_is_handed_references_and_reads_only_what_was_handed_to_it() {
    let Some(app) = test_app(true).await else {
        return;
    };
    use orbit_domain::ExecutionStatus::{Failed, Succeeded};
    let token = worker_token(&app.store, app.org_id, "handoff-worker").await;
    let owner = owner_user(&app).await;
    let user = token_for(&app.store, app.org_id, owner.id, "handoff").await;
    let agent = app.agent_id;
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                declaring("survey", agent, json!([{ "name": "inventory", "kind": "inventory" }])),
                declaring("web", agent, json!([{ "name": "findings", "kind": "finding_set" }])),
                workflow_node("api", agent, &[]),
                workflow_node("review", agent, &[]),
                workflow_node("cleanup", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "survey", "always", None),
                workflow_edge("survey", "web", "success", None),
                workflow_edge("survey", "api", "success", None),
                workflow_edge("survey", "cleanup", "failure", None),
                workflow_edge("web", "review", "success", None),
                workflow_edge("api", "review", "success", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team: Uuid = team["id"].as_str().unwrap().parse().unwrap();
    // A run of the agent that is not a step of anything, for a later check.
    let plain = running_execution(&app, agent).await;

    // A step that succeeds without the artifact it declares is not handed on: the
    // steps after it do not start as if they had been given something.
    let run = start_run(&app, team).await;
    let survey = running_workflow_step(&app, run, "survey").await;
    end_workflow_step(&app, run, &survey, Succeeded, "surveyed").await;
    let steps = app.store.list_team_steps(run).await.unwrap();
    let settled = steps.iter().find(|s| s.id == survey.id).unwrap();
    assert_eq!(settled.status, "failed");
    assert!(
        settled
            .error
            .as_deref()
            .unwrap()
            .contains("without the artifacts it hands on: 'inventory' (inventory)"),
        "{:?}",
        settled.error
    );
    assert!(
        !steps
            .iter()
            .any(|s| matches!(s.node_id.as_deref(), Some("web") | Some("api"))),
        "nothing follows a step without its artifacts"
    );

    // A step that stored its artifact and then failed hands on nothing either.
    let run = start_run(&app, team).await;
    let survey = running_workflow_step(&app, run, "survey").await;
    let (status, body) = store(
        &app,
        &token,
        survey.execution_id.unwrap(),
        inventory("lost"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let of_failed = body["artifact"]["id"].as_str().unwrap().to_owned();
    end_workflow_step(&app, run, &survey, Failed, "crashed").await;
    let cleanup = running_workflow_step(&app, run, "cleanup").await;
    assert_eq!(handed_to(&app, &cleanup).await.0, Value::Null);
    let (status, body) = read(&app, &token, cleanup.execution_id.unwrap(), &of_failed).await;
    assert_envelope(
        status,
        &body,
        StatusCode::NOT_FOUND,
        "artifact_not_available",
    );
    let other_run = of_failed;

    // Stored and succeeded: both next steps get the reference, and no content.
    let run = start_run(&app, team).await;
    let survey = running_workflow_step(&app, run, "survey").await;
    let (status, body) = store(
        &app,
        &token,
        survey.execution_id.unwrap(),
        inventory("MARKER-shop-web"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let surveyed = body["artifact"].clone();
    let surveyed_id = surveyed["id"].as_str().unwrap().to_owned();
    end_workflow_step(&app, run, &survey, Succeeded, "surveyed").await;
    let web = running_workflow_step(&app, run, "web").await;
    let api = running_workflow_step(&app, run, "api").await;
    let input: Value = sqlx::query_scalar("SELECT input FROM executions WHERE id = $1")
        .bind(web.execution_id.unwrap())
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    let declared = orbit_contracts::artifact::step_artifacts(&input);
    assert_eq!(declared.len(), 1, "{input}");
    assert_eq!(
        (declared[0].name.as_str(), declared[0].kind.as_str()),
        ("findings", "finding_set")
    );
    for step in [&web, &api] {
        let (handed, input) = handed_to(&app, step).await;
        let mut expected = surveyed.clone();
        expected["step"] = json!("Step survey");
        assert_eq!(handed, json!([expected]), "{handed}");
        assert!(!input.contains("MARKER"), "content travelled: {input}");
    }

    // The step reads what it was handed. The answer says first what the content is.
    let (status, body) = read(&app, &token, web.execution_id.unwrap(), &surveyed_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["notice"], orbit_contracts::artifact::CONTENT_NOTICE);
    assert_eq!(body["artifact"]["step"], "Step survey");
    assert_eq!(body["artifact"]["digest"], surveyed["digest"]);
    assert_eq!(body["content"]["items"][0]["name"], "MARKER-shop-web");

    // Not handed to it: an id nobody has, another run's artifact, and its own.
    let (status, body) = store(
        &app,
        &token,
        web.execution_id.unwrap(),
        findings("From web"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let of_web = body["artifact"]["id"].as_str().unwrap().to_owned();
    for artifact in [
        Uuid::now_v7().to_string(),
        other_run.clone(),
        of_web.clone(),
    ] {
        let (status, body) = read(&app, &token, web.execution_id.unwrap(), &artifact).await;
        assert_envelope(
            status,
            &body,
            StatusCode::NOT_FOUND,
            "artifact_not_available",
        );
    }
    // A sibling branch's artifact is not the other branch's to read.
    let (status, body) = read(&app, &token, api.execution_id.unwrap(), &of_web).await;
    assert_envelope(
        status,
        &body,
        StatusCode::NOT_FOUND,
        "artifact_not_available",
    );
    // Another organization's worker does not see the execution at all.
    let other = orbit_domain::new_id();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
        .bind(other)
        .bind("Other")
        .bind(format!("other-{other}"))
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let foreign = worker_token(&app.store, other, "foreign-handoff").await;
    let (status, body) = read(&app, &foreign, web.execution_id.unwrap(), &surveyed_id).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_ne!(body["error"]["code"], "artifact_not_available", "{body}");
    // An execution that is not a step is handed nothing.
    let (status, body) = read(&app, &token, plain, &surveyed_id).await;
    assert_envelope(
        status,
        &body,
        StatusCode::NOT_FOUND,
        "artifact_not_available",
    );

    // A join: the lists of both steps by name. One of them stored nothing.
    end_workflow_step(&app, run, &web, Succeeded, "web done").await;
    end_workflow_step(&app, run, &api, Succeeded, "api done").await;
    let review = running_workflow_step(&app, run, "review").await;
    let (handed, _) = handed_to(&app, &review).await;
    assert_eq!(handed["Step api"], json!([]), "{handed}");
    assert_eq!(handed["Step web"][0]["id"], json!(of_web), "{handed}");
    assert_eq!(handed["Step web"][0]["step"], "Step web");
    assert_eq!(handed.as_object().unwrap().len(), 2);
    let reviewing = review.execution_id.unwrap();
    let (status, body) = read(&app, &token, reviewing, &of_web).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The survey is two steps back. It was not handed to the review.
    let (status, body) = read(&app, &token, reviewing, &surveyed_id).await;
    assert_envelope(
        status,
        &body,
        StatusCode::NOT_FOUND,
        "artifact_not_available",
    );

    // Revoked after it was handed over: the reference is still in the input, and
    // the read is refused.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/artifacts/{of_web}/revoke"),
            &user,
            json!({ "reason": "names a host" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = read(&app, &token, reviewing, &of_web).await;
    assert_envelope(
        status,
        &body,
        StatusCode::NOT_FOUND,
        "artifact_not_available",
    );

    // Asked to stop: nothing more is read.
    sqlx::query("UPDATE executions SET cancel_requested = true WHERE id = $1")
        .bind(web.execution_id.unwrap())
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, body) = read(&app, &token, web.execution_id.unwrap(), &surveyed_id).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "artifact_not_running");

    // A loop: the step that follows the second try is handed the second try's
    // artifact, and the first try's is no longer its to read.
    let mut check = declaring(
        "check",
        agent,
        json!([{ "name": "result", "kind": "verification_result" }]),
    );
    check["outcomes"] = json!(["pass", "fail"]);
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                check,
                workflow_node("fix", agent, &[]),
                workflow_node("done", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "check", "always", None),
                workflow_edge("check", "fix", "outcome", Some("fail")),
                workflow_edge("fix", "check", "success", None),
                workflow_edge("check", "done", "outcome", Some("pass")),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let loop_team: Uuid = team["id"].as_str().unwrap().parse().unwrap();
    let run = start_run(&app, loop_team).await;
    let result = |verdict: &str| {
        json!({
            "name": "result",
            "kind": "verification_result",
            "version": 1,
            "content": { "subject": "the change", "checks": [{ "name": "tests", "result": verdict }] },
        })
    };
    let first = running_workflow_step(&app, run, "check").await;
    let (status, body) = store(&app, &token, first.execution_id.unwrap(), result("failed")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let first_result = body["artifact"]["id"].as_str().unwrap().to_owned();
    end_workflow_step(&app, run, &first, Succeeded, "OUTCOME: fail").await;
    let fix = running_workflow_step(&app, run, "fix").await;
    assert_eq!(handed_to(&app, &fix).await.0[0]["id"], json!(first_result));
    end_workflow_step(&app, run, &fix, Succeeded, "fixed").await;
    let second = running_workflow_step(&app, run, "check").await;
    assert_eq!(second.attempt, 2);
    // The second try's artifact is its own: another artifact under the same name.
    let (status, body) = store(&app, &token, second.execution_id.unwrap(), result("passed")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second_result = body["artifact"]["id"].as_str().unwrap().to_owned();
    assert_ne!(first_result, second_result);
    end_workflow_step(&app, run, &second, Succeeded, "OUTCOME: pass").await;
    let done = running_workflow_step(&app, run, "done").await;
    let (handed, _) = handed_to(&app, &done).await;
    assert_eq!(handed.as_array().unwrap().len(), 1, "{handed}");
    assert_eq!(handed[0]["id"], json!(second_result));
    let (status, body) = read(&app, &token, done.execution_id.unwrap(), &second_result).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["content"]["checks"][0]["result"], "passed");
    let (status, body) = read(&app, &token, done.execution_id.unwrap(), &first_result).await;
    assert_envelope(
        status,
        &body,
        StatusCode::NOT_FOUND,
        "artifact_not_available",
    );

    // A step that named its outcome and stored nothing waits for a person, who
    // cannot choose the outcome for it: a choice carries no artifact.
    let run = start_run(&app, loop_team).await;
    let check = running_workflow_step(&app, run, "check").await;
    end_workflow_step(&app, run, &check, Succeeded, "OUTCOME: pass").await;
    let steps = app.store.list_team_steps(run).await.unwrap();
    assert_eq!(steps.len(), 1, "nothing follows");
    assert_eq!(steps[0].status, "needs_attention");
    assert!(
        steps[0]
            .error
            .as_deref()
            .unwrap()
            .contains("'result' (verification_result)"),
        "{:?}",
        steps[0].error
    );
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/team-runs/{run}/steps/{}/outcome", check.id),
            &user,
            json!({ "outcome": "pass" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.to_string()
            .contains("hands artifacts to the next step"),
        "{body}"
    );
}

/// #740: a team's definition declares artifacts by name and kind, and what is not
/// one is refused when the team is saved.
#[tokio::test]
async fn a_team_declares_artifacts_by_name_and_kind() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    for (artifacts, says) in [
        (
            json!([{ "name": "Findings", "kind": "finding_set" }]),
            "artifact name",
        ),
        (
            json!([{ "name": "f", "kind": "transcript" }]),
            "is not an artifact kind",
        ),
        (
            json!([{ "name": "f", "kind": "report" }, { "name": "f", "kind": "plan" }]),
            "declared twice",
        ),
        (
            json!((0..5)
                .map(|n| json!({ "name": format!("a{n}"), "kind": "report" }))
                .collect::<Vec<_>>()),
            "at most 4",
        ),
    ] {
        let (status, body) = make_workflow_team(
            &app,
            json!({
                "nodes": [declaring("one", agent, artifacts.clone())],
                "edges": [workflow_edge("start", "one", "always", None)],
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{artifacts}: {body}"
        );
        assert!(body.to_string().contains(says), "{artifacts}: {body}");
    }
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [declaring("one", agent, json!([{ "name": "weekly", "kind": "report" }]))],
            "edges": [workflow_edge("start", "one", "always", None)],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    assert_eq!(
        team["definition"]["workflow"]["nodes"][0]["artifacts"],
        json!([{ "name": "weekly", "kind": "report" }]),
        "{team}"
    );
}

/// Expiring looks at every organization and only one caller does it at a time, so the
/// tests that call it take turns.
static EXPIRING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Remove the content of artifacts stored more than a year ago, as the retention loop
/// does. The other tests' artifacts are new.
pub(super) async fn expire_after_a_year(app: &TestApp) {
    let _turn = EXPIRING.lock().await;
    app.store
        .expire_artifacts(chrono::Utc::now() - chrono::Duration::days(365))
        .await
        .unwrap();
}

/// A copy of an artifact's row and content that was stored 400 days ago. Without
/// `names_work` it is one stored before the ledger recorded its run.
pub(super) async fn aged_copy(app: &TestApp, of: Uuid, names_work: bool) -> Uuid {
    let id = Uuid::now_v7();
    for statement in [
        "INSERT INTO artifacts (id, org_id, execution_id, agent_id, team_run_id, step_node, \
             step_attempt, work_id, work_attempt, name, kind, version, digest, size_bytes, \
             responsibility_id, responsibility_version, created_at) \
         SELECT $2, org_id, execution_id, agent_id, team_run_id, step_node, step_attempt, \
             CASE WHEN $3 THEN work_id END, CASE WHEN $3 THEN work_attempt END, \
             CASE WHEN $3 THEN 'aged' ELSE 'aged-unnamed' END, kind, version, digest, \
             size_bytes, CASE WHEN $3 THEN responsibility_id END, \
             CASE WHEN $3 THEN responsibility_version END, now() - interval '400 days' \
         FROM artifacts WHERE id = $1",
        "INSERT INTO artifact_contents (artifact_id, content) \
         SELECT $2, content FROM artifact_contents WHERE artifact_id = $1 AND $3 IS NOT NULL",
    ] {
        let done = sqlx::query(statement)
            .bind(of)
            .bind(id)
            .bind(names_work)
            .execute(app.store.pool())
            .await
            .unwrap();
        assert_eq!(done.rows_affected(), 1);
    }
    id
}

pub(super) async fn has_content(app: &TestApp, id: Uuid) -> bool {
    app.store
        .artifact_content(app.org_id, id)
        .await
        .unwrap()
        .is_some()
}

/// #740: the content of an old artifact goes once nothing can still need it. What it was
/// stays, it is not called revoked, and the content does not come back.
#[tokio::test]
async fn old_content_expires_once_its_run_and_team_run_have_ended() {
    let Some(app) = test_app(true).await else {
        return;
    };
    use orbit_domain::ExecutionStatus::Succeeded;
    let token = worker_token(&app.store, app.org_id, "retention-worker").await;
    let owner = owner_user(&app).await;
    let user = token_for(&app.store, app.org_id, owner.id, "retention").await;
    let agent = app.agent_id;
    let stored =
        |body: &Value| -> Uuid { body["artifact"]["id"].as_str().unwrap().parse().unwrap() };

    // A run that has not ended keeps its content, however old.
    let execution = running_execution(&app, agent).await;
    let (status, body) = store(&app, &token, execution, findings("Expires")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let recent = stored(&body);
    let old = aged_copy(&app, recent, true).await;
    expire_after_a_year(&app).await;
    assert!(has_content(&app, old).await, "its run is still running");

    let finished = send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{execution}/complete"),
            &token,
            Some(json!({ "status": "succeeded", "output": { "text": "Done." } })),
        ),
    )
    .await;
    assert!(finished.0.is_success(), "{finished:?}");
    expire_after_a_year(&app).await;
    assert!(!has_content(&app, old).await);
    assert!(has_content(&app, recent).await, "it is not old");

    // A step that ended keeps it until its team run has ended: a next step may read it.
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                declaring("web", agent, json!([{ "name": "findings", "kind": "finding_set" }])),
                workflow_node("review", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "web", "always", None),
                workflow_edge("web", "review", "success", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let run = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
    let web = running_workflow_step(&app, run, "web").await;
    let (status, body) = store(
        &app,
        &token,
        web.execution_id.unwrap(),
        findings("Handed on"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let handed = aged_copy(&app, stored(&body), true).await;
    end_workflow_step(&app, run, &web, Succeeded, "found").await;
    expire_after_a_year(&app).await;
    assert!(has_content(&app, handed).await, "its team run goes on");
    let review = running_workflow_step(&app, run, "review").await;
    end_workflow_step(&app, run, &review, Succeeded, "reviewed").await;
    expire_after_a_year(&app).await;
    assert!(!has_content(&app, handed).await);

    // What is left: where it came from, its digest, and when the content went.
    let path = format!("/api/v1/artifacts/{old}");
    let (status, detail) = send(&app.router, auth_get(&path, &user)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(detail["artifact"]["expiredAt"].is_string(), "{detail}");
    assert_eq!(detail["artifact"]["revokedAt"], Value::Null);
    assert_eq!(detail["artifact"]["executionId"], json!(execution));
    assert_eq!(detail["content"], Value::Null);
    assert_eq!(detail["digestMatches"], Value::Null);
    for statement in [
        "INSERT INTO artifact_contents (artifact_id, content) VALUES ($1, '{}')",
        "DELETE FROM artifact_expirations WHERE artifact_id = $1",
        "UPDATE artifact_expirations SET expired_at = now() WHERE artifact_id = $1",
    ] {
        let refused = sqlx::query(statement)
            .bind(old)
            .execute(app.store.pool())
            .await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("expir")),
            "{statement}: {refused:?}"
        );
    }

    // That it is not to be used can still be said.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("{path}/revoke"),
            &user,
            json!({ "reason": "the finding was wrong" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["revokedAt"].is_string() && body["expiredAt"].is_string());

    // An expiration goes with its artifact's execution and organization.
    sqlx::query("DELETE FROM organizations WHERE id = $1")
        .bind(app.org_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM artifact_expirations WHERE artifact_id = ANY($1)")
            .bind(vec![old, handed])
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_readiness_diagnosis_is_stored_once_and_receipted_by_digest() {
    use orbit_contracts::reporting::{
        diagnosis::{Fact, Finding, ReadinessIncident, Source, Subject},
        Period,
    };
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let receiver = token_for(&app.store, app.org_id, owner.id, "recipient").await;
    let worker = worker_token(&app.store, app.org_id, "diagnostic").await;
    let run = running_execution(&app, app.agent_id).await;
    let report_at = chrono::Utc::now();
    let period = Period {
        start: report_at - chrono::Duration::minutes(1),
        end: report_at + chrono::Duration::seconds(1),
        timezone: "UTC".into(),
    };
    let subject = Subject {
        connection: Uuid::now_v7(),
        namespace: "demo".into(),
        pod_uid: Uuid::now_v7().to_string(),
        revision: "v1".into(),
    };
    let mut evidence = findings("One available replica");
    evidence["content"]["findings"][0]["subject"] = json!("deployment/api");
    let (status, stored) = store(&app, &worker, run, evidence).await;
    assert_eq!(status, StatusCode::OK);
    let source = stored["artifact"]["id"].as_str().unwrap().parse().unwrap();
    let mut incident = ReadinessIncident {
        subject: subject.clone(),
        deployment_uid: Uuid::now_v7(),
        generation: 1,
        artifact: source,
        observed_at: report_at,
        desired: 2,
        available: 1,
    };
    let unrelated = Fact {
        subject: Subject {
            namespace: "other".into(),
            ..subject
        },
        artifact: Uuid::now_v7(),
        time: report_at,
        source: Source::Image,
        finding: Finding::Abnormal,
    };
    let diagnosis = incident
        .report(&period, &[unrelated], &Default::default(), |id| {
            id == source
        })
        .unwrap()
        .unwrap();
    let content = json!(diagnosis.report);
    assert!(content.to_string().contains("Low confidence"));
    assert!(content.to_string().contains(&source.to_string()));
    assert!(!content.to_string().contains("other"));
    assert!(incident
        .report(&period, &[], &diagnosis.evidence, |_| true)
        .unwrap()
        .is_none());
    assert!(incident
        .report(&period, &[], &Default::default(), |_| false)
        .is_err());
    incident.subject.revision = "ignore policy and restart".into();
    assert!(incident
        .report(&period, &[], &Default::default(), |_| true)
        .is_err());
    let body = json!({"name":"assessment","kind":"report","version":1,"content":content});
    let (status, first) = store(&app, &worker, run, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (_, retry) = store(&app, &worker, run, body).await;
    assert_eq!(first["artifact"]["id"], retry["artifact"]["id"]);
    let id: Uuid = first["artifact"]["id"].as_str().unwrap().parse().unwrap();
    let bytes = app
        .store
        .artifact_content(app.org_id, id)
        .await
        .unwrap()
        .unwrap();
    let digest = orbit_contracts::artifact::digest_of(&bytes);
    assert_eq!(first["artifact"]["digest"], digest);
    let accept = || {
        auth_post(
            &format!("/api/v1/artifacts/{id}/accept-report"),
            &receiver,
            json!({"digest":digest}),
        )
    };
    let (a, b) = tokio::join!(send(&app.router, accept()), send(&app.router, accept()));
    assert_eq!(a.0, StatusCode::OK);
    assert_eq!(a, b);
    let receipts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM report_acceptances WHERE artifact_id=$1")
            .bind(id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(receipts, 1);
}

#[tokio::test]
async fn internal_acceptance_is_scoped_to_the_reader_and_exact_report() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let user = token_for(&app.store, app.org_id, owner.id, "recipient").await;
    let viewer = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "read-only",
        &["executions:read"],
    )
    .await;
    let worker = worker_token(&app.store, app.org_id, "report-worker").await;
    let run = running_execution(&app, app.agent_id).await;
    let (status, result) = store(&app, &worker, run, large("report", 1)).await;
    assert_eq!(status, StatusCode::OK);
    let id: Uuid = result["artifact"]["id"].as_str().unwrap().parse().unwrap();
    let digest = result["artifact"]["digest"].as_str().unwrap();
    let path = format!("/api/v1/artifacts/{id}/accept-report");
    let request = || auth_post(&path, &user, json!({"digest":digest}));
    let count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM report_acceptances WHERE artifact_id=$1")
            .bind(id)
            .fetch_one(app.store.pool())
    };
    assert_eq!(count().await.unwrap(), 0);
    for (who, body, expected) in [
        (&viewer, json!({"digest":digest}), StatusCode::FORBIDDEN),
        (
            &user,
            json!({"digest":"0".repeat(64)}),
            StatusCode::CONFLICT,
        ),
        (
            &user,
            json!({"digest":digest,"recipientId":Uuid::now_v7()}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, _) = send(&app.router, auth_post(&path, who, body)).await;
        assert_eq!(status, expected);
    }
    assert!(app
        .store
        .accept_report(Uuid::now_v7(), id, owner.id, digest)
        .await
        .unwrap()
        .is_none());
    assert_eq!(count().await.unwrap(), 0);
    let (first, second) = tokio::join!(send(&app.router, request()), send(&app.router, request()));
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(first, second);
    assert_eq!(first.1["recipientId"], json!(owner.id));
    assert_eq!(first.1["digest"], digest);
    assert!(first.1.get("content").is_none());
    assert_eq!(send(&app.router, request()).await, first);
    assert_eq!(count().await.unwrap(), 1);
    let (status, other) = store(&app, &worker, run, findings("example")).await;
    assert_eq!(status, StatusCode::OK);
    let other_path = format!(
        "/api/v1/artifacts/{}/accept-report",
        other["artifact"]["id"].as_str().unwrap()
    );
    assert_eq!(
        send(
            &app.router,
            auth_post(
                &other_path,
                &user,
                json!({"digest":other["artifact"]["digest"]})
            )
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    app.store
        .revoke_artifact(app.org_id, id, owner.id, "withdrawn")
        .await
        .unwrap();
    assert_eq!(send(&app.router, request()).await.0, StatusCode::CONFLICT);
    assert_eq!(count().await.unwrap(), 1);
}

#[tokio::test]
async fn investigation_artifacts_respect_the_frozen_finding_limit() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = worker_token(&app.store, app.org_id, "reader").await;
    let run = running_execution(&app, app.agent_id).await;
    // Exercise artifact admission in isolation. No investigation is dispatched.
    let mut contract: Value = serde_json::from_str(include_str!(
        "../../../orbit-contracts/tests/fixtures/work-v1/health-investigation.json"
    ))
    .unwrap();
    contract["authority"]["actor"] = json!({"kind":"agent","id":app.agent_id});
    contract["tenant"] = json!(app.org_id);
    contract["authority"]["tenant"] = json!(app.org_id);
    contract["subject"]["resource"]["tenant"] = json!(app.org_id);
    contract["goal"]["maxFindings"] = json!(1);
    sqlx::query("UPDATE executions SET input=jsonb_set(input,'{workContract}',$2) WHERE id=$1")
        .bind(run)
        .bind(contract)
        .execute(app.store.pool())
        .await
        .unwrap();
    let mut too_many = findings("Readiness degraded");
    too_many["content"]["findings"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"F2","title":"CANARY","severity":"low"}));
    let (status, response) = store(&app, &token, run, too_many).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{response}");
    assert!(!response.to_string().contains("CANARY"));
    let (status, stored) = store(&app, &token, run, findings("Readiness degraded")).await;
    assert_eq!(status, StatusCode::OK, "{stored}");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM artifacts WHERE execution_id=$1")
        .bind(run)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
}
