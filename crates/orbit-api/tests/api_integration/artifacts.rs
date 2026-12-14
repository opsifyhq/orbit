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
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                workflow_node("plan", agent, &[]),
                workflow_node("web", agent, &[]),
                workflow_node("api", agent, &[]),
                workflow_node("review", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "plan", "always", None),
                workflow_edge("plan", "web", "success", None),
                workflow_edge("plan", "api", "success", None),
                workflow_edge("web", "review", "success", None),
                workflow_edge("api", "review", "success", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
    let plan = running_workflow_step(&app, run_id, "plan").await;
    let execution = plan.execution_id.unwrap();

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
    assert_eq!(artifact["teamRunId"], json!(run_id));
    assert_eq!(artifact["stepNode"], "plan");
    assert_eq!(artifact["stepAttempt"], 1);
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
    end_workflow_step(&app, run_id, &plan, Succeeded, "the plan").await;
    let mut body = findings("x");
    body["name"] = json!("late");
    let (status, body) = store(&app, &token, execution, body).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "artifact_not_running");

    // Two steps of the same run in parallel: each has its own artifacts under the
    // same name, bound to its own step. The bytes of one execution are bounded.
    let web = running_workflow_step(&app, run_id, "web").await;
    let api = running_workflow_step(&app, run_id, "api").await;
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
        assert_eq!(detail["artifact"]["teamRunId"], json!(run_id));
    }
    for n in 0..4 {
        let (status, body) = store(
            &app,
            &token,
            web.execution_id.unwrap(),
            large(&format!("big{n}"), 12),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{n}: {body}");
    }
    let (status, body) = store(&app, &token, web.execution_id.unwrap(), large("big4", 12)).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "artifact_limit");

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
        .bind(api.execution_id.unwrap())
        .execute(app.store.pool())
        .await
        .unwrap();
    let mut body = findings("x");
    body["name"] = json!("after-stop");
    let (status, body) = store(&app, &token, api.execution_id.unwrap(), body).await;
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
    assert_eq!(detail["artifact"]["stepNode"], "plan");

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
