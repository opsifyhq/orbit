//! Team queues, work sources and claims, completion policies, delivery results, issue
//! synchronisation and recovery holds, for both code hosts.
//!
//!     cargo test -p orbit-api --test api_integration queue_delivery::

use super::*;

#[tokio::test]
async fn team_queue_requires_team_view_and_use() {
    let Some(app) = test_app(false).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            "queue-alice@test.local",
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            "queue-bob@test.local",
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let charlie = app
        .store
        .ensure_user(
            app.org_id,
            "queue-charlie@test.local",
            "Charlie",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let charlie_token = token_for(&app.store, app.org_id, charlie.id, "charlie").await;

    let team = app
        .store
        .create_agent_team(
            app.org_id,
            "Queue team",
            "",
            &json!({ "steps": [] }),
            Some(alice.id),
        )
        .await
        .unwrap();
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team.id, alice.id)
        .await
        .unwrap();
    let access_team = app
        .store
        .create_access_team(
            app.org_id,
            "Queue viewers",
            &format!("queue-{}", Uuid::now_v7()),
            Some(alice.id),
        )
        .await
        .unwrap();
    app.store
        .upsert_team_member(access_team.id, bob.id, "viewer")
        .await
        .unwrap();
    app.store
        .set_resource_visibility(
            app.org_id,
            "agent_teams",
            team.id,
            "team",
            Some(access_team.id),
        )
        .await
        .unwrap();

    // A non-member cannot see the queue at all.
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &charlie_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &charlie_token,
            json!({ "items": [{ "externalKey": "x" }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A team viewer can read the queue but cannot enqueue or run.
    let (status, _) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &bob_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &bob_token,
            json!({ "items": [{ "externalKey": "x" }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/queue", team.id),
            &alice_token,
            json!({ "items": [{ "externalKey": "item-1" }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let item_id = body[0]["id"].as_str().unwrap();
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{}/queue/{item_id}/run", team.id),
            &bob_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// #432: an enqueue batch is stored all or nothing, a repeated key is returned
/// unchanged with `created: false`, and older items can be paged to.
#[tokio::test]
async fn team_queue_batches_are_atomic_and_pageable() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let path = format!("/api/v1/agent-teams/{team}/queue");

    let (status, body) = send(
        &app.router,
        post(
            &path,
            json!({ "items": [{ "externalKey": "a" }, { "externalKey": "   " }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (_, listed) = send(&app.router, get(&path)).await;
    assert_eq!(
        listed["items"].as_array().unwrap().len(),
        0,
        "nothing stored: {listed}"
    );

    let (status, body) = send(
        &app.router,
        post(
            &path,
            json!({ "items": [{ "externalKey": "a", "payload": { "task": "first" } }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body[0]["created"], true);
    let (status, body) = send(
        &app.router,
        post(
            &path,
            json!({ "items": [{ "externalKey": "a", "payload": { "task": "second" } }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["created"], false);
    assert_eq!(body[0]["payload"]["task"], "first");
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("team_queue.enqueued"))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "a repeated key is not a new enqueue");

    let items: Vec<Value> = (0..5)
        .map(|i| json!({ "externalKey": format!("k{i}") }))
        .collect();
    let (status, _) = send(&app.router, post(&path, json!({ "items": items }))).await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, page) = send(&app.router, get(&format!("{path}?limit=2"))).await;
    let items = page["items"].as_array().unwrap().clone();
    assert_eq!(page["total"], 6);
    assert_eq!(
        items
            .iter()
            .map(|i| i["externalKey"].clone())
            .collect::<Vec<_>>(),
        [json!("k3"), json!("k4")]
    );
    let cursor = page["nextCursor"].as_str().unwrap();
    let (_, older) = send(
        &app.router,
        get(&format!("{path}?limit=10&cursor={cursor}")),
    )
    .await;
    assert_eq!(
        older["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["externalKey"].clone())
            .collect::<Vec<_>>(),
        [json!("a"), json!("k0"), json!("k1"), json!("k2")]
    );
    assert_eq!(older["nextCursor"], Value::Null);
    let (status, body) = send(&app.router, get(&format!("{path}?limit=0"))).await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
}

#[tokio::test]
async fn concurrent_queue_start_creates_exactly_one_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let item = queue_item(&app, team, "gh#1", 1).await;
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let router = app.router.clone();
        tasks.push(tokio::spawn(async move {
            send(
                &router,
                post(
                    &format!("/api/v1/agent-teams/{team}/queue/{item}/run"),
                    json!({}),
                ),
            )
            .await
            .0
        }));
    }
    let mut created = 0;
    for task in tasks {
        let status = task.await.unwrap();
        if status == StatusCode::CREATED {
            created += 1;
        } else {
            assert_eq!(status, StatusCode::CONFLICT);
        }
    }
    assert_eq!(created, 1);
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id = $1")
        .bind(team)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    assert_eq!(runs, 1);
    let stored = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(stored.status, "running");
    assert!(stored.team_run_id.is_some());
}

/// Cancelling a queue item stops its run, so it needs executions:cancel like
/// POST /team-runs/{id}/cancel; a token that may only start runs cannot stop one.
#[tokio::test]
async fn cancelling_a_queue_item_needs_the_cancel_permission() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let (item, run) = start_queue_run(&app, team, "gh#cancel-permission").await;
    let owner = owner_user(&app).await;
    let starter = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "starter",
        &["executions:create", "harnesses:read"],
    )
    .await;
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/cancel"),
            &starter,
            json!({}),
        ),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    assert_ne!(
        app.store
            .get_team_run(app.org_id, run)
            .await
            .unwrap()
            .status,
        "cancelled"
    );
}

/// #299: cancelling a queue item must stop its step execution, not only the run row,
/// and the item cannot start a second run while that execution is still stopping.
#[tokio::test]
async fn cancelling_a_queue_item_stops_its_execution() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;

    // Claimed by a worker: the execution is asked to stop.
    let (item, run) = start_queue_run(&app, team, "gh#299a").await;
    let (execution, _, _) = run_execution(run).await;
    app.store
        .claim_execution(execution, "worker-299")
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, exec_status, cancel_requested) = run_execution(run).await;
    assert_eq!(exec_status, "dispatched");
    assert!(cancel_requested, "the worker must be told to stop");
    assert_eq!(
        app.store
            .get_team_run(app.org_id, run)
            .await
            .unwrap()
            .status,
        "cancelled"
    );
    // #431: the run's steps end with it.
    let steps = app.store.list_team_steps(run).await.unwrap();
    assert!(!steps.is_empty());
    assert!(
        steps.iter().all(|step| step.status == "cancelled"),
        "{:?}",
        steps.iter().map(|step| &step.status).collect::<Vec<_>>()
    );

    // While that execution is still stopping, the item cannot be requeued.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/requeue"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/retry"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    sqlx::query("UPDATE executions SET status = 'cancelled', finished_at = now() WHERE id = $1")
        .bind(execution)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/requeue"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "pending");

    // Not yet claimed: the execution is cancelled outright.
    let (item, run) = start_queue_run(&app, team, "gh#299b").await;
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, exec_status, _) = run_execution(run).await;
    assert_eq!(exec_status, "cancelled");
}

#[tokio::test]
async fn retry_and_requeue_cannot_revive_succeeded_and_retry_respects_max_attempts() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let done = queue_item(&app, team, "gh#3", 3).await;
    app.store
        .set_team_queue_status(app.org_id, done, "succeeded", None)
        .await
        .unwrap();
    for action in ["retry", "requeue", "cancel"] {
        let (status, _) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{team}/queue/{done}/{action}"),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}");
    }
    assert_eq!(
        app.store
            .get_team_queue_item(app.org_id, done)
            .await
            .unwrap()
            .status,
        "succeeded"
    );

    // max_attempts = 1: the first manual retry is allowed, the next is refused.
    let failed = queue_item(&app, team, "gh#4", 1).await;
    app.store
        .set_team_queue_status(app.org_id, failed, "failed", Some("boom"))
        .await
        .unwrap();
    let url = format!("/api/v1/agent-teams/{team}/queue/{failed}/retry");
    let (status, body) = send(&app.router, post(&url, json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "pending");
    assert_eq!(body["attempts"], 1);
    app.store
        .set_team_queue_status(app.org_id, failed, "failed", Some("boom"))
        .await
        .unwrap();
    let (status, _) = send(&app.router, post(&url, json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // requeue is the explicit reset.
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{failed}/requeue"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn terminal_run_with_unclosed_queue_item_is_reconciled() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let item = queue_item(&app, team, "gh#5", 1).await;
    app.store
        .claim_team_queue_item(app.org_id, item)
        .await
        .unwrap()
        .unwrap();
    let run = app
        .store
        .create_team_run(app.org_id, team, &json!({}), None)
        .await
        .unwrap();
    assert!(app
        .store
        .attach_team_run_to_queue_item(app.org_id, item, run.id)
        .await
        .unwrap());
    // Run reached a terminal state but close_queue_loop never completed.
    app.store
        .finish_team_run(run.id, "failed", None, Some("boom"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        app.store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap()
            .status,
        "running"
    );
    reconcile_own_outcomes(&app).await.unwrap();
    let stored = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(stored.status, "failed");
    assert_eq!(stored.error.as_deref(), Some("boom"));
}

/// #384: queue items may only target the team's repositories, like `create_run`.
#[tokio::test]
async fn enqueue_refuses_repositories_outside_the_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "repository": "acme/app", "repositories": [{ "repository": "acme/lib", "path": "lib" }] }),
    )
    .await;
    let enqueue = |items: Value| {
        post(
            &format!("/api/v1/agent-teams/{team}/queue"),
            json!({ "items": items }),
        )
    };
    for items in [
        json!([{ "externalKey": "x#1", "repository": "acme/private-other" }]),
        json!([{ "externalKey": "x#2", "payload": { "repository": "acme/private-other" } }]),
        json!([{ "externalKey": "x#3", "payload": { "repositories": [{ "repository": "acme/private-other", "path": "o" }] } }]),
    ] {
        let (status, body) = send(&app.router, enqueue(items)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let (status, body) = send(
        &app.router,
        enqueue(json!([
            { "externalKey": "x#4", "repository": "ACME/app" },
            { "externalKey": "x#5", "payload": { "repositories": [{ "repository": "acme/lib", "path": "lib" }] } },
            { "externalKey": "x#6" },
        ])),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let keys = app
        .store
        .list_team_queue_external_keys(team, 10)
        .await
        .unwrap();
    assert_eq!(keys.len(), 3, "{keys:?}");
}

/// #384: an item stored with a foreign repository (before enqueue validated it, or by
/// hand) is refused when started, and no run is created for it.
#[tokio::test]
async fn stored_queue_item_with_a_foreign_repository_is_refused_on_start() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "repository": "acme/app" }),
    )
    .await;
    let item = app
        .store
        .try_enqueue_team_item(
            app.org_id,
            team,
            "x#1",
            Some("acme/private-other"),
            &json!({}),
            1,
        )
        .await
        .unwrap()
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{}/run", item.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let stored = app
        .store
        .get_team_queue_item(app.org_id, item.id)
        .await
        .unwrap();
    assert_eq!(stored.status, "failed");
    assert!(stored.error.unwrap_or_default().contains("repository"));
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id = $1")
        .bind(team)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    assert_eq!(runs, 0);
}

/// #384: the outcome writer only touches the work source's repository, whatever
/// repository the queue item carries.
#[tokio::test]
async fn outcome_writer_never_contacts_a_foreign_repository() {
    // The mock GitHub listens on loopback, which the outbound guard (#142) blocks unless
    // explicitly allowed.
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let hits: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let recorded = hits.clone();
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let recorded = recorded.clone();
        async move {
            recorded
                .lock()
                .unwrap()
                .push(format!("{} {}", request.method(), request.uri().path()));
            axum::Json(json!({ "number": 1, "labels": [{ "name": "agent-in-progress" }] }))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .expect("github connector");
    let connection = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            &format!("outcome-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}") }),
            &[],
            None,
            None,
        )
        .await
        .unwrap();
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection.id,
            "repository": "acme/app", "pollSeconds": 3600
        } }),
    )
    .await;

    for (key, repository) in [("x#1", "acme/private-other"), ("acme/app#1", "acme/app")] {
        let item = app
            .store
            .try_enqueue_team_item(app.org_id, team, key, Some(repository), &json!({}), 1)
            .await
            .unwrap()
            .unwrap();
        app.store
            .claim_team_queue_item(app.org_id, item.id)
            .await
            .unwrap()
            .unwrap();
        let run = app
            .store
            .create_team_run(app.org_id, team, &json!({}), None)
            .await
            .unwrap();
        assert!(app
            .store
            .attach_team_run_to_queue_item(app.org_id, item.id, run.id)
            .await
            .unwrap());
        app.store
            .finish_team_run(run.id, "succeeded", Some(&json!({ "text": "done" })), None)
            .await
            .unwrap()
            .unwrap();
        reconcile_own_outcomes(&app).await.unwrap();
        let stored = app
            .store
            .get_team_queue_item(app.org_id, item.id)
            .await
            .unwrap();
        assert_eq!(stored.status, "succeeded", "{repository}");
    }
    let hits = hits.lock().unwrap().clone();
    assert!(
        hits.iter().all(|hit| !hit.contains("private-other")),
        "foreign repository contacted: {hits:?}"
    );
    assert!(
        hits.iter().any(|hit| hit == "GET /repos/acme/app/issues/1"),
        "work source repository not updated: {hits:?}"
    );
}

/// #997: the run of a queue item and the item's link to it are one write, so a stop in
/// between cannot leave a run that starts for an item another run is made for as well.
#[tokio::test]
async fn a_queue_items_run_does_not_exist_without_the_link_to_it() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let item = queue_item(&app, team, "acme/app#1", 3).await;
    let name = format!("no_link_{}", item.simple());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION {name}() RETURNS trigger AS $$ BEGIN \
           IF NEW.id = '{item}' AND NEW.team_run_id IS NOT NULL THEN \
             RAISE EXCEPTION 'stopped here'; END IF; \
           RETURN NEW; END; $$ LANGUAGE plpgsql; \
         CREATE TRIGGER {name} BEFORE UPDATE ON team_queue_items \
           FOR EACH ROW EXECUTE FUNCTION {name}();"
    )))
    .execute(app.store.pool())
    .await
    .unwrap();
    let path = format!("/api/v1/agent-teams/{team}/queue/{item}/run");
    let (refused, body) = send(&app.router, post(&path, json!({}))).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER {name} ON team_queue_items; DROP FUNCTION {name}();"
    )))
    .execute(app.store.pool())
    .await
    .unwrap();
    assert!(refused.is_server_error(), "{body}");
    let runs = || async {
        app.store
            .list_team_runs(app.org_id, None, Some(team), None, None, 10, None)
            .await
            .unwrap()
            .0
    };
    assert!(runs().await.is_empty());

    let (status, body) = send(&app.router, post(&path, json!({}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run = runs().await.pop().unwrap();
    assert_eq!(run.input["queueItemId"], json!(item));
    let item = app.store.get_team_queue_item(app.org_id, item).await;
    assert_eq!(item.unwrap().team_run_id, Some(run.id));
}

/// #997: a run ends without waiting for its code host. What the host has to be told is
/// left to the outcome pass, so one host that does not answer holds no other team's run.
#[tokio::test]
async fn a_silent_code_host_does_not_hold_the_end_of_a_run() {
    let limit = std::time::Duration::from_secs(5);
    for lost_worker in [false, true] {
        let Some(app) = test_app_allowing_loopback().await else {
            return;
        };
        let (team, _) = github_outcome_fixture(&app).await;
        let (item, run) = start_queue_run(&app, team, "acme/app#1").await;
        // It takes connections and never answers.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", silent.local_addr().unwrap());
        let answering: Value = sqlx::query_scalar(
            "UPDATE connections c SET config = $2 FROM connections old \
             WHERE old.id = c.id AND c.org_id = $1 AND old.config->>'baseUrl' LIKE 'http://127.0.0.1:%' \
             RETURNING old.config",
        )
        .bind(app.org_id)
        .bind(json!({ "baseUrl": address }))
        .fetch_one(app.store.pool())
        .await
        .unwrap();
        let expected = if lost_worker {
            // The worker restarts while it has the run: its heartbeat ends the run.
            let token = worker_token(&app.store, app.org_id, "restarting").await;
            let worker_id = format!("restarting-{}", Uuid::now_v7());
            let execution = claim_as(&app, &token, &worker_id).await.unwrap();
            app.store
                .mark_execution_running(execution, None)
                .await
                .unwrap();
            for active in [vec![execution], vec![]] {
                let beat = worker_request(
                    "POST",
                    "/api/v1/worker/heartbeat",
                    &token,
                    Some(json!({
                        "workerId": worker_id, "harnesses": ["mock"], "target": "local",
                        "bootId": Uuid::now_v7(), "startedAt": Utc::now(),
                        "activeExecutionIds": active,
                    })),
                );
                let (status, body) = tokio::time::timeout(limit, send(&app.router, beat))
                    .await
                    .expect("the heartbeat waited for the code host");
                assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
            }
            "failed"
        } else {
            succeed_current_step(&app, run).await;
            let current = app.store.get_team_run(app.org_id, run).await.unwrap();
            tokio::time::timeout(limit, orbit_api::team_runs::advance(&app.state, current))
                .await
                .expect("the run's end waited for the code host")
                .unwrap();
            "succeeded"
        };
        let ended = app.store.get_team_run(app.org_id, run).await.unwrap();
        assert_eq!(ended.status, expected);
        let status = || async {
            app.store
                .get_team_queue_item(app.org_id, item)
                .await
                .unwrap()
                .status
        };
        assert_eq!(status().await, "running");

        sqlx::query(
            "UPDATE connections SET config = $2 WHERE org_id = $1 AND config->>'baseUrl' = $3",
        )
        .bind(app.org_id)
        .bind(answering)
        .bind(address)
        .execute(app.store.pool())
        .await
        .unwrap();
        reconcile_own_outcomes(&app).await.unwrap();
        assert_eq!(status().await, expected);
    }
}

#[tokio::test]
async fn github_check_receipts_are_bound_to_the_claim_and_replay_once() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (team, _) = github_outcome_fixture(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
    source["checkBaseline"] = json!(true);
    source["completionPolicy"] = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main","headPrefix":"orbit/","requiredChecks":["node-test-v1"]}});
    let path = format!("/api/v1/agent-teams/{team}");
    let (status, body) = send(&app.router, patch_json(&path, json!({"workSource":source}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let item = store
        .try_enqueue_team_item(
            org,
            team,
            "acme/app#12",
            Some("acme/app"),
            &json!({"checkBaseline":false}),
            3,
        )
        .await
        .unwrap()
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(&format!("{path}/queue/{}/run", item.id), json!({})),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let token = worker_token(store, org, "check-worker").await;
    let other = worker_token(store, org, "other-worker").await;
    let id = claim_as(&app, &token, "check-worker").await.unwrap();
    let base = format!("/api/v1/worker/executions/{id}");
    let (_, context) = send(
        &app.router,
        worker_request("GET", &format!("{base}/context"), &token, None),
    )
    .await;
    assert_eq!(context["checkPlan"]["baseline"], true, "{context}");
    let (status, _) = send(
        &app.router,
        worker_request("POST", &format!("{base}/running"), &token, Some(json!({}))),
    )
    .await;
    assert!(status.is_success());
    let now = chrono::Utc::now();
    let mut receipt = json!({"check":"node-test-v1","phase":"baseline","dispatchedAt":context["execution"]["startedAt"],
        "startedAt":now,"finishedAt":now,"commit":"a".repeat(40),"tree":"b".repeat(40),"exitCode":1,"result":"failed"});
    let route = format!("{base}/checks");
    let submit = |key: &str, value: Value| worker_request("POST", &route, key, Some(value));
    assert_eq!(
        send(&app.router, submit(&other, receipt.clone())).await.0,
        StatusCode::NOT_FOUND
    );
    let mut unknown = receipt.clone();
    unknown["check"] = json!("arbitrary");
    assert!(send(&app.router, submit(&token, unknown))
        .await
        .0
        .is_client_error());
    for _ in 0..2 {
        let (status, body) = send(&app.router, submit(&token, receipt.clone())).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    receipt["result"] = json!("passed");
    receipt["exitCode"] = json!(0);
    assert_eq!(
        send(&app.router, submit(&token, receipt.clone())).await.0,
        StatusCode::CONFLICT
    );
    receipt["phase"] = json!("final");
    receipt["commit"] = json!("c".repeat(40));
    let forged = send(
        &app.router,
        worker_request(
            "POST",
            &format!("{base}/events"),
            &token,
            Some(json!({"level":"info","kind":"log","message":"passed","data":receipt})),
        ),
    )
    .await;
    assert!(forged.0.is_success());
    assert_eq!(store.execution_checks(org, id).await.unwrap().len(), 1);
    assert_eq!(
        send(&app.router, submit(&token, receipt.clone())).await.0,
        StatusCode::NO_CONTENT
    );
    receipt["stdout"] = json!("must never persist");
    assert!(send(&app.router, submit(&token, receipt.clone()))
        .await
        .0
        .is_client_error());
    receipt.as_object_mut().unwrap().remove("stdout");
    // #696: a version 1 run takes no version 2 receipt.
    let bound = json!({"version": 2, "attemptDigest": "0".repeat(64), "report": receipt});
    let (status, _) = send(
        &app.router,
        worker_request("POST", &format!("{base}/bound-checks"), &token, Some(bound)),
    )
    .await;
    assert!(status.is_client_error(), "{status}");
    assert_eq!(context.get("boundCheckPlan"), None, "{context}");
    receipt["dispatchedAt"] = json!(now);
    assert_eq!(
        send(&app.router, submit(&token, receipt)).await.0,
        StatusCode::CONFLICT
    );
    let saved = store.execution_checks(org, id).await.unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].0, "acme/app");
    assert_eq!(saved[0].1.exit_code, Some(1));
    assert_eq!(saved[1].1.exit_code, Some(0));
    assert!(store
        .execution_checks(Uuid::now_v7(), id)
        .await
        .unwrap()
        .is_empty());
}

/// #696: check receipts of a GitLab policy run. The plan is read from the frozen
/// binding; a receipt is accepted only from the worker of the dispatch, for the
/// attempt the control plane computed; receipts of another project, run or attempt
/// prove nothing; and no receipt, summary or pipeline promotes the result.
#[tokio::test]
async fn gitlab_check_receipts_are_bound_to_the_attempt_and_never_promote() {
    use orbit_contracts::binding::DeliveryBinding;
    use orbit_contracts::checks::BoundCheckPlan;
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabIntentFixture::start().await;
    const API: &str = GitlabIntentFixture::PROJECT;
    const WEB: &str = "acme/platform/web";
    const CHECK: &str = "node-test-v1";
    const BROKEN: &str = "1111111111111111111111111111111111111111";
    const FIXED: &str = "2222222222222222222222222222222222222222";
    const LATER: &str = "3333333333333333333333333333333333333333";
    const TREE: &str = "4444444444444444444444444444444444444444";
    {
        let mut state = gitlab.state.lock().unwrap();
        let known = Some((4712, WEB.to_string()));
        state.projects.insert(WEB.into(), known.clone());
        state.projects.insert("4712".into(), known);
    }
    let policy = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":[CHECK]}});
    // The API project's team has a check step and a delivery step.
    let tester =
        create_demo_agent(store, org, app.state.dev_identity.as_ref().unwrap().user_id).await;
    let (api_team, connection) = gitlab.team(&app, Some(&policy)).await;
    let (web_team, web_connection) = gitlab.team(&app, Some(&policy)).await;
    for (team, project, steps) in [(api_team, API, 2), (web_team, WEB, 1)] {
        let mut source =
            store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
        source["project"] = json!(project);
        source["checkBaseline"] = json!(true);
        let steps: Vec<Value> = [app.agent_id, tester][..steps]
            .iter()
            .map(|agent| json!({"agentId": agent}))
            .collect();
        let (status, body) = send(
            &app.router,
            patch_json(
                &format!("/api/v1/agent-teams/{team}"),
                json!({"workSource": source, "steps": steps}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sqlx::query("UPDATE agent_teams SET last_poll_at = now() WHERE id = $1")
            .bind(team)
            .execute(&pool)
            .await
            .unwrap();
    }
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "gitlab-check-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let stranger = worker_token(store, org, "gitlab-check-stranger").await;
    let post_as = |token: &str, execution: Uuid, path: &str, body: Value| {
        let (app, token, path) = (&app, token.to_owned(), path.to_owned());
        async move {
            send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/{path}"),
                    &token,
                    Some(body),
                ),
            )
            .await
            .0
        }
    };
    // The run's current step, claimed by the worker and running: its id, its
    // dispatch time and the check plan the worker is given.
    let begin = |run: Uuid| {
        let (app, token, post_as) = (&app, token.clone(), &post_as);
        let worker = worker.id;
        async move {
            let execution = app
                .store
                .current_team_step(run)
                .await
                .unwrap()
                .unwrap()
                .execution_id
                .unwrap();
            app.store
                .claim_execution(execution, "gitlab-check-worker")
                .await
                .unwrap()
                .unwrap();
            app.store
                .bind_execution_worker_token(execution, worker)
                .await
                .unwrap();
            assert!(post_as(&token, execution, "running", json!({}))
                .await
                .is_success());
            let (status, context) = send(
                &app.router,
                worker_request(
                    "GET",
                    &format!("/api/v1/worker/executions/{execution}/context"),
                    &token,
                    None,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{context}");
            let dispatched = context["execution"]["startedAt"].clone();
            assert_eq!(context["checkPlan"], Value::Null, "{context}");
            (execution, dispatched, context["boundCheckPlan"].clone())
        }
    };
    let finish_step = |run: Uuid, execution: Uuid, output: Value| {
        let app = &app;
        async move {
            app.store
                .finish_execution(
                    execution,
                    orbit_domain::ExecutionStatus::Succeeded,
                    Some(&output),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            let run = app.store.get_team_run(org, run).await.unwrap();
            orbit_api::team_runs::advance(&app.state, run)
                .await
                .unwrap();
        }
    };
    let now = chrono::Utc::now();
    let report = |dispatched: &Value, phase: &str, commit: &str, result: &str| {
        let exit = match result {
            "passed" => json!(0),
            "failed" => json!(1),
            _ => Value::Null,
        };
        json!({"check":CHECK,"phase":phase,"dispatchedAt":dispatched,"startedAt":now,
            "finishedAt":now,"commit":commit,"tree":TREE,"exitCode":exit,"result":result})
    };
    let bound =
        |digest: &Value, report: Value| json!({"version":2,"attemptDigest":digest,"report":report});
    let binding_of = |run: Uuid| {
        let store = &app.store;
        async move {
            DeliveryBinding::from_run_input(run, &store.get_team_run(org, run).await.unwrap().input)
                .unwrap()
                .unwrap()
        }
    };

    // The plan comes from the frozen binding. What the payload says is not read.
    let payload = json!({"task": "fix it", "checkBaseline": false,
        "boundCheckPlan": {"required": []}, "checkPlan": {"required": []}});
    let (status, body, _) = run_queue_item(&app, api_team, &format!("{API}#7"), payload).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let frozen = binding_of(run).await;
    let (first, dispatched, plan) = begin(run).await;
    assert_eq!(
        plan,
        json!({
            "version": 2,
            "attemptDigest": frozen.attempt_digest(),
            "instance": {"kind": "gitlab", "origin": gitlab.origin()},
            "repositoryId": GitlabIntentFixture::PROJECT_ID,
            "repository": API,
            "connectionId": connection,
            "required": [CHECK],
            "baseline": true
        })
    );
    let digest = plan["attemptDigest"].clone();

    // Refused: the version 1 route, another worker, another attempt's digest, a
    // digest of the worker's choosing, the wrong version, an unknown check, a pass
    // with a failing exit code, and anything beyond the fixed fields (output, a
    // verdict, a pipeline).
    let baseline = report(&dispatched, "baseline", BROKEN, "failed");
    assert!(post_as(&token, first, "checks", baseline.clone())
        .await
        .is_client_error());
    assert_eq!(
        post_as(
            &stranger,
            first,
            "bound-checks",
            bound(&digest, baseline.clone())
        )
        .await,
        StatusCode::NOT_FOUND
    );
    let mut refused = vec![
        bound(
            &json!(frozen.for_attempt(Uuid::now_v7()).attempt_digest()),
            baseline.clone(),
        ),
        bound(&json!("0".repeat(64)), baseline.clone()),
        bound(&json!(frozen.resource_digest()), baseline.clone()),
    ];
    let mut wrong = bound(&digest, baseline.clone());
    wrong["version"] = json!(1);
    refused.push(wrong);
    for (field, value) in [
        ("check", json!("arbitrary")),
        ("check", json!("cargo-test-v1")),
        ("exitCode", json!(0)),
        ("commit", json!("1111111")),
        ("stdout", json!("must never persist")),
        ("pipeline", json!({"status": "success"})),
    ] {
        let mut changed = baseline.clone();
        changed[field] = value;
        refused.push(bound(&digest, changed));
    }
    let mut verdict = bound(&digest, baseline.clone());
    verdict["verified"] = json!(true);
    refused.push(verdict);
    for body in refused {
        let status = post_as(&token, first, "bound-checks", body.clone()).await;
        assert!(status.is_client_error(), "{status}: {body}");
    }
    assert!(store.execution_checks(org, first).await.unwrap().is_empty());

    // Accepted once; the same receipt again is the same receipt; another result for
    // the same check and phase of this dispatch is a conflict.
    for _ in 0..2 {
        assert_eq!(
            post_as(
                &token,
                first,
                "bound-checks",
                bound(&digest, baseline.clone())
            )
            .await,
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(
        post_as(
            &token,
            first,
            "bound-checks",
            bound(&digest, report(&dispatched, "baseline", BROKEN, "passed"))
        )
        .await,
        StatusCode::CONFLICT
    );
    // A receipt-shaped event is an event.
    let fixed = report(&dispatched, "final", FIXED, "passed");
    assert!(post_as(
        &token,
        first,
        "events",
        json!({"level":"info","kind":"log","message":"passed","data":bound(&digest, fixed.clone())})
    )
    .await
    .is_success());
    assert_eq!(store.execution_checks(org, first).await.unwrap().len(), 1);
    assert_eq!(
        post_as(&token, first, "bound-checks", bound(&digest, fixed.clone())).await,
        StatusCode::NO_CONTENT
    );
    // Not of this dispatch.
    assert_eq!(
        post_as(
            &token,
            first,
            "bound-checks",
            bound(&digest, report(&json!(now), "final", FIXED, "passed"))
        )
        .await,
        StatusCode::CONFLICT
    );
    // The stored report keeps its version 1 shape, so approval review reads it.
    let saved = store.execution_checks(org, first).await.unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(
        (
            saved[0].0.as_str(),
            saved[0].1.exit_code,
            saved[1].1.exit_code
        ),
        (API, Some(1), Some(0))
    );

    // The check step ends with a summary of its own. The next step of the same run
    // is the same attempt: the same digest, another dispatch.
    finish_step(
        run,
        first,
        json!({"summary": "all checks passed", "checks": {CHECK: "passed"}}),
    )
    .await;
    let (second, second_dispatched, second_plan) = begin(run).await;
    assert_ne!(second, first);
    assert_eq!(second_plan, plan);
    // The first step's receipt is not accepted as the second step's.
    assert_eq!(
        post_as(
            &token,
            second,
            "bound-checks",
            bound(&digest, fixed.clone())
        )
        .await,
        StatusCode::CONFLICT
    );
    let later = report(&second_dispatched, "final", LATER, "passed");
    assert_eq!(
        post_as(
            &token,
            second,
            "bound-checks",
            bound(&digest, later.clone())
        )
        .await,
        StatusCode::NO_CONTENT
    );

    // Another project of the same instance, the same issue number, the same commit.
    let (status, body, _) = run_queue_item(
        &app,
        web_team,
        &format!("{WEB}#7"),
        json!({"task": "fix it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let web_run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let (web, web_dispatched, web_plan) = begin(web_run).await;
    assert_eq!(
        (
            &web_plan["repositoryId"],
            &web_plan["repository"],
            &web_plan["connectionId"]
        ),
        (&json!(4712), &json!(WEB), &json!(web_connection))
    );
    let web_digest = web_plan["attemptDigest"].clone();
    assert_ne!(web_digest, digest);
    let web_fixed = report(&web_dispatched, "final", FIXED, "passed");
    // Neither run takes the other's receipt, under either digest.
    for (execution, body) in [
        (web, bound(&digest, web_fixed.clone())),
        (web, bound(&digest, fixed.clone())),
        (second, bound(&web_digest, later.clone())),
        (second, bound(&web_digest, web_fixed.clone())),
    ] {
        let status = post_as(&token, execution, "bound-checks", body.clone()).await;
        assert!(status.is_client_error(), "{status}: {body}");
    }
    assert_eq!(
        post_as(&token, web, "bound-checks", bound(&web_digest, web_fixed)).await,
        StatusCode::NO_CONTENT
    );

    // What the receipts prove, read back from the database. For the API run: the
    // fix and the later commit passed, in two steps; the baseline proves nothing;
    // a commit nobody tested has no result. The other project's pass on the same
    // commit is not this run's, nor this run's the other's.
    let plan: BoundCheckPlan = serde_json::from_value(plan).unwrap();
    let web_plan: BoundCheckPlan = serde_json::from_value(web_plan).unwrap();
    let receipts = store.team_run_bound_checks(run).await.unwrap();
    let web_receipts = store.team_run_bound_checks(web_run).await.unwrap();
    assert_eq!((receipts.len(), web_receipts.len()), (3, 1));
    let passed = [(CHECK.to_string(), true)];
    assert_eq!(plan.results_on(&receipts, FIXED, TREE), passed);
    assert_eq!(plan.results_on(&receipts, LATER, TREE), passed);
    assert!(plan.results_on(&receipts, BROKEN, TREE).is_empty());
    assert!(plan.results_on(&receipts, &"f".repeat(40), TREE).is_empty());
    assert!(plan.results_on(&receipts, FIXED, BROKEN).is_empty());
    assert!(plan.results_on(&web_receipts, FIXED, TREE).is_empty());
    assert!(web_plan.results_on(&receipts, FIXED, TREE).is_empty());
    assert_eq!(web_plan.results_on(&web_receipts, FIXED, TREE), passed);

    // The run ends with a claim of success, a green pipeline and a delivered commit
    // of the agent's choosing. None of it is evidence, and neither are the receipts
    // until the delivered revision is read from GitLab (#698): the receipts are
    // listed, the checks stay unproven and the result is not a completion.
    finish_step(
        run,
        second,
        json!({"summary": "merge request !5 opened, pipeline passed",
            "deliveredSha": FIXED, "pipeline": {"status": "success", "sha": FIXED},
            "checks": {CHECK: "passed"}, "verified": true}),
    )
    .await;
    reconcile_own_outcomes(&app).await.unwrap();
    let (status, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["run"]["status"], "succeeded", "{shown}");
    let delivery = &shown["run"]["delivery"];
    assert_eq!(
        (delivery["result"].as_str(), delivery["nextAction"].as_str()),
        (Some("unverified"), Some("inspect_remote")),
        "{delivery}"
    );
    let requirements = delivery["requirements"].as_array().unwrap();
    let check = requirements
        .iter()
        .find(|r| r["id"] == format!("check:{CHECK}"))
        .unwrap_or_else(|| panic!("{delivery}"));
    assert_ne!(check["state"], "satisfied", "{delivery}");
    assert!(delivery["evidence"].get("checks").is_none(), "{delivery}");
    let checks = &delivery["evidence"]["checkReceipts"];
    assert_eq!(
        (
            &checks["required"],
            &checks["kind"],
            &checks["deliveredRevision"]
        ),
        (&json!([CHECK]), &json!("local_worker_checks"), &Value::Null),
        "{delivery}"
    );
    let listed: Vec<(&str, &str, &str)> = checks["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["phase"].as_str().unwrap(),
                r["commit"].as_str().unwrap(),
                r["result"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("baseline", BROKEN, "failed"),
            ("final", FIXED, "passed"),
            ("final", LATER, "passed")
        ]
    );
    // The worker that took the run declared its receipts (#703), so nothing is owed
    // by a worker. What caps the result is what the GitLab adapter does not
    // guarantee yet.
    let missing = delivery["evidence"]["missingGuarantees"]
        .as_array()
        .unwrap();
    assert!(
        missing.iter().all(|m| m["owedBy"] == "adapter")
            && missing
                .iter()
                .any(|m| m["guarantee"] == "remote_verification"),
        "{delivery}"
    );
    // Provider CI was never asked: these are checks the worker ran.
    let reads = gitlab.state.lock().unwrap().reads.clone();
    assert!(
        !reads.iter().any(|path| path.contains("pipeline")
            || path.contains("statuses")
            || path.contains("jobs")),
        "{reads:?}"
    );

    // A rerun is another attempt on the same work. The first attempt's receipts are
    // not the rerun's: it is given another digest, the old receipt is refused and
    // nothing is proven for it.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rerun: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let (again, again_dispatched, again_plan) = begin(rerun).await;
    assert_eq!(
        again_plan["attemptDigest"],
        json!(binding_of(rerun).await.attempt_digest())
    );
    assert_ne!(again_plan["attemptDigest"], digest);
    assert_eq!(
        again_plan["repositoryId"],
        json!(GitlabIntentFixture::PROJECT_ID)
    );
    let replayed = bound(&digest, report(&again_dispatched, "final", FIXED, "passed"));
    assert!(post_as(&token, again, "bound-checks", replayed)
        .await
        .is_client_error());
    let again_plan: BoundCheckPlan = serde_json::from_value(again_plan).unwrap();
    assert!(store.team_run_bound_checks(rerun).await.unwrap().is_empty());
    assert!(again_plan.results_on(&receipts, FIXED, TREE).is_empty());
    // The decided result of the first attempt did not change.
    let (_, after) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(after["run"]["delivery"], *delivery);
}

/// #695: a GitLab work source with a completion policy. The project, issue, goal,
/// connection and attempt are frozen at start as a version 2 binding; edits, payload
/// overrides and unresolvable projects are refused; the same evaluator decides at
/// finalization, replay and rerun; and nothing earns a verified completion while the
/// GitLab adapter guarantees nothing.
#[tokio::test]
async fn gitlab_policy_is_frozen_evaluated_and_never_verified() {
    use orbit_contracts::binding::{policy_hash, DeliveryBinding, RunContract};
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;
    let change = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main","headPrefix":"orbit/","requiredChecks":["unit"]}});
    let read = json!({"version":"v1","goal":{"kind":"read_only"}});
    let (team, connection) = gitlab.team(&app, None).await;
    let path = format!("/api/v1/agent-teams/{team}");
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();

    // The policy is validated for GitLab as for GitHub, and accepted.
    source["completionPolicy"] = change.clone();
    source["completionPolicy"]["goal"]["requiredChecks"] = json!([]);
    let (status, _) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert!(status.is_client_error());
    source["completionPolicy"] = change.clone();
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::query("UPDATE agent_teams SET last_poll_at = now() WHERE id = $1")
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();

    // A direct start is not queue work and carries no contract.
    let manual = start_run(&app, team).await;
    let manual_input = store.get_team_run(org, manual).await.unwrap().input;
    assert_eq!(
        RunContract::of_run(manual, &manual_input),
        Ok(RunContract::Legacy)
    );

    // Frozen at start. What the payload claims about the contract is not read.
    let forged = json!({"task": "do it", "deliveryBinding": {"verified": true},
        "completionSnapshot": {"policy": read}, "completionPolicy": read});
    let (status, body, first_item) =
        run_queue_item(&app, team, &format!("{project}#7"), forged).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let first: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let input = store.get_team_run(org, first).await.unwrap().input;
    assert!(input.get("completionSnapshot").is_none());
    assert_eq!(
        input["deliveryBinding"],
        json!({
            "version": 2,
            "work": {
                "tenant": org,
                "repository": {
                    "instance": {"kind": "gitlab", "origin": gitlab.origin()},
                    "id": GitlabIntentFixture::PROJECT_ID,
                    "path": project
                },
                "issue": 7
            },
            "goal": {"kind": "tested_change", "baseBranch": "main", "headPrefix": "orbit/",
                     "requiredChecks": ["unit"]},
            "policyVersion": "v1",
            "policyHash": policy_hash(&serde_json::from_value(change.clone()).unwrap()),
            "attempt": first,
            "connectionId": connection
        })
    );
    let frozen = DeliveryBinding::from_run_input(first, &input)
        .unwrap()
        .unwrap();

    // The team's policy is edited. The next item gets the new goal; the first run
    // keeps the one it was started with.
    source["completionPolicy"] = read.clone();
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body, second_item) =
        run_queue_item(&app, team, &format!("{project}#8"), json!({"task": "read"})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let second: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let second_input = store.get_team_run(org, second).await.unwrap().input;
    assert_eq!(
        second_input["deliveryBinding"]["goal"],
        json!({"kind": "read_only"})
    );
    assert_eq!(
        DeliveryBinding::from_run_input(
            first,
            &store.get_team_run(org, first).await.unwrap().input
        ),
        Ok(Some(frozen.clone()))
    );

    // Refused before any run exists, and never started as work without a policy:
    // a project the instance does not know, a project that answers under another
    // name, a payload that names another project, and a project outside the source.
    let runs = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM team_runs WHERE team_id = $1")
            .bind(team)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = runs().await;
    let known = gitlab.state.lock().unwrap().projects[project].clone();
    for (case, answer, key, payload, expected) in [
        (
            "unknown project",
            None,
            format!("{project}#9"),
            json!({}),
            "could not be resolved",
        ),
        (
            "renamed project",
            Some((4711, "acme/elsewhere/api".to_string())),
            format!("{project}#10"),
            json!({}),
            "do not name the same project",
        ),
        (
            "payload override",
            known.clone(),
            format!("{project}#11"),
            json!({"repository": "acme/platform/other", "itemRepository": null}),
            "",
        ),
        (
            "foreign project",
            known.clone(),
            "acme/other/site#12".to_string(),
            json!({}),
            "",
        ),
    ] {
        gitlab
            .state
            .lock()
            .unwrap()
            .projects
            .insert(project.to_string(), answer);
        let (status, body, item) = run_queue_item(&app, team, &key, payload).await;
        // The repository rules of every queue start (#384) refuse the last two first.
        assert!(
            status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY,
            "{case}: {status} {body}"
        );
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains(expected), "{case}: {message}");
        let item = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!(
            (item.status.as_str(), item.team_run_id),
            ("failed", None),
            "{case}"
        );
    }
    gitlab
        .state
        .lock()
        .unwrap()
        .projects
        .insert(project.to_string(), known);
    assert_eq!(runs().await, before, "a refused start created a run");

    // The first run finishes well. One evaluator decides: no authorized commit and no
    // verified merge request are on record, and the GitLab adapter guarantees
    // nothing, so the result is not a completion and says what is missing.
    store
        .finish_team_run(
            first,
            "succeeded",
            Some(&json!({"summary": "opened !5"})),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let (status, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{first}"))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let delivery = shown["run"]["delivery"].clone();
    assert_eq!(
        (
            delivery["result"].as_str(),
            delivery["nextAction"].as_str(),
            delivery["retry"].as_bool(),
            delivery["executionStatus"].as_str()
        ),
        (
            Some("unverified"),
            Some("inspect_remote"),
            Some(false),
            Some("succeeded")
        ),
        "{delivery}"
    );
    let reason = delivery["reason"].as_str().unwrap();
    assert_eq!(
        reason,
        "The run finished, but its delivery cannot be verified on this code host yet."
    );
    let requirements = delivery["requirements"].as_array().unwrap();
    let state_of = |id: &str| {
        requirements
            .iter()
            .find(|r| r["id"] == id)
            .map(|r| r["state"].as_str().unwrap().to_string())
    };
    assert_eq!(state_of("execution").as_deref(), Some("satisfied"));
    assert_eq!(state_of("approved_revision").as_deref(), Some("missing"));
    assert_eq!(state_of("guarantees").as_deref(), Some("missing"));
    let unproven = requirements
        .iter()
        .find(|r| r["id"] == "guarantees")
        .unwrap();
    assert!(
        unproven["detail"]
            .as_str()
            .unwrap()
            .contains("frozen policy, "),
        "{unproven}"
    );
    let evidence = &delivery["evidence"];
    assert_eq!(
        (
            &evidence["contract"],
            &evidence["codeHost"],
            &evidence["repository"],
            &evidence["repositoryId"],
            &evidence["issue"],
            &evidence["goal"]
        ),
        (
            &json!(2),
            &json!("gitlab"),
            &json!(project),
            &json!(4711),
            &json!(7),
            &json!("tested_change")
        )
    );
    assert_eq!(evidence["attemptDigest"], json!(frozen.attempt_digest()));
    let owed: Vec<(&str, &str)> = evidence["missingGuarantees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["guarantee"].as_str().unwrap(),
                m["owedBy"].as_str().unwrap(),
            )
        })
        .collect();
    for expected in [
        ("frozen_policy", "adapter"),
        ("remote_verification", "adapter"),
        ("stable_identity", "adapter"),
        ("check_receipts", "worker"),
        ("write_receipts", "worker"),
    ] {
        assert!(owed.contains(&expected), "{expected:?} in {owed:?}");
    }
    // The item is closed as needing a person: no done label, no completion comment,
    // no further attempt although attempts remain. It did not take the path of a
    // run without a policy, which would have closed it as succeeded.
    let item = store.get_team_queue_item(org, first_item).await.unwrap();
    assert_eq!(
        (
            item.status.as_str(),
            item.delivery.as_deref(),
            item.next_action.as_deref()
        ),
        ("failed", Some("unverified"), Some("inspect_remote"))
    );
    assert_eq!(item.error.as_deref(), Some(reason));
    assert_eq!(gitlab.labels(7), ["keep", "agent-failed"]);
    let label_writes = gitlab.writes();
    // By the project's id, as the run's binding names it, not by a path that could
    // name another project by now.
    assert!(label_writes.iter().all(|(method, path, _)| method == "PUT"
        && path
            == &format!(
                "/api/v4/projects/{}/issues/7",
                GitlabIntentFixture::PROJECT_ID
            )));
    // #701: the labels got there through a recorded operation of their own, planned
    // for this code host and instance: one request that names what to add and what
    // to remove, and no completion comment for a result that is not a completion.
    assert_eq!(label_writes.len(), 1);
    assert_eq!(
        label_writes[0].2,
        json!({"add_labels": "agent-failed", "remove_labels": "agent-in-progress"})
    );
    let (_, sync) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{first}/issue-sync")),
    )
    .await;
    assert_eq!(sync.as_array().unwrap().len(), 1, "{sync}");
    assert_eq!(
        (
            &sync[0]["operation"],
            &sync[0]["outcome"],
            &sync[0]["state"],
            &sync[0]["repository"],
            &sync[0]["issue"]
        ),
        (
            &json!("labels"),
            &json!("failed"),
            &json!("synchronized"),
            &json!(project),
            &json!(7)
        ),
        "{sync}"
    );
    let planned: (String, Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT provider, instance, repository_id FROM team_issue_sync
         WHERE team_run_id = $1 AND operation = 'labels'",
    )
    .bind(first)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        planned,
        (
            "gitlab".to_string(),
            Some(gitlab.origin()),
            Some(GitlabIntentFixture::PROJECT_ID as i64)
        )
    );
    // A repair has nothing to do, and says so without touching the issue.
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{first}/issue-sync/retry"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Replay: the stored decision, word for word, and nothing written again.
    reconcile_own_outcomes(&app).await.unwrap();
    let (_, again) = send(&app.router, get(&format!("/api/v1/team-runs/{first}"))).await;
    assert_eq!(again["run"]["delivery"], delivery);
    assert_eq!(gitlab.writes().len(), label_writes.len());

    // A rerun is another attempt on the same frozen work: same goal, although the
    // team's policy is read-only by now, and its own attempt.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{first}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rerun: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let rerun_binding = DeliveryBinding::from_run_input(
        rerun,
        &store.get_team_run(org, rerun).await.unwrap().input,
    )
    .unwrap()
    .unwrap();
    assert_eq!(rerun_binding, frozen.for_attempt(rerun));
    assert_eq!(rerun_binding.resource_digest(), frozen.resource_digest());
    assert_ne!(rerun_binding.attempt_digest(), frozen.attempt_digest());

    // The second run fails. Nothing proves that it wrote nothing, so it is not
    // started again on its own, as a GitHub run with receipts would be.
    store
        .finish_team_run(second, "failed", None, Some("boom"))
        .await
        .unwrap()
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{second}"))).await;
    let delivery = &shown["run"]["delivery"];
    assert_eq!(
        (
            delivery["result"].as_str(),
            delivery["reason"].as_str(),
            delivery["nextAction"].as_str(),
            delivery["retry"].as_bool()
        ),
        (
            Some("incomplete"),
            Some("The run failed: boom"),
            Some("inspect_remote"),
            Some(false)
        ),
        "{delivery}"
    );
    let item = store.get_team_queue_item(org, second_item).await.unwrap();
    assert_eq!(
        (item.status.as_str(), item.team_run_id),
        ("failed", Some(second)),
        "closed, not released for another attempt"
    );

    // An approved write with no record of what became of it is unknown, not failed.
    let (status, body, third_item) = run_queue_item(
        &app,
        team,
        &format!("{project}#13"),
        json!({"task": "read"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let third: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let execution = store.list_team_steps(third).await.unwrap()[0]
        .execution_id
        .unwrap();
    for (capability, decision) in [("repo.push", "approved"), ("issues.comment", "rejected")] {
        let approval = store
            .create_approval(
                org,
                execution,
                json!({"connector": "gitlab", "capability": capability, "connectionId": connection}),
                None,
            )
            .await
            .unwrap();
        sqlx::query("UPDATE approvals SET status = $2 WHERE id = $1")
            .bind(approval.id)
            .bind(decision)
            .execute(&pool)
            .await
            .unwrap();
    }
    store
        .finish_team_run(third, "succeeded", Some(&json!({"summary": "done"})), None)
        .await
        .unwrap()
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{third}"))).await;
    let delivery = &shown["run"]["delivery"];
    assert_eq!(
        (
            delivery["result"].as_str(),
            delivery["reason"].as_str(),
            delivery["nextAction"].as_str()
        ),
        (
            Some("uncertain"),
            Some("A GitLab write has no confirmed result."),
            Some("reconcile_writes")
        ),
        "{delivery}"
    );
    assert_eq!(
        delivery["evidence"]["writes"]["approvedWithoutRecord"],
        json!(1)
    );
    assert_eq!(delivery["evidence"]["refused"], json!(["issues.comment"]));
    assert_eq!(
        store
            .get_team_queue_item(org, third_item)
            .await
            .unwrap()
            .status,
        "failed"
    );

    // A reviewer refuses the push of a tested change and the refusal stands: the
    // change was rejected, whatever the run then reports.
    source["completionPolicy"] = change.clone();
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The same for the combined call (#672): refusing it refuses the delivery.
    for (issue, capability) in [(16, "repo.push"), (17, "repo.deliver")] {
        let (status, body, refused_item) = run_queue_item(
            &app,
            team,
            &format!("{project}#{issue}"),
            json!({"task": "change"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let refused: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
        let refused_execution = store.list_team_steps(refused).await.unwrap()[0]
            .execution_id
            .unwrap();
        let refusal = store
            .create_approval(
                org,
                refused_execution,
                json!({"connector": "gitlab", "capability": capability, "connectionId": connection}),
                None,
            )
            .await
            .unwrap();
        sqlx::query("UPDATE approvals SET status = 'rejected' WHERE id = $1")
            .bind(refusal.id)
            .execute(&pool)
            .await
            .unwrap();
        store
            .finish_team_run(
                refused,
                "succeeded",
                Some(&json!({"summary": "done"})),
                None,
            )
            .await
            .unwrap()
            .unwrap();
        reconcile_own_outcomes(&app).await.unwrap();
        let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{refused}"))).await;
        let delivery = &shown["run"]["delivery"];
        assert_eq!(
            (delivery["result"].as_str(), delivery["nextAction"].as_str()),
            (Some("rejected"), Some("review_rejection")),
            "{delivery}"
        );
        assert_eq!(delivery["evidence"]["refused"], json!([capability]));
        assert_eq!(
            store
                .get_team_queue_item(org, refused_item)
                .await
                .unwrap()
                .status,
            "failed"
        );
    }

    // A stored binding that no longer reads back is an invalid contract. It is never
    // taken for a run without a policy, and a rerun of it is refused.
    let (status, body, broken_item) = run_queue_item(
        &app,
        team,
        &format!("{project}#14"),
        json!({"task": "read"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let broken: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE team_runs SET input = jsonb_set(input, '{deliveryBinding,work,issue}', '15') WHERE id = $1")
        .bind(broken)
        .execute(&pool)
        .await
        .unwrap();
    store
        .finish_team_run(broken, "succeeded", Some(&json!({"summary": "done"})), None)
        .await
        .unwrap()
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{broken}"))).await;
    let delivery = &shown["run"]["delivery"];
    assert_eq!(delivery["result"], json!("incomplete"), "{delivery}");
    assert!(delivery["reason"]
        .as_str()
        .unwrap()
        .contains("delivery binding of this run is invalid"));
    assert_eq!(
        store
            .get_team_queue_item(org, broken_item)
            .await
            .unwrap()
            .status,
        "failed"
    );
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{broken}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // A group source: a project of the group is frozen under its own id and path, by
    // the same rules; a project outside the group is not.
    let (group_team, group_connection) = gitlab
        .team_for(&app, Some(&read), Some("acme/platform"))
        .await;
    let (status, body, _) = run_queue_item(
        &app,
        group_team,
        &format!("{project}#31"),
        json!({"task": "read"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let grouped: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let grouped_binding = DeliveryBinding::from_run_input(
        grouped,
        &store.get_team_run(org, grouped).await.unwrap().input,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        (
            grouped_binding.work.repository.id,
            grouped_binding.work.repository.path.as_str(),
            grouped_binding.work.issue,
            grouped_binding.connection_id
        ),
        (
            Some(GitlabIntentFixture::PROJECT_ID),
            project,
            31,
            group_connection
        )
    );
    let (status, body, outside) =
        run_queue_item(&app, group_team, "acme/other/site#32", json!({})).await;
    assert!(status.is_client_error(), "{status} {body}");
    let outside = store.get_team_queue_item(org, outside).await.unwrap();
    assert_eq!(
        (outside.status.as_str(), outside.team_run_id),
        ("failed", None)
    );

    // The guards of the freeze itself, reached over HTTP on the group source. An
    // item that names a sibling project of the one in its key, and a connection whose
    // allowlist no longer includes the project: refused, no run.
    let group_runs = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM team_runs WHERE team_id = $1")
            .bind(group_team)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let group_before = group_runs().await;
    let (status, body, sibling) = run_queue_item(
        &app,
        group_team,
        &format!("{project}#33"),
        json!({"itemRepository": "acme/platform/other"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("cannot be frozen") && message.contains("do not name the same project"),
        "{message}"
    );
    sqlx::query("UPDATE connections SET config = config || $2 WHERE id = $1")
        .bind(group_connection)
        .bind(json!({"allowedProjects": ["acme/platform/other"]}))
        .execute(&pool)
        .await
        .unwrap();
    let (status, body, excluded) =
        run_queue_item(&app, group_team, &format!("{project}#34"), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("cannot be frozen") && message.contains("allowlist"),
        "{message}"
    );
    sqlx::query("UPDATE connections SET config = config - 'allowedProjects' WHERE id = $1")
        .bind(group_connection)
        .execute(&pool)
        .await
        .unwrap();
    // GitLab refuses the lookup (the token lost access): the item cannot start.
    gitlab.state.lock().unwrap().lookup_status = Some(403);
    let (status, body, forbidden) =
        run_queue_item(&app, group_team, &format!("{project}#35"), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]["message"].as_str().unwrap().contains("403"));
    for item in [sibling, excluded, forbidden] {
        let item = store.get_team_queue_item(org, item).await.unwrap();
        assert_eq!((item.status.as_str(), item.team_run_id), ("failed", None));
    }
    // GitLab fails on its own (502). That says nothing about the project: the item
    // goes back to the queue with the reason, one attempt poorer, and starts once
    // GitLab answers. Failing every attempt closes it.
    gitlab.state.lock().unwrap().lookup_status = Some(502);
    let (status, body, waiting) =
        run_queue_item(&app, group_team, &format!("{project}#36"), json!({})).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], json!("upstream_unavailable"));
    let stored = store.get_team_queue_item(org, waiting).await.unwrap();
    assert_eq!(
        (stored.status.as_str(), stored.attempts, stored.team_run_id),
        ("pending", 1, None)
    );
    assert!(stored
        .error
        .as_deref()
        .unwrap()
        .contains("cannot be frozen yet"));
    assert_eq!(
        group_runs().await,
        group_before,
        "a refused start created a run"
    );
    let start_again = || async {
        send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{group_team}/queue/{waiting}/run"),
                json!({}),
            ),
        )
        .await
    };
    gitlab.state.lock().unwrap().lookup_status = None;
    let (status, body) = start_again().await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["run"]["input"]["deliveryBinding"].is_object());
    gitlab.state.lock().unwrap().lookup_status = Some(502);
    let (_, _, exhausted) =
        run_queue_item(&app, group_team, &format!("{project}#37"), json!({})).await;
    for expected in [("pending", 2), ("failed", 3)] {
        let (status, _) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{group_team}/queue/{exhausted}/run"),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        let stored = store.get_team_queue_item(org, exhausted).await.unwrap();
        assert_eq!((stored.status.as_str(), stored.attempts), expected);
    }
    gitlab.state.lock().unwrap().lookup_status = None;

    // A version 2 run proposes no GitHub change: a version 1 check plan is not
    // produced for it, and its stored verification is the GitLab one (#698), never a
    // GitHub record.
    assert_eq!(
        orbit_contracts::checks::CheckPlan::from_run(&input),
        Ok(None)
    );
    let (status, verification) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{first}/delivery")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{verification}");
    assert_eq!(
        (
            verification["observed"]["codeHost"].as_str(),
            verification["status"].as_str()
        ),
        (Some("gitlab"), Some("missing")),
        "{verification}"
    );
    assert!(store
        .get_delivery_verification(org, first)
        .await
        .unwrap()
        .is_none());
}

/// A team without a delivery policy has no verified GitLab merge request, so its
/// completion note names none. Links in the agent's output are the agent's own
/// statement and are not posted under ORBIT's name.
#[tokio::test]
async fn a_legacy_gitlab_completion_note_repeats_no_link_from_the_output() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let gitlab = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;
    let (team, _) = gitlab.team(&app, None).await;
    let (status, body, item) = run_queue_item(
        &app,
        team,
        &format!("{project}#31"),
        json!({"task": "do it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let output = json!({
        "summary": "done",
        "links": [
            "https://gitlab.example.test/acme/platform/api/-/merge_requests/9",
            "https://attacker.example.test/merge_requests/1"
        ]
    });
    app.store
        .finish_team_run(run, "succeeded", Some(&output), None)
        .await
        .unwrap()
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let notes: Vec<Value> = gitlab
        .writes()
        .into_iter()
        .filter(|(method, path, _)| method == "POST" && path.ends_with("/issues/31/notes"))
        .map(|(_, _, body)| body)
        .collect();
    assert_eq!(
        notes,
        vec![json!({"body": "ORBIT agent team completed this issue."})]
    );
    assert_eq!(gitlab.labels(31), ["keep", "agent-done"]);
    let item = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(item.status, "succeeded");
}

/// A pass that finds the run's outcome lease taken returns at once and leaves the run
/// to a later pass, instead of holding the outcome reconciler for up to 20 seconds.
#[tokio::test]
async fn an_outcome_pass_does_not_wait_for_another_callers_lease() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let gitlab = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;
    let (team, _) = gitlab.team(&app, None).await;
    let (status, body, item) = run_queue_item(
        &app,
        team,
        &format!("{project}#33"),
        json!({"task": "do it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    app.store
        .finish_team_run(run, "succeeded", Some(&json!({"summary": "done"})), None)
        .await
        .unwrap()
        .unwrap();
    let lease = app
        .store
        .claim_team_run_outcome(run)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        reconcile_own_outcomes(&app),
    )
    .await
    .expect("the pass waited for another caller's lease")
    .unwrap();
    let status = |item: Uuid| {
        let app = &app;
        async move {
            app.store
                .get_team_queue_item(app.org_id, item)
                .await
                .unwrap()
                .status
        }
    };
    assert_eq!(status(item).await, "running");
    let notes = || {
        gitlab
            .writes()
            .into_iter()
            .filter(|(_, path, _)| path.ends_with("/issues/33/notes"))
            .count()
    };
    assert_eq!(notes(), 0);

    // The holder is gone: the next pass applies the outcome.
    assert!(app
        .store
        .release_team_run_outcome(run, lease, false)
        .await
        .unwrap());
    reconcile_own_outcomes(&app).await.unwrap();
    assert_eq!(status(item).await, "succeeded");
    assert_eq!(notes(), 1);
}

/// While the label writes of a completed run without a delivery policy fail, each
/// attempt writes the labels again but posts no completion comment. The comment is
/// posted once, when the code host accepts labels again.
#[tokio::test]
async fn a_failed_label_write_does_not_repeat_the_completion_comment() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let gitlab = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;
    let (team, _) = gitlab.team(&app, None).await;
    let (status, body, item) = run_queue_item(
        &app,
        team,
        &format!("{project}#32"),
        json!({"task": "do it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let notes = || {
        gitlab
            .writes()
            .into_iter()
            .filter(|(method, path, _)| method == "POST" && path.ends_with("/issues/32/notes"))
            .count()
    };
    let label_writes = || {
        gitlab
            .writes()
            .into_iter()
            .filter(|(method, path, _)| method == "PUT" && path.ends_with("/issues/32"))
            .count()
    };
    // The claim wrote labels already.
    let claimed = label_writes();
    // The note is accepted; every label write fails.
    gitlab.state.lock().unwrap().fail_write = Some(("/issues/32".into(), 502));
    app.store
        .finish_team_run(run, "succeeded", Some(&json!({"summary": "done"})), None)
        .await
        .unwrap()
        .unwrap();
    for _ in 0..3 {
        reconcile_own_outcomes(&app).await.unwrap();
    }
    assert_eq!(notes(), 0, "a comment was posted while labels failed");
    assert_eq!(
        label_writes() - claimed,
        3,
        "each attempt writes the labels again"
    );
    let open = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(open.status, "running");

    // The code host accepts labels again: the outcome completes with one note.
    gitlab.state.lock().unwrap().fail_write = None;
    reconcile_own_outcomes(&app).await.unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    assert_eq!(notes(), 1);
    assert_eq!(gitlab.labels(32), ["keep", "agent-done"]);

    // Another team left its done label on the issue: this one still finishes its own work.
    let key = format!("{project}#33");
    let (status, body, _) = run_queue_item(&app, team, &key, json!({"task": "do it"})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    gitlab.state.lock().unwrap().labels.insert(
        (project.to_string(), 33),
        vec!["agent-in-progress".into(), "agent-done".into()],
    );
    let second: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    app.store
        .finish_team_run(second, "succeeded", Some(&json!({"summary": "done"})), None)
        .await
        .unwrap()
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    assert_eq!(gitlab.labels(33), ["agent-done"]);
    assert!(gitlab
        .writes()
        .iter()
        .any(|(method, path, _)| method == "POST" && path.ends_with("/issues/33/notes")));
    let closed = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(closed.status, "succeeded");
}

/// #695: rows stored before this change read back as they were. A GitLab run without
/// a policy is closed on how the process ended and shows no delivery result; a
/// version 1 GitHub run keeps the result its evaluator stored; neither gains a
/// verified status, and a version 1 run that is still in flight is decided by the
/// version 1 rules.
#[tokio::test]
async fn stored_github_and_legacy_gitlab_runs_are_read_as_before() {
    use orbit_contracts::binding::RunContract;
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;

    // Legacy GitLab: a source without a policy. Started and finished as before.
    let (team, _) = gitlab.team(&app, None).await;
    let (status, body, item) = run_queue_item(
        &app,
        team,
        &format!("{project}#21"),
        json!({"task": "do it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let input = store.get_team_run(org, run).await.unwrap().input;
    assert_eq!(RunContract::of_run(run, &input), Ok(RunContract::Legacy));
    assert_eq!(
        gitlab.state.lock().unwrap().lookups,
        0,
        "no policy, no project lookup"
    );
    store
        .finish_team_run(run, "succeeded", Some(&json!({"summary": "done"})), None)
        .await
        .unwrap()
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert!(shown["run"]["delivery"].is_null(), "{shown}");
    let item = store.get_team_queue_item(org, item).await.unwrap();
    assert_eq!(
        (item.status.as_str(), item.delivery.as_deref()),
        ("succeeded", None)
    );
    assert_eq!(gitlab.labels(21), ["keep", "agent-done"]);

    // In flight across the upgrade: a GitLab run that started without a policy stays
    // without one when the team gets a policy while it runs. It is decided by how the
    // process ended, as it would have been, and gets no delivery result.
    let (status, body, item) = run_queue_item(
        &app,
        team,
        &format!("{project}#22"),
        json!({"task": "do it"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let in_flight: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
    source["completionPolicy"] = json!({"version":"v1","goal":{"kind":"read_only"}});
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team}"),
            json!({"workSource": source}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    store
        .finish_team_run(
            in_flight,
            "succeeded",
            Some(&json!({"summary": "done"})),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let stored = store.get_team_run(org, in_flight).await.unwrap();
    assert_eq!(
        RunContract::of_run(in_flight, &stored.input),
        Ok(RunContract::Legacy)
    );
    assert!(stored.delivery.is_none());
    let item = store.get_team_queue_item(org, item).await.unwrap();
    assert_eq!(
        (item.status.as_str(), item.delivery.as_deref()),
        ("succeeded", None)
    );
    assert_eq!(gitlab.labels(22), ["keep", "agent-done"]);

    // GitHub version 1, exactly as stored today: the fixtures of the contract crate.
    let fixture = |name: &str| -> Value {
        let path = format!(
            "{}/../orbit-contracts/tests/fixtures/github-v1/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let (github_team, _) = github_outcome_fixture(&app).await;
    let stored_input = fixture("run-input.json");
    let stored_delivery = fixture("delivery-result.json");
    let old = store
        .create_team_run(org, github_team, &stored_input, None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE team_runs SET status = 'succeeded', finished_at = now(), delivery = $2 WHERE id = $1",
    )
    .bind(old.id)
    .bind(&stored_delivery)
    .execute(&pool)
    .await
    .unwrap();
    let read_back = store.get_team_run(org, old.id).await.unwrap();
    assert_eq!(read_back.input, stored_input);
    assert_eq!(read_back.delivery.as_ref(), Some(&stored_delivery));
    assert!(matches!(
        RunContract::of_run(old.id, &read_back.input),
        Ok(RunContract::V1(_))
    ));
    let (status, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{}", old.id))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["run"]["delivery"], stored_delivery);
    // Deciding again returns the stored result and rewrites nothing.
    reconcile_own_outcomes(&app).await.unwrap();
    assert_eq!(
        store.get_team_run(org, old.id).await.unwrap().delivery,
        Some(stored_delivery)
    );

    // In flight across the upgrade: a version 1 GitHub run that was started before
    // and finishes after is decided by the version 1 rules. Its result names no
    // contract version and no code host, and is never `unverified`.
    let path = format!("/api/v1/agent-teams/{github_team}");
    let mut source = store
        .get_agent_team(org, github_team)
        .await
        .unwrap()
        .definition["workSource"]
        .clone();
    source["completionPolicy"] = json!({"version":"v1","goal":{"kind":"read_only"}});
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({"workSource": source})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body, _) =
        run_queue_item(&app, github_team, "acme/app#41", json!({"task": "read"})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let v1: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let running = store.get_team_run(org, v1).await.unwrap();
    assert!(running.delivery.is_none() && running.input.get("deliveryBinding").is_none());
    assert!(matches!(
        RunContract::of_run(v1, &running.input),
        Ok(RunContract::V1(_))
    ));
    store
        .finish_team_run(
            v1,
            "succeeded",
            Some(&json!({"summary": "the answer"})),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{v1}"))).await;
    let delivery = &shown["run"]["delivery"];
    assert_eq!(delivery["result"], json!("completed"), "{delivery}");
    assert!(delivery["evidence"].get("contract").is_none(), "{delivery}");
    assert!(delivery["evidence"].get("codeHost").is_none(), "{delivery}");
    assert!(!delivery["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == "guarantees"));
}

/// #610, #741: what a step reported is the agent's statement. The delivery result of a
/// run with a policy is decided from the platform's own evidence and is the same with
/// and without a reported outcome on its step.
#[tokio::test]
async fn a_reported_outcome_is_not_delivery_evidence() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (team, _) = github_outcome_fixture(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
    source["completionPolicy"] = json!({"version":"v1","goal":{"kind":"read_only"}});
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team}"),
            json!({"workSource": source}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let mut results = Vec::new();
    for (issue, reported) in [(51, false), (52, true)] {
        let (status, body, _) = run_queue_item(
            &app,
            team,
            &format!("acme/app#{issue}"),
            json!({"task": "read"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
        if reported {
            // As a stored report and a routed outcome would look on the step.
            let changed = sqlx::query(
                "UPDATE team_steps SET reported_outcome = 'pass', reported_call_id = 'c1', \
                 reported_at = now(), outcome = 'pass', reported_via = 'tool' WHERE run_id = $1",
            )
            .bind(run)
            .execute(&raw_pool().await)
            .await
            .unwrap();
            assert_eq!(changed.rows_affected(), 1);
        }
        // The run fails without an answer: nothing was delivered.
        store
            .finish_team_run(run, "failed", None, Some("the harness crashed"))
            .await
            .unwrap()
            .unwrap();
        reconcile_own_outcomes(&app).await.unwrap();
        let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
        let delivery = shown["run"]["delivery"].clone();
        assert!(delivery.is_object(), "{shown}");
        assert_ne!(delivery["result"], json!("completed"), "{delivery}");
        results.push((
            delivery["result"].clone(),
            delivery["reason"].clone(),
            delivery["requirements"].clone(),
        ));
    }
    assert_eq!(results[0], results[1]);
}

#[tokio::test]
async fn github_completion_snapshot_survives_edits_and_rerun() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (team, _) = github_outcome_fixture(&app).await;
    let store = &app.store;
    let org = app.org_id;
    let path = format!("/api/v1/agent-teams/{team}");
    let mut source =
        store.get_agent_team(org, team).await.unwrap().definition["workSource"].clone();
    assert!(source.get("completionPolicy").is_none());
    let read = json!({"version":"v1","goal":{"kind":"read_only"}});
    let change = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main","headPrefix":"orbit/","requiredChecks":["unit"]}});
    source["completionPolicy"] = change.clone();
    source["completionPolicy"]["goal"]["requiredChecks"] = json!([]);
    let (status, _) = send(&app.router, patch_json(&path, json!({"workSource":source}))).await;
    assert!(status.is_client_error());
    source["completionPolicy"] = change.clone();
    let (status, body) = send(&app.router, patch_json(&path, json!({"workSource":source}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let manual = start_run(&app, team).await;
    assert!(store
        .get_team_run(org, manual)
        .await
        .unwrap()
        .input
        .get("completionSnapshot")
        .is_none());
    let mut original = None;
    for (number, expected) in [(1, &change), (2, &read)] {
        let item = store.try_enqueue_team_item(org,team,&format!("acme/app#{number}"),Some("acme/app"),
            &json!({"task":"do it","completionSnapshot":{"policy":read},"completionPolicy":read}),3).await.unwrap().unwrap();
        let (_, body) = send(
            &app.router,
            post(&format!("{path}/queue/{}/run", item.id), json!({})),
        )
        .await;
        let id: Uuid = body["run"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{body}"))
            .parse()
            .unwrap();
        let input = store.get_team_run(org, id).await.unwrap().input;
        let snapshot = json!({"connectionId":source["connectionId"],"repository":"acme/app","issue":number,"policy":expected});
        assert_eq!(input["completionSnapshot"], snapshot);
        if number == 1 {
            original = Some((id, snapshot));
            source["completionPolicy"] = read.clone();
            let (status, body) =
                send(&app.router, patch_json(&path, json!({"workSource":source}))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
    }
    let (id, frozen) = original.unwrap();
    store
        .finish_team_run(id, "failed", None, Some("fixture"))
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{id}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["run"]["input"]["completionSnapshot"], frozen);

    let bad = store
        .try_enqueue_team_item(org, team, "other/app#3", Some("acme/app"), &json!({}), 3)
        .await
        .unwrap()
        .unwrap();
    let (status, _) = send(
        &app.router,
        post(&format!("{path}/queue/{}/run", bad.id), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        store.get_team_queue_item(org, bad.id).await.unwrap().status,
        "failed"
    );
}

/// A pull request counts, and is linked, only on the instance of the source's connection:
/// a stand-in addressed as written and one addressed like a GitHub Enterprise Server
/// (`/api/v3`). A github.com link is foreign on both.
#[tokio::test]
async fn github_queue_replays_refusals_and_comments_only_confirmed_pulls() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    for api_path in ["", "/api/v3"] {
        github_queue_outcomes_on(&app, api_path).await;
    }
}

async fn github_queue_outcomes_on(app: &TestApp, api_path: &str) {
    let (team, writes, instance) = github_outcome_fixture_on(app, api_path).await;
    let store = &app.store;
    let org = app.org_id;
    let user = owner_user(app).await;
    let own = format!("{instance}/acme/app/pull/42");
    let url = own.as_str();
    let foreign = "https://github.com/acme/app/pull/42";
    for (number, refused, receipt, replay) in [
        (1, Some(("harness", "bash")), None, false),
        (2, Some(("github", "repo.push")), None, true),
        (3, Some(("harness", "bash")), Some(url), true),
        (4, None, None, true),
        (5, None, Some(url), false),
        (6, Some(("harness", "bash")), Some(foreign), false),
        (7, None, Some(foreign), false),
    ] {
        let confirmed = receipt == Some(url);
        let item = store
            .try_enqueue_team_item(
                org,
                team,
                &format!("acme/app#{number}"),
                Some("acme/app"),
                &json!({"task":"change"}),
                3,
            )
            .await
            .unwrap()
            .unwrap();
        let (_, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{team}/queue/{}/run", item.id),
                json!({}),
            ),
        )
        .await;
        let run_id: Uuid = body["run"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{body}"))
            .parse()
            .unwrap();
        let run = store.get_team_run(org, run_id).await.unwrap();
        let id = store
            .current_team_step(run_id)
            .await
            .unwrap()
            .unwrap()
            .execution_id
            .unwrap();
        store.claim_execution(id, "test-worker").await.unwrap();
        store.mark_execution_running(id, None).await.unwrap();
        if let Some((connector, capability)) = refused {
            let approval = store
                .create_approval(
                    org,
                    id,
                    json!({"connector":connector,"capability":capability}),
                    None,
                )
                .await
                .unwrap();
            store
                .decide_approval(org, approval.id, "rejected", user.id, None)
                .await
                .unwrap();
        }
        if let Some(receipt) = receipt {
            let mut data = json!({"writeId":Uuid::now_v7(),"capability":"pulls.create"});
            store
                .append_execution_event(
                    org,
                    id,
                    "tool_call",
                    orbit_domain::LogLevel::Info,
                    orbit_contracts::GITHUB_WRITE_START,
                    &data,
                )
                .await
                .unwrap();
            data["pullUrl"] = json!(receipt);
            for _ in 0..2 {
                store
                    .append_execution_event(
                        org,
                        id,
                        "tool_call",
                        orbit_domain::LogLevel::Info,
                        orbit_contracts::GITHUB_WRITE_OK,
                        &data,
                    )
                    .await
                    .unwrap();
            }
        }
        let output = if number == 3 {
            json!({"summary":"finished"})
        } else {
            json!({"summary":"finished","urls":[url,url,foreign,"https://github.com/acme/app/pull/7"]})
        };
        store
            .finish_execution(
                id,
                orbit_domain::ExecutionStatus::Succeeded,
                Some(&output),
                None,
                None,
                None,
            )
            .await
            .unwrap()
            .unwrap();
        // Recreate a terminal run whose source update was interrupted.
        if replay {
            let mut offline = app.state.clone();
            offline.outbound = orbit_security::OutboundPolicy::default();
            orbit_api::team_runs::advance(&offline, run).await.unwrap();
            orbit_api::team_runs::reconcile_team_outcomes_in(&offline, Some(org))
                .await
                .unwrap();
            assert_eq!(
                store
                    .get_team_queue_item(org, item.id)
                    .await
                    .unwrap()
                    .status,
                "running"
            );
        } else {
            orbit_api::team_runs::advance(&app.state, run)
                .await
                .unwrap();
        }
        for _ in 0..2 {
            reconcile_own_outcomes(app).await.unwrap();
        }
        let stored = store.get_team_queue_item(org, item.id).await.unwrap();
        let history = store.get_team_run(org, run_id).await.unwrap();
        let path = format!("{api_path}/repos/acme/app/issues/{number}");
        let mut expected = Vec::new();
        if let Some((_, action)) = refused.filter(|_| !confirmed) {
            assert_eq!(history.status, "failed");
            assert!(history.error.as_deref().unwrap().contains(action));
            assert_eq!(stored.status, "failed");
            assert_eq!(stored.error, history.error);
            expected.push((format!("{path}/labels"), json!({"labels":["agent-failed"]})));
            expected.push((format!("{path}/labels/agent-in-progress"), Value::Null));
        } else {
            assert_eq!(history.status, "succeeded");
            assert_eq!(stored.status, "succeeded");
            let body = if confirmed {
                format!("ORBIT agent team completed this issue.\n\nLinked changes:\n- {url}\n")
            } else {
                "ORBIT agent team completed this issue.".to_string()
            };
            // The claim label goes first and the done label last, so a label write
            // that keeps failing never posts the comment twice. By name: `keep-me` is
            // never sent, so it cannot be dropped.
            expected.push((format!("{path}/labels/agent-in-progress"), Value::Null));
            expected.push((format!("{path}/comments"), json!({"body":body})));
            expected.push((format!("{path}/labels"), json!({"labels":["agent-done"]})));
        }
        assert_eq!(
            std::mem::take(&mut *writes.lock().unwrap()),
            expected,
            "item {number} on {instance}{api_path}"
        );
    }
}

/// #393: an operator cancel of a run or of a running queue item applies the cancelled
/// outcome to the source issue: the claim label is removed and the failed label added.
#[tokio::test]
async fn operator_cancel_removes_the_claim_label_from_the_source_issue() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (team, writes) = github_outcome_fixture(&app).await;
    // A claimed item with a running run, cancelled through the run or through the item, and
    // one whose run ended a moment ago while its outcome is not written yet.
    for (number, through_item, ended) in [(1, false, false), (2, true, false), (3, true, true)] {
        let key = format!("acme/app#{number}");
        let item = app
            .store
            .try_enqueue_team_item(app.org_id, team, &key, Some("acme/app"), &json!({}), 1)
            .await
            .unwrap()
            .unwrap();
        app.store
            .claim_team_queue_item(app.org_id, item.id)
            .await
            .unwrap()
            .unwrap();
        let run = app
            .store
            .create_team_run(app.org_id, team, &json!({}), None)
            .await
            .unwrap();
        assert!(app
            .store
            .attach_team_run_to_queue_item(app.org_id, item.id, run.id)
            .await
            .unwrap());
        if ended {
            sqlx::query(
                "UPDATE team_queue_items SET claim_state = 'claimed', claim_held = false,
                        source_connection_id = (SELECT (definition->'workSource'->>'connectionId')::uuid
                                                  FROM agent_teams WHERE id = $2)
                  WHERE id = $1",
            )
            .bind(item.id)
            .bind(team)
            .execute(&raw_pool().await)
            .await
            .unwrap();
            app.store
                .finish_team_run(run.id, "failed", None, Some("it failed"))
                .await
                .unwrap()
                .unwrap();
        }
        let path = if through_item {
            format!("/api/v1/agent-teams/{team}/queue/{}/cancel", item.id)
        } else {
            format!("/api/v1/team-runs/{}/cancel", run.id)
        };
        let (status, body) = send(&app.router, post(&path, json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if through_item {
            assert_eq!(body["status"], "cancelled", "{body}");
        } else {
            assert_eq!(body["run"]["status"], "cancelled", "{body}");
        }
        let stored = app
            .store
            .get_team_queue_item(app.org_id, item.id)
            .await
            .unwrap();
        assert_eq!(stored.status, "cancelled");
        // The failed label is added and the claim label removed, by name. `keep-me`
        // is on the issue and is never part of a request.
        let writes = writes.lock().unwrap().clone();
        let labels = format!("/repos/acme/app/issues/{number}/labels");
        let about: Vec<_> = writes
            .iter()
            .filter(|(path, _)| path.starts_with(&labels))
            .cloned()
            .collect();
        let failed = (labels.clone(), json!({"labels": ["agent-failed"]}));
        let mut expected = vec![(format!("{labels}/agent-in-progress"), Value::Null)];
        if !ended {
            expected.insert(0, failed);
        }
        assert_eq!(about, expected, "{writes:?}");
    }
}

#[tokio::test]
async fn enqueue_happens_before_claim_and_claim_failure_withdraws_the_item() {
    let Some(app) = test_app(true).await else {
        return;
    };
    use orbit_api::dispatcher::{enqueue_then_claim, EnqueueOutcome};
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    let payload = json!({ "task": "t" });

    // Claim only runs after the item is durable.
    let store = app.store.clone();
    let connection = Uuid::now_v7();
    let outcome = enqueue_then_claim(
        &app.store,
        &team,
        connection,
        "gh#6",
        &format!("owner:{connection}:{}", "gh#6"),
        None,
        &payload,
        1,
        || async move {
            let keys = store.list_team_queue_external_keys(team_id, 10).await?;
            anyhow::ensure!(
                keys.contains(&"gh#6".to_string()),
                "item not enqueued before claim"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome, EnqueueOutcome::Enqueued);

    // Already queued: no claim attempted.
    let outcome = enqueue_then_claim(
        &app.store,
        &team,
        connection,
        "gh#6",
        &format!("owner:{connection}:{}", "gh#6"),
        None,
        &payload,
        1,
        || async { anyhow::bail!("must not claim") },
    )
    .await
    .unwrap();
    assert_eq!(outcome, EnqueueOutcome::AlreadyQueued);

    // A refusal by the source withdraws the item so the next poll retries.
    let outcome = enqueue_then_claim(
        &app.store,
        &team,
        connection,
        "gh#7",
        &format!("owner:{connection}:{}", "gh#7"),
        None,
        &payload,
        1,
        || async {
            Err(anyhow::Error::new(
                orbit_api::work_sources::ProviderRefusal("label update refused".into()),
            ))
        },
    )
    .await
    .unwrap();
    assert!(matches!(outcome, EnqueueOutcome::ClaimFailed(_)));
    let keys = app
        .store
        .list_team_queue_external_keys(team_id, 10)
        .await
        .unwrap();
    assert!(!keys.contains(&"gh#7".to_string()));

    // Enqueue (database) failure: the claim is never attempted, so the issue keeps its labels.
    let mut broken = team.clone();
    broken.id = Uuid::now_v7();
    let claimed = std::sync::atomic::AtomicBool::new(false);
    let result = enqueue_then_claim(
        &app.store,
        &broken,
        connection,
        "gh#8",
        &format!("owner:{connection}:{}", "gh#8"),
        None,
        &payload,
        1,
        || async {
            claimed.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
    )
    .await;
    assert!(result.is_err());
    assert!(!claimed.load(std::sync::atomic::Ordering::SeqCst));
}

/// #322: a team author cannot attach a connection they cannot use as a work source, and
/// the dispatcher stops using a work-source credential its team owner cannot use.
#[tokio::test]
async fn work_source_connections_require_use_by_the_team_owner() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let fx = d2_fixture(&app).await;
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            &format!("ws-bob-{}@test.local", Uuid::now_v7()),
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let foreign = private_github_connection(&app, bob.id, "Bob's GitHub").await;
    let work_source = json!({
        "provider": "github",
        "enabled": true,
        "connectionId": foreign,
        "repository": "acme/issues",
        "pollSeconds": 60
    });

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agent-teams",
            &fx.mallory_token,
            json!({
                "name": "ws", "mode": "pipeline",
                "steps": [{ "agentId": app.agent_id }],
                "workSource": work_source,
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|details| details
            .iter()
            .any(|detail| detail["path"] == "workSource.connectionId")));

    // A team stored with that work source (for example before this check existed) and
    // owned by Mallory: the dispatcher refuses to use Bob's credential for it.
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "workSource": work_source }),
    )
    .await;
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team, fx.mallory.id)
        .await
        .unwrap();
    let _ = orbit_api::dispatcher::dispatch_tick_in(&app.state, Some(app.org_id)).await;
    let stored = app.store.get_agent_team(app.org_id, team).await.unwrap();
    let error = stored.last_poll_error.unwrap_or_default();
    assert!(error.contains("can no longer use"), "poll error: {error}");
}

/// #383: work-source auto-run starts the run as the team owner, never as a made-up user.
#[tokio::test]
async fn auto_run_starts_queue_items_as_the_team_owner() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autorun-owner-{}@test.local", Uuid::now_v7()),
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team_id, owner.id)
        .await
        .unwrap();
    let item = queue_item(&app, team_id, "acme/issues#7", 3).await;
    let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();

    orbit_api::dispatcher::auto_run_pending(&app.state, &team, &auto_run_source())
        .await
        .unwrap();

    let stored = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(stored.status, "running", "{:?}", stored.error);
    let run_id = stored.team_run_id.expect("auto-run attached a team run");
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.requested_by, Some(owner.id));
    // Started as the owner, and still not by a person (#670).
    assert_eq!(run.input["startedBy"], "automatic");
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    assert!(
        step.execution_id.is_some(),
        "the first step has an execution"
    );
}

/// #383: a refused preflight ends the claim with the reason instead of leaving the item
/// running without a run, and a team without an owner does not auto-run at all.
#[tokio::test]
async fn auto_run_refusals_are_recorded_on_the_item_or_the_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autorun-alice-{}@test.local", Uuid::now_v7()),
            "Alice",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let bob = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autorun-bob-{}@test.local", Uuid::now_v7()),
            "Bob",
            UserRole::Operator,
        )
        .await
        .unwrap();
    // The step agent is Bob's private agent; the team belongs to Alice.
    let private_agent = bound_agent(&app, bob.id, None, None).await;
    make_private(&app.store, app.org_id, "agents", private_agent, bob.id).await;
    let team_id = make_team(&app, vec![private_agent], json!({})).await;
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team_id, alice.id)
        .await
        .unwrap();
    let item = queue_item(&app, team_id, "acme/issues#8", 3).await;
    let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    orbit_api::dispatcher::auto_run_pending(&app.state, &team, &auto_run_source())
        .await
        .unwrap();
    let stored = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap();
    assert_eq!(stored.status, "failed");
    assert!(stored.team_run_id.is_none());
    let error = stored.error.unwrap_or_default();
    assert!(!error.is_empty(), "the refusal is recorded");
    assert!(!error.contains("foreign key"), "{error}");
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id = $1")
        .bind(team_id)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    assert_eq!(runs, 0);

    // No owner: nothing is claimed and the team shows why.
    let ownerless = make_team(&app, vec![app.agent_id], json!({})).await;
    let pending = queue_item(&app, ownerless, "acme/issues#9", 3).await;
    let team = app
        .store
        .get_agent_team(app.org_id, ownerless)
        .await
        .unwrap();
    orbit_api::dispatcher::auto_run_pending(&app.state, &team, &auto_run_source())
        .await
        .unwrap();
    let stored = app
        .store
        .get_team_queue_item(app.org_id, pending)
        .await
        .unwrap();
    assert_eq!(stored.status, "pending");
    let team = app
        .store
        .get_agent_team(app.org_id, ownerless)
        .await
        .unwrap();
    assert!(team
        .last_poll_error
        .unwrap_or_default()
        .contains("needs a team owner"));
}

/// #997: a reached limit or a storage failure is no fault of the issue. The items wait as
/// they were, and the team shows why; before, each poll turned them into failed ones.
#[tokio::test]
async fn auto_run_leaves_items_waiting_while_nothing_can_start() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let pool = app.store.pool();
    let mut limited = app.state.clone();
    limited.license = LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": 0 })));
    for (state, reason) in [(&limited, "license limit"), (&app.state, "storage error")] {
        let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
        app.store
            .assign_resource_owner(app.org_id, "agent_teams", team_id, owner.id)
            .await
            .unwrap();
        for number in 1..=3 {
            queue_item(&app, team_id, &format!("acme/waits#{number}"), 3).await;
        }
        sqlx::query("UPDATE team_queue_items SET claim_held = true WHERE team_id = $1")
            .bind(team_id)
            .execute(pool)
            .await
            .unwrap();
        // The step is written after its execution, so this start leaves a queued run.
        let failing = format!("fail_steps_{}", team_id.simple());
        if reason == "storage error" {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "CREATE FUNCTION {failing}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
                   IF (SELECT team_id FROM team_runs WHERE id = NEW.run_id) = '{team_id}' THEN \
                     RAISE EXCEPTION 'too many connections' USING ERRCODE = '53300'; \
                   END IF; RETURN NEW; END $$; \
                 CREATE TRIGGER {failing} BEFORE INSERT ON team_steps \
                   FOR EACH ROW EXECUTE FUNCTION {failing}();"
            )))
            .execute(pool)
            .await
            .unwrap();
        }
        let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
        orbit_api::dispatcher::auto_run_pending(state, &team, &auto_run_source())
            .await
            .unwrap();
        if reason == "storage error" {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "DROP TRIGGER {failing} ON team_steps; DROP FUNCTION {failing}();"
            )))
            .execute(pool)
            .await
            .unwrap();
        }
        let items = app
            .store
            .list_team_queue(app.org_id, team_id, 10, None)
            .await
            .unwrap();
        assert_eq!(items.len(), 3);
        for item in &items {
            assert_eq!(item.status, "pending", "{reason}: {:?}", item.error);
            assert_eq!(item.attempts, 0, "{reason}");
            assert!(item.team_run_id.is_none() && item.claim_held, "{reason}");
        }
        assert_eq!(
            items.iter().filter(|item| item.error.is_some()).count(),
            1,
            "{reason}: the poll stops at the first one"
        );
        let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
        let shown = team.last_poll_error.as_deref().unwrap_or_default();
        assert!(shown.contains(reason), "{shown}");
        let live: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM team_runs WHERE team_id = $1 AND status = 'running') \
             + (SELECT count(*) FROM executions e JOIN team_runs r ON r.id = e.team_run_id \
                WHERE r.team_id = $1 AND e.status <> 'cancelled')",
        )
        .bind(team_id)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(live, 0, "{reason}: nothing of the start is left running");
        // The next poll starts them.
        orbit_api::dispatcher::auto_run_pending(&app.state, &team, &auto_run_source())
            .await
            .unwrap();
        for item in &items {
            let item = app
                .store
                .get_team_queue_item(app.org_id, item.id)
                .await
                .unwrap();
            assert_eq!(item.status, "running", "{reason}: {:?}", item.error);
        }
    }
}

/// The app's state with a launcher that says every worker runs, and a worker setup.
async fn launching_state(app: &TestApp) -> (AppState, Uuid) {
    let mock = axum::Router::new().route(
        "/launches",
        axum::routing::post(|| async {
            axum::Json(json!({ "status": "running", "runtimeId": "pod-1", "workerId": "w-1" }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let mut state = app.state.clone();
    state.launcher_url = Some(format!("http://{addr}"));
    state.launcher_token = Some("launcher-token".into());
    let router = build_router(state.clone());

    let (status, created) = send(
        &router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("autolaunch-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "target": "kubernetes",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let profile: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let (status, body) = send(
        &router,
        post(
            &format!("/api/v1/worker-profiles/{profile}/enable"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    (state, profile)
}

/// #997: a stop of the API between the writes of a start is made good by the loop: a run
/// without its first step gets it, and a step without its worker gets one.
#[tokio::test]
async fn an_interrupted_start_is_finished_by_the_loop() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (state, profile) = launching_state(&app).await;
    let owner = owner_user(&app).await;
    let pool = app.store.pool();
    let agent = app.agent_id;
    let drawn = json!({
        "nodes": [{ "id": "a", "name": "A", "agentId": agent, "outcomes": [] }],
        "edges": [{ "id": "e", "from": "start", "to": "a", "when": "always" }],
    });
    let launches = |execution: Uuid| async move {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM worker_launches WHERE single_execution_id = $1",
        )
        .bind(execution)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    for mut extra in [json!({}), json!({ "mode": "workflow", "workflow": drawn })] {
        extra["autoLaunch"] = json!(true);
        extra["workerProfileId"] = json!(profile);
        let team = make_team(&app, vec![agent], extra).await;
        let definition = app.store.get_agent_team(app.org_id, team).await.unwrap();
        let run = app
            .store
            .create_team_run(
                app.org_id,
                team,
                &json!({ "task": "go", "payload": {}, "definition": definition.definition }),
                Some(owner.id),
            )
            .await
            .unwrap();
        let advance = || async {
            let run = app.store.get_team_run(app.org_id, run.id).await.unwrap();
            orbit_api::team_runs::advance(&state, run).await.unwrap();
        };
        sqlx::query("UPDATE team_runs SET created_at = now() - interval '3 minutes' WHERE id = $1")
            .bind(run.id)
            .execute(pool)
            .await
            .unwrap();
        advance().await;
        let steps = app.store.list_team_steps(run.id).await.unwrap();
        assert_eq!(steps.len(), 1, "the first step is started");
        let execution = steps[0].execution_id.unwrap();
        assert_eq!(launches(execution).await, 1);

        // As a stop right after the step was stored leaves it.
        sqlx::query("DELETE FROM worker_launches WHERE single_execution_id = $1")
            .bind(execution)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE executions SET status = 'queued', worker_id = NULL, worker_token_id = NULL, \
                 started_at = NULL WHERE id = $1",
        )
        .bind(execution)
        .execute(pool)
        .await
        .unwrap();
        advance().await;
        assert_eq!(launches(execution).await, 0, "its start may still be at it");
        sqlx::query(
            "UPDATE team_steps SET created_at = now() - interval '3 minutes' WHERE id = $1",
        )
        .bind(steps[0].id)
        .execute(pool)
        .await
        .unwrap();
        advance().await;
        assert_eq!(launches(execution).await, 1, "the step got its worker");
        advance().await;
        assert_eq!(launches(execution).await, 1);
        let run = app.store.get_team_run(app.org_id, run.id).await.unwrap();
        assert_eq!(run.status, "running", "{:?}", run.error);
    }
}

/// #383: a later step of an auto-launching team whose requester was deleted launches as
/// the team owner instead of a nil user (which `worker_launches.created_by` refuses).
#[tokio::test]
async fn later_auto_launch_uses_the_team_owner_when_the_requester_is_gone() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (state, profile) = launching_state(&app).await;
    let router = build_router(state.clone());
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autolaunch-owner-{}@test.local", Uuid::now_v7()),
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let team_id = make_team(
        &app,
        vec![app.agent_id, app.agent_id],
        json!({ "autoLaunch": true, "workerProfileId": profile }),
    )
    .await;
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team_id, owner.id)
        .await
        .unwrap();
    let (status, body) = send(
        &router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "go" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run_id: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();

    // The requester is gone (ON DELETE SET NULL) and the first launch has ended, so the
    // second step needs a new launch created in the background.
    let pool = raw_pool().await;
    sqlx::query("UPDATE team_runs SET requested_by = NULL WHERE id = $1")
        .bind(run_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE worker_launches SET status = 'stopped' WHERE profile_id = $1")
        .bind(profile)
        .execute(&pool)
        .await
        .unwrap();
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&state, run).await.unwrap();

    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "running", "{:?}", run.error);
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 2);
    let creators: Vec<Option<Uuid>> = sqlx::query_scalar(
        "SELECT created_by FROM worker_launches WHERE profile_id = $1 ORDER BY created_at",
    )
    .bind(profile)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(creators.len(), 2, "the second step launched a worker");
    assert_eq!(creators[1], Some(owner.id));
}

/// #660: `maxItems` limits what a poll dispatches, not what it inspects. Records
/// that cannot be dispatched must not hide the eligible issues listed after them.
#[tokio::test]
async fn work_source_scan_pages_past_ineligible_records_within_bounds() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;

    // A deterministic GitHub listing: records in creation order, filtered by the
    // `ready` label and served in pages. Label writes change what later pages hold.
    #[derive(Default)]
    struct Source {
        records: Vec<(u64, bool, Vec<String>)>,
        pages: Vec<u32>,
        throttle: bool,
        ignore_page: bool,
    }
    let source: Arc<std::sync::Mutex<Source>> = Arc::default();
    let shared = source.clone();
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let shared = shared.clone();
        async move {
            let method = request.method().clone();
            let path = request.uri().path().to_string();
            let query = request.uri().query().unwrap_or_default().to_string();
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            let mut source = shared.lock().unwrap();
            if method == axum::http::Method::GET && path == "/repos/acme/app/issues" {
                let value = |name: &str| {
                    query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
                        .unwrap_or_default()
                        .to_string()
                };
                assert_eq!(
                    (value("labels"), value("direction"), value("per_page")),
                    ("ready".into(), "asc".into(), "50".into()),
                    "{query}"
                );
                let page: u32 = value("page").parse().unwrap();
                source.pages.push(page);
                if source.throttle {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "120")],
                        axum::Json(json!({"message":"slow down"})),
                    );
                }
                let page = if source.ignore_page { 1 } else { page } as usize;
                let listed: Vec<Value> = source
                    .records
                    .iter()
                    .filter(|(_, _, labels)| labels.iter().any(|label| label == "ready"))
                    .skip((page - 1) * 50)
                    .take(50)
                    .map(|(number, pull, labels)| {
                        let mut record = json!({"number":number,"title":format!("t{number}"),
                            "labels":labels.iter().map(|l| json!({"name":l})).collect::<Vec<_>>()});
                        if *pull {
                            record["pull_request"] = json!({});
                        }
                        record
                    })
                    .collect();
                return (
                    StatusCode::OK,
                    [("retry-after", "0")],
                    axum::Json(json!(listed)),
                );
            }
            // The repository, read once per poll that claims (#700).
            if method == axum::http::Method::GET && path == "/repos/acme/app" {
                return (
                    StatusCode::OK,
                    [("retry-after", "0")],
                    axum::Json(json!({"id": 4242, "full_name": "acme/app"})),
                );
            }
            // A claim changes the issue's labels by name: `POST …/labels` adds,
            // `DELETE …/labels/{name}` removes one.
            let rest = path.strip_prefix("/repos/acme/app/issues/").unwrap();
            let mut parts = rest.splitn(3, '/');
            let number: u64 = parts.next().unwrap().parse().unwrap();
            assert_eq!(parts.next(), Some("labels"), "{method} {path}");
            let record = source.records.iter_mut().find(|r| r.0 == number).unwrap();
            match (method.as_str(), parts.next()) {
                ("POST", None) => {
                    for label in serde_json::from_slice::<Value>(&body).unwrap()["labels"]
                        .as_array()
                        .unwrap()
                    {
                        let label = label.as_str().unwrap().to_string();
                        if !record.2.contains(&label) {
                            record.2.push(label);
                        }
                    }
                }
                ("DELETE", Some(label)) => record.2.retain(|l| l != label),
                other => panic!("the fixture has no {method} {path}: {other:?}"),
            }
            (
                StatusCode::OK,
                [("retry-after", "0")],
                axum::Json(json!({"number":number})),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let github = store
        .get_connector_by_slug(org, "github")
        .await
        .unwrap()
        .unwrap();
    let connection = store
        .create_connection(
            org,
            github.id,
            &format!("scan-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}") }),
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .id;
    // Created disabled and marked as just polled, so another test's global tick never
    // polls these teams. Every poll here is explicit.
    let pool = raw_pool().await;
    let new_team = || {
        let (app, pool) = (&app, pool.clone());
        async move {
            let team = make_team(
                app,
                vec![app.agent_id],
                json!({ "workSource": {
                    "provider": "github", "enabled": false, "connectionId": connection,
                    "repository": "acme/app", "labels": ["ready"], "maxItems": 1,
                    "pollSeconds": 86400
                } }),
            )
            .await;
            sqlx::query(
                "UPDATE agent_teams SET last_poll_at = now(),
                 definition = jsonb_set(definition, '{workSource,enabled}', 'true') WHERE id = $1",
            )
            .bind(team)
            .execute(&pool)
            .await
            .unwrap();
            team
        }
    };
    let ready =
        |number: u64, pull: bool| (number, pull, vec!["ready".to_string(), "keep".to_string()]);
    // One poll: the pages it requested, and the team's note and cursor afterwards.
    let poll = |state: &AppState, team: Uuid| {
        let (state, source) = (state.clone(), source.clone());
        let store = store.clone();
        async move {
            source.lock().unwrap().pages.clear();
            let record = store.get_agent_team(org, team).await.unwrap();
            orbit_api::dispatcher::dispatch_team_now(&state, record)
                .await
                .unwrap();
            let after = store.get_agent_team(org, team).await.unwrap();
            let pages = source.lock().unwrap().pages.clone();
            (pages, after.last_poll_error, after.work_source_page)
        }
    };
    let queued = |team: Uuid| {
        let store = store.clone();
        async move {
            let mut keys: Vec<String> = store
                .list_team_queue(org, team, 100, None)
                .await
                .unwrap()
                .into_iter()
                .map(|item| item.external_key)
                .collect();
            keys.sort();
            keys
        }
    };

    // Sixty pull requests carry the label, then an issue this team already queued, one
    // it completed earlier, and three eligible issues.
    let team = new_team().await;
    source.lock().unwrap().records = (1..=60)
        .map(|n| ready(n, true))
        .chain((61..=65).map(|n| ready(n, false)))
        .collect();
    for (key, done) in [("acme/app#61", false), ("acme/app#62", true)] {
        let item = store
            .try_enqueue_team_item(org, team, key, Some("acme/app"), &json!({}), 3)
            .await
            .unwrap()
            .unwrap();
        if done {
            sqlx::query("UPDATE team_queue_items SET status='succeeded' WHERE id=$1")
                .bind(item.id)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    let known = vec!["acme/app#61".to_string(), "acme/app#62".to_string()];
    let with = |extra: &[u64]| {
        let mut keys = known.clone();
        keys.extend(extra.iter().map(|n| format!("acme/app#{n}")));
        keys.sort();
        keys
    };
    // One issue per poll, oldest first, each exactly once. The cursor stays on the page
    // that still holds eligible issues.
    assert_eq!(poll(&app.state, team).await, (vec![1, 2], None, 2));
    assert_eq!(queued(team).await, with(&[63]));
    assert_eq!(poll(&app.state, team).await, (vec![2], None, 2));
    assert_eq!(queued(team).await, with(&[63, 64]));
    // A label removed at the source takes the issue out of scope before it is seen.
    source.lock().unwrap().records[64]
        .2
        .retain(|label| label != "ready");
    assert_eq!(poll(&app.state, team).await, (vec![2, 1], None, 1));
    assert_eq!(queued(team).await, with(&[63, 64]));
    // The claim took the source label off, put the claim label on and left the
    // unrelated one where it was.
    assert_eq!(
        source.lock().unwrap().records[62].2,
        ["keep", "agent-in-progress"]
    );
    // After a restart the same durable state gives the same answer: nothing new.
    let restarted = app.state.clone();
    assert_eq!(poll(&restarted, team).await, (vec![1, 2], None, 1));
    assert_eq!(queued(team).await, with(&[63, 64]));

    // A second team on the same source has its own queue and cursor. The issue the
    // first team claimed left the listing, so it gets the next one.
    let other = new_team().await;
    source.lock().unwrap().records.push(ready(66, false));
    assert_eq!(poll(&app.state, other).await, (vec![1, 2], None, 2));
    assert_eq!(queued(other).await, ["acme/app#61"]);
    assert_eq!(poll(&app.state, other).await, (vec![2], None, 2));
    assert_eq!(queued(other).await, ["acme/app#61", "acme/app#62"]);
    assert_eq!(poll(&app.state, other).await, (vec![2], None, 2));
    assert_eq!(
        queued(other).await,
        ["acme/app#61", "acme/app#62", "acme/app#66"]
    );
    assert_eq!(queued(team).await, with(&[63, 64]));

    // A long run of ineligible records: each poll is bounded, says so, and the next
    // poll continues where this one stopped until the eligible issue is reached.
    let team = new_team().await;
    source.lock().unwrap().records = (1..=360)
        .map(|n| ready(n, true))
        .chain([ready(361, false)])
        .collect();
    let (pages, note, cursor) = poll(&app.state, team).await;
    assert_eq!((pages, cursor), (vec![1, 2, 3, 4, 5], 6));
    let note = note.unwrap();
    assert!(
        note.contains("250 records on 5 pages") && note.contains("page 6"),
        "{note}"
    );
    assert!(queued(team).await.is_empty());
    assert_eq!(poll(&app.state, team).await, (vec![6, 7, 8], None, 8));
    assert_eq!(queued(team).await, ["acme/app#361"]);

    // Throttled: one request, no retry within the poll, the cursor is kept.
    source.lock().unwrap().throttle = true;
    let (pages, note, cursor) = poll(&app.state, team).await;
    assert_eq!((pages, cursor), (vec![8], 8));
    let note = note.unwrap();
    assert!(
        note.contains("throttled") && note.contains("120 seconds"),
        "{note}"
    );
    source.lock().unwrap().throttle = false;
    // The provider's delay outlives the poll: nothing is requested before it has
    // passed, however soon the next poll comes.
    assert_eq!(poll(&app.state, team).await.0, Vec::<u32>::new());
    let wait: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM work_source_not_before - now())::float8 FROM agent_teams WHERE id = $1",
    )
    .bind(team)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((100.0..=120.0).contains(&wait), "{wait}");
    sqlx::query("UPDATE agent_teams SET work_source_not_before = now() WHERE id = $1")
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();

    // A source that repeats one page forever is read twice, then left for the next poll.
    source.lock().unwrap().ignore_page = true;
    sqlx::query("UPDATE agent_teams SET work_source_page = 1 WHERE id = $1")
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(poll(&app.state, team).await, (vec![1, 2], None, 1));
    assert_eq!(queued(team).await, ["acme/app#361"]);
}

/// #661: the two interruption windows of a source claim. Before the fix, window A
/// left a startable item for an issue nobody had claimed, and window B deleted the
/// item of an issue that was claimed at the source.
#[tokio::test]
async fn interrupted_source_claims_are_neither_started_nor_lost() {
    Box::pin(interrupted_source_claims("github")).await;
}

/// The same scenario against the GitLab issue API (#699).
#[tokio::test]
async fn gitlab_interrupted_source_claims_are_neither_started_nor_lost() {
    Box::pin(interrupted_source_claims("gitlab")).await;
}

/// #661: what cannot be settled from the source is kept for an operator, retries are
/// bounded, and nothing is taken or dropped while the source cannot be used.
#[tokio::test]
async fn unconfirmed_source_claims_are_bounded_and_left_to_the_operator() {
    Box::pin(unconfirmed_source_claims("github")).await;
}

/// A poll asked for now waits while another poll holds the team's lock, then polls. It
/// used to return without polling, so a scheduled pass from another test could make a
/// test's poll do nothing.
#[tokio::test]
async fn a_poll_asked_for_now_waits_for_the_team_lock() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let fixture = ClaimFixture::start("github").await;
    let connection = fixture.connection(&app).await;
    let team_id = fixture.team(&app, connection, false).await;
    let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    let pool = raw_pool().await;
    let mut holder = pool.begin().await.unwrap();
    let (high, low) = team_id.as_u64_pair();
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind((high ^ low) as i64)
        .execute(&mut *holder)
        .await
        .unwrap();
    let reads = fixture.reads();
    let state = app.state.clone();
    let poll =
        tokio::spawn(async move { orbit_api::dispatcher::dispatch_team_now(&state, team).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!poll.is_finished(), "the poll did not wait for the lock");
    assert_eq!(fixture.reads(), reads);
    holder.commit().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), poll)
        .await
        .expect("the poll finished once the lock was free")
        .unwrap()
        .unwrap();
    assert!(fixture.reads() > reads, "the poll read the source");
}

/// A poll decides from the stored team, not the copy it was given, which may have been
/// read before another poll finished: a wait set after that copy was read is honoured.
#[tokio::test]
async fn a_poll_decides_from_the_stored_team() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let fixture = ClaimFixture::start("github").await;
    let connection = fixture.connection(&app).await;
    let team_id = fixture.team(&app, connection, false).await;
    let pool = raw_pool().await;
    let stale = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    sqlx::query(
        "UPDATE agent_teams SET work_source_not_before = now() + interval '1 hour' WHERE id = $1",
    )
    .bind(team_id)
    .execute(&pool)
    .await
    .unwrap();
    let reads = fixture.reads();
    orbit_api::dispatcher::dispatch_team_now(&app.state, stale)
        .await
        .unwrap();
    assert_eq!(
        fixture.reads(),
        reads,
        "a stale copy of the team was polled"
    );
}

/// The same scenario against the GitLab issue API (#699).
#[tokio::test]
async fn gitlab_unconfirmed_source_claims_are_bounded_and_left_to_the_operator() {
    Box::pin(unconfirmed_source_claims("gitlab")).await;
}

/// #661: competing pollers. One replica per team at a time, and one team per issue.
#[tokio::test]
async fn competing_pollers_claim_each_issue_once_for_one_team() {
    Box::pin(competing_pollers("github")).await;
}

/// The same scenario against the GitLab issue API (#699).
#[tokio::test]
async fn gitlab_competing_pollers_claim_each_issue_once_for_one_team() {
    Box::pin(competing_pollers("gitlab")).await;
}

/// #700: an issue has one owner and one start in an organization whatever connection
/// and credential reach it, with every replica of every team polling at once.
#[tokio::test]
async fn github_work_has_one_owner_across_connections() {
    Box::pin(one_owner_across_connections("github")).await;
}

#[tokio::test]
async fn gitlab_work_has_one_owner_across_connections() {
    Box::pin(one_owner_across_connections("gitlab")).await;
}

/// #700: claims and releases change labels by name, so an edit somebody makes at the
/// same moment stays; a cancelled claim is given up and the issue can change owner.
#[tokio::test]
async fn github_claims_and_releases_keep_other_labels() {
    Box::pin(claims_and_releases_keep_other_labels("github")).await;
}

#[tokio::test]
async fn gitlab_claims_and_releases_keep_other_labels() {
    Box::pin(claims_and_releases_keep_other_labels("gitlab")).await;
}

/// #700: what happens to the claim label when an item is cancelled before it ran, in
/// every state the claim and the source can be in.
#[tokio::test]
async fn github_cancelled_claims_are_released_or_kept_with_a_reason() {
    Box::pin(cancelled_claims("github")).await;
}

#[tokio::test]
async fn gitlab_cancelled_claims_are_released_or_kept_with_a_reason() {
    Box::pin(cancelled_claims("gitlab")).await;
}

/// #700: a GitHub claim takes two requests. One that stops after the first is finished
/// from a fresh read, never repeated and never dropped with its label left behind.
#[tokio::test]
async fn a_half_written_github_claim_is_finished_from_a_fresh_read() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let org = app.org_id;
    let fixture = ClaimFixture::start("github").await;
    let connection = fixture
        .connection_for(&app, org, Some("credential-a"))
        .await;
    let team = fixture.team_for(&app, org, connection).await;
    let shared = &app;
    let item = |number: u64| {
        let key = fixture.key(number);
        async move { source_item(shared, org, team, &key).await }
    };
    let ready = |number: u64| (number, "ready".to_string());

    // 50: the claim label is added, the answer is lost, and the process stops there.
    fixture.issue(50, &["ready", "keep"]);
    fixture.state.lock().unwrap().lose_add_answer = Some(50);
    let error = poll_source(&app, org, team).await.unwrap();
    assert!(error.contains("is not confirmed"), "{error}");
    assert_eq!(
        item(50).await.unwrap().claim_state.as_deref(),
        Some("claiming")
    );
    assert_eq!(fixture.labels(50), ["agent-in-progress", "keep", "ready"]);
    assert_eq!((fixture.writes(), fixture.removals()), (vec![50], vec![]));
    // After a restart the next poll reads the issue and sends only what is missing.
    make_claims_due(team).await;
    assert_eq!(poll_source(&app, org, team).await, None);
    assert_eq!(
        item(50).await.unwrap().claim_state.as_deref(),
        Some("claimed")
    );
    assert_eq!(fixture.labels(50), ["agent-in-progress", "keep"]);
    assert_eq!(
        (fixture.writes(), fixture.removals()),
        (vec![50], vec![ready(50)])
    );

    // 51: the first request succeeds and the second is refused. The claim label is on
    // the issue, so the item is kept, at the first attempt and at every check.
    fixture.issue(51, &["ready"]);
    fixture.state.lock().unwrap().refuse_removals = Some(403);
    poll_source(&app, org, team).await;
    for _ in 0..2 {
        assert_eq!(
            item(51).await.unwrap().claim_state.as_deref(),
            Some("claiming")
        );
        assert_eq!(fixture.labels(51), ["agent-in-progress", "ready"]);
        make_claims_due(team).await;
        poll_source(&app, org, team).await;
    }
    fixture.state.lock().unwrap().refuse_removals = None;
    make_claims_due(team).await;
    poll_source(&app, org, team).await;
    assert_eq!(
        item(51).await.unwrap().claim_state.as_deref(),
        Some("claimed")
    );
    assert_eq!(fixture.labels(51), ["agent-in-progress"]);
    assert_eq!(
        fixture.writes(),
        [50, 51],
        "the claim label is added once per issue"
    );

    // 52: the first request is refused. Nothing changed, so the item is withdrawn.
    fixture.issue(52, &["ready", "keep"]);
    fixture.refuse_writes(Some(403));
    let error = poll_source(&app, org, team).await.unwrap();
    assert!(error.contains("403"), "{error}");
    assert!(item(52).await.is_none());
    assert_eq!(fixture.labels(52), ["keep", "ready"]);
    fixture.refuse_writes(None);
    assert_eq!(started_runs(team).await, 0);
}

/// #700: an issue whose repository cannot be named by a stable id is not claimed, on
/// either code host, and the poll says so.
#[tokio::test]
async fn work_without_a_stable_repository_id_is_not_claimed() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let org = app.org_id;
    for provider in ["github", "gitlab"] {
        let fixture = ClaimFixture::start(provider).await;
        let connection = fixture.connection_for(&app, org, None).await;
        let team = fixture.team_for(&app, org, connection).await;
        fixture.issue(53, &["ready"]);
        let expected = "acme/app#53 is not claimed: its repository cannot be identified";
        // The source names no id.
        fixture.repository(Some(0), None);
        let error = poll_source(&app, org, team).await.unwrap();
        assert!(error.starts_with(expected), "{provider}: {error}");
        if provider == "github" {
            // Or does not answer when asked for it.
            fixture.repository(None, Some(500));
            let error = poll_source(&app, org, team).await.unwrap();
            assert!(
                error.starts_with(expected) && error.contains("500"),
                "{error}"
            );
        }
        assert!(source_item(&app, org, team, &fixture.key(53))
            .await
            .is_none());
        assert!(fixture.write_requests().is_empty(), "{provider}");
        assert_eq!(fixture.labels(53), ["ready"]);
        // Once the id is there, the same issue is claimed.
        fixture.repository(None, None);
        assert_eq!(poll_source(&app, org, team).await, None, "{provider}");
        let item = source_item(&app, org, team, &fixture.key(53))
            .await
            .unwrap();
        assert_eq!(item.claim_state.as_deref(), Some("claimed"));
    }
}

/// #700: organizations do not share ownership. An issue another organization claimed
/// is recognized by its label alone, left untouched, and nothing about the other
/// organization is shown.
#[tokio::test]
async fn another_organizations_claim_is_respected_and_not_exposed() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let org = app.org_id;
    let other = app
        .store
        .create_organization(
            &format!("claims-other-{}", Uuid::now_v7()),
            "Other",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap()
        .id;
    for provider in ["github", "gitlab"] {
        let fixture = ClaimFixture::start(provider).await;
        let mine = fixture
            .connection_for(&app, org, Some("credential-a"))
            .await;
        let theirs = fixture
            .connection_for(&app, other, Some("credential-b"))
            .await;
        let team = fixture.team_for(&app, org, mine).await;
        let foreign = fixture.team_for(&app, other, theirs).await;
        fixture.issue(60, &["ready"]);
        assert_eq!(poll_source(&app, org, team).await, None);
        let item = source_item(&app, org, team, &fixture.key(60))
            .await
            .unwrap();
        // The ready label comes back. The other organization sees the claim label,
        // holds nothing under it, and leaves the issue alone.
        fixture.add_label(60, "ready");
        let before = fixture.write_requests().len();
        let error = poll_source(&app, other, foreign).await.unwrap();
        assert_eq!(
            error,
            "acme/app#60 already carries the label agent-in-progress and is not claimed. \
             Remove the label if nobody else is working on it."
        );
        for hidden in [org.to_string(), team.to_string(), item.id.to_string()] {
            assert!(!error.contains(&hidden), "{error}");
        }
        assert_eq!(fixture.write_requests().len(), before);
        let theirs_count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM team_queue_items WHERE team_id = $1")
                .bind(foreign)
                .fetch_one(&raw_pool().await)
                .await
                .unwrap();
        assert_eq!(theirs_count, 0);
        // The item of one organization does not exist for the other.
        assert!(app.store.get_team_queue_item(other, item.id).await.is_err());
        // Each organization owns under its own key: the other one can claim an issue
        // that is free, and then this organization leaves that one alone.
        fixture.issue(61, &["ready"]);
        let error = poll_source(&app, other, foreign).await.unwrap();
        assert!(error.starts_with("acme/app#60 already carries"), "{error}");
        let owner: String = sqlx::query_scalar(
            "SELECT owner_key FROM team_queue_items WHERE team_id = $1 AND external_key = $2",
        )
        .bind(foreign)
        .bind(fixture.key(61))
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
        assert!(
            owner.starts_with(&format!("{other}:{provider}:")),
            "{owner}"
        );
        fixture.add_label(61, "ready");
        let before = fixture.write_requests().len();
        let error = poll_source(&app, org, team).await.unwrap();
        assert!(error.starts_with("acme/app#61 already carries"), "{error}");
        assert!(source_item(&app, org, team, &fixture.key(61))
            .await
            .is_none());
        assert_eq!(fixture.write_requests().len(), before);
        assert_eq!(fixture.labels(61), ["agent-in-progress", "ready"]);
        // The label is the only thing one organization knows of another's claim.
        // With the label gone (someone removed it at the code host), the database
        // does not match across organizations: the other one claims the issue under
        // its own key, and this organization's item is exactly as it was.
        fixture.issue(62, &["ready"]);
        assert!(poll_source(&app, org, team)
            .await
            .unwrap()
            .starts_with("acme/app#61 already carries"));
        let mine_before: (Uuid, String, String, Option<String>) = sqlx::query_as(
            "SELECT id, status, owner_key, claim_state FROM team_queue_items
             WHERE team_id = $1 AND external_key = $2",
        )
        .bind(team)
        .bind(fixture.key(62))
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
        assert!(mine_before.2.starts_with(&format!("{org}:{provider}:")));
        fixture.issue(62, &["ready"]);
        let error = poll_source(&app, other, foreign).await.unwrap();
        assert!(error.starts_with("acme/app#60 already carries"), "{error}");
        let theirs_now: (Uuid, String) = sqlx::query_as(
            "SELECT id, owner_key FROM team_queue_items WHERE team_id = $1 AND external_key = $2",
        )
        .bind(foreign)
        .bind(fixture.key(62))
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
        assert!(
            theirs_now.1.starts_with(&format!("{other}:{provider}:")),
            "{theirs_now:?}"
        );
        assert_ne!(theirs_now.0, mine_before.0);
        // The two keys differ only in the organization.
        assert_eq!(
            theirs_now.1.strip_prefix(&other.to_string()),
            mine_before.2.strip_prefix(&org.to_string())
        );
        let mine_after: (Uuid, String, String, Option<String>) = sqlx::query_as(
            "SELECT id, status, owner_key, claim_state FROM team_queue_items
             WHERE team_id = $1 AND external_key = $2",
        )
        .bind(team)
        .bind(fixture.key(62))
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
        assert_eq!(mine_after, mine_before);
        // Neither sees the other's item.
        assert!(app
            .store
            .get_team_queue_item(other, mine_before.0)
            .await
            .is_err());
        assert!(app
            .store
            .get_team_queue_item(org, theirs_now.0)
            .await
            .is_err());
    }
}

/// #699: with automatic start, no run begins for an issue whose claim is not confirmed
/// at the source, and each issue gets one label write and one run.
#[tokio::test]
async fn automatic_start_waits_for_a_confirmed_source_claim() {
    Box::pin(automatic_start("github")).await;
}

#[tokio::test]
async fn gitlab_automatic_start_waits_for_a_confirmed_source_claim() {
    Box::pin(automatic_start("gitlab")).await;
}

/// #699: the scan's time budget. A poll that runs out of time claims nothing, says
/// where it continues, and leaves open claims for the next poll.
#[tokio::test]
async fn a_scan_out_of_time_claims_nothing_and_continues_later() {
    Box::pin(scan_time_budget("github")).await;
}

#[tokio::test]
async fn gitlab_a_scan_out_of_time_claims_nothing_and_continues_later() {
    Box::pin(scan_time_budget("gitlab")).await;
}

/// #699: the credential loses its rights at the source. Nothing is started on a claim
/// that could not be written or read back, and work resumes when access returns.
#[tokio::test]
async fn lost_source_access_starts_nothing() {
    Box::pin(lost_access("github")).await;
}

#[tokio::test]
async fn gitlab_lost_source_access_starts_nothing() {
    Box::pin(lost_access("gitlab")).await;
}

/// #699: GitLab project and nested group sources through the real dispatcher: page
/// boundaries, ineligible pages, the per-poll bound, the cursor after a restart,
/// throttling, repeated IIDs and records without a project.
#[tokio::test]
async fn gitlab_scan_covers_projects_and_nested_groups_within_bounds() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabSource::start().await;
    const API: &str = "acme/platform/api";
    const CLI: &str = "acme/platform/tools/cli";
    let ready = |project: &str, iid: u64| {
        (
            project.to_string(),
            iid,
            vec!["ready".to_string(), "keep".to_string()],
            true,
        )
    };
    let pages = |scope: &str, pages: &[u32]| -> Vec<(String, u32)> {
        pages
            .iter()
            .map(|page| (scope.to_string(), *page))
            .collect()
    };
    let claim = |project: &str, iid: u64| {
        (
            project.to_string(),
            iid,
            "agent-in-progress".to_string(),
            "ready".to_string(),
        )
    };

    // A project source, addressed by its nested path as one encoded segment.
    let open = gitlab.connection(&app, &[]).await;
    let project_scope = format!("projects/{API}");
    let team = gitlab.team(&app, open, json!({ "project": API }), 1).await;
    // Exactly one full page, every issue finished earlier and labelled again: the poll
    // reads the page and the empty one after it, queues nothing and starts over.
    gitlab.set((1..=50).map(|iid| ready(API, iid)).collect());
    for iid in 1..=50 {
        let item = store
            .try_enqueue_team_item(org, team, &format!("{API}#{iid}"), Some(API), &json!({}), 3)
            .await
            .unwrap()
            .unwrap();
        sqlx::query("UPDATE team_queue_items SET status='succeeded' WHERE id=$1")
            .bind(item.id)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(
        gitlab.poll(&app, team).await,
        (pages(&project_scope, &[1, 2]), None, 1)
    );
    assert_eq!(queue_keys(&app, team).await.len(), 50);
    assert!(gitlab.writes().is_empty());
    // One more issue lands on the second page: it is found, claimed by name and the
    // cursor stays on its page.
    gitlab.state.lock().unwrap().records.push(ready(API, 51));
    assert_eq!(
        gitlab.poll(&app, team).await,
        (pages(&project_scope, &[1, 2]), None, 2)
    );
    assert!(queue_keys(&app, team).await.contains(&format!("{API}#51")));
    assert_eq!(gitlab.writes(), [claim(API, 51)]);
    assert_eq!(gitlab.labels(API, 51), ["keep", "agent-in-progress"]);
    // The claimed issue left the listing. The next poll covers the page it stopped on
    // and the one before it once, then starts over; nothing is claimed twice.
    assert_eq!(
        gitlab.poll(&app, team).await,
        (pages(&project_scope, &[2, 1]), None, 1)
    );
    assert_eq!(gitlab.writes(), [claim(API, 51)]);

    // A nested group: issues of every project below it, and none of another group.
    // The same IID in two projects is two issues, each written in its own project.
    let group_scope = "groups/acme/platform";
    let group = gitlab
        .team(&app, open, json!({ "groupId": "acme/platform" }), 5)
        .await;
    gitlab.set(vec![
        ready(API, 7),
        ready(CLI, 7),
        ready("acme/other/site", 7),
    ]);
    assert_eq!(
        gitlab.poll(&app, group).await,
        (pages(group_scope, &[1]), None, 1)
    );
    assert_eq!(
        queue_keys(&app, group).await,
        [format!("{API}#7"), format!("{CLI}#7")]
    );
    assert_eq!(gitlab.writes(), [claim(API, 7), claim(CLI, 7)]);
    assert_eq!(gitlab.labels("acme/other/site", 7), ["ready", "keep"]);
    for item in store.list_team_queue(org, group, 10, None).await.unwrap() {
        assert_eq!(item.claim_state.as_deref(), Some("claimed"));
        assert_eq!(
            item.repository.as_deref(),
            item.external_key.split('#').next()
        );
    }

    // A record that does not name its project is never queued: its IID alone would be
    // shared by every project of the group. The poll says so and takes the rest.
    gitlab.set(vec![
        (API.to_string(), 9, vec!["ready".to_string()], false),
        ready(CLI, 9),
    ]);
    let (_, note, _) = gitlab.poll(&app, group).await;
    assert!(
        note.as_deref()
            .is_some_and(|note| note.contains("1 issue(s) on page 1 do not name their project")),
        "{note:?}"
    );
    assert_eq!(
        queue_keys(&app, group).await,
        [format!("{API}#7"), format!("{CLI}#7"), format!("{CLI}#9")]
    );
    assert_eq!(gitlab.writes(), [claim(CLI, 9)]);
    assert_eq!(gitlab.labels(API, 9), ["ready"]);

    // Claim recovery inside a group. The claim of `tools/cli#12` was interrupted before
    // its label write, and another project of the group has an issue 12 of its own.
    // The check reads and writes the issue in the item's project, and only there.
    gitlab.set(vec![
        (API.to_string(), 12, vec!["later".to_string()], true),
        ready(CLI, 12),
    ]);
    let group_team = store.get_agent_team(org, group).await.unwrap();
    interrupt_source_claim(store, &group_team, open, &format!("{CLI}#12"), CLI, 12).await;
    assert!(gitlab.writes().is_empty());
    gitlab.poll(&app, group).await;
    assert_eq!(gitlab.state.lock().unwrap().reads, [(CLI.to_string(), 12)]);
    assert_eq!(gitlab.writes(), [claim(CLI, 12)]);
    assert_eq!(gitlab.labels(CLI, 12), ["keep", "agent-in-progress"]);
    assert_eq!(gitlab.labels(API, 12), ["later"]);
    let recovered = store
        .list_team_queue(org, group, 20, None)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.external_key == format!("{CLI}#12"))
        .unwrap();
    assert_eq!(recovered.claim_state.as_deref(), Some("claimed"));

    // Ineligible pages: the connection may only write to one project of the group, and
    // 260 older issues of another project come first. Each poll reads at most five
    // pages and writes nothing outside the allowlist.
    let limited = gitlab.connection(&app, &[CLI]).await;
    let narrow = gitlab
        .team(&app, limited, json!({ "groupId": "acme/platform" }), 1)
        .await;
    gitlab.set(
        (1..=260)
            .map(|iid| ready(API, iid))
            .chain([ready(CLI, 20)])
            .collect(),
    );
    let (listed, note, cursor) = gitlab.poll(&app, narrow).await;
    assert_eq!((listed, cursor), (pages(group_scope, &[1, 2, 3, 4, 5]), 6));
    assert!(
        note.as_deref()
            .is_some_and(|note| note.contains("allowedProjects")),
        "{note:?}"
    );
    assert!(queue_keys(&app, narrow).await.is_empty());
    assert!(gitlab.writes().is_empty());
    // The cursor is durable: a poll after a restart continues on page six, where the
    // one eligible issue is. It was not starved by the 260 before it.
    assert_eq!(gitlab.poll(&app, narrow).await.0, pages(group_scope, &[6]));
    assert_eq!(queue_keys(&app, narrow).await, [format!("{CLI}#20")]);
    assert_eq!(gitlab.writes(), [claim(CLI, 20)]);

    // Throttled with a delay: one request, no retry, and nothing is asked again
    // before the delay has passed.
    let wait = |team: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, f64>(
                "SELECT extract(epoch FROM work_source_not_before - now())::float8 FROM agent_teams WHERE id = $1",
            )
            .bind(team)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let clear = |team: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE agent_teams SET work_source_not_before = now() WHERE id = $1")
                .bind(team)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    gitlab.state.lock().unwrap().throttle = Some((429, vec![("retry-after", "120")]));
    let (listed, note, cursor) = gitlab.poll(&app, narrow).await;
    assert_eq!((listed, cursor), (pages(group_scope, &[6]), 6));
    let note = note.unwrap();
    assert!(
        note.contains("throttled") && note.contains("120 seconds"),
        "{note}"
    );
    assert!(gitlab.poll(&app, narrow).await.0.is_empty());
    assert!((100.0..=120.0).contains(&wait(narrow).await));
    // Throttled without a delay, as GitLab does when the limit counter is at zero: the
    // default wait applies.
    clear(narrow).await;
    gitlab.state.lock().unwrap().throttle = Some((429, vec![("ratelimit-remaining", "0")]));
    assert_eq!(gitlab.poll(&app, narrow).await.0, pages(group_scope, &[6]));
    assert!((40.0..=60.0).contains(&wait(narrow).await));
    gitlab.state.lock().unwrap().throttle = None;
    clear(narrow).await;

    // A source that repeats one page forever is read twice, then left for the next poll.
    gitlab.state.lock().unwrap().ignore_page = true;
    sqlx::query("UPDATE agent_teams SET work_source_page = 1 WHERE id = $1")
        .bind(narrow)
        .execute(&pool)
        .await
        .unwrap();
    let (listed, _, cursor) = gitlab.poll(&app, narrow).await;
    assert_eq!((listed, cursor), (pages(group_scope, &[1, 2]), 1));
    gitlab.state.lock().unwrap().ignore_page = false;

    // Known limit, tracked in #695: a project given by its numeric id is keyed by that
    // id, not by its path. The same issue seen through a group source has another key.
    gitlab
        .state
        .lock()
        .unwrap()
        .project_ids
        .insert("42".into(), API.into());
    let by_id = gitlab.team(&app, open, json!({ "project": "42" }), 1).await;
    gitlab.set(vec![ready(API, 11)]);
    assert_eq!(gitlab.poll(&app, by_id).await.0, pages("projects/42", &[1]));
    assert_eq!(queue_keys(&app, by_id).await, ["42#11"]);
    assert_eq!(gitlab.writes(), [claim("42", 11)]);
}

/// #699: the GitLab issue listing is not narrowed to a board, so a source that names
/// one would claim issues outside it. It is refused when saved and never polled.
#[tokio::test]
async fn gitlab_board_selection_is_refused_before_polling() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let gitlab = GitlabSource::start().await;
    let connection = gitlab.connection(&app, &[]).await;
    // Teams accepted below are briefly enabled in the shared database, so the global tick
    // of another test may poll them. They name their own project, and the checks count
    // only requests for the project of the refused team.
    let source_for = |project: &str, enabled: bool, board: Value| {
        json!({
            "provider": "gitlab", "enabled": enabled, "connectionId": connection,
            "project": project, "labels": ["ready"], "boardId": board
        })
    };
    let source = |enabled: bool, board: Value| source_for("acme/platform/api", enabled, board);
    let requests_for_api = |gitlab: &GitlabSource| {
        let state = gitlab.state.lock().unwrap();
        state
            .listings
            .iter()
            .filter(|(scope, _)| scope.ends_with("acme/platform/api"))
            .count()
            + state
                .reads
                .iter()
                .filter(|(project, _)| project == "acme/platform/api")
                .count()
            + state
                .writes
                .iter()
                .filter(|write| write.0 == "acme/platform/api")
                .count()
    };
    let request = |source: Value| {
        json!({
            "name": format!("board-{}", Uuid::now_v7()),
            "mode": "pipeline", "instructions": "do the work",
            "steps": [{ "agentId": app.agent_id }],
            "workSource": source
        })
    };
    // Enabled with a board: refused, and the field is named.
    let (status, body) = send(
        &app.router,
        post("/api/v1/agent-teams", request(source(true, json!(3)))),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body["error"]["details"]
            .as_array()
            .is_some_and(|details| details.iter().any(|detail| detail["path"]
                == "workSource.boardId"
                && detail["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("not narrowed to a board")))),
        "{body}"
    );
    // Without a board the same source is accepted, and a switched-off source may keep
    // the value so its owner can open the team and clear it.
    for accepted in [
        source_for("acme/platform/accepted", true, Value::Null),
        source_for("acme/platform/accepted", false, json!(3)),
    ] {
        let (status, body) =
            send(&app.router, post("/api/v1/agent-teams", request(accepted))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        // Keep the global tick of other tests away from this team.
        sqlx::query(
            "UPDATE agent_teams SET definition = jsonb_set(definition, '{workSource,enabled}', 'false') WHERE id = $1",
        )
        .bind(Uuid::parse_str(body["id"].as_str().unwrap()).unwrap())
        .execute(&raw_pool().await)
        .await
        .unwrap();
    }
    assert_eq!(requests_for_api(&gitlab), 0);

    // A definition stored before this rule existed: not one request, a visible
    // reason, and nothing queued.
    gitlab.set(vec![(
        "acme/platform/api".to_string(),
        1,
        vec!["ready".to_string()],
        true,
    )]);
    let team = gitlab
        .team(
            &app,
            connection,
            json!({ "project": "acme/platform/api", "boardId": 3 }),
            5,
        )
        .await;
    let stored = store.get_agent_team(org, team).await.unwrap();
    let refused = orbit_api::dispatcher::dispatch_team_now(&app.state, stored).await;
    assert!(refused.is_err());
    assert_eq!(requests_for_api(&gitlab), 0);
    let note = store
        .get_agent_team(org, team)
        .await
        .unwrap()
        .last_poll_error
        .unwrap();
    assert!(
        note.contains("not polled") && note.contains("boardId is not supported"),
        "{note}"
    );
    assert!(queue_keys(&app, team).await.is_empty());
    // With the board removed the same team polls and claims.
    sqlx::query(
        "UPDATE agent_teams SET definition = definition #- '{workSource,boardId}' WHERE id = $1",
    )
    .bind(team)
    .execute(&raw_pool().await)
    .await
    .unwrap();
    gitlab.poll(&app, team).await;
    assert_eq!(queue_keys(&app, team).await, ["acme/platform/api#1"]);

    // The same request is saved through the update path, with the same answer.
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team}"),
            request(source(true, json!(3))),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("workSource.boardId"), "{body}");

    // GitHub has no boards and never read the field. A value left on a GitHub source,
    // as the form kept it when the provider was switched, changes nothing: the source
    // is saved, polled and claims as before.
    let github = ClaimFixture::start("github").await;
    let github_connection = github.connection(&app).await;
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            request(json!({
                "provider": "github", "enabled": true, "connectionId": github_connection,
                "repository": ClaimFixture::TARGET, "labels": ["ready"], "boardId": 3
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    sqlx::query(
        "UPDATE agent_teams SET definition = jsonb_set(definition, '{workSource,enabled}', 'false') WHERE id = $1",
    )
    .bind(Uuid::parse_str(body["id"].as_str().unwrap()).unwrap())
    .execute(&raw_pool().await)
    .await
    .unwrap();
    let github_team = github.team(&app, github_connection, false).await;
    sqlx::query("UPDATE agent_teams SET definition = jsonb_set(definition, '{workSource,boardId}', '3') WHERE id = $1")
        .bind(github_team)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    github.issue(60, &["ready"]);
    let stored = store.get_agent_team(org, github_team).await.unwrap();
    orbit_api::dispatcher::dispatch_team_now(&app.state, stored)
        .await
        .unwrap();
    assert_eq!(queue_keys(&app, github_team).await, [github.key(60)]);
    assert_eq!(github.writes(), [60]);
}

/// A work source whose connection names a credential that is no longer in the secret
/// store is not polled. Not one request goes out without the credential, where the
/// code host would answer for an anonymous caller (or with a 401 that hides the
/// cause), and the team shows why.
#[tokio::test]
async fn a_work_source_whose_credential_is_missing_sends_nothing() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    for provider in ["github", "gitlab"] {
        let host = ClaimFixture::start(provider).await;
        let connection = host.connection_for(&app, org, Some("token-not-real")).await;
        sqlx::query(
            "DELETE FROM secrets WHERE reference = \
             (SELECT credential_ref FROM connections WHERE id = $1)",
        )
        .bind(connection)
        .execute(store.pool())
        .await
        .unwrap();
        host.issue(1, &["ready"]);
        let team = host.team(&app, connection, false).await;
        let stored = store.get_agent_team(org, team).await.unwrap();
        let error = orbit_api::dispatcher::dispatch_team_now(&app.state, stored)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("credential is missing"),
            "{provider}: {error}"
        );
        assert!(
            host.state.lock().unwrap().requests.is_empty(),
            "{provider}: a request went out without the credential"
        );
        let note = store
            .get_agent_team(org, team)
            .await
            .unwrap()
            .last_poll_error
            .unwrap();
        assert!(note.contains("credential is missing"), "{provider}: {note}");
        assert!(queue_keys(&app, team).await.is_empty());
    }
}

/// #657: receipts recorded by the broker are compared with GitHub by one read-only
/// query per check. Every case states the exact number of remote reads, and no case
/// may send anything but that query and the existing issue label and comment calls.
#[tokio::test]
async fn github_delivery_is_verified_against_the_remote_before_it_counts() {
    // An operator's check must write nothing to GitHub (#665). The global outcome
    // pass of another test would settle this run and write its labels in between.
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const MOVED: &str = "89abcdef0123456789abcdef0123456789abcdef";
    const BASE_SHA: &str = "1111111111111111111111111111111111111111";

    // A GitHub stand-in: GraphQL answers come from `remote`, everything is recorded.
    let remote: Arc<std::sync::Mutex<(u16, Value)>> = Arc::default();
    let hits: Arc<std::sync::Mutex<Vec<(String, String, Value)>>> = Arc::default();
    let (answers, recorded) = (remote.clone(), hits.clone());
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let (answers, recorded) = (answers.clone(), recorded.clone());
        async move {
            let method = request.method().to_string();
            let path = request.uri().path().to_string();
            let authorized = request.headers().get("authorization").is_some();
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            recorded.lock().unwrap().push((method, path.clone(), body));
            if path == "/graphql" {
                assert!(authorized, "the read must use the connection credential");
                let (status, answer) = answers.lock().unwrap().clone();
                return (StatusCode::from_u16(status).unwrap(), axum::Json(answer));
            }
            (
                StatusCode::OK,
                axum::Json(json!({"number":1,"labels":[{"name":"agent-in-progress"}]})),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let github = store
        .get_connector_by_slug(org, "github")
        .await
        .unwrap()
        .unwrap();
    let reference = orbit_security::new_secret_ref("connection");
    store
        .put_secret(
            Some(org),
            &reference,
            &orbit_security::SecretValue::new("dummy-token"),
            "test",
        )
        .await
        .unwrap();
    let connection = store
        .create_connection(
            org,
            github.id,
            &format!("delivery-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}") }),
            &[],
            Some(&reference),
            None,
        )
        .await
        .unwrap()
        .id;
    let policy = |goal: Value| json!({"version":"v1","goal":goal});
    let source = |goal: Value| {
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection,
            "repository": "acme/app", "pollSeconds": 3600, "completionPolicy": policy(goal)
        } })
    };
    let change = json!({"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":["unit"]});
    let team = make_team(&app, vec![app.agent_id], source(change)).await;

    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "delivery-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let foreign = orbit_security::issue_worker_token();
    store
        .create_worker_token(
            org,
            None,
            "other-worker",
            &foreign.prefix,
            &foreign.hash,
            &[],
        )
        .await
        .unwrap();

    // Start one queue attempt and hand its execution to the worker.
    let start = |team: Uuid, number: u64| {
        let (app, token) = (&app, token.clone());
        async move {
            let item = app
                .store
                .try_enqueue_team_item(
                    org,
                    team,
                    &format!("acme/app#{number}"),
                    Some("acme/app"),
                    &json!({"task":"change"}),
                    3,
                )
                .await
                .unwrap()
                .unwrap();
            let (_, body) = send(
                &app.router,
                post(
                    &format!("/api/v1/agent-teams/{team}/queue/{}/run", item.id),
                    json!({}),
                ),
            )
            .await;
            let run: Uuid = body["run"]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("{body}"))
                .parse()
                .unwrap();
            let execution = app
                .store
                .current_team_step(run)
                .await
                .unwrap()
                .unwrap()
                .execution_id
                .unwrap();
            app.store
                .claim_execution(execution, "delivery-worker")
                .await
                .unwrap()
                .unwrap();
            app.store
                .bind_execution_worker_token(execution, worker.id)
                .await
                .unwrap();
            let (status, _) = send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/running"),
                    &token,
                    Some(json!({})),
                ),
            )
            .await;
            assert!(status.is_success());
            let dispatched = app
                .store
                .get_execution(org, execution)
                .await
                .unwrap()
                .started_at
                .unwrap();
            (run, execution, dispatched)
        }
    };
    let receipt = |execution: Uuid, token: &str, body: Value| {
        let (app, token) = (&app, token.to_owned());
        async move {
            send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/github-writes"),
                    &token,
                    Some(body),
                ),
            )
            .await
            .0
        }
    };
    let intent = |capability: &str, dispatched: chrono::DateTime<chrono::Utc>, write: Uuid| {
        let mut body = json!({"phase":"intent","version":1,"writeId":write,"capability":capability,
            "dispatchedAt":dispatched,"connectionId":connection,"repository":"acme/app",
            "branch":"orbit/issue"});
        if capability == "repo.push" {
            body["sha"] = json!(SHA);
        } else {
            body["base"] = json!("main");
        }
        body
    };
    let confirm = |capability: &str, write: Uuid, number: Option<u64>| {
        let mut body = json!({"phase":"confirmation","writeId":write,"capability":capability,
            "repository":"acme/app","branch":"orbit/issue","sha":SHA});
        if let Some(number) = number {
            body["pull"] = json!({"number":number,"id":2_900_000_000_u64 + number,"base":"main","baseSha":BASE_SHA});
        }
        body
    };
    let finish = |run: Uuid, execution: Uuid| {
        let app = &app;
        async move {
            app.store
                .finish_execution(
                    execution,
                    orbit_domain::ExecutionStatus::Succeeded,
                    Some(&json!({"summary":"opened https://github.com/acme/app/pull/4242424"})),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            let run = app.store.get_team_run(org, run).await.unwrap();
            orbit_api::team_runs::advance(&app.state, run)
                .await
                .unwrap();
            reconcile_own_outcomes(app).await.unwrap();
        }
    };
    let delivery = |run: Uuid| {
        let app = &app;
        async move {
            send(
                &app.router,
                get(&format!("/api/v1/team-runs/{run}/delivery")),
            )
            .await
        }
    };
    // Remote reads since the last call. Anything else must be an issue label or comment.
    let reads = || {
        let taken = std::mem::take(&mut *hits.lock().unwrap());
        let mut reads = 0;
        for (method, path, body) in taken {
            if path == "/graphql" {
                let query = body["query"].as_str().unwrap();
                assert!(
                    method == "POST" && query.starts_with("query(") && !query.contains("mutation")
                );
                assert_eq!(
                    body["variables"],
                    json!({"owner":"acme","name":"app","branch":"orbit/issue","ref":"refs/heads/orbit/issue"})
                );
                reads += 1;
            } else if method == "GET" && (path == "/repos/acme/app/issues" || path == "/user") {
                // The work source being scanned in the background, or the account
                // read before a completion comment (#701): reads, and not ones this
                // test counts. Whether the scan lands here depends on timing.
            } else {
                assert!(
                    path.starts_with("/repos/acme/app/issues/"),
                    "{method} {path}"
                );
            }
        }
        reads
    };
    let pull = |number: u64| {
        json!({"number":number,"fullDatabaseId":(2_900_000_000_u64 + number).to_string(),
            "state":"OPEN","createdAt":"2999-01-01T00:00:00Z","baseRefName":"main",
            "headRefName":"orbit/issue","headRefOid":SHA,
            "baseRepository":{"nameWithOwner":"acme/app"},"headRepository":{"nameWithOwner":"acme/app"},
            "closingIssuesReferences":{"totalCount":1,"nodes":[{"number":0,"repository":{"nameWithOwner":"acme/app"}}]}})
    };
    let listed = |pulls: Vec<Value>| {
        (
            200,
            json!({"data":{"repository":{"nameWithOwner":"acme/app",
            "pullRequests":{"totalCount":pulls.len(),"nodes":pulls}}}}),
        )
    };
    let edited = |number: u64, issue: u64, change: &dyn Fn(&mut Value)| {
        let mut value = pull(number);
        value["closingIssuesReferences"]["nodes"][0]["number"] = json!(issue);
        change(&mut value);
        value
    };

    // (name, pull requests listed, creation confirmed, receipt base, expected, remote count)
    type Edit = fn(&mut Value);
    type Case = (
        &'static str,
        Vec<(u64, Edit)>,
        bool,
        &'static str,
        &'static str,
        u64,
    );
    let cases: Vec<Case> = vec![
        ("correct", vec![(7, |_| {})], true, "main", "verified", 1),
        (
            "unrelated",
            vec![
                (7, |_| {}),
                (3, |p| {
                    p["headRepository"]["nameWithOwner"] = json!("mallory/app")
                }),
                (4, |p| {
                    p["createdAt"] = json!("2001-01-01T00:00:00Z");
                    p["state"] = json!("CLOSED")
                }),
            ],
            true,
            "main",
            "verified",
            3,
        ),
        (
            "wrong base",
            vec![(7, |p| p["baseRefName"] = json!("release"))],
            true,
            "release",
            "mismatched",
            1,
        ),
        (
            "changed head",
            vec![(7, |p| p["headRefOid"] = json!(MOVED))],
            true,
            "main",
            "stale",
            1,
        ),
        (
            "duplicate",
            vec![(7, |_| {}), (8, |_| {})],
            true,
            "main",
            "ambiguous",
            2,
        ),
        (
            "closed",
            vec![(7, |p| p["state"] = json!("CLOSED"))],
            true,
            "main",
            "stale",
            1,
        ),
        (
            "merged",
            vec![(7, |p| p["state"] = json!("MERGED"))],
            true,
            "main",
            "verified",
            1,
        ),
        (
            "missing link",
            vec![(7, |p| {
                p["closingIssuesReferences"] = json!({"totalCount":0,"nodes":[]})
            })],
            true,
            "main",
            "mismatched",
            1,
        ),
        (
            "response lost, created",
            vec![(7, |_| {})],
            false,
            "main",
            "verified",
            1,
        ),
        (
            "response lost, not created",
            vec![],
            false,
            "main",
            "missing",
            0,
        ),
        (
            "response lost, twice",
            vec![(7, |_| {}), (8, |_| {})],
            false,
            "main",
            "ambiguous",
            2,
        ),
        ("deleted", vec![], true, "main", "missing", 0),
    ];
    let mut issue = 100;
    for (name, pulls, confirmed, base, expected, count) in cases {
        issue += 1;
        let (run, execution, dispatched) = start(team, issue).await;
        let (push, create) = (Uuid::now_v7(), Uuid::now_v7());
        let mut create_intent = intent("pulls.create", dispatched, create);
        create_intent["base"] = json!(base);
        let mut create_ok = confirm("pulls.create", create, Some(7));
        create_ok["pull"]["base"] = json!(base);
        for (body, sent) in [
            (intent("repo.push", dispatched, push), true),
            (confirm("repo.push", push, None), true),
            (create_intent, true),
            (create_ok, confirmed),
        ] {
            if sent {
                assert_eq!(
                    receipt(execution, &token, body).await,
                    StatusCode::NO_CONTENT,
                    "{name}"
                );
            }
        }
        *remote.lock().unwrap() = listed(
            pulls
                .iter()
                .map(|(number, change)| edited(*number, issue, change))
                .collect(),
        );
        finish(run, execution).await;
        let (status, body) = delivery(run).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert_eq!(body["status"], expected, "{name}: {body}");
        assert_eq!(
            body["observed"]["remote"]["pullRequests"], count,
            "{name}: {body}"
        );
        assert_eq!(body["observed"]["issue"], issue, "{name}");
        assert_eq!(body["observed"]["pushedSha"], SHA, "{name}");
        assert!(
            body["checkedAt"].is_string() && body["nextCheckAt"].is_null(),
            "{name}"
        );
        // The agent's own link (#4242424) is nowhere in the evidence.
        assert!(!body.to_string().contains("4242424"), "{name}: {body}");
        assert_eq!(reads(), 1, "{name}");
        // The outcome path may run again for the same run. It must not read again.
        let finished = store.get_team_run(org, run).await.unwrap();
        orbit_api::github_delivery::verify_finished_run(&app.state, &finished).await;
        assert_eq!(reads(), 0, "{name}");
        assert_eq!(
            delivery(run).await.1["checkedAt"],
            body["checkedAt"],
            "{name}"
        );
    }

    // Receipts answer only their own intent, worker and dispatch.
    issue += 1;
    let (run, execution, dispatched) = start(team, issue).await;
    let write = Uuid::now_v7();
    let push = intent("repo.push", dispatched, write);
    let refused = |body: Value| receipt(execution, &token, body);
    assert_eq!(
        refused(confirm("repo.push", write, None)).await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        receipt(execution, &foreign.token, push.clone()).await,
        StatusCode::NOT_FOUND
    );
    let mut stale = push.clone();
    stale["dispatchedAt"] = json!("2020-01-01T00:00:00Z");
    assert_eq!(refused(stale).await, StatusCode::CONFLICT);
    let mut unapproved = push.clone();
    unapproved["approvalId"] = json!(Uuid::now_v7());
    unapproved["proposalDigest"] = json!("a".repeat(64));
    assert_eq!(refused(unapproved).await, StatusCode::CONFLICT);
    let mut text = push.clone();
    text["branch"] = json!("see https://example.test");
    assert_eq!(refused(text).await, StatusCode::BAD_REQUEST);
    for _ in 0..2 {
        assert_eq!(refused(push.clone()).await, StatusCode::NO_CONTENT);
    }
    let mut changed = push.clone();
    changed["sha"] = json!(MOVED);
    assert_eq!(refused(changed).await, StatusCode::CONFLICT);
    let mut other_branch = confirm("repo.push", write, None);
    other_branch["branch"] = json!("main");
    assert_eq!(refused(other_branch).await, StatusCode::BAD_REQUEST);
    let mut other_sha = confirm("repo.push", write, None);
    other_sha["sha"] = json!(MOVED);
    assert_eq!(refused(other_sha.clone()).await, StatusCode::BAD_REQUEST);
    for _ in 0..2 {
        assert_eq!(
            refused(confirm("repo.push", write, None)).await,
            StatusCode::NO_CONTENT
        );
    }
    // A pushed branch without a pull request is missing whatever GitHub lists. One
    // read-only query records what the branch holds, for the recovery view (#663).
    finish(run, execution).await;
    let (_, body) = delivery(run).await;
    assert_eq!(body["status"], "missing", "{body}");
    assert_eq!(reads(), 1);
    assert_eq!(body["observed"]["branch"], "orbit/issue", "{body}");

    // GitHub is unreadable: record it, schedule a read, write nothing.
    issue += 1;
    let (run, execution, dispatched) = start(team, issue).await;
    let (push, create) = (Uuid::now_v7(), Uuid::now_v7());
    for body in [
        intent("repo.push", dispatched, push),
        confirm("repo.push", push, None),
        intent("pulls.create", dispatched, create),
        confirm("pulls.create", create, Some(7)),
    ] {
        assert_eq!(
            receipt(execution, &token, body).await,
            StatusCode::NO_CONTENT
        );
    }
    for unreadable in [
        (503, Value::Null),
        (403, json!({"message":"Resource not accessible"})),
        (
            200,
            json!({"data":{"repository":null},"errors":[{"type":"NOT_FOUND"}]}),
        ),
    ] {
        *remote.lock().unwrap() = unreadable;
        if store.get_team_run(org, run).await.unwrap().status == "running" {
            finish(run, execution).await;
        } else {
            sqlx::query(
                "UPDATE github_delivery_verifications SET next_check_at=now() WHERE team_run_id=$1",
            )
            .bind(run)
            .execute(&raw_pool().await)
            .await
            .unwrap();
            orbit_api::github_delivery::retry_unreadable_in(&app.state, Some(app.org_id))
                .await
                .unwrap();
        }
        let (_, body) = delivery(run).await;
        assert_eq!(body["status"], "unreadable", "{body}");
        assert!(body["nextCheckAt"].is_string(), "{body}");
        assert_eq!(reads(), 1);
    }
    // Not due yet: the retry loop leaves it alone.
    orbit_api::github_delivery::retry_unreadable_in(&app.state, Some(app.org_id))
        .await
        .unwrap();
    assert_eq!(reads(), 0);
    let (_, body) = delivery(run).await;
    assert_eq!(body["unreadableAttempts"], 3, "{body}");
    // While a read is still scheduled the item stays open: not done, not failed and
    // not retried (#658).
    let item = store
        .get_team_queue_item_by_run(run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((item.status.as_str(), item.attempts), ("running", 0));

    // Replay after a restart: a new router over the same database holds the stored
    // result, and an operator's check is one read that writes nothing.
    let restarted = build_router(app.state.clone());
    let (status, stored) = send(
        &restarted,
        get(&format!("/api/v1/team-runs/{run}/delivery")),
    )
    .await;
    assert_eq!(
        (status, &stored["status"]),
        (StatusCode::OK, &json!("unreadable"))
    );
    *remote.lock().unwrap() = listed(vec![edited(7, issue, &|_| {})]);
    // Everything but a read that reached GitHub since `from`.
    let written = |from: usize| -> Vec<String> {
        hits.lock().unwrap()[from..]
            .iter()
            .filter(|(method, path, _)| method != "GET" && path != "/graphql")
            .map(|(method, path, _)| format!("{method} {path}"))
            .collect()
    };
    let from = hits.lock().unwrap().len();
    let (status, body) = send(
        &restarted,
        post(
            &format!("/api/v1/team-runs/{run}/delivery/verify"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "verified", "{body}");
    assert_eq!(body["observed"]["pull"], 7);
    assert!(
        body["nextCheckAt"].is_null() && body["unreadableAttempts"] == 0,
        "{body}"
    );
    assert_eq!(written(from), Vec::<String>::new());
    assert_eq!(reads(), 1);
    assert_eq!(
        store
            .get_team_queue_item_by_run(run)
            .await
            .unwrap()
            .unwrap()
            .attempts,
        0
    );

    // #670: the attempt was started by a person, and each verification keeps the
    // pull request's state when it differs from the last one kept. Reading the same
    // state again keeps nothing; a closed pull request does not verify and its state
    // is kept all the same.
    assert_eq!(
        store.get_team_run(org, run).await.unwrap().input["startedBy"],
        "person"
    );
    let item = store
        .get_team_queue_item_by_run(run)
        .await
        .unwrap()
        .unwrap();
    for (state, verified) in [
        ("MERGED", "verified"),
        ("MERGED", "verified"),
        ("CLOSED", "stale"),
        ("OPEN", "verified"),
    ] {
        *remote.lock().unwrap() = listed(vec![edited(7, issue, &|p| p["state"] = json!(state))]);
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/team-runs/{run}/delivery/verify"),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{state}: {body}");
        assert_eq!(body["status"], verified, "{state}: {body}");
        assert_eq!(written(0), Vec::<String>::new(), "{state}");
        assert_eq!(reads(), 1, "{state}");
    }
    let kept: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM task_remote_states WHERE team_run_id = $1 ORDER BY id",
    )
    .bind(run)
    .fetch_all(&raw_pool().await)
    .await
    .unwrap();
    assert_eq!(kept, ["open", "merged", "closed", "open"]);
    let (status, body) = send(&app.router, get("/api/v1/task-measures")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let task = body["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["key"] == format!("item:{}", item.id))
        .unwrap_or_else(|| panic!("{body}"))
        .clone();
    // Merged, closed and opened again: one reopening, and open is the last word.
    assert_eq!(task["disposition"], "unresolved", "{task}");
    assert_eq!(
        (&task["merged"], &task["reopened"], &task["rework"]),
        (&json!(false), &json!(1), &json!(1))
    );
    assert_eq!(task["interventions"], 0, "{task}");

    // Writes recorded only as events by an older worker cannot be verified.
    issue += 1;
    let (run, execution, _) = start(team, issue).await;
    let data = json!({"writeId":Uuid::now_v7(),"capability":"pulls.create",
        "pullUrl":"https://github.com/acme/app/pull/7"});
    for message in [
        orbit_contracts::GITHUB_WRITE_START,
        orbit_contracts::GITHUB_WRITE_OK,
    ] {
        store
            .append_execution_event(
                org,
                execution,
                "tool_call",
                orbit_domain::LogLevel::Info,
                message,
                &data,
            )
            .await
            .unwrap();
    }
    finish(run, execution).await;
    let (_, body) = delivery(run).await;
    assert_eq!(body["status"], "unsupported", "{body}");
    assert_eq!(reads(), 0);

    // A read-only goal declares no pull request, so nothing is verified or read.
    let answers = make_team(
        &app,
        vec![app.agent_id],
        source(json!({"kind":"read_only"})),
    )
    .await;
    let (run, execution, _) = start(answers, 1).await;
    finish(run, execution).await;
    assert_eq!(delivery(run).await.0, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run}/delivery/verify"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(reads(), 0);
}

/// #658: one evaluator decides the delivery result from control-plane records, at
/// finalization and on replay. Every row of the ADR 0019 decision table goes through
/// HTTP and PostgreSQL here; labels, comments, history, queue and retry counts follow
/// the stored result, and nothing short of every proof is reported as done.
#[tokio::test]
async fn delivery_result_decides_labels_comments_history_and_retries() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const MOVED: &str = "89abcdef0123456789abcdef0123456789abcdef";
    const TREE: &str = "2222222222222222222222222222222222222222";
    const CHECK: &str = "node-test-v1";
    // The account the connection's token writes as.
    const WRITER: u64 = 4100;

    let remote: Arc<std::sync::Mutex<Value>> = Arc::default();
    let hits: Arc<std::sync::Mutex<Vec<(String, String, Value)>>> = Arc::default();
    let down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Labels and comments of each issue, as GitHub would hold them.
    type Issues = std::collections::HashMap<String, (Vec<String>, Vec<Value>)>;
    let issues: Arc<std::sync::Mutex<Issues>> = Arc::default();
    // Faults the stand-in injects (#662): "labels-down" answers 500 to label writes
    // without applying them, "forbidden" answers 403 to label writes, and
    // "comment-lost" stores one comment and then fails its answer.
    let faults: Arc<std::sync::Mutex<Vec<&'static str>>> = Arc::default();
    let injected = faults.clone();
    let (answers, recorded, broken, held) =
        (remote.clone(), hits.clone(), down.clone(), issues.clone());
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let (answers, recorded, broken, held) =
            (answers.clone(), recorded.clone(), broken.clone(), held.clone());
        let injected = injected.clone();
        async move {
            let method = request.method().to_string();
            let path = request.uri().path().to_string();
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            // The account the token writes as (#701). Not a request about an issue.
            if path == "/user" {
                return (StatusCode::OK, axum::Json(json!({"id": WRITER})));
            }
            recorded
                .lock()
                .unwrap()
                .push((method.clone(), path.clone(), body.clone()));
            if path == "/graphql" {
                return (StatusCode::OK, axum::Json(answers.lock().unwrap().clone()));
            }
            if broken.load(std::sync::atomic::Ordering::SeqCst) {
                return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
            }
            let parts: Vec<&str> = path.split('/').collect();
            let key = parts[..parts.len().min(6)].join("/");
            let mut held = held.lock().unwrap();
            let (labels, comments) = held
                .entry(key)
                .or_insert_with(|| (vec!["agent-in-progress".into()], vec![]));
            let fault = |name: &str| injected.lock().unwrap().contains(&name);
            if method != "GET" && parts.get(6) == Some(&"labels") {
                if fault("labels-down") {
                    return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
                }
                if fault("forbidden") {
                    return (StatusCode::FORBIDDEN, axum::Json(Value::Null));
                }
            }
            if method == "POST" && parts.get(6) == Some(&"comments") && fault("comment-lost") {
                injected.lock().unwrap().retain(|name| *name != "comment-lost");
                comments.push(json!({"id": comments.len() + 1, "body": body["body"], "user": {"id": WRITER}}));
                return (StatusCode::BAD_GATEWAY, axum::Json(Value::Null));
            }
            let answer = match (method.as_str(), parts.get(6).copied()) {
                ("GET", Some("comments")) => json!(comments),
                ("POST", Some("comments")) => {
                    let comment = json!({"id": comments.len() + 1, "body": body["body"], "user": {"id": WRITER}});
                    comments.push(comment.clone());
                    comment
                }
                ("POST", Some("labels")) => {
                    for label in body["labels"].as_array().unwrap() {
                        let label = label.as_str().unwrap().to_owned();
                        if !labels.contains(&label) {
                            labels.push(label);
                        }
                    }
                    json!([])
                }
                ("DELETE", Some("labels")) => {
                    labels.retain(|label| Some(label.as_str()) != parts.get(7).copied());
                    json!([])
                }
                // No whole-set update: runs without a completion policy change labels
                // by name too (#700), so a `PATCH` of the issue is an unexpected request.
                ("GET", None) => json!({"number": 1, "labels": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()}),
                other => panic!("unexpected request {other:?} {path}"),
            };
            (StatusCode::OK, axum::Json(answer))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let github = store
        .get_connector_by_slug(org, "github")
        .await
        .unwrap()
        .unwrap();
    let reference = orbit_security::new_secret_ref("connection");
    store
        .put_secret(
            Some(org),
            &reference,
            &orbit_security::SecretValue::new("dummy-token"),
            "test",
        )
        .await
        .unwrap();
    let connection = store
        .create_connection(
            org,
            github.id,
            &format!("result-{}", Uuid::now_v7()),
            &json!({ "baseUrl": format!("http://{addr}") }),
            &[],
            Some(&reference),
            None,
        )
        .await
        .unwrap()
        .id;
    let source = |goal: Value| {
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection,
            "repository": "acme/app", "pollSeconds": 3600,
            "completionPolicy": {"version":"v1","goal":goal}
        } })
    };
    let change_team = make_team(
        &app,
        vec![app.agent_id],
        source(json!({"kind":"tested_pull_request","baseBranch":"main",
            "headPrefix":"orbit/","requiredChecks":[CHECK]})),
    )
    .await;
    let split_team = make_team(
        &app,
        vec![
            app.agent_id,
            create_demo_agent(store, org, app.state.dev_identity.as_ref().unwrap().user_id).await,
        ],
        source(json!({"kind":"tested_pull_request","baseBranch":"main",
            "headPrefix":"orbit/","requiredChecks":[CHECK]})),
    )
    .await;
    let read_team = make_team(
        &app,
        vec![app.agent_id],
        source(json!({"kind":"read_only"})),
    )
    .await;
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "result-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let user = owner_user(&app).await;
    let pool = raw_pool().await;
    // What the outcome reconciler does, for one run only: other tests share the
    // database and their runs must not be touched from here.
    let replay = |run: Uuid| {
        let app = &app;
        async move {
            let run = app.store.get_team_run(org, run).await.unwrap();
            orbit_api::team_runs::replay_outcome(&app.state, &run).await
        }
    };

    struct Case {
        name: &'static str,
        read_only: bool,
        exit: &'static str,
        /// "" none, "ok" confirmed, "lost" intent without a confirmation, "retried" a
        /// failed push followed by a confirmed one.
        push: &'static str,
        /// "" none, "ok" confirmed, "lost" intent without a confirmation.
        pull: &'static str,
        /// Attempts the queue item allows.
        max: i32,
        /// (commit, result) of the final check receipt.
        check: Option<(&'static str, &'static str)>,
        /// #696: a team of two steps. The first reports the checks and ends; the
        /// second pushes and opens the pull request.
        split: bool,
        /// What GitHub lists: "ok", "other issue", "moved", "foreign", "none".
        remote: &'static str,
        /// "", "push", "pulls", "bash", "deliver" (the combined call, #672), and
        /// "<one> then <other> approved" for an approval that followed the refusal.
        refused: &'static str,
        delivery: &'static str,
        item: (&'static str, i32),
        label: &'static str,
        next: &'static str,
    }
    let base = Case {
        name: "completed",
        read_only: false,
        exit: "succeeded",
        push: "ok",
        pull: "ok",
        max: 3,
        check: Some((SHA, "passed")),
        split: false,
        remote: "ok",
        refused: "",
        delivery: "completed",
        item: ("succeeded", 0),
        label: "agent-done",
        next: "none",
    };
    let failed = |name, delivery, next| Case {
        name,
        delivery,
        item: ("failed", 0),
        label: "agent-failed",
        next,
        ..Case { ..base_like() }
    };
    fn base_like() -> Case {
        Case {
            name: "",
            read_only: false,
            exit: "succeeded",
            push: "ok",
            pull: "ok",
            max: 3,
            check: Some(("0123456789abcdef0123456789abcdef01234567", "passed")),
            split: false,
            remote: "ok",
            refused: "",
            delivery: "",
            item: ("", 0),
            label: "",
            next: "",
        }
    }
    let cases = vec![
        base,
        // #696: the receipt belongs to the run and its commit, not to the step that
        // pushed. A check step followed by a push step delivers; a commit that
        // changed between the two does not.
        Case {
            name: "checks in one step, push in the next",
            split: true,
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            split: true,
            check: Some((MOVED, "passed")),
            ..failed(
                "checked in one step, another commit pushed in the next",
                "partial",
                "inspect_remote",
            )
        },
        Case {
            check: None,
            ..failed("missing check", "partial", "inspect_remote")
        },
        Case {
            check: Some((SHA, "failed")),
            ..failed("failed check", "validation_failed", "review_checks")
        },
        Case {
            check: Some((MOVED, "passed")),
            ..failed("check on another commit", "partial", "inspect_remote")
        },
        Case {
            check: Some((SHA, "skipped")),
            ..failed("skipped check", "partial", "inspect_remote")
        },
        Case {
            remote: "other issue",
            ..failed("missing issue link", "partial", "inspect_remote")
        },
        Case {
            remote: "moved",
            ..failed("mismatched sha", "partial", "inspect_remote")
        },
        Case {
            remote: "foreign",
            ..failed("unrelated pull request", "partial", "inspect_remote")
        },
        Case {
            remote: "none",
            pull: "",
            ..failed("only a branch pushed", "partial", "inspect_remote")
        },
        Case {
            push: "",
            pull: "",
            check: None,
            remote: "none",
            item: ("pending", 1),
            label: "",
            next: "none",
            ..failed("nothing written", "incomplete", "")
        },
        Case {
            exit: "failed",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            item: ("pending", 1),
            label: "",
            next: "none",
            ..failed("run failed before writing", "incomplete", "")
        },
        Case {
            exit: "failed",
            ..failed("run failed after delivering", "partial", "inspect_remote")
        },
        Case {
            refused: "push",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            ..failed("required rejection", "rejected", "review_rejection")
        },
        // #672: the combined call is a write of the task. Refusing it refuses the
        // delivery, unless a later approval let the change out after all.
        Case {
            refused: "deliver",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            ..failed("combined delivery rejected", "rejected", "review_rejection")
        },
        Case {
            name: "combined delivery rejected, then the push approved",
            refused: "deliver then push approved",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            name: "push rejected, then the combined delivery approved",
            refused: "push then deliver approved",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            refused: "bash",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            ..failed(
                "optional refusal, nothing delivered",
                "incomplete",
                "requeue",
            )
        },
        Case {
            name: "optional refusal, delivered",
            refused: "bash",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            name: "rejected, then a revised push approved",
            refused: "push then push approved",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            exit: "cancelled",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            item: ("cancelled", 0),
            ..failed("cancelled", "cancelled", "requeue")
        },
        Case {
            exit: "cancelled",
            push: "lost",
            pull: "",
            check: None,
            remote: "none",
            ..failed(
                "cancelled with an unconfirmed push",
                "uncertain",
                "reconcile_writes",
            )
        },
        Case {
            push: "lost",
            pull: "",
            check: None,
            remote: "none",
            ..failed("uncertain write", "uncertain", "reconcile_writes")
        },
        Case {
            name: "read-only answer",
            read_only: true,
            push: "",
            pull: "",
            check: None,
            remote: "none",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            name: "pull request created, answer lost",
            pull: "lost",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            name: "push answer lost, head verified on GitHub",
            push: "lost",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            name: "failed push, then a confirmed one",
            push: "retried",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            pull: "lost",
            remote: "none",
            ..failed(
                "pull request answer lost, nothing on GitHub",
                "uncertain",
                "reconcile_writes",
            )
        },
        // A current worker also writes events. They show a start without an
        // acknowledgement, which alone would read as uncertain. Receipts decide.
        Case {
            name: "pull request created, answer lost, worker events too",
            pull: "lost, with events",
            delivery: "completed",
            item: ("succeeded", 0),
            label: "agent-done",
            next: "none",
            ..base_like()
        },
        Case {
            pull: "elsewhere",
            ..failed(
                "delivered, plus a lost creation in another repository",
                "uncertain",
                "reconcile_writes",
            )
        },
        Case {
            exit: "cancelled",
            item: ("cancelled", 0),
            ..failed("cancelled after delivering", "cancelled", "inspect_remote")
        },
        Case {
            refused: "pulls",
            pull: "",
            remote: "none",
            ..failed(
                "pull request rejected after a push",
                "rejected",
                "inspect_remote",
            )
        },
        Case {
            exit: "lost",
            push: "",
            pull: "",
            check: None,
            remote: "none",
            ..failed("worker lost before writing", "incomplete", "requeue")
        },
        Case {
            max: 1,
            push: "",
            pull: "",
            check: None,
            remote: "none",
            ..failed("nothing written, attempts used up", "incomplete", "requeue")
        },
        Case {
            read_only: true,
            pull: "",
            check: None,
            remote: "none",
            ..failed("read-only task that pushed", "partial", "inspect_remote")
        },
    ];

    let listed = |issue: u64, kind: &str| {
        let mut pull = json!({"number":7,"fullDatabaseId":"2900000007",
            "state":"OPEN","createdAt":"2999-01-01T00:00:00Z","baseRefName":"main",
            "headRefName":"orbit/issue","headRefOid":SHA,
            "baseRepository":{"nameWithOwner":"acme/app"},"headRepository":{"nameWithOwner":"acme/app"},
            "closingIssuesReferences":{"totalCount":1,"nodes":[{"number":issue,"repository":{"nameWithOwner":"acme/app"}}]}});
        match kind {
            "other issue" => {
                pull["closingIssuesReferences"]["nodes"][0]["number"] = json!(issue + 1000)
            }
            "moved" => pull["headRefOid"] = json!(MOVED),
            "foreign" => pull["headRepository"]["nameWithOwner"] = json!("mallory/app"),
            _ => {}
        }
        if kind == "unreadable" {
            return json!({"data":{"repository":null},"errors":[{"type":"NOT_FOUND"}]});
        }
        let pulls = if kind == "none" { vec![] } else { vec![pull] };
        json!({"data":{"repository":{"nameWithOwner":"acme/app",
            "pullRequests":{"totalCount":pulls.len(),"nodes":pulls}}}})
    };
    // Label and comment writes for one issue since the last call: (labels written, comments).
    let writes = |issue: u64| {
        let taken = std::mem::take(&mut *hits.lock().unwrap());
        let prefix = format!("/repos/acme/app/issues/{issue}");
        let (mut labels, mut comments, mut reads) = (Vec::<String>::new(), Vec::<String>::new(), 0);
        for (method, path, body) in taken {
            if path == "/graphql" {
                assert!(body["query"].as_str().unwrap().starts_with("query("));
                reads += 1;
                continue;
            }
            assert!(path.starts_with(&prefix), "{method} {path}");
            if method == "GET" {
                continue;
            }
            if path.ends_with("/comments") {
                comments.push(body["body"].as_str().unwrap().to_owned());
            } else {
                // The labels the issue holds after the writes.
                labels = issues.lock().unwrap()[&prefix].0.clone();
            }
        }
        (labels, comments, reads)
    };
    let post_worker = |execution: Uuid, path: &str, body: Value| {
        let (app, token, path) = (&app, token.clone(), path.to_owned());
        async move {
            let (status, answer) = send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/{path}"),
                    &token,
                    Some(body),
                ),
            )
            .await;
            assert!(status.is_success(), "{path}: {status} {answer}");
        }
    };
    // Start one queue attempt, record what the case says happened, end the run.
    let attempt = |case: &Case, issue: u64, sync_down: bool| {
        let (app, pool, user) = (&app, &pool, &user);
        let (post_worker, listed) = (&post_worker, &listed);
        let (remote, down) = (remote.clone(), down.clone());
        let team = if case.read_only {
            read_team
        } else if case.split {
            split_team
        } else {
            change_team
        };
        let (exit, push, pull, check, kind, refused) = (
            case.exit,
            case.push,
            case.pull,
            case.check,
            case.remote,
            case.refused,
        );
        let split = case.split;
        let receipt = |commit: &str, result: &str, dispatched: chrono::DateTime<chrono::Utc>| {
            let now = chrono::Utc::now();
            let exit_code = match result {
                "passed" => json!(0),
                "failed" => json!(1),
                _ => Value::Null,
            };
            json!({"check":CHECK,"phase":"final","dispatchedAt":dispatched,
                "startedAt":now,"finishedAt":now,"commit":commit,"tree":TREE,"exitCode":exit_code,"result":result})
        };
        let max = case.max;
        // Boxed: this future is awaited many times, and each await would otherwise
        // add its full size to the test's own future.
        Box::pin(async move {
            let item = app
                .store
                .try_enqueue_team_item(
                    org,
                    team,
                    &format!("acme/app#{issue}"),
                    Some("acme/app"),
                    &json!({"task":"change"}),
                    max,
                )
                .await
                .unwrap()
                .unwrap();
            let (_, body) = send(
                &app.router,
                post(
                    &format!("/api/v1/agent-teams/{team}/queue/{}/run", item.id),
                    json!({}),
                ),
            )
            .await;
            let run: Uuid = body["run"]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("{body}"))
                .parse()
                .unwrap();
            let mut check = check;
            let (execution, dispatched) = loop {
                let execution = app
                    .store
                    .current_team_step(run)
                    .await
                    .unwrap()
                    .unwrap()
                    .execution_id
                    .unwrap();
                app.store
                    .claim_execution(execution, "result-worker")
                    .await
                    .unwrap()
                    .unwrap();
                app.store
                    .bind_execution_worker_token(execution, worker.id)
                    .await
                    .unwrap();
                post_worker(execution, "running", json!({})).await;
                let dispatched = app
                    .store
                    .get_execution(org, execution)
                    .await
                    .unwrap()
                    .started_at
                    .unwrap();
                let Some((commit, result)) = check.filter(|_| split) else {
                    break (execution, dispatched);
                };
                check = None;
                // The check step: it reports and ends. The next step does the rest.
                post_worker(execution, "checks", receipt(commit, result, dispatched)).await;
                app.store
                    .finish_execution(
                        execution,
                        orbit_domain::ExecutionStatus::Succeeded,
                        Some(&json!({"summary":"checks ran"})),
                        None,
                        None,
                        None,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                let current = app.store.get_team_run(org, run).await.unwrap();
                orbit_api::team_runs::advance(&app.state, current)
                    .await
                    .unwrap();
                assert_ne!(
                    app.store
                        .current_team_step(run)
                        .await
                        .unwrap()
                        .unwrap()
                        .execution_id,
                    Some(execution),
                    "the second step did not start"
                );
            };
            // "<refused> then <approved> approved": what a reviewer let through later.
            let (refused, approved_later) = match refused.split_once(" then ") {
                Some((first, "push approved")) => (first, Some("repo.push")),
                Some((first, "deliver approved")) => (first, Some("repo.deliver")),
                _ => (refused, None),
            };
            for capability in match refused {
                "" => vec![],
                "bash" => vec![("harness", "bash")],
                "pulls" => vec![("github", "pulls.create")],
                "deliver" => vec![("github", "repo.deliver")],
                _ => vec![("github", "repo.push")],
            } {
                let approval = app
                    .store
                    .create_approval(
                        org,
                        execution,
                        json!({"connector":capability.0,"capability":capability.1}),
                        None,
                    )
                    .await
                    .unwrap();
                app.store
                    .decide_approval(org, approval.id, "rejected", user.id, None)
                    .await
                    .unwrap();
                if let Some(later) = approved_later {
                    // A later request that a reviewer approved.
                    sqlx::query("INSERT INTO approvals (id, org_id, execution_id, requested_action, status, decided_by, decided_at, created_at)
                        SELECT $1, org_id, execution_id, jsonb_set(requested_action, '{capability}', to_jsonb($3::text)), 'approved', decided_by, now(), created_at + interval '1 second'
                        FROM approvals WHERE id=$2")
                        .bind(Uuid::now_v7())
                        .bind(approval.id)
                        .bind(later)
                        .execute(pool)
                        .await
                        .unwrap();
                }
            }
            let (push_id, create_id) = (Uuid::now_v7(), Uuid::now_v7());
            let intent = |capability: &str, write: Uuid| {
                let mut body = json!({"phase":"intent","version":1,"writeId":write,"capability":capability,
                    "dispatchedAt":dispatched,"connectionId":connection,"repository":"acme/app","branch":"orbit/issue"});
                if capability == "repo.push" {
                    body["sha"] = json!(SHA)
                } else {
                    body["base"] = json!("main")
                }
                body
            };
            if !push.is_empty() {
                post_worker(execution, "github-writes", intent("repo.push", push_id)).await;
            }
            if push.starts_with("retried") {
                // The first push failed outright: an intent and nothing else.
                post_worker(
                    execution,
                    "github-writes",
                    intent("repo.push", Uuid::now_v7()),
                )
                .await;
            }
            if push == "ok" || push.starts_with("retried") {
                post_worker(execution, "github-writes", json!({"phase":"confirmation","writeId":push_id,
                    "capability":"repo.push","repository":"acme/app","branch":"orbit/issue","sha":SHA})).await;
            }
            if !pull.is_empty() {
                post_worker(
                    execution,
                    "github-writes",
                    intent("pulls.create", create_id),
                )
                .await;
            }
            if pull == "lost, with events" {
                app.store
                    .append_execution_event(
                        org,
                        execution,
                        "tool_call",
                        orbit_domain::LogLevel::Info,
                        orbit_contracts::GITHUB_WRITE_START,
                        &json!({"writeId": create_id, "capability": "pulls.create"}),
                    )
                    .await
                    .unwrap();
            }
            if pull == "elsewhere" {
                // A creation in another repository whose answer was lost.
                let mut other = intent("pulls.create", Uuid::now_v7());
                other["repository"] = json!("acme/other");
                post_worker(execution, "github-writes", other).await;
            }
            if pull == "ok" || pull == "elsewhere" {
                post_worker(execution, "github-writes", json!({"phase":"confirmation","writeId":create_id,
                    "capability":"pulls.create","repository":"acme/app","branch":"orbit/issue","sha":SHA,
                    "pull":{"number":7,"id":2_900_000_007_u64,"base":"main","baseSha":"1".repeat(40)}})).await;
            }
            if let Some((commit, result)) = check {
                post_worker(execution, "checks", receipt(commit, result, dispatched)).await;
            }
            *remote.lock().unwrap() = listed(issue, kind);
            down.store(sync_down, std::sync::atomic::Ordering::SeqCst);
            if exit == "cancelled" {
                let (status, body) = send(
                    &app.router,
                    post(&format!("/api/v1/team-runs/{run}/cancel"), json!({})),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{body}");
            } else {
                let status = if exit == "succeeded" {
                    orbit_domain::ExecutionStatus::Succeeded
                } else {
                    orbit_domain::ExecutionStatus::Failed
                };
                // The platform ended the execution: its worker stopped answering.
                let lost =
                    json!({"code":"harness_unresponsive","message":"worker stopped answering"});
                // The agent's own claim of success is never evidence.
                app.store
                    .finish_execution(execution, status, Some(&json!({"summary":"done, see https://github.com/acme/app/pull/4242424"})), (exit == "lost").then_some(&lost), None, None)
                    .await
                    .unwrap()
                    .unwrap();
                let run = app.store.get_team_run(org, run).await.unwrap();
                let _ = orbit_api::team_runs::advance(&app.state, run).await;
                reconcile_own_outcomes(app).await.unwrap();
            }
            (run, item.id)
        })
    };
    let settle = |run: Uuid| {
        let pool = &pool;
        async move {
            sqlx::query(
                "UPDATE team_runs SET finished_at = now() - interval '10 minutes' WHERE id=$1",
            )
            .bind(run)
            .execute(pool)
            .await
            .unwrap();
            replay(run).await.unwrap();
        }
    };
    let queue_item = |team: Uuid, id: Uuid| {
        let app = &app;
        async move {
            let (status, body) = send(
                &app.router,
                get(&format!("/api/v1/agent-teams/{team}/queue?limit=200")),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let items = body
                .get("items")
                .unwrap_or(&body)
                .as_array()
                .unwrap_or_else(|| panic!("{body}"))
                .clone();
            items
                .into_iter()
                .find(|i| i["id"] == json!(id))
                .unwrap_or_else(|| panic!("item {id} not listed"))
        }
    };

    let mut issue = 200;
    let (mut done_labels, mut expected_done) = (0, 0);
    for case in &cases {
        issue += 1;
        let name = case.name;
        let team = if case.read_only {
            read_team
        } else if case.split {
            split_team
        } else {
            change_team
        };
        let (run, item_id) = attempt(case, issue, false).await;
        let (_, first) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
        if first["run"]["delivery"]["result"] == "pending" {
            // A fresh mismatch may be GitHub catching up: nothing is written yet.
            assert_eq!(case.remote, "other issue", "{name}: {first}");
            let (labels, comments, _) = writes(issue);
            assert!(labels.is_empty() && comments.is_empty(), "{name}");
            assert_eq!(
                queue_item(team, item_id).await["status"],
                "running",
                "{name}"
            );
            settle(run).await;
        }
        let (status, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        let delivery = &body["run"]["delivery"];
        assert_eq!(delivery["result"], case.delivery, "{name}: {delivery}");
        assert_eq!(delivery["nextAction"], case.next, "{name}: {delivery}");
        assert_eq!(
            delivery["retry"],
            case.item.0 == "pending",
            "{name}: {delivery}"
        );
        assert!(
            delivery["reason"].as_str().is_some_and(|r| !r.is_empty()),
            "{name}"
        );
        // How the run itself ended stays visible next to the delivery result.
        let ended = if case.exit == "lost" {
            "failed"
        } else {
            case.exit
        };
        assert_eq!(body["run"]["status"], ended, "{name}");
        assert_eq!(delivery["executionStatus"], ended, "{name}");
        assert!(
            !delivery.to_string().contains("4242424"),
            "{name}: {delivery}"
        );
        if case.delivery == "completed" {
            assert!(
                delivery["requirements"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|r| r["state"] == "satisfied"),
                "{name}: {delivery}"
            );
        } else {
            assert!(
                delivery["requirements"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["state"] != "satisfied"),
                "{name}: {delivery}"
            );
        }
        let item = queue_item(team, item_id).await;
        assert_eq!(
            (
                item["status"].as_str().unwrap(),
                item["attempts"].as_i64().unwrap() as i32
            ),
            case.item,
            "{name}: {item}"
        );
        assert_eq!(item["delivery"], case.delivery, "{name}: {item}");
        assert_eq!(item["nextAction"], case.next, "{name}: {item}");
        let (labels, comments, _) = writes(issue);
        let done = labels.iter().any(|l| l == "agent-done");
        done_labels += usize::from(done);
        expected_done += usize::from(case.delivery == "completed");
        assert_eq!(done, case.label == "agent-done", "{name}: {labels:?}");
        assert_eq!(
            labels.iter().any(|l| l == "agent-failed"),
            case.label == "agent-failed",
            "{name}: {labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l == "agent-in-progress"),
            "{name}: {labels:?}"
        );
        if case.delivery == "completed" {
            assert_eq!(comments.len(), 1, "{name}: {comments:?}");
            assert!(!comments[0].contains("4242424"), "{name}: {comments:?}");
            assert_eq!(
                comments[0].contains("#7"),
                !case.read_only,
                "{name}: {comments:?}"
            );
        } else {
            assert!(comments.is_empty(), "{name}: {comments:?}");
        }
        // Replaying the outcome changes nothing: no second label, comment or attempt.
        replay(run).await.unwrap();
        let (labels, comments, reads) = writes(issue);
        assert!(
            labels.is_empty() && comments.is_empty() && reads == 0,
            "{name}"
        );
        assert_eq!(
            queue_item(team, item_id).await["attempts"],
            item["attempts"],
            "{name}"
        );
    }
    assert_eq!(done_labels, expected_done);
    assert_eq!(expected_done, 11);

    // History lists the same result as the run and the queue.
    let (_, history) = send(
        &app.router,
        get(&format!("/api/v1/team-runs?teamId={change_team}&limit=100")),
    )
    .await;
    let listed_runs = history
        .get("items")
        .unwrap_or(&history)
        .as_array()
        .unwrap()
        .clone();
    let count = |result: &str| {
        listed_runs
            .iter()
            .filter(|r| r["delivery"]["result"] == result)
            .count()
    };
    assert_eq!(count("completed"), 9, "{history}");
    assert_eq!(count("uncertain"), 4);
    assert_eq!(count("rejected"), 3);

    // GitHub cannot be read: the result stays pending and the item open, with no
    // label, comment or retry, until a read answers or the scheduled reads run out.
    for (name, exhausted, delivery, status, label) in [
        (
            "unreadable, then verified",
            false,
            "completed",
            "succeeded",
            "agent-done",
        ),
        (
            "unreadable, reads used up",
            true,
            "partial",
            "failed",
            "agent-failed",
        ),
    ] {
        issue += 1;
        let case = Case {
            name,
            remote: "unreadable",
            ..base_like()
        };
        let (run, item_id) = attempt(&case, issue, false).await;
        for _ in 0..2 {
            let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
            assert_eq!(
                body["run"]["delivery"]["result"], "pending",
                "{name}: {body}"
            );
            assert_eq!(body["run"]["delivery"]["nextAction"], "wait", "{name}");
            let item = queue_item(change_team, item_id).await;
            assert_eq!(
                (item["status"].as_str(), item["attempts"].as_i64()),
                (Some("running"), Some(0)),
                "{name}"
            );
            // Replaying while the read is still scheduled changes nothing.
            replay(run).await.unwrap();
        }
        let (labels, comments, reads) = writes(issue);
        assert!(labels.is_empty() && comments.is_empty(), "{name}");
        assert_eq!(reads, 1, "{name}");
        if exhausted {
            // The bounded retries ran out without an answer.
            sqlx::query(
                "UPDATE github_delivery_verifications SET next_check_at=NULL WHERE team_run_id=$1",
            )
            .bind(run)
            .execute(&pool)
            .await
            .unwrap();
        } else {
            *remote.lock().unwrap() = listed(issue, "ok");
            let (status, verified) = send(
                &app.router,
                post(
                    &format!("/api/v1/team-runs/{run}/delivery/verify"),
                    json!({}),
                ),
            )
            .await;
            assert_eq!(
                (status, &verified["status"]),
                (StatusCode::OK, &json!("verified")),
                "{verified}"
            );
        }
        replay(run).await.unwrap();
        let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
        assert_eq!(
            body["run"]["delivery"]["result"], delivery,
            "{name}: {body}"
        );
        let item = queue_item(change_team, item_id).await;
        assert_eq!(
            (item["status"].as_str(), item["attempts"].as_i64()),
            (Some(status), Some(0)),
            "{name}"
        );
        let (labels, comments, _) = writes(issue);
        assert!(labels.iter().any(|l| l == label), "{name}: {labels:?}");
        assert_eq!(comments.len(), usize::from(!exhausted), "{name}");
    }

    // A lost answer while GitHub cannot be read is not frozen as uncertain: the
    // scheduled read may settle it.
    issue += 1;
    let case = Case {
        name: "lost answer, unreadable",
        pull: "lost",
        remote: "unreadable",
        ..base_like()
    };
    let (run, item_id) = attempt(&case, issue, false).await;
    let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(body["run"]["delivery"]["result"], "pending", "{body}");
    assert_eq!(queue_item(change_team, item_id).await["status"], "running");
    let (labels, comments, _) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty());
    *remote.lock().unwrap() = listed(issue, "ok");
    let (status, verified) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run}/delivery/verify"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        (status, &verified["status"]),
        (StatusCode::OK, &json!("verified")),
        "{verified}"
    );
    replay(run).await.unwrap();
    let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(body["run"]["delivery"]["result"], "completed", "{body}");
    assert_eq!(
        body["run"]["delivery"]["evidence"]["writes"]["settledByGithub"], 1,
        "{body}"
    );
    assert!(writes(issue).0.iter().any(|l| l == "agent-done"));

    // A completed item cannot acquire a second delivery through the run endpoint.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("new work item"));
    // An incomplete attempt with no external writes can still be rerun and
    // needs its own evidence. The new attempt touches no source label.
    issue += 1;
    let (incomplete, _) = attempt(
        &Case {
            push: "",
            pull: "",
            remote: "none",
            ..base_like()
        },
        issue,
        false,
    )
    .await;
    let _ = writes(issue);
    let (status, rerun) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{incomplete}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{rerun}");
    let again: Uuid = rerun["run"]["id"].as_str().unwrap().parse().unwrap();
    let execution = store
        .current_team_step(again)
        .await
        .unwrap()
        .unwrap()
        .execution_id
        .unwrap();
    store
        .claim_execution(execution, "result-worker")
        .await
        .unwrap()
        .unwrap();
    store.mark_execution_running(execution, None).await.unwrap();
    store
        .finish_execution(
            execution,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({"summary":"ok"})),
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let finished = store.get_team_run(org, again).await.unwrap();
    orbit_api::team_runs::advance(&app.state, finished)
        .await
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{again}"))).await;
    assert_eq!(body["run"]["delivery"]["result"], "incomplete", "{body}");
    assert_eq!(body["run"]["delivery"]["retry"], false);
    assert_eq!(body["run"]["status"], "succeeded");
    let (labels, comments, _) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty());

    // A team without a completion policy keeps the earlier behaviour and claims no result.
    issue += 1;
    let legacy_team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection,
            "repository": "acme/app", "pollSeconds": 3600
        } }),
    )
    .await;
    let item = store
        .try_enqueue_team_item(
            org,
            legacy_team,
            &format!("acme/app#{issue}"),
            Some("acme/app"),
            &json!({"task":"change"}),
            3,
        )
        .await
        .unwrap()
        .unwrap();
    let (_, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{legacy_team}/queue/{}/run", item.id),
            json!({}),
        ),
    )
    .await;
    let run: Uuid = body["run"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{body}"))
        .parse()
        .unwrap();
    let execution = store
        .current_team_step(run)
        .await
        .unwrap()
        .unwrap()
        .execution_id
        .unwrap();
    store
        .claim_execution(execution, "result-worker")
        .await
        .unwrap()
        .unwrap();
    store.mark_execution_running(execution, None).await.unwrap();
    store
        .finish_execution(
            execution,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({"summary":"ok"})),
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let finished = store.get_team_run(org, run).await.unwrap();
    orbit_api::team_runs::advance(&app.state, finished)
        .await
        .unwrap();
    reconcile_own_outcomes(&app).await.unwrap();
    let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert!(body["run"].get("delivery").is_none(), "{body}");
    let item = queue_item(legacy_team, item.id).await;
    assert_eq!(item["status"], "succeeded");
    assert!(
        item.get("delivery").is_none() && item.get("nextAction").is_none(),
        "{item}"
    );
    assert!(writes(issue).0.iter().any(|l| l == "agent-done"));

    // The issue link shows up a moment after the pull request: read again, then done.
    issue += 1;
    let late = Case {
        name: "late link",
        remote: "other issue",
        delivery: "completed",
        item: ("succeeded", 0),
        label: "agent-done",
        next: "none",
        ..base_like()
    };
    let (run, item_id) = attempt(&late, issue, false).await;
    assert_eq!(queue_item(change_team, item_id).await["status"], "running");
    let (labels, comments, reads) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty() && reads == 1);
    *remote.lock().unwrap() = listed(issue, "ok");
    // Not yet due for another read.
    replay(run).await.unwrap();
    assert_eq!(writes(issue).2, 0);
    sqlx::query("UPDATE github_delivery_verifications SET checked_at = now() - interval '20 seconds' WHERE team_run_id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    replay(run).await.unwrap();
    let (labels, comments, reads) = writes(issue);
    assert_eq!((reads, comments.len()), (1, 1));
    assert!(labels.iter().any(|l| l == "agent-done"));
    let item = queue_item(change_team, item_id).await;
    assert_eq!(
        (item["status"].as_str(), item["delivery"].as_str()),
        (Some("succeeded"), Some("completed"))
    );

    // A restart between team completion and issue synchronization (#662): the issue
    // could not be read, so the item closes on the stored decision and the comment and
    // labels stay outstanding on their own. Two reconcilers then write them once,
    // without reading the pull request again, whatever GitHub says by then.
    issue += 1;
    let restart = Case {
        name: "restart",
        delivery: "completed",
        item: ("succeeded", 0),
        label: "agent-done",
        next: "none",
        ..base_like()
    };
    let (run, item_id) = attempt(&restart, issue, true).await;
    let (labels, comments, reads) = writes(issue);
    assert!(
        labels.is_empty() && comments.is_empty(),
        "{labels:?} {comments:?}"
    );
    assert_eq!(reads, 1);
    let item = queue_item(change_team, item_id).await;
    assert_eq!(
        (item["status"].as_str(), item["syncState"].as_str()),
        (Some("succeeded"), Some("pending")),
        "{item}"
    );
    let stored = store.get_team_run(org, run).await.unwrap();
    assert_eq!(stored.delivery.as_ref().unwrap()["result"], "completed");
    let (_, sync) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{run}/issue-sync")),
    )
    .await;
    let sync = sync.as_array().unwrap().clone();
    assert_eq!(sync.len(), 2, "{sync:?}");
    for operation in &sync {
        assert_eq!(operation["state"], "pending", "{operation}");
        assert_eq!(operation["attempts"], 1);
        assert!(operation["nextAttemptAt"].is_string());
        let reason = operation["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("GitHub answered 500 to the "),
            "{reason}"
        );
    }
    *remote.lock().unwrap() = listed(issue, "none");
    down.store(false, std::sync::atomic::Ordering::SeqCst);
    let restarted = build_router(app.state.clone());
    // Not due yet: neither a replay of the outcome nor the schedule writes anything.
    replay(run).await.unwrap();
    orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
        .await
        .unwrap();
    let (labels, comments, reads) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty() && reads == 0);
    sqlx::query("UPDATE team_issue_sync SET next_attempt_at = now() WHERE team_run_id = $1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id)),
        orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
    );
    first.unwrap();
    second.unwrap();
    // The schedule pass is global. One started by another test may hold this row for
    // a moment after both of ours returned, so wait for the row to settle.
    for _ in 0..100 {
        if queue_item(change_team, item_id).await["syncState"] == "synchronized" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let (labels, comments, reads) = writes(issue);
    assert_eq!((reads, comments.len()), (0, 1), "{comments:?}");
    assert_eq!(labels, vec!["agent-done".to_string()]);
    assert_eq!(
        queue_item(change_team, item_id).await["syncState"],
        "synchronized"
    );
    let (_, body) = send(&restarted, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(
        body["run"]["delivery"]["decidedAt"],
        stored.delivery.as_ref().unwrap()["decidedAt"]
    );
    assert_eq!(
        queue_item(change_team, item_id).await["status"],
        "succeeded"
    );

    // An operator's later check may find the pull request gone. The stored result,
    // the labels and the queue item do not move.
    let (status, verified) = send(
        &restarted,
        post(
            &format!("/api/v1/team-runs/{run}/delivery/verify"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        (status, &verified["status"]),
        (StatusCode::OK, &json!("missing")),
        "{verified}"
    );
    replay(run).await.unwrap();
    let (labels, comments, _) = writes(issue);
    assert!(labels.is_empty() && comments.is_empty());
    let (_, body) = send(&restarted, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_eq!(body["run"]["delivery"]["result"], "completed");

    // ---- Issue synchronization on its own (#662) ----
    let completed = || Case {
        name: "sync",
        delivery: "completed",
        item: ("succeeded", 0),
        label: "agent-done",
        next: "none",
        ..base_like()
    };
    let sync_of = |run: Uuid| {
        let app = &app;
        async move {
            let (status, body) = send(
                &app.router,
                get(&format!("/api/v1/team-runs/{run}/issue-sync")),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let state = |name: &str| {
                body.as_array()
                    .unwrap()
                    .iter()
                    .find(|op| op["operation"] == name)
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            (state("comment"), state("labels"))
        }
    };
    let retry = |run: Uuid| {
        let app = &app;
        async move {
            send(
                &app.router,
                post(
                    &format!("/api/v1/team-runs/{run}/issue-sync/retry"),
                    json!({}),
                ),
            )
            .await
        }
    };
    let held_now = |issue: u64| {
        let held = issues.lock().unwrap();
        let (labels, comments) = &held[&format!("/repos/acme/app/issues/{issue}")];
        let mut labels = labels.clone();
        labels.sort();
        (labels, comments.len())
    };
    let work = |run: Uuid| {
        let store = store.clone();
        async move {
            (
                store.team_run_execution_statuses(run).await.unwrap().len(),
                store.github_write_receipts(run).await.unwrap().len(),
            )
        }
    };
    let due = |run: Uuid| {
        let pool = &pool;
        async move {
            sqlx::query("UPDATE team_issue_sync SET next_attempt_at = now() WHERE team_run_id = $1 AND state = 'pending'")
                .bind(run)
                .execute(pool)
                .await
                .unwrap();
        }
    };

    // 1. The comment is posted and the label write then fails. The item is closed, the
    // comment is done, the labels are outstanding, and a retry writes only the labels.
    issue += 1;
    hits.lock().unwrap().clear();
    faults.lock().unwrap().push("labels-down");
    let (run, item_id) = attempt(&completed(), issue, false).await;
    let before = work(run).await;
    let (comment, labels) = sync_of(run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("synchronized"), &json!("pending"))
    );
    assert_eq!(comment["remoteId"], 1);
    assert_eq!(labels["reason"], "GitHub answered 500 to the label update.");
    assert_eq!(held_now(issue), (vec!["agent-in-progress".to_string()], 1));
    let item = queue_item(change_team, item_id).await;
    assert_eq!(
        (
            item["status"].as_str(),
            item["delivery"].as_str(),
            item["syncState"].as_str()
        ),
        (Some("succeeded"), Some("completed"), Some("pending"))
    );
    // A person edits the labels meanwhile: adds one of their own and removes the claim.
    issues
        .lock()
        .unwrap()
        .get_mut(&format!("/repos/acme/app/issues/{issue}"))
        .unwrap()
        .0 = vec!["bug".into()];
    faults.lock().unwrap().clear();
    writes(issue);
    let (status, body) = retry(run).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.as_array()
            .unwrap()
            .iter()
            .all(|op| op["state"] == "synchronized"),
        "{body}"
    );
    assert_eq!(
        held_now(issue),
        (vec!["agent-done".to_string(), "bug".to_string()], 1)
    );
    // Only the missing label was sent: no comment, no removal, nothing of the person's.
    let sent: Vec<_> = std::mem::take(&mut *hits.lock().unwrap())
        .into_iter()
        .filter(|(method, _, _)| method != "GET")
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].2, json!({"labels": ["agent-done"]}));
    assert_eq!(
        work(run).await,
        before,
        "a sync retry starts no work and writes no receipt"
    );
    // Nothing is outstanding now.
    assert_eq!(retry(run).await.0, StatusCode::CONFLICT);

    // 2. The answer to the comment is lost. The next attempt finds the comment by its
    // marker and does not post it again.
    issue += 1;
    hits.lock().unwrap().clear();
    faults.lock().unwrap().push("comment-lost");
    let (run, _) = attempt(&completed(), issue, false).await;
    let (comment, labels) = sync_of(run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("pending"), &json!("synchronized"))
    );
    assert_eq!(comment["reason"], "GitHub answered 502 to the comment.");
    assert_eq!(held_now(issue).1, 1);
    due(run).await;
    let (first, second) = tokio::join!(
        orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id)),
        orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
    );
    first.unwrap();
    second.unwrap();
    let (comment, _) = sync_of(run).await;
    assert_eq!(
        (&comment["state"], &comment["remoteId"]),
        (&json!("synchronized"), &json!(1))
    );
    assert_eq!(held_now(issue), (vec!["agent-done".to_string()], 1));

    // 3. The issue already carries the done label and has no comment. The label is no
    // longer taken as proof that the comment exists.
    issue += 1;
    hits.lock().unwrap().clear();
    issues.lock().unwrap().insert(
        format!("/repos/acme/app/issues/{issue}"),
        (vec!["agent-done".into(), "bug".into()], vec![]),
    );
    let (run, _) = attempt(&completed(), issue, false).await;
    let (comment, labels) = sync_of(run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("synchronized"), &json!("synchronized"))
    );
    assert_eq!(
        held_now(issue),
        (vec!["agent-done".to_string(), "bug".to_string()], 1)
    );

    // One write in all: the comment. No label request was sent.
    let sent: Vec<_> = std::mem::take(&mut *hits.lock().unwrap())
        .into_iter()
        .filter(|(method, path, _)| method != "GET" && path != "/graphql")
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.ends_with("/comments"));

    // 4. A crash between recording a write and its answer. The claim lapses, the next
    // attempt reads first and posts once.
    issue += 1;
    hits.lock().unwrap().clear();
    faults.lock().unwrap().push("labels-down");
    let (run, _) = attempt(&completed(), issue, false).await;
    faults.lock().unwrap().clear();
    due(run).await;
    let claimed = store
        .claim_issue_sync(run, "labels", false)
        .await
        .unwrap()
        .unwrap();
    assert!(store
        .mark_issue_sync_write(&claimed, orbit_store::issue_sync::SentAs::NoAuthor, None)
        .await
        .unwrap());
    // Held by the crashed attempt: nobody else takes it, not even an operator.
    orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
        .await
        .unwrap();
    assert_eq!(retry(run).await.0, StatusCode::CONFLICT);
    assert_eq!(held_now(issue).0, vec!["agent-in-progress".to_string()]);
    sqlx::query("UPDATE team_issue_sync SET claimed_until = now() - interval '1 second' WHERE team_run_id = $1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
        .await
        .unwrap();
    assert_eq!(held_now(issue), (vec!["agent-done".to_string()], 1));
    // The crashed attempt's late report changes nothing.
    store
        .finish_issue_sync(
            &claimed,
            orbit_store::issue_sync::SyncAttempt::Stop { reason: "late" },
        )
        .await
        .unwrap();
    assert_eq!(sync_of(run).await.1["state"], "synchronized");

    // 5. The retry window runs out. A write that was sent and never answered needs
    // review; a write GitHub refused has failed. Both stop repeating and stay visible.
    for (fault, state, reason) in [
        (
            "labels-down",
            "needs_review",
            "GitHub answered 500 to the label update.",
        ),
        (
            "forbidden",
            "failed",
            "GitHub answered 403 to the label update.",
        ),
    ] {
        issue += 1;
        hits.lock().unwrap().clear();
        faults.lock().unwrap().push(fault);
        let (run, item_id) = attempt(&completed(), issue, false).await;
        let before = work(run).await;
        for _ in 0..orbit_contracts::issue_sync::SYNC_BACKOFF_MINUTES.len() {
            assert_eq!(sync_of(run).await.1["state"], "pending");
            due(run).await;
            orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
                .await
                .unwrap();
        }
        let (comment, labels) = sync_of(run).await;
        assert_eq!(comment["state"], "synchronized");
        assert_eq!(
            (&labels["state"], &labels["reason"], &labels["attempts"]),
            (&json!(state), &json!(reason), &json!(5)),
            "{labels}"
        );
        assert!(labels["nextAttemptAt"].is_null() && labels["lastAttemptAt"].is_string());
        // No further automatic attempt, and nothing about the task itself moved.
        writes(issue);
        due(run).await;
        orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
            .await
            .unwrap();
        assert!(hits.lock().unwrap().is_empty());
        let item = queue_item(change_team, item_id).await;
        assert_eq!(
            (
                item["status"].as_str(),
                item["delivery"].as_str(),
                item["syncState"].as_str()
            ),
            (Some("succeeded"), Some("completed"), Some(state))
        );
        assert_eq!(held_now(issue), (vec!["agent-in-progress".to_string()], 1));
        // The operator repairs access and retries only the synchronization.
        faults.lock().unwrap().clear();
        let (status, body) = retry(run).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(held_now(issue), (vec!["agent-done".to_string()], 1));
        assert_eq!(sync_of(run).await.1["state"], "synchronized");
        assert_eq!(work(run).await, before);
        assert_eq!(
            queue_item(change_team, item_id).await["syncState"],
            "synchronized"
        );
    }
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE action = 'team_run.issue_sync_retried' AND org_id = $1",
    )
    .bind(org)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audited, 3);

    // ---- Recovery after a GitHub write (#663) ----
    let recovery = |item: Uuid| {
        let app = &app;
        async move {
            let (status, body) = send(
                &app.router,
                get(&format!(
                    "/api/v1/agent-teams/{change_team}/queue/{item}/recovery"
                )),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    let resolve = |item: Uuid, kind: &'static str, reason: &'static str| {
        let app = &app;
        async move {
            send(
                &app.router,
                post(
                    &format!("/api/v1/agent-teams/{change_team}/queue/{item}/recovery/resolve"),
                    json!({"kind": kind, "reason": reason}),
                ),
            )
            .await
        }
    };
    let allowed = |view: &Value, action: &str| {
        view["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["action"] == action)
            .unwrap_or_else(|| panic!("{action} not listed: {view}"))["allowed"]
            .as_bool()
            .unwrap()
    };
    // Every route that could start work again, and whether any of them did.
    let refused_everywhere = |item: Uuid, run: Uuid| {
        let (app, pool) = (&app, &pool);
        Box::pin(async move {
            // This team's runs only: other tests start runs in the same database.
            let runs_before: i64 =
                sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id=$1")
                    .bind(change_team)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            for path in [
                format!("/api/v1/agent-teams/{change_team}/queue/{item}/run"),
                format!("/api/v1/agent-teams/{change_team}/queue/{item}/retry"),
                format!("/api/v1/agent-teams/{change_team}/queue/{item}/requeue"),
                format!("/api/v1/team-runs/{run}/rerun"),
            ] {
                let (status, body) = send(&app.router, post(&path, json!({}))).await;
                assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
                let message = body["error"]["message"].as_str().unwrap();
                assert!(message.contains("GitHub"), "{path}: {message}");
            }
            // The dispatcher's claim and the store statements carry the same condition.
            assert!(app
                .store
                .claim_team_queue_item(org, item)
                .await
                .unwrap()
                .is_none());
            let _ = orbit_api::dispatcher::dispatch_tick_in(&app.state, Some(app.org_id)).await;
            let runs_after: i64 =
                sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id=$1")
                    .bind(change_team)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            assert_eq!(runs_before, runs_after, "a held item started a run");
        })
    };

    // 1. The pull request was created and its response was lost.
    issue += 1;
    let lost = Case {
        exit: "lost",
        pull: "lost",
        ..completed()
    };
    let (run, item_id) = attempt(&lost, issue, false).await;
    settle(run).await;
    hits.lock().unwrap().clear();
    let held = queue_item(change_team, item_id).await;
    assert_eq!(
        (&held["status"], &held["recoveryHold"], &held["heldRunId"]),
        (&json!("failed"), &json!("write_unconfirmed"), &json!(run)),
        "{held}"
    );
    refused_everywhere(item_id, run).await;
    let view = recovery(item_id).await;
    assert_eq!(view["hold"], "write_unconfirmed");
    assert_eq!(view["expectedSha"], SHA);
    assert_eq!(view["branch"], "orbit/issue");
    assert_eq!(view["pulls"].as_array().unwrap().len(), 1, "{view}");
    assert_eq!(view["pulls"][0]["number"], 7);
    assert_eq!(view["lastConfirmed"]["capability"], "repo.push");
    assert_eq!(view["unconfirmed"][0]["capability"], "pulls.create");
    // The stand-in is not github.com: no link is invented for another host.
    assert_eq!(view["links"], json!([]));
    assert!(allowed(&view, "reconcile") && allowed(&view, "resolve_absence"));
    assert!(!allowed(&view, "run") && !allowed(&view, "retry") && !allowed(&view, "requeue"));
    // A reason is required, and absence is refused while the pull request exists.
    assert_eq!(
        resolve(item_id, "reconciled", "  ").await.0,
        StatusCode::BAD_REQUEST
    );
    let (status, body) = resolve(item_id, "absence", "nothing there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("1 open or merged pull request(s)"));
    // GitHub cannot be read. This is also what a credential without access to the
    // repository gets (the repository is reported as not found): nothing is
    // resolved, and a repository that cannot be seen is not an absent branch.
    *remote.lock().unwrap() = listed(issue, "unreadable");
    for kind in ["reconciled", "absence"] {
        let (status, body) = resolve(item_id, kind, "it is there").await;
        assert_eq!(status, StatusCode::CONFLICT, "{kind}: {body}");
    }
    assert_eq!(
        queue_item(change_team, item_id).await["recoveryHold"],
        "write_unconfirmed"
    );
    // The pull request moved to another commit: not what was authorized.
    *remote.lock().unwrap() = listed(issue, "moved");
    let (status, body) = resolve(item_id, "reconciled", "it is there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(queue_item(change_team, item_id).await["status"], "failed");
    // Two operators reconcile at once: one resolution, one answer of conflict.
    *remote.lock().unwrap() = listed(issue, "ok");
    hits.lock().unwrap().clear();
    let (first, second) = tokio::join!(
        resolve(item_id, "reconciled", "pull request 7 is the work"),
        resolve(item_id, "reconciled", "pull request 7 is the work"),
    );
    let mut statuses = [first.0, second.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::CONFLICT],
        "{} / {}",
        first.1,
        second.1
    );
    let done = queue_item(change_team, item_id).await;
    assert_eq!(
        (&done["status"], &done["recoveryHold"], &done["resolution"]),
        (&json!("succeeded"), &Value::Null, &json!("reconciled")),
        "{done}"
    );
    let (labels, comments, _) = writes(issue);
    assert!(labels.contains(&"agent-done".to_string()), "{labels:?}");
    assert!(!labels.contains(&"agent-failed".to_string()), "{labels:?}");
    assert_eq!(comments.len(), 1, "{comments:?}");
    assert!(comments[0].contains("#7"), "{comments:?}");
    // The attempt keeps its own result; the resolution is recorded beside it.
    let view = recovery(item_id).await;
    assert_eq!(view["delivery"], "partial", "{view}");
    assert_eq!(view["resolution"]["kind"], "reconciled");
    assert_eq!(view["resolution"]["reason"], "pull request 7 is the work");
    assert_eq!(view["resolution"]["outcome"]["pull"], 7);
    assert_eq!(view["resolution"]["outcome"]["runEnded"], "failed");
    assert_eq!(view["attempts"][0]["resolution"], "reconciled");
    assert_eq!(
        resolve(item_id, "reconciled", "again").await.0,
        StatusCode::CONFLICT
    );
    // The outcome reconciler looks at the run again: the resolution stands.
    replay(run).await.unwrap();
    orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
        .await
        .unwrap();
    let done = queue_item(change_team, item_id).await;
    assert_eq!(
        (&done["status"], &done["recoveryHold"]),
        (&json!("succeeded"), &Value::Null),
        "{done}"
    );
    let (labels, comments, _) = writes(issue);
    assert!(
        labels.is_empty() && comments.is_empty(),
        "{labels:?} {comments:?}"
    );
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE action = 'team_queue.recovery_resolved'
         AND metadata->>'itemId' = $1",
    )
    .bind(item_id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audited, 1);

    // The same loss without a passing required check: the pull request is there and
    // matches, but it is not accepted as the delivery.
    issue += 1;
    let untested = Case {
        exit: "lost",
        pull: "lost",
        check: None,
        ..completed()
    };
    let (run, item_id) = attempt(&untested, issue, false).await;
    settle(run).await;
    assert_eq!(
        queue_item(change_team, item_id).await["recoveryHold"],
        "write_unconfirmed"
    );
    let (status, body) = resolve(item_id, "reconciled", "it is there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("check:"),
        "{body}"
    );
    assert_eq!(queue_item(change_team, item_id).await["status"], "failed");

    // 2. The push never arrived: nothing exists, which GitHub must confirm.
    issue += 1;
    let dropped = Case {
        exit: "lost",
        push: "lost",
        pull: "",
        check: None,
        remote: "none",
        ..completed()
    };
    let (run, item_id) = attempt(&dropped, issue, false).await;
    settle(run).await;
    let held = queue_item(change_team, item_id).await;
    assert_eq!(held["recoveryHold"], "write_unconfirmed", "{held}");
    refused_everywhere(item_id, run).await;
    // The branch exists after all: absence is refused and names it.
    let mut with_branch = listed(issue, "none");
    with_branch["data"]["repository"]["branch"] = json!({"target":{"oid":SHA}});
    *remote.lock().unwrap() = with_branch;
    let (status, body) = resolve(item_id, "absence", "the push never arrived").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("orbit/issue exists"));
    // Nothing to reconcile with either.
    *remote.lock().unwrap() = listed(issue, "none");
    let (status, body) = resolve(item_id, "reconciled", "it is fine").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    // A pull request someone closed without merging, its branch deleted: nothing is
    // live, and the closed one is recorded with the resolution. One that is open from a
    // fork whose branch has the same name is somebody else's.
    let mut closed = listed(issue, "ok");
    let foreign = listed(issue, "foreign");
    let pulls = &mut closed["data"]["repository"]["pullRequests"];
    pulls["nodes"][0]["state"] = json!("CLOSED");
    pulls["nodes"]
        .as_array_mut()
        .unwrap()
        .push(foreign["data"]["repository"]["pullRequests"]["nodes"][0].clone());
    pulls["totalCount"] = json!(2);
    *remote.lock().unwrap() = closed;
    let (status, body) = resolve(item_id, "absence", "the push never arrived").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["resolution"]["outcome"]["branches"],
        json!([{"branch":"orbit/issue","closedPullRequests":[7]}])
    );
    assert_eq!(body["item"]["recoveryHold"], Value::Null);
    assert_eq!(body["item"]["status"], "failed");
    assert_eq!(body["resolution"]["kind"], "absence");
    assert!(allowed(&body, "retry"), "{body}");
    // Resolving started nothing. The operator starts the new attempt, which gets its
    // own approvals: the old run's are not copied.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{change_team}/queue/{item_id}/retry"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{change_team}/queue/{item_id}/run"),
            json!({}),
        ),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let second: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    assert_ne!(second, run);
    let view = recovery(item_id).await;
    let attempts = view["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{view}");
    assert_eq!(attempts[0]["resolution"], "absence");
    assert_eq!(attempts[1]["runId"], json!(second));
    // The first attempt's evidence is still there.
    assert_eq!(app.store.github_write_receipts(run).await.unwrap().len(), 1);
    // Its absence allowed one new start, which the retry was. Running the old run
    // again would be a second one.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{second}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // An item that never ran under a GitHub completion policy (a GitLab or generic
    // one looks the same here) is offered no GitHub action, and none is accepted.
    let plain = app
        .store
        .try_enqueue_team_item(app.org_id, change_team, "plain work", None, &json!({}), 3)
        .await
        .unwrap()
        .unwrap();
    let view = recovery(plain.id).await;
    assert_eq!(view.get("provider"), None, "{view}");
    let offered: Vec<&str> = view["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["action"].as_str().unwrap())
        .collect();
    assert_eq!(offered, ["sync", "run", "retry", "requeue"]);
    for kind in ["reconciled", "absence"] {
        let (status, body) = resolve(plain.id, kind, "not a GitHub item").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("only for items that ran under a completion policy"),
            "{body}"
        );
    }
    let (status, body) = send(
        &app.router,
        post(
            &format!(
                "/api/v1/agent-teams/{change_team}/queue/{}/recovery/refresh",
                plain.id
            ),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // 3. A completed delivery holds nothing, and a member without the team cannot
    // resolve.
    issue += 1;
    let (_, item_id) = attempt(&completed(), issue, false).await;
    let fine = queue_item(change_team, item_id).await;
    assert_eq!(fine["recoveryHold"], Value::Null, "{fine}");
    assert_eq!(
        resolve(item_id, "absence", "nothing").await.0,
        StatusCode::CONFLICT
    );

    // 4. A rerun of an incomplete run without writes is not the item's attempt. When it writes and
    // fails, it cannot be rerun until its own absence is recorded, and then once.
    let (first, _) = attempt(
        &Case {
            push: "",
            pull: "",
            remote: "none",
            ..base_like()
        },
        issue + 5000,
        false,
    )
    .await;
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{first}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rerun: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let execution = app
        .store
        .current_team_step(rerun)
        .await
        .unwrap()
        .unwrap()
        .execution_id
        .unwrap();
    app.store
        .claim_execution(execution, "result-worker")
        .await
        .unwrap()
        .unwrap();
    app.store
        .bind_execution_worker_token(execution, worker.id)
        .await
        .unwrap();
    post_worker(execution, "running", json!({})).await;
    let dispatched = app
        .store
        .get_execution(org, execution)
        .await
        .unwrap()
        .started_at
        .unwrap();
    post_worker(
        execution,
        "github-writes",
        json!({"phase":"intent","version":1,
        "writeId":Uuid::now_v7(),"capability":"repo.push","dispatchedAt":dispatched,
        "connectionId":connection,"repository":"acme/app","branch":"orbit/issue","sha":SHA}),
    )
    .await;
    app.store
        .finish_execution(
            execution,
            orbit_domain::ExecutionStatus::Failed,
            None,
            Some(&json!({"code":"harness_unresponsive","message":"worker stopped answering"})),
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let stored = app.store.get_team_run(org, rerun).await.unwrap();
    let _ = orbit_api::team_runs::advance(&app.state, stored).await;
    settle(rerun).await;
    *remote.lock().unwrap() = listed(issue, "none");
    let again = || {
        send(
            &app.router,
            post(&format!("/api/v1/team-runs/{rerun}/rerun"), json!({})),
        )
    };
    let (status, body) = again().await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let resolve_run = |kind: &'static str| {
        send(
            &app.router,
            post(
                &format!("/api/v1/team-runs/{rerun}/recovery/resolve"),
                json!({"kind": kind, "reason": "the push never arrived"}),
            ),
        )
    };
    assert_eq!(resolve_run("reconciled").await.0, StatusCode::BAD_REQUEST);
    let (status, body) = resolve_run("absence").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(resolve_run("absence").await.0, StatusCode::CONFLICT);
    let (status, body) = again().await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let third: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    // One absence allows one rerun.
    let (status, body) = again().await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{third}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // A read-only task that pushed anyway: no pull request is declared, so there is
    // nothing to accept, and absence is decided on the branch alone.
    issue += 1;
    let wrote = Case {
        read_only: true,
        pull: "",
        check: None,
        remote: "none",
        ..completed()
    };
    let (_, item_id) = attempt(&wrote, issue, false).await;
    let held = queue_item(read_team, item_id).await;
    assert_eq!(held["status"], "failed", "{held}");
    assert_eq!(held["recoveryHold"], "write_attempted", "{held}");
    let resolve_read = |kind: &'static str| {
        send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{read_team}/queue/{item_id}/recovery/resolve"),
                json!({"kind": kind, "reason": "checked the branch"}),
            ),
        )
    };
    let (status, body) = resolve_read("reconciled").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let mut with_branch = listed(issue, "none");
    with_branch["data"]["repository"]["branch"] = json!({"target":{"oid":SHA}});
    *remote.lock().unwrap() = with_branch;
    let (status, body) = resolve_read("absence").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    *remote.lock().unwrap() = listed(issue, "none");
    let (status, body) = resolve_read("absence").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["item"]["recoveryHold"], Value::Null, "{body}");
    assert_eq!(body["resolution"]["kind"], "absence");

    // 5. The result is not decided yet (an unconfirmed write keeps it open for two
    // minutes) and the operator cancelled: the item is held from the write on.
    issue += 1;
    let cancelled = Case {
        exit: "cancelled",
        push: "lost",
        pull: "",
        check: None,
        remote: "none",
        ..completed()
    };
    let (run, item_id) = attempt(&cancelled, issue, false).await;
    let held = queue_item(change_team, item_id).await;
    assert_eq!(
        (&held["status"], &held["recoveryHold"], &held["heldRunId"]),
        (&json!("failed"), &json!("write_unconfirmed"), &json!(run)),
        "{held}"
    );
    refused_everywhere(item_id, run).await;
    // The same before any result exists: the run ended a moment ago, GitHub does not
    // list the issue link yet so the result stays open, and the operator cancels the
    // item and tries again.
    issue += 1;
    let unseen = Case {
        pull: "lost",
        remote: "other issue",
        ..completed()
    };
    let (run, item_id) = attempt(&unseen, issue, false).await;
    let open = queue_item(change_team, item_id).await;
    assert_eq!(open["status"], "running", "{open}");
    assert_eq!(open["recoveryHold"], "write_unconfirmed", "{open}");
    assert_eq!(open["delivery"], Value::Null, "{open}");
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{change_team}/queue/{item_id}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        queue_item(change_team, item_id).await["status"],
        "cancelled"
    );
    refused_everywhere(item_id, run).await;
    // Held for the connection case below.
    issue += 1;
    let (orphan_run, orphan_item) = attempt(&dropped, issue, false).await;
    settle(orphan_run).await;

    // 6. The connection is removed. Nothing can be written, and that is recorded
    // instead of the item closing without a trace.
    issue += 1;
    hits.lock().unwrap().clear();
    faults.lock().unwrap().push("labels-down");
    let (run, item_id) = attempt(&completed(), issue, false).await;
    faults.lock().unwrap().clear();
    sqlx::query("DELETE FROM connections WHERE id = $1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    due(run).await;
    orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
        .await
        .unwrap();
    let (_, labels) = sync_of(run).await;
    assert_eq!(
        (&labels["state"], &labels["reason"]),
        (
            &json!("needs_review"),
            &json!("The work source connection was removed.")
        ),
        "{labels}"
    );
    assert_eq!(
        queue_item(change_team, item_id).await["syncState"],
        "needs_review"
    );
    // A held item whose connection is gone: GitHub cannot be read, so nothing is
    // resolved and nothing starts. The view says why.
    let view = recovery(orphan_item).await;
    assert_eq!(view["hold"], "write_unconfirmed");
    for action in [
        "refresh",
        "reconcile",
        "resolve_absence",
        "retry",
        "requeue",
        "run",
    ] {
        assert!(!allowed(&view, action), "{action}: {view}");
    }
    let reason = view["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["action"] == "resolve_absence")
        .unwrap()["detail"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(reason.contains("connection was removed"), "{reason}");
    for kind in ["absence", "reconciled"] {
        let (status, body) = resolve(orphan_item, kind, "the connection is gone").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }
    refused_everywhere(orphan_item, orphan_run).await;
    // #702: what is left is to close the attempt. That records that GitHub was not
    // read, claims nothing about it, writes nothing and starts nothing; before, the
    // item could only be released in the database.
    assert!(allowed(&view, "close"), "{view}");
    assert_eq!(
        resolve(orphan_item, "closed", " ").await.0,
        StatusCode::BAD_REQUEST
    );
    let before = hits.lock().unwrap().len();
    let (first, second) = tokio::join!(
        resolve(orphan_item, "closed", "merged by hand as pull request 12"),
        resolve(orphan_item, "closed", "merged by hand as pull request 12")
    );
    let mut statuses = [first.0, second.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    assert_eq!(
        hits.lock().unwrap().len(),
        before,
        "closing asked GitHub nothing"
    );
    let view = recovery(orphan_item).await;
    assert_eq!(
        json!([
            view["item"]["status"],
            view["item"]["recoveryHold"],
            view["item"]["resolution"],
            view["resolution"]["kind"],
            view["resolution"]["reason"],
            view["resolution"]["outcome"]["verifiedByOrbit"],
            view["resolution"]["outcome"]["remote"]["read"]
        ]),
        json!([
            "failed",
            "operator_closed",
            "closed",
            "closed",
            "merged by hand as pull request 12",
            false,
            false
        ]),
        "{view}"
    );
    for action in [
        "refresh",
        "reconcile",
        "resolve_absence",
        "close",
        "retry",
        "requeue",
        "run",
    ] {
        assert!(!allowed(&view, action), "{action}: {view}");
    }
    refused_everywhere(orphan_item, orphan_run).await;
}

/// #698: the delivery of a GitLab run is compared with the instance by the numeric
/// project id, with requests that only read. The receipts name the project and the
/// attempt the run is bound to; the merge request counts only with both of its
/// projects, its branches, its head, its state and an issue relation GitLab will act
/// on; an answer that cannot be read is never an absence; a lost reply is settled from
/// the instance; and the result is still no verified completion.
#[tokio::test]
async fn gitlab_delivery_is_verified_by_project_id_and_never_written() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabIntentFixture::start().await;
    const PROJECT: &str = GitlabIntentFixture::PROJECT;
    const ID: u64 = GitlabIntentFixture::PROJECT_ID;
    const CHECK: &str = "node-test-v1";
    const BASE: &str = "1111111111111111111111111111111111111111";
    const SHA: &str = "2222222222222222222222222222222222222222";
    const OTHER: &str = "3333333333333333333333333333333333333333";
    const TREE: &str = "4444444444444444444444444444444444444444";
    let policy = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":[CHECK]}});
    let (team, connection) = gitlab.team(&app, Some(&policy)).await;
    // The connection's credential: every read of the instance carries it, and it is
    // never part of a stored result.
    const TOKEN: &str = "fixture-read-token";
    let secret = format!("secret://connection/{}", Uuid::now_v7());
    store
        .put_secret(
            Some(org),
            &secret,
            &orbit_security::SecretValue::new(TOKEN),
            "gitlab fixture",
        )
        .await
        .unwrap();
    let credential = |reference: Option<String>| {
        let pool = &pool;
        async move {
            sqlx::query("UPDATE connections SET credential_ref=$2 WHERE id=$1")
                .bind(connection)
                .bind(reference)
                .execute(pool)
                .await
                .unwrap();
        }
    };
    credential(Some(secret.clone())).await;
    gitlab.state.lock().unwrap().token = Some(TOKEN.into());
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "gitlab-delivery-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let stranger = worker_token(store, org, "gitlab-delivery-stranger").await;
    let post_as = |token: &str, execution: Uuid, path: &str, body: Value| {
        let (app, token, path) = (&app, token.to_owned(), path.to_owned());
        async move {
            send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/{path}"),
                    &token,
                    Some(body),
                ),
            )
            .await
        }
    };
    // Start the issue's run and its only step: the run, the execution, its dispatch
    // time and the digest of the attempt.
    let begin = |issue: u64| {
        let (app, token, post_as) = (&app, token.clone(), &post_as);
        let worker = worker.id;
        async move {
            let key = format!("{PROJECT}#{issue}");
            let (status, body, _) =
                run_queue_item(app, team, &key, json!({"task": "fix it"})).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
            let execution = app
                .store
                .current_team_step(run)
                .await
                .unwrap()
                .unwrap()
                .execution_id
                .unwrap();
            app.store
                .claim_execution(execution, "gitlab-delivery-worker")
                .await
                .unwrap()
                .unwrap();
            app.store
                .bind_execution_worker_token(execution, worker)
                .await
                .unwrap();
            assert!(post_as(&token, execution, "running", json!({}))
                .await
                .0
                .is_success());
            let (status, context) = send(
                &app.router,
                worker_request(
                    "GET",
                    &format!("/api/v1/worker/executions/{execution}/context"),
                    &token,
                    None,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{context}");
            (
                run,
                execution,
                context["execution"]["startedAt"].clone(),
                context["boundCheckPlan"]["attemptDigest"].clone(),
            )
        }
    };
    // The run ends, and its outcome is applied: one read of GitLab, one decision.
    let finish = |run: Uuid, execution: Uuid| {
        let app = &app;
        async move {
            app.store
                .finish_execution(
                    execution,
                    orbit_domain::ExecutionStatus::Succeeded,
                    Some(&json!({"summary": "merge request opened, pipeline passed",
                        "verified": true})),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            let run = app.store.get_team_run(org, run).await.unwrap();
            orbit_api::team_runs::advance(&app.state, run)
                .await
                .unwrap();
            reconcile_own_outcomes(app).await.unwrap();
        }
    };
    let now = chrono::Utc::now();
    let passed = |dispatched: &Value, digest: &Value, commit: &str| {
        json!({"version":2,"attemptDigest":digest,"report":{"check":CHECK,"phase":"final",
            "dispatchedAt":dispatched,"startedAt":now,"finishedAt":now,"commit":commit,
            "tree":TREE,"exitCode":0,"result":"passed"}})
    };
    let intent = |dispatched: &Value, digest: &Value, capability: &str, branch: &str, sha: &str| {
        let mut body = json!({"phase":"intent","version":2,"writeId":Uuid::now_v7(),
            "capability":capability,"dispatchedAt":dispatched,"connectionId":connection,
            "instance":{"kind":"gitlab","origin":gitlab.origin()},"repositoryId":ID,
            "repository":PROJECT,"attemptDigest":digest,"branch":branch,"sha":sha});
        if capability == "merge_requests.create" {
            body["base"] = json!("main");
        }
        body
    };
    let confirmed = |intent: &Value, request: Option<(u64, u64)>| {
        let mut body = json!({"phase":"confirmation","writeId":intent["writeId"],
            "capability":intent["capability"],"repositoryId":ID,"branch":intent["branch"],
            "sha":intent["sha"]});
        if let Some((number, id)) = request {
            body["changeRequest"] = json!({"number":number,"id":id,"base":"main","baseSha":BASE,
                "sourceRepositoryId":ID,"targetRepositoryId":ID});
        }
        body
    };
    // A merge request as GitLab lists it, and an issue as `closes_issues` lists it.
    let listed =
        |iid: u64, branch: &str, sha: &str, state: &str, created: chrono::DateTime<chrono::Utc>| {
            json!({"id":9000 + iid,"iid":iid,"project_id":ID,"source_project_id":ID,
            "target_project_id":ID,"source_branch":branch,"target_branch":"main","state":state,
            "sha":sha,"created_at":created,
            "web_url":format!("{}/{PROJECT}/-/merge_requests/{iid}", gitlab.origin())})
        };
    let closing = |issue: u64, project: u64| json!([{"id":70 + issue,"iid":issue,"project_id":project,"state":"opened"}]);
    let stored = |run: Uuid| {
        let app = &app;
        async move {
            send(
                &app.router,
                get(&format!("/api/v1/team-runs/{run}/delivery")),
            )
            .await
        }
    };
    let verify = |run: Uuid| {
        let app = &app;
        async move {
            let (status, body) = send(
                &app.router,
                post(
                    &format!("/api/v1/team-runs/{run}/delivery/verify"),
                    json!({}),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    let delivery_of = |run: Uuid| {
        let app = &app;
        async move {
            let (status, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
            assert_eq!(status, StatusCode::OK, "{shown}");
            shown["run"]["delivery"].clone()
        }
    };
    let requirement = |delivery: &Value, id: &str| {
        delivery["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .map(|r| r["state"].as_str().unwrap().to_owned())
            .unwrap_or_else(|| panic!("{id}: {delivery}"))
    };

    // ---- Run A: a push and a merge request, both confirmed ----
    const BRANCH: &str = "orbit/issue-7";
    let (run, execution, dispatched, digest) = begin(7).await;
    assert_eq!(
        post_as(
            &token,
            execution,
            "bound-checks",
            passed(&dispatched, &digest, SHA)
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    let push = intent(&dispatched, &digest, "repo.push", BRANCH, SHA);
    // Refused before anything is stored: another worker, another project under the
    // same path, another attempt, no attempt, another instance, another version, and
    // anything beyond the fixed fields.
    assert_eq!(
        post_as(&stranger, execution, "bound-writes", push.clone())
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    for (field, value) in [
        ("repositoryId", json!(4712)),
        ("attemptDigest", json!("0".repeat(64))),
        ("attemptDigest", Value::Null),
        (
            "instance",
            json!({"kind":"gitlab","origin":"https://gitlab.com"}),
        ),
        (
            "instance",
            json!({"kind":"github","origin":gitlab.origin()}),
        ),
        ("connectionId", json!(Uuid::now_v7())),
        ("version", json!(1)),
        ("sha", json!("2222222")),
        (
            "url",
            json!("https://gitlab.example/acme/platform/api/-/merge_requests/5"),
        ),
    ] {
        let mut bad = push.clone();
        bad[field] = value.clone();
        let (status, body) = post_as(&token, execution, "bound-writes", bad).await;
        assert!(status.is_client_error(), "{field}={value}: {status} {body}");
    }
    assert!(store.bound_write_receipts(run).await.unwrap().is_empty());
    let create = intent(&dispatched, &digest, "merge_requests.create", BRANCH, SHA);
    for body in [
        push.clone(),
        confirmed(&push, None),
        create.clone(),
        confirmed(&create, Some((5, 9005))),
    ] {
        let (status, answer) = post_as(&token, execution, "bound-writes", body.clone()).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}: {answer}");
    }
    // A merge request from a fork is not a confirmation of this write.
    let mut fork = confirmed(&create, Some((5, 9005)));
    fork["changeRequest"]["sourceRepositoryId"] = json!(9000);
    assert!(post_as(&token, execution, "bound-writes", fork)
        .await
        .0
        .is_client_error());
    // What the instance holds.
    let good = |state: &mut GitlabIntentState| {
        let known = Some((ID, PROJECT.to_string()));
        state.projects.insert(PROJECT.into(), known.clone());
        state.projects.insert(ID.to_string(), known);
        state.project_extra = None;
        state.page_size = 0;
        state.fail = None;
        state.branches = [
            ("main".to_string(), BASE.to_string()),
            (BRANCH.to_string(), SHA.to_string()),
        ]
        .into();
        state.merge_requests = vec![listed(5, BRANCH, SHA, "opened", chrono::Utc::now())];
        state.closes = [(5, closing(7, ID))].into();
    };
    good(&mut gitlab.state.lock().unwrap());
    // Nothing is compared while the run is still going.
    assert_eq!(stored(run).await.0, StatusCode::NOT_FOUND);
    let early = post(
        &format!("/api/v1/team-runs/{run}/delivery/verify"),
        json!({}),
    );
    assert_eq!(send(&app.router, early).await.0, StatusCode::CONFLICT);
    finish(run, execution).await;

    let (status, verification) = stored(run).await;
    assert_eq!(status, StatusCode::OK, "{verification}");
    let observed = &verification["observed"];
    assert_eq!(
        json!([
            verification["status"],
            verification["reason"],
            observed["codeHost"],
            observed["repositoryId"],
            observed["branch"],
            observed["pushedSha"],
            observed["pull"],
            observed["remote"]["branchSha"],
            observed["remote"]["project"]["id"],
            observed["remote"]["project"]["path"],
            observed["remote"]["project"]["defaultBranch"],
            observed["remote"]["project"]["autoCloseReferencedIssues"],
            observed["receipts"].as_array().unwrap().len(),
            observed["excludedReceipts"]
        ]),
        json!([
            "verified",
            "Matches the receipt, the pushed commit and the source issue.",
            "gitlab",
            ID,
            BRANCH,
            SHA,
            5,
            SHA,
            ID,
            PROJECT,
            "main",
            true,
            2,
            0
        ]),
        "{verification}"
    );
    // The same facts decide the result. It is still not a completion: the adapter
    // and the worker do not declare their guarantees yet, and nothing starts again.
    let delivery = delivery_of(run).await;
    assert_eq!(
        json!([
            delivery["result"],
            delivery["nextAction"],
            delivery["retry"]
        ]),
        json!(["unverified", "inspect_remote", false]),
        "{delivery}"
    );
    for id in [
        "approved_revision",
        &format!("check:{CHECK}"),
        "pull_request",
    ] {
        assert_eq!(requirement(&delivery, id), "satisfied", "{id}: {delivery}");
    }
    assert_eq!(requirement(&delivery, "guarantees"), "missing");
    let evidence = &delivery["evidence"];
    assert_eq!(
        json!([
            evidence["pushedSha"],
            evidence["approvedSha"],
            evidence["checkReceipts"]["deliveredRevision"],
            evidence["checks"],
            evidence["pull"]["number"],
            evidence["pull"]["id"],
            evidence["verification"]["status"],
            evidence["writes"]
        ]),
        json!([
            SHA,
            SHA,
            SHA,
            [{"id": CHECK, "commit": SHA, "result": "passed"}],
            5,
            9005,
            "verified",
            {"recorded": 2, "confirmed": 2, "unconfirmed": 0, "settledByCodeHost": 0,
             "approvedWithoutRecord": 0}
        ]),
        "{delivery}"
    );
    // No version 1 record was written for this run.
    assert!(store
        .get_delivery_verification(org, run)
        .await
        .unwrap()
        .is_none());
    assert!(store.github_write_receipts(run).await.unwrap().is_empty());

    // ---- What GitLab may answer, and what each answer means ----
    // From here on only verification talks to the instance. It must never write, and
    // it must address the project by its id only.
    let (writes_before, reads_before, untokened_before) = {
        let state = gitlab.state.lock().unwrap();
        (state.writes.len(), state.reads.len(), state.untokened.len())
    };
    type Change = Box<dyn Fn(&mut GitlabIntentState)>;
    let long_ago = chrono::Utc::now() - chrono::Duration::days(30);
    let request = |change: fn(&mut Value)| -> Change {
        Box::new(move |state: &mut GitlabIntentState| change(&mut state.merge_requests[0]))
    };
    let project = |extra: Value| -> Change {
        Box::new(move |state: &mut GitlabIntentState| state.project_extra = Some(extra.clone()))
    };
    let failing = |end: &'static str, status: u16| -> Change {
        Box::new(move |state: &mut GitlabIntentState| state.fail = Some((end.into(), status)))
    };
    let closes = |issues: Value| -> Change {
        Box::new(move |state: &mut GitlabIntentState| {
            state.closes.insert(5, issues.clone());
        })
    };
    let older = [
        listed(3, BRANCH, OTHER, "closed", long_ago),
        listed(2, BRANCH, OTHER, "merged", long_ago),
    ];
    let (two_older, three_older) = (older.to_vec(), {
        let mut all = older.to_vec();
        all.push(listed(1, BRANCH, OTHER, "closed", long_ago));
        all
    });
    let duplicate = listed(6, BRANCH, SHA, "opened", chrono::Utc::now());
    let cases: Vec<(&str, Change, &str, &str)> = vec![
        (
            "earlier requests of the branch in every state, over three pages",
            Box::new(move |state| {
                state.page_size = 1;
                state.merge_requests.extend(two_older.clone());
            }),
            "verified",
            "Matches the receipt",
        ),
        (
            "more pages than are read",
            Box::new(move |state| {
                state.page_size = 1;
                state.merge_requests.extend(three_older.clone());
            }),
            "ambiguous",
            "GitLab lists more merge requests",
        ),
        (
            "the branch of a fork",
            request(|mr| mr["source_project_id"] = json!(9000)),
            "missing",
            "GitLab no longer lists merge request !5",
        ),
        (
            "a fork that was deleted",
            request(|mr| mr["source_project_id"] = Value::Null),
            "missing",
            "GitLab no longer lists merge request !5",
        ),
        (
            "the same number in another project",
            request(|mr| {
                mr["target_project_id"] = json!(4712);
                mr["source_project_id"] = json!(4712);
            }),
            "missing",
            "GitLab no longer lists merge request !5",
        ),
        (
            "the same number with another global id",
            request(|mr| mr["id"] = json!(1234)),
            "missing",
            "GitLab no longer lists merge request !5",
        ),
        (
            "a second merge request of the branch",
            Box::new(move |state| state.merge_requests.push(duplicate.clone())),
            "ambiguous",
            "2 merge requests for orbit/issue-7",
        ),
        (
            "closed",
            request(|mr| mr["state"] = json!("closed")),
            "stale",
            "Closed without a merge.",
        ),
        (
            "merged, with the issue still listed",
            request(|mr| mr["state"] = json!("merged")),
            "verified",
            "Matches the receipt",
        ),
        (
            "merged, and the list is empty: GitLab does not define it",
            Box::new(|state| {
                state.merge_requests[0]["state"] = json!("merged");
                state.closes.insert(5, json!([]));
            }),
            "ambiguous",
            "only before it is merged",
        ),
        (
            "the head moved",
            request(|mr| mr["sha"] = json!(OTHER)),
            "stale",
            "Head is now 3333",
        ),
        (
            "retargeted",
            request(|mr| mr["target_branch"] = json!("release")),
            "stale",
            "Base changed to release",
        ),
        (
            "no issue would close",
            closes(json!([])),
            "mismatched",
            "GitLab does not list issue #7 as closed by this merge request.",
        ),
        (
            "the same issue number in another project",
            closes(closing(7, 4712)),
            "mismatched",
            "GitLab does not list issue #7",
        ),
        (
            "another issue of the project",
            closes(closing(8, ID)),
            "mismatched",
            "GitLab does not list issue #7",
        ),
        (
            "an issue of an external tracker",
            closes(json!([{"id": "PROJ-7", "title": "Fix it"}])),
            "ambiguous",
            "GitLab does not list issue #7",
        ),
        (
            "the project does not close issues",
            project(json!({"autoclose_referenced_issues": false})),
            "mismatched",
            "does not close referenced issues automatically",
        ),
        (
            "GitLab does not say whether the project closes issues",
            project(json!({"autoclose_referenced_issues": null})),
            "ambiguous",
            "did not say whether the project closes referenced issues",
        ),
        (
            "the target is not the default branch",
            project(json!({"default_branch": "develop"})),
            "mismatched",
            "only from merge requests into the default branch (develop); this one targets main",
        ),
        (
            "being merged",
            request(|mr| mr["state"] = json!("locked")),
            "unreadable",
            "has not finished updating merge request !5 (locked)",
        ),
        (
            "the head is not known yet",
            request(|mr| mr["sha"] = Value::Null),
            "unreadable",
            "has not finished updating merge request !5",
        ),
        (
            "an answer without the fields",
            request(|mr| {
                mr.as_object_mut().unwrap().remove("target_project_id");
            }),
            "unreadable",
            "incomplete answer for the merge requests",
        ),
        (
            "401",
            failing("/projects/4711", 401),
            "unreadable",
            "answered 401 for the project",
        ),
        (
            "403",
            failing("/projects/4711", 403),
            "unreadable",
            "answered 403 for the project",
        ),
        (
            "404",
            failing("/projects/4711", 404),
            "unreadable",
            "answered 404 for the project",
        ),
        (
            "500",
            failing("/projects/4711", 500),
            "unreadable",
            "answered 500 for the project",
        ),
        (
            "the list is refused",
            failing("/merge_requests", 403),
            "unreadable",
            "answered 403 for the merge requests",
        ),
        (
            "the branch cannot be read",
            failing("/branches/orbit%2Fissue-7", 502),
            "unreadable",
            "answered 502 for the branch",
        ),
        (
            "the closing issues cannot be read",
            failing("/closes_issues", 500),
            "unreadable",
            "answered 500 for the issues a merge request closes",
        ),
        (
            "the project is gone and its path now names another one",
            Box::new(|state| {
                state.projects.insert(ID.to_string(), None);
                state
                    .projects
                    .insert(PROJECT.into(), Some((4712, PROJECT.to_string())));
            }),
            "unreadable",
            "answered 404 for the project",
        ),
        (
            "the id answers with another project",
            Box::new(|state| {
                state
                    .projects
                    .insert(ID.to_string(), Some((4712, PROJECT.to_string())));
            }),
            "ambiguous",
            "now resolves to another project",
        ),
        (
            "the branch was deleted after the merge request was opened",
            Box::new(|state| {
                state.branches.remove(BRANCH);
            }),
            "verified",
            "Matches the receipt",
        ),
    ];
    for (name, change, status, reason) in &cases {
        {
            let mut state = gitlab.state.lock().unwrap();
            good(&mut state);
            change(&mut state);
        }
        let result = verify(run).await;
        assert_eq!(result["status"], *status, "{name}: {result}");
        assert!(!result.to_string().contains(TOKEN), "{name}");
        assert!(
            result["reason"].as_str().unwrap().contains(reason),
            "{name}: {}",
            result["reason"]
        );
        // Only an unreadable answer is read again on its own, and only a bounded
        // number of times in a row: after that it waits for a person.
        let budget = orbit_store::github_delivery::UNREADABLE_BACKOFF_MINUTES.len() as u64;
        let again =
            *status == "unreadable" && result["unreadableAttempts"].as_u64().unwrap() <= budget;
        assert_eq!(result["nextCheckAt"].is_string(), again, "{name}: {result}");
    }
    // #670: every read that named the merge request kept its state when it changed,
    // closed and merged included; reads that could not tell kept nothing. Nothing of
    // this wrote to GitLab.
    let kept: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM task_remote_states WHERE team_run_id = $1 ORDER BY id",
    )
    .bind(run)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(kept.first().map(String::as_str), Some("open"), "{kept:?}");
    assert!(kept.windows(2).all(|pair| pair[0] != pair[1]), "{kept:?}");
    for state in ["open", "closed", "merged"] {
        assert!(kept.iter().any(|kept| kept == state), "{state}: {kept:?}");
    }
    assert_eq!(gitlab.state.lock().unwrap().writes.len(), writes_before);
    let reopenings = kept
        .windows(2)
        .filter(|pair| pair[0] != "open" && pair[1] == "open")
        .count();
    let (_, measures) = send(&app.router, get("/api/v1/task-measures")).await;
    let task = measures["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| {
            task["change"]
                .as_str()
                .is_some_and(|change| change.ends_with(":9005"))
        })
        .unwrap_or_else(|| panic!("{measures}"))
        .clone();
    assert_eq!(task["reopened"], reopenings, "{task}");
    assert_eq!(task["codeHost"], "gitlab", "{task}");

    // The connection is pointed at another instance: a project id means nothing there.
    good(&mut gitlab.state.lock().unwrap());
    let config: Value = sqlx::query_scalar("SELECT config FROM connections WHERE id=$1")
        .bind(connection)
        .fetch_one(&pool)
        .await
        .unwrap();
    let repoint = |config: Value| {
        let pool = &pool;
        async move {
            sqlx::query("UPDATE connections SET config=$2 WHERE id=$1")
                .bind(connection)
                .bind(config)
                .execute(pool)
                .await
                .unwrap();
        }
    };
    repoint(json!({"baseUrl": "https://gitlab.other.example/api/v4"})).await;
    let moved = verify(run).await;
    assert_eq!(moved["status"], "unreadable", "{moved}");
    assert!(moved["reason"]
        .as_str()
        .unwrap()
        .contains("another GitLab instance"));
    repoint(config).await;
    // Without a credential nothing is asked: an instance that hides merge requests
    // from the public would answer with an empty list.
    credential(None).await;
    let asked = gitlab.state.lock().unwrap().reads.len();
    let anonymous = verify(run).await;
    assert_eq!(
        json!([anonymous["status"], anonymous["reason"]]),
        json!(["unreadable", "The connection has no usable credential."])
    );
    assert_eq!(gitlab.state.lock().unwrap().reads.len(), asked);
    credential(Some(secret.clone())).await;

    // An unreadable result is read again when it is due, and not before.
    gitlab.state.lock().unwrap().fail = Some(("/projects/4711".into(), 503));
    assert_eq!(verify(run).await["status"], "unreadable");
    gitlab.state.lock().unwrap().fail = None;
    let reads = gitlab.state.lock().unwrap().reads.len();
    orbit_api::gitlab_delivery::retry_unreadable_in(&app.state, Some(app.org_id))
        .await
        .unwrap();
    assert_eq!(
        gitlab.state.lock().unwrap().reads.len(),
        reads,
        "not due yet"
    );
    sqlx::query("UPDATE bound_delivery_verifications SET next_check_at=now() WHERE team_run_id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    // The version 1 loop does not pick up a version 2 result.
    orbit_api::github_delivery::retry_unreadable_in(&app.state, Some(app.org_id))
        .await
        .unwrap();
    assert_eq!(gitlab.state.lock().unwrap().reads.len(), reads);
    orbit_api::gitlab_delivery::retry_unreadable_in(&app.state, Some(app.org_id))
        .await
        .unwrap();
    let (_, again) = stored(run).await;
    assert_eq!(
        json!([
            again["status"],
            again["unreadableAttempts"],
            again["nextCheckAt"]
        ]),
        json!(["verified", 0, null]),
        "{again}"
    );
    // Every one of those reads addressed the project by id, and nothing was written.
    {
        let state = gitlab.state.lock().unwrap();
        assert_eq!(
            state.writes.len(),
            writes_before,
            "{:?}",
            &state.writes[writes_before..]
        );
        assert_eq!(
            state.untokened[untokened_before..],
            [] as [String; 0],
            "every read carries the connection's credential"
        );
        let by_id = format!("/api/v4/projects/{ID}");
        let reads = &state.reads[reads_before..];
        assert!(reads.len() > 100, "{}", reads.len());
        for read in reads {
            assert!(
                read == &by_id || read.starts_with(&format!("{by_id}/")),
                "read by something else than the id: {read}"
            );
        }
        // The list is read page by page with the next-page header, never by a total.
        assert!(reads
            .iter()
            .any(|read| read.ends_with("/merge_requests/5/closes_issues")));
    }

    // ---- Run B: the reply to the merge request creation was lost ----
    const LOST: &str = "orbit/issue-8";
    let (lost_run, lost_execution, dispatched, digest) = begin(8).await;
    assert_eq!(
        post_as(
            &token,
            lost_execution,
            "bound-checks",
            passed(&dispatched, &digest, SHA)
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    let push = intent(&dispatched, &digest, "repo.push", LOST, SHA);
    let create = intent(&dispatched, &digest, "merge_requests.create", LOST, SHA);
    for body in [push.clone(), confirmed(&push, None), create.clone()] {
        let (status, answer) = post_as(&token, lost_execution, "bound-writes", body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    }
    // Nobody knows what the instance holds, so the run writes nothing more: a second
    // merge request could duplicate the first.
    let retry = intent(&dispatched, &digest, "merge_requests.create", LOST, SHA);
    assert_eq!(
        post_as(&token, lost_execution, "bound-writes", retry)
            .await
            .0,
        StatusCode::CONFLICT
    );
    {
        let mut state = gitlab.state.lock().unwrap();
        state.branches.insert(LOST.into(), SHA.into());
        state
            .merge_requests
            .push(listed(8, LOST, SHA, "opened", chrono::Utc::now()));
        state.closes.insert(8, closing(8, ID));
    }
    finish(lost_run, lost_execution).await;
    let (_, found) = stored(lost_run).await;
    assert_eq!(
        json!([found["status"], found["reason"], found["observed"]["pull"]]),
        json!([
            "verified",
            "Matches the recorded intent. GitLab's response was never received.",
            8
        ]),
        "{found}"
    );
    let delivery = delivery_of(lost_run).await;
    assert_eq!(
        json!([
            delivery["result"],
            delivery["evidence"]["writes"],
            delivery["evidence"]["pull"]["number"]
        ]),
        json!(["unverified", {"recorded": 2, "confirmed": 1, "unconfirmed": 0,
            "settledByCodeHost": 1, "approvedWithoutRecord": 0}, 8]),
        "{delivery}"
    );
    assert_eq!(
        requirement(&delivery, "pull_request"),
        "satisfied",
        "{delivery}"
    );

    // ---- Run C: the reply to the push was lost and the instance shows nothing ----
    let (unknown_run, unknown_execution, dispatched, digest) = begin(9).await;
    let push = intent(&dispatched, &digest, "repo.push", "orbit/issue-9", SHA);
    assert_eq!(
        post_as(&token, unknown_execution, "bound-writes", push)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    finish(unknown_run, unknown_execution).await;
    let (_, nothing) = stored(unknown_run).await;
    assert_eq!(nothing["status"], "missing", "{nothing}");
    let delivery = delivery_of(unknown_run).await;
    assert_eq!(
        json!([
            delivery["result"],
            delivery["retry"],
            delivery["evidence"]["writes"]["unconfirmed"]
        ]),
        json!(["uncertain", false, 1]),
        "{delivery}"
    );

    // ---- Run D: a worker from before these receipts wrote after an approval ----
    let (old_run, old_execution, _, _) = begin(10).await;
    let approval = store
        .create_approval(
            org,
            old_execution,
            json!({"connector": "gitlab", "capability": "repo.push",
                "arguments": {"branch": "orbit/issue-10"}}),
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE approvals SET status='approved', decided_at=now() WHERE id=$1")
        .bind(approval.id)
        .execute(&pool)
        .await
        .unwrap();
    finish(old_run, old_execution).await;
    let (_, unknown) = stored(old_run).await;
    assert_eq!(
        json!([unknown["status"], unknown["reason"]]),
        json!([
            "unsupported",
            "The worker recorded writes without identities. Inspect the project manually."
        ]),
        "{unknown}"
    );
    let delivery = delivery_of(old_run).await;
    assert_eq!(
        json!([
            delivery["result"],
            delivery["retry"],
            delivery["evidence"]["writes"]["approvedWithoutRecord"]
        ]),
        json!(["uncertain", false, 1]),
        "{delivery}"
    );
    // ---- Run E: GitLab cannot be read when the run ends ----
    // The result waits. Nothing is concluded and the issue is left alone until the
    // instance answers.
    let delivered = |issue: u64| {
        let (begin, post_as, token) = (&begin, &post_as, token.clone());
        let (intent, confirmed, passed, listed, closing, gitlab) =
            (&intent, &confirmed, &passed, &listed, &closing, &gitlab);
        async move {
            let branch = format!("orbit/issue-{issue}");
            let (run, execution, dispatched, digest) = begin(issue).await;
            let check = passed(&dispatched, &digest, SHA);
            assert!(post_as(&token, execution, "bound-checks", check)
                .await
                .0
                .is_success());
            let push = intent(&dispatched, &digest, "repo.push", &branch, SHA);
            let create = intent(&dispatched, &digest, "merge_requests.create", &branch, SHA);
            for body in [
                push.clone(),
                confirmed(&push, None),
                create.clone(),
                confirmed(&create, Some((issue, 9000 + issue))),
            ] {
                let (status, answer) = post_as(&token, execution, "bound-writes", body).await;
                assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
            }
            let mut state = gitlab.state.lock().unwrap();
            state.branches.insert(branch.clone(), SHA.into());
            state
                .merge_requests
                .push(listed(issue, &branch, SHA, "opened", chrono::Utc::now()));
            state.closes.insert(issue, closing(issue, ID));
            (run, execution)
        }
    };
    let due = |run: Uuid| {
        let (app, pool) = (&app, &pool);
        async move {
            sqlx::query(
                "UPDATE bound_delivery_verifications SET next_check_at=now() WHERE team_run_id=$1",
            )
            .bind(run)
            .execute(pool)
            .await
            .unwrap();
            orbit_api::gitlab_delivery::retry_unreadable_in(&app.state, Some(app.org_id))
                .await
                .unwrap();
            reconcile_own_outcomes(app).await.unwrap();
        }
    };
    let written = || gitlab.state.lock().unwrap().writes.len();
    let (late_run, late_execution) = delivered(11).await;
    let untouched = written();
    gitlab.state.lock().unwrap().fail = Some(("/projects/4711".into(), 503));
    finish(late_run, late_execution).await;
    let waiting = delivery_of(late_run).await;
    assert_eq!(
        json!([waiting["result"], waiting["nextAction"], waiting["retry"]]),
        json!(["pending", "wait", false]),
        "{waiting}"
    );
    assert_eq!(
        written(),
        untouched,
        "nothing is written while the result waits"
    );
    // The instance answers again: the same run gets its result, once.
    gitlab.state.lock().unwrap().fail = None;
    due(late_run).await;
    let settled = delivery_of(late_run).await;
    assert_eq!(
        json!([settled["result"], settled["evidence"]["pull"]["number"]]),
        json!(["unverified", 11]),
        "{settled}"
    );
    assert_eq!(
        requirement(&settled, "pull_request"),
        "satisfied",
        "{settled}"
    );
    assert_eq!(
        waiting["reason"],
        "GitLab answered 503 for the project. ORBIT reads GitLab again before deciding."
    );
    assert!(
        written() > untouched,
        "the outcome is written once it is known"
    );

    // ---- Run F: GitLab stays unreadable ----
    // The reads are bounded. When they run out the run is decided on what is known,
    // for a person to look at.
    let (down_run, down_execution) = delivered(12).await;
    gitlab.state.lock().unwrap().fail = Some(("/projects/4711".into(), 503));
    finish(down_run, down_execution).await;
    assert_eq!(delivery_of(down_run).await["result"], "pending");
    let budget = orbit_store::github_delivery::UNREADABLE_BACKOFF_MINUTES.len();
    for read in 1..=budget {
        due(down_run).await;
        let (_, kept) = stored(down_run).await;
        assert_eq!(kept["unreadableAttempts"], read as u64 + 1, "{kept}");
        assert_eq!(
            delivery_of(down_run).await["result"] == "pending",
            read < budget,
            "read {read}"
        );
    }
    let given_up = delivery_of(down_run).await;
    assert_eq!(
        json!([
            given_up["result"],
            given_up["nextAction"],
            given_up["retry"],
            given_up["reason"]
        ]),
        json!(["partial", "inspect_remote", false,
            "A branch was pushed, but no merge request was verified. GitLab answered 503 for the project."]),
        "{given_up}"
    );
    assert_eq!(requirement(&given_up, "pull_request"), "missing");
    // An operator reads again once the instance is back. The stored result stays
    // the decision that was taken.
    gitlab.state.lock().unwrap().fail = None;
    assert_eq!(verify(down_run).await["status"], "verified");
    assert_eq!(delivery_of(down_run).await["result"], "partial");

    // ---- Run G: a lost answer, and GitLab cannot be read when the run ends ----
    // The write may have landed. Nothing is concluded until the instance is read.
    let (blind_run, blind_execution, dispatched, digest) = begin(13).await;
    assert!(post_as(
        &token,
        blind_execution,
        "bound-checks",
        passed(&dispatched, &digest, SHA)
    )
    .await
    .0
    .is_success());
    let push = intent(&dispatched, &digest, "repo.push", "orbit/issue-13", SHA);
    let create = intent(
        &dispatched,
        &digest,
        "merge_requests.create",
        "orbit/issue-13",
        SHA,
    );
    for body in [push.clone(), confirmed(&push, None), create] {
        let (status, answer) = post_as(&token, blind_execution, "bound-writes", body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    }
    {
        let mut state = gitlab.state.lock().unwrap();
        state.branches.insert("orbit/issue-13".into(), SHA.into());
        state.merge_requests.push(listed(
            13,
            "orbit/issue-13",
            SHA,
            "opened",
            chrono::Utc::now(),
        ));
        state.closes.insert(13, closing(13, ID));
        state.fail = Some(("/projects/4711".into(), 503));
    }
    finish(blind_run, blind_execution).await;
    let blind = delivery_of(blind_run).await;
    assert_eq!(
        json!([blind["result"], blind["nextAction"], blind["reason"]]),
        json!(["pending", "wait",
            "A GitLab write has no confirmed result yet. ORBIT reads the code host again before deciding."]),
        "{blind}"
    );
    gitlab.state.lock().unwrap().fail = None;
    due(blind_run).await;
    let seen = delivery_of(blind_run).await;
    assert_eq!(
        json!([
            seen["result"],
            seen["evidence"]["writes"]["settledByCodeHost"],
            seen["evidence"]["writes"]["unconfirmed"],
            seen["evidence"]["pull"]["number"]
        ]),
        json!(["unverified", 1, 0, 13]),
        "{seen}"
    );

    // ---- Run H: a push confirmed and read back, and no merge request (#695) ----
    // The run changed the project and did not deliver what the goal asks: a partial
    // result on GitLab as on GitHub, not an incomplete one and not a completion.
    let (half_run, half_execution, dispatched, digest) = begin(14).await;
    assert!(post_as(
        &token,
        half_execution,
        "bound-checks",
        passed(&dispatched, &digest, SHA)
    )
    .await
    .0
    .is_success());
    let push = intent(&dispatched, &digest, "repo.push", "orbit/issue-14", SHA);
    for body in [push.clone(), confirmed(&push, None)] {
        let (status, answer) = post_as(&token, half_execution, "bound-writes", body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    }
    gitlab
        .state
        .lock()
        .unwrap()
        .branches
        .insert("orbit/issue-14".into(), SHA.into());
    finish(half_run, half_execution).await;
    let half = delivery_of(half_run).await;
    assert_eq!(
        json!([half["result"], half["nextAction"], half["retry"]]),
        json!(["partial", "inspect_remote", false]),
        "{half}"
    );
    assert_eq!(requirement(&half, "pull_request"), "missing", "{half}");
    assert!(
        half["reason"]
            .as_str()
            .unwrap()
            .starts_with("A branch was pushed, but no merge request was verified."),
        "{half}"
    );
    // What ORBIT read from the instance is kept apart from that decision.
    assert_eq!(
        json!([
            half["evidence"]["verification"]["status"],
            half["evidence"]["writes"]["confirmed"],
            half["evidence"]["pushedSha"]
        ]),
        json!(["missing", 1, SHA]),
        "{half}"
    );

    // A binding that cannot be read is an error. The run is not read as a GitHub run,
    // and nothing is asked of any code host.
    sqlx::query(
        "UPDATE team_runs SET input = jsonb_set(input, '{deliveryBinding,version}', '99') WHERE id=$1",
    )
    .bind(down_run)
    .execute(&pool)
    .await
    .unwrap();
    let asked = gitlab.state.lock().unwrap().reads.len();
    let (status, refused) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{down_run}/delivery/verify"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(gitlab.state.lock().unwrap().reads.len(), asked);

    // None of the eight runs was started again: every item ran once and waits for a
    // person.
    let items: Vec<String> =
        sqlx::query_scalar("SELECT status FROM team_queue_items WHERE team_id=$1")
            .bind(team)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(items.len(), 8);
    assert!(
        !items
            .iter()
            .any(|status| matches!(status.as_str(), "pending" | "running")),
        "{items:?}"
    );
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id=$1")
        .bind(team)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(runs, 8);
}

#[tokio::test]
async fn github_issue_sync_is_reconciled_per_operation() {
    issue_sync_is_reconciled_per_operation(false).await;
}

#[tokio::test]
async fn gitlab_issue_sync_is_reconciled_per_operation() {
    issue_sync_is_reconciled_per_operation(true).await;
}

#[tokio::test]
async fn github_runs_without_a_policy_keep_the_single_pass() {
    runs_without_a_policy_keep_the_single_pass(false).await;
}

#[tokio::test]
async fn gitlab_runs_without_a_policy_keep_the_single_pass() {
    runs_without_a_policy_keep_the_single_pass(true).await;
}

/// #702: a GitLab attempt that wrote holds its item from the first recorded intent,
/// on every route that could start it again. What the instance holds is read by
/// project id under the connection as it is now. An attempt is resolved by a verified
/// absence, or closed by a person without any claim about the instance; a closure
/// starts nothing, needs manage access, and is replaced only by a verified absence.
/// No merge request is accepted as a delivery while GitLab's delivery cannot be
/// verified. Nothing here writes to the instance.
#[tokio::test]
async fn gitlab_writes_hold_the_item_until_resolved_or_closed() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabIntentFixture::start().await;
    const PROJECT: &str = GitlabIntentFixture::PROJECT;
    const ID: u64 = GitlabIntentFixture::PROJECT_ID;
    const BASE: &str = "1111111111111111111111111111111111111111";
    const SHA: &str = "2222222222222222222222222222222222222222";
    let policy = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":["node-test-v1"]}});
    let (team, connection) = gitlab.team(&app, Some(&policy)).await;
    const TOKEN: &str = "fixture-read-token";
    let secret = format!("secret://connection/{}", Uuid::now_v7());
    store
        .put_secret(
            Some(org),
            &secret,
            &orbit_security::SecretValue::new(TOKEN),
            "gitlab fixture",
        )
        .await
        .unwrap();
    sqlx::query("UPDATE connections SET credential_ref=$2 WHERE id=$1")
        .bind(connection)
        .bind(&secret)
        .execute(&pool)
        .await
        .unwrap();
    {
        let mut state = gitlab.state.lock().unwrap();
        state.token = Some(TOKEN.into());
        let known = Some((ID, PROJECT.to_string()));
        state.projects.insert(PROJECT.into(), known.clone());
        state.projects.insert(ID.to_string(), known);
        state.branches = [("main".to_string(), BASE.to_string())].into();
    }
    let issued = orbit_security::issue_worker_token();
    let worker = store
        .create_worker_token(
            org,
            None,
            "gitlab-recovery-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let token = issued.token;
    let post_as = |execution: Uuid, path: &str, body: Value| {
        let (app, token, path) = (&app, token.clone(), path.to_owned());
        async move {
            send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/{path}"),
                    &token,
                    Some(body),
                ),
            )
            .await
        }
    };
    // Start the issue's run and its step as the worker would.
    let begin = |issue: u64| {
        let (app, token, post_as) = (&app, token.clone(), &post_as);
        let worker = worker.id;
        async move {
            let key = format!("{PROJECT}#{issue}");
            let (status, body, item) =
                run_queue_item(app, team, &key, json!({"task": "fix it"})).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
            let execution = app
                .store
                .current_team_step(run)
                .await
                .unwrap()
                .unwrap()
                .execution_id
                .unwrap();
            app.store
                .claim_execution(execution, "gitlab-recovery-worker")
                .await
                .unwrap()
                .unwrap();
            app.store
                .bind_execution_worker_token(execution, worker)
                .await
                .unwrap();
            assert!(post_as(execution, "running", json!({}))
                .await
                .0
                .is_success());
            let (status, context) = send(
                &app.router,
                worker_request(
                    "GET",
                    &format!("/api/v1/worker/executions/{execution}/context"),
                    &token,
                    None,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{context}");
            (
                run,
                item,
                execution,
                context["execution"]["startedAt"].clone(),
                context["boundCheckPlan"]["attemptDigest"].clone(),
            )
        }
    };
    // Apply this run's outcome, as the periodic pass does. That pass is global; tests
    // share a database, so only this run is replayed.
    let replay = |run: Uuid| {
        let app = &app;
        async move {
            let run = app.store.get_team_run(org, run).await.unwrap();
            orbit_api::team_runs::replay_outcome(&app.state, &run)
                .await
                .unwrap();
        }
    };
    let finish = |run: Uuid, execution: Uuid, status: orbit_domain::ExecutionStatus| {
        let app = &app;
        async move {
            app.store
                .finish_execution(
                    execution,
                    status,
                    Some(&json!({"summary": "done"})),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            let run = app.store.get_team_run(org, run).await.unwrap();
            orbit_api::team_runs::advance(&app.state, run.clone())
                .await
                .unwrap();
            replay(run.id).await;
        }
    };
    let intent = |dispatched: &Value, digest: &Value, capability: &str, branch: &str| {
        let mut body = json!({"phase":"intent","version":2,"writeId":Uuid::now_v7(),
            "capability":capability,"dispatchedAt":dispatched,"connectionId":connection,
            "instance":{"kind":"gitlab","origin":gitlab.origin()},"repositoryId":ID,
            "repository":PROJECT,"attemptDigest":digest,"branch":branch,"sha":SHA});
        if capability == "merge_requests.create" {
            body["base"] = json!("main");
        }
        body
    };
    let confirmed = |intent: &Value, request: Option<(u64, u64)>| {
        let mut body = json!({"phase":"confirmation","writeId":intent["writeId"],
            "capability":intent["capability"],"repositoryId":ID,"branch":intent["branch"],
            "sha":intent["sha"]});
        if let Some((number, id)) = request {
            body["changeRequest"] = json!({"number":number,"id":id,"base":"main","baseSha":BASE,
                "sourceRepositoryId":ID,"targetRepositoryId":ID});
        }
        body
    };
    let record = |execution: Uuid, body: Value| {
        let post_as = &post_as;
        async move {
            let (status, answer) = post_as(execution, "bound-writes", body.clone()).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}: {answer}");
        }
    };
    let listed = |iid: u64, branch: &str, state: &str, source: u64| {
        json!({"id":9000 + iid,"iid":iid,"project_id":ID,"source_project_id":source,
            "target_project_id":ID,"source_branch":branch,"target_branch":"main","state":state,
            "sha":SHA,"created_at":chrono::Utc::now()})
    };
    let item_of = |item: Uuid| {
        let app = &app;
        async move {
            let (status, body) = send(
                &app.router,
                get(&format!("/api/v1/agent-teams/{team}/queue/{item}/recovery")),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    let refresh = |item: Uuid| {
        let app = &app;
        async move {
            send(
                &app.router,
                post(
                    &format!("/api/v1/agent-teams/{team}/queue/{item}/recovery/refresh"),
                    json!({}),
                ),
            )
            .await
        }
    };
    let resolve = |item: Uuid, kind: &'static str, reason: &'static str| {
        let app = &app;
        async move {
            send(
                &app.router,
                post(
                    &format!("/api/v1/agent-teams/{team}/queue/{item}/recovery/resolve"),
                    json!({"kind": kind, "reason": reason}),
                ),
            )
            .await
        }
    };
    let action = |view: &Value, name: &str| -> (bool, String) {
        let state = view["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["action"] == name)
            .unwrap_or_else(|| panic!("{name} not listed: {view}"));
        (
            state["allowed"].as_bool().unwrap(),
            state["detail"].as_str().unwrap().to_owned(),
        )
    };
    let message = |body: &Value| body["error"]["message"].as_str().unwrap().to_owned();
    // Every route that could start work again, and whether any of them did. A GitLab
    // item is refused in GitLab's words.
    let refused_everywhere = |item: Uuid, run: Uuid| {
        let (app, pool, message) = (&app, &pool, &message);
        Box::pin(async move {
            let count = || async {
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM team_runs WHERE team_id = $1")
                    .bind(team)
                    .fetch_one(pool)
                    .await
                    .unwrap()
            };
            let before = count().await;
            for path in [
                format!("/api/v1/agent-teams/{team}/queue/{item}/run"),
                format!("/api/v1/agent-teams/{team}/queue/{item}/retry"),
                format!("/api/v1/agent-teams/{team}/queue/{item}/requeue"),
                format!("/api/v1/team-runs/{run}/rerun"),
            ] {
                let (status, body) = send(&app.router, post(&path, json!({}))).await;
                assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
                let said = message(&body);
                assert!(
                    said.contains("GitLab") && !said.contains("GitHub"),
                    "{path}: {said}"
                );
            }
            assert!(app
                .store
                .claim_team_queue_item(org, item)
                .await
                .unwrap()
                .is_none());
            // The dispatcher starts items through the same claim. Its tick is not
            // called here: it polls every team in the shared test database. The
            // browser journey runs the real dispatcher beside a held item.
            assert_eq!(before, count().await, "a held item started a run");
        })
    };
    let writes = || gitlab.state.lock().unwrap().writes.len();
    let terminal = orbit_domain::ExecutionStatus::Succeeded;

    // ---- 1. The merge request was created and its answer was lost ----
    const BRANCH: &str = "orbit/issue-7";
    let (run, item, execution, dispatched, digest) = begin(7).await;
    let push = intent(&dispatched, &digest, "repo.push", BRANCH);
    record(execution, push.clone()).await;
    // Held from the first intent, before the write is made and long before any result.
    let early = item_of(item).await;
    assert_eq!(
        json!([
            early["item"]["status"],
            early["item"]["recoveryHold"],
            early["item"]["heldRunId"]
        ]),
        json!(["running", "write_unconfirmed", run]),
        "{early}"
    );
    record(execution, confirmed(&push, None)).await;
    let create = intent(&dispatched, &digest, "merge_requests.create", BRANCH);
    record(execution, create.clone()).await;
    {
        let mut state = gitlab.state.lock().unwrap();
        state.branches.insert(BRANCH.into(), SHA.into());
        state.merge_requests = vec![listed(5, BRANCH, "opened", ID)];
        state.closes = [(
            5,
            json!([{"id":77,"iid":7,"project_id":ID,"state":"opened"}]),
        )]
        .into();
    }
    finish(run, execution, terminal).await;
    refused_everywhere(item, run).await;
    let view = item_of(item).await;
    assert_eq!(
        json!([
            view["provider"],
            view["hold"],
            view["item"]["status"],
            view["repository"],
            view["issue"],
            view["branch"],
            view["expectedSha"],
            view["observedSha"],
            view["pulls"].as_array().unwrap().len(),
            view["pulls"][0]["number"],
            view["pulls"][0]["state"],
            view["lastConfirmed"]["capability"],
            view["unconfirmed"][0]["capability"],
            view["unrecordedWrites"],
            view["links"]
        ]),
        json!([
            "gitlab",
            "write_unconfirmed",
            "failed",
            PROJECT,
            7,
            BRANCH,
            SHA,
            SHA,
            1,
            5,
            "open",
            "repo.push",
            "merge_requests.create",
            0,
            []
        ]),
        "{view}"
    );
    // Not one word about another code host, on a view that shows every action.
    let text = view["actions"].to_string();
    assert!(
        text.contains("GitLab") && text.contains("merge request"),
        "{text}"
    );
    assert!(
        !text.contains("GitHub") && !text.contains("pull request"),
        "{text}"
    );
    for (name, allowed) in [
        ("refresh", true),
        ("reconcile", false),
        ("resolve_absence", true),
        ("close", true),
        ("run", false),
        ("retry", false),
        ("requeue", false),
    ] {
        assert_eq!(action(&view, name).0, allowed, "{name}: {view}");
    }
    // No merge request is accepted as the delivery while GitLab's delivery cannot be
    // verified, whatever the instance shows. No done label, no completion note.
    let cannot = action(&view, "reconcile").1;
    assert!(
        cannot.contains("cannot verify a delivery on GitLab yet"),
        "{cannot}"
    );
    let before = writes();
    let (status, body) = resolve(item, "reconciled", "merge request 5 is fine").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(message(&body), cannot);
    // A reason is required for every kind, and an unknown kind is refused.
    for kind in ["absence", "closed"] {
        assert_eq!(resolve(item, kind, "  ").await.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(
        resolve(item, "accepted", "why").await.0,
        StatusCode::BAD_REQUEST
    );
    // Absence is refused while the work is there, and says that nothing has to be
    // deleted to get out of this view.
    let (status, body) = resolve(item, "absence", "nothing there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let said = message(&body);
    assert!(
        said.contains("1 open or merged merge request(s) of the branch orbit/issue-7"),
        "{said}"
    );
    assert!(said.contains("nothing has to be deleted"), "{said}");
    // A merge request of another project that uses the same branch name is not this
    // attempt's. The branch still is.
    gitlab.state.lock().unwrap().merge_requests = vec![listed(6, BRANCH, "opened", 9000)];
    let (status, body) = resolve(item, "absence", "nothing there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        message(&body).contains("the branch orbit/issue-7 exists at 222222222222"),
        "{body}"
    );
    gitlab.state.lock().unwrap().merge_requests = vec![listed(5, BRANCH, "opened", ID)];

    // Partial visibility: the project and the branch answer, the merge requests do
    // not. Nothing is concluded from the part that was seen.
    gitlab.state.lock().unwrap().fail = Some(("/merge_requests".into(), 403));
    let (status, shown) = refresh(item).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(
        json!([
            shown["verification"],
            shown["verificationReason"],
            shown["hold"]
        ]),
        json!([
            "unreadable",
            "GitLab answered 403 for the merge requests.",
            "write_unconfirmed"
        ]),
        "{shown}"
    );
    let (status, body) = resolve(item, "absence", "nothing there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        message(&body).contains(
            "GitLab could not be read, so nothing was resolved: GitLab answered 403 for the merge requests."
        ),
        "{body}"
    );
    // A project the credential cannot see answers like one that does not exist. It
    // is not an absent branch.
    for (end, status) in [("/projects/4711", 404), ("/projects/4711", 503)] {
        gitlab.state.lock().unwrap().fail = Some((end.into(), status));
        let (code, body) = resolve(item, "absence", "nothing there").await;
        assert_eq!(code, StatusCode::CONFLICT, "{status}: {body}");
        assert!(message(&body).contains("could not be read"), "{body}");
    }
    gitlab.state.lock().unwrap().fail = None;
    // A merge request GitLab is still merging is not an answer either, also when the
    // branch is already gone.
    {
        let mut state = gitlab.state.lock().unwrap();
        state.branches.remove(BRANCH);
        state.merge_requests = vec![listed(5, BRANCH, "locked", ID)];
    }
    let (status, body) = resolve(item, "absence", "nothing there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        message(&body).contains("has not finished updating merge request !5"),
        "{body}"
    );
    {
        let mut state = gitlab.state.lock().unwrap();
        state.branches.insert(BRANCH.into(), SHA.into());
        state.merge_requests = vec![listed(5, BRANCH, "opened", ID)];
    }
    refused_everywhere(item, run).await;

    // A person without manage access to the team may read and may ask for an absence,
    // and may not close an attempt without verification.
    let operator = store
        .ensure_user(
            org,
            &format!("recovery-operator-{}@test.local", Uuid::now_v7()),
            "Operator",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let operator_token = token_for(store, org, operator.id, "recovery-operator").await;
    let path = format!("/api/v1/agent-teams/{team}/queue/{item}/recovery");
    let (status, theirs) = send(&app.router, auth_get(&path, &operator_token)).await;
    assert_eq!(status, StatusCode::OK, "{theirs}");
    let (may, why) = action(&theirs, "close");
    assert!(!may && why.contains("manage access"), "{why}");
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("{path}/resolve"),
            &operator_token,
            json!({"kind": "closed", "reason": "I looked"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // The refusal is about the closure, not about recovery: the same person's
    // absence is read and answered on what GitLab holds.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("{path}/resolve"),
            &operator_token,
            json!({"kind": "absence", "reason": "I looked"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        message(&body).contains("1 open or merged merge request(s)"),
        "{body}"
    );
    assert_eq!(item_of(item).await["hold"], "write_unconfirmed");
    // A queue attempt is resolved in its item's view, and a run outside the queue
    // has no closure: nothing would start it again by itself.
    for (kind, expected) in [
        ("closed", StatusCode::BAD_REQUEST),
        ("absence", StatusCode::CONFLICT),
    ] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/team-runs/{run}/recovery/resolve"),
                json!({"kind": kind, "reason": "I looked"}),
            ),
        )
        .await;
        assert_eq!(status, expected, "{kind}: {body}");
    }

    // Two operators close the attempt at once: two people, each signed in as
    // themselves and each with their own reason. One closure is recorded. It says
    // what the instance showed, claims nothing, and wrote nothing.
    let colleague = store
        .ensure_user(
            org,
            &format!("recovery-admin-{}@test.local", Uuid::now_v7()),
            "Second operator",
            UserRole::Admin,
        )
        .await
        .unwrap();
    let colleague_token = token_for(store, org, colleague.id, "recovery-admin").await;
    const MINE: &str = "merge request 5 was reviewed and merged by hand";
    const THEIRS: &str = "merge request 5 is ours; I merged it this morning";
    let (first, second) = tokio::join!(
        resolve(item, "closed", MINE),
        send(
            &app.router,
            auth_post(
                &format!("{path}/resolve"),
                &colleague_token,
                json!({"kind": "closed", "reason": THEIRS}),
            ),
        )
    );
    let mut statuses = [first.0, second.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::CONFLICT],
        "{first:?} {second:?}"
    );
    // The closure is the winner's alone: their reason, and their name in the audit
    // log. The other person is told why, in one of two wordings: the insert lost to
    // the winner's ("already resolved"), or the winner had committed before this
    // request read the item, and the rule for a closed attempt answered.
    let colleague_won = second.0 == StatusCode::OK;
    let lost = if colleague_won { &first.1 } else { &second.1 };
    let told = message(lost);
    assert!(
        told.contains("already resolved") || told.contains("closed by an operator"),
        "{lost}"
    );
    let (reason, actor): (String, Option<Uuid>) = sqlx::query_as(
        "SELECT reason, actor_user_id FROM team_run_resolutions WHERE team_run_id = $1",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reason, if colleague_won { THEIRS } else { MINE });
    assert_eq!(actor == Some(colleague.id), colleague_won);
    let audit: Vec<(Option<Uuid>, Option<String>)> = sqlx::query_as(
        "SELECT actor_id, metadata->>'reason' FROM audit_logs
         WHERE action = 'team_queue.recovery_resolved' AND metadata->>'itemId' = $1",
    )
    .bind(item.to_string())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(
        audit[0].0, actor,
        "the audit entry names the person who closed"
    );
    assert_eq!(writes(), before, "recovery wrote to GitLab");
    let view = item_of(item).await;
    assert_eq!(
        json!([
            view["item"]["status"],
            view["item"]["recoveryHold"],
            view["item"]["resolution"],
            view["resolution"]["kind"],
            view["resolution"]["outcome"]["verifiedByOrbit"],
            view["resolution"]["outcome"]["remote"]["read"],
            view["resolution"]["outcome"]["remote"]["branches"][0]["branch"],
            view["resolution"]["outcome"]["remote"]["branches"][0]["head"],
            view["resolution"]["outcome"]["remote"]["branches"][0]["openOrMerged"],
            view["resolution"]["outcome"]["writes"]
        ]),
        json!([
            "failed",
            "operator_closed",
            "closed",
            "closed",
            false,
            true,
            BRANCH,
            SHA,
            [5],
            {"recorded": 2, "unconfirmed": 1, "unrecorded": 0}
        ]),
        "{view}"
    );
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE action = 'team_queue.recovery_resolved'
         AND metadata->>'itemId' = $1 AND metadata->>'kind' = 'closed'",
    )
    .bind(item.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audited, 1);
    // A closure verified nothing, so it opens nothing.
    for (name, allowed) in [
        ("refresh", true),
        ("reconcile", false),
        ("resolve_absence", true),
        ("close", false),
        ("run", false),
        ("retry", false),
        ("requeue", false),
    ] {
        assert_eq!(action(&view, name).0, allowed, "{name}: {view}");
    }
    refused_everywhere(item, run).await;
    // The delivery result the run got is untouched by all of this.
    let (_, shown) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    assert_ne!(shown["run"]["delivery"]["result"], "completed", "{shown}");
    // Replaying the run's outcome does not lift a closure.
    sqlx::query("UPDATE team_runs SET outcome_claimed_at = NULL WHERE id = $1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    replay(run).await;
    assert_eq!(item_of(item).await["hold"], "operator_closed");

    // The one thing that may follow a closure: GitLab shows that nothing is there.
    // The merge request was closed and the branch deleted by a person; only then is
    // new work allowed, and the closure stays on record.
    let (status, body) = resolve(item, "absence", "closed and deleted").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    {
        let mut state = gitlab.state.lock().unwrap();
        state.branches.remove(BRANCH);
        state.merge_requests = vec![listed(5, BRANCH, "closed", ID)];
    }
    let (status, body) = resolve(item, "absence", "closed and deleted").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json!([
            body["item"]["recoveryHold"],
            body["item"]["resolution"],
            body["item"]["status"],
            body["resolution"]["kind"],
            body["resolution"]["outcome"]["branches"][0]["closedPullRequests"],
            body["resolution"]["outcome"]["closed"]["reason"]
        ]),
        json!([null, "absence", "failed", "absence", [5], reason]),
        "{body}"
    );
    assert_eq!(writes(), before, "recovery wrote to GitLab");
    // Retry starts one new run. It inherits nothing: no approval and no receipt.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/retry"),
            json!({}),
        ),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/run"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let second: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    assert_ne!(second, run);
    let inherited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM approvals a JOIN executions e ON e.id = a.execution_id
         WHERE e.team_run_id = $1",
    )
    .bind(second)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(inherited, 0);
    assert!(store.bound_write_receipts(second).await.unwrap().is_empty());
    // The first run cannot be run again beside it.
    let (status, _) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{second}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // ---- 2. A worker from before write receipts wrote after an approval ----
    let (run, item, execution, _, _) = begin(8).await;
    let approval = store
        .create_approval(
            org,
            execution,
            json!({"connector": "gitlab", "capability": "repo.push",
                "arguments": {"branch": "orbit/issue-8"}}),
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE approvals SET status='approved', decided_at=now() WHERE id=$1")
        .bind(approval.id)
        .execute(&pool)
        .await
        .unwrap();
    finish(run, execution, terminal).await;
    let view = item_of(item).await;
    assert_eq!(
        json!([
            view["hold"],
            view["item"]["status"],
            view["unrecordedWrites"]
        ]),
        json!(["write_unrecorded", "failed", 1]),
        "{view}"
    );
    refused_everywhere(item, run).await;
    // ORBIT does not know what was written, so it does not pretend to look for it.
    for kind in ["reconciled", "absence"] {
        let (status, body) = resolve(item, kind, "I think nothing was pushed").await;
        assert_eq!(status, StatusCode::CONFLICT, "{kind}: {body}");
    }
    assert!(action(&view, "resolve_absence")
        .1
        .contains("nothing ORBIT could look for"));
    let (status, body) = resolve(
        item,
        "closed",
        "the old worker pushed nothing; checked the project",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json!([
            body["hold"],
            body["resolution"]["outcome"]["verifiedByOrbit"],
            body["resolution"]["outcome"]["writes"]["unrecorded"]
        ]),
        json!(["operator_closed", false, 1]),
        "{body}"
    );
    // Nothing follows this closure: there is no branch ORBIT could confirm as absent.
    let (status, body) = resolve(item, "absence", "nothing there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    refused_everywhere(item, run).await;

    // ---- 3. The harness failed; six branches were pushed ----
    // No check ran, and there are more branches than are read. Both are said, and
    // neither needs anything deleted.
    let (run, item, execution, dispatched, digest) = begin(9).await;
    for index in 0..6 {
        let push = intent(
            &dispatched,
            &digest,
            "repo.push",
            &format!("orbit/issue-9-{index}"),
        );
        record(execution, push.clone()).await;
        record(execution, confirmed(&push, None)).await;
    }
    finish(run, execution, orbit_domain::ExecutionStatus::Failed).await;
    let view = item_of(item).await;
    assert_eq!(view["hold"], "write_attempted", "{view}");
    refused_everywhere(item, run).await;
    let (status, body) = resolve(item, "absence", "nothing there").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        message(&body).contains("wrote to too many branches to read"),
        "{body}"
    );
    let (status, body) = resolve(item, "closed", "six scratch branches, removed by the team").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json!([
            body["resolution"]["outcome"]["remote"]["read"],
            body["resolution"]["outcome"]["remote"]["reason"]
        ]),
        json!([false, "This attempt wrote to too many branches to read."]),
        "{body}"
    );

    // ---- 4. The item was cancelled while its run was pushing ----
    let (run, item, execution, dispatched, digest) = begin(10).await;
    record(
        execution,
        intent(&dispatched, &digest, "repo.push", "orbit/issue-10"),
    )
    .await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let held = item_of(item).await;
    // The cancelled run is decided at once as a write in doubt, so the item is a
    // failed one that is held, not a cancelled one that could be queued again. A
    // GitHub run cancelled with an unconfirmed push ends the same way.
    assert_eq!(
        json!([
            held["item"]["status"],
            held["hold"],
            held["attempts"][0]["status"]
        ]),
        json!(["failed", "write_unconfirmed", "cancelled"]),
        "{held}"
    );
    // While the execution is still stopping nothing is resolved.
    let (status, body) = resolve(item, "absence", "the push never arrived").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let _ = app
        .store
        .finish_execution(
            execution,
            orbit_domain::ExecutionStatus::Cancelled,
            None,
            None,
            None,
            None,
        )
        .await;
    replay(run).await;
    refused_everywhere(item, run).await;
    // The push never arrived: the project answers and the branch does not exist. A
    // merge request of that branch that somebody closed is an answer too, also when
    // the instance no longer shows a commit for it: nothing about a closed merge
    // request is still to come. One that is open without a commit is not.
    let mut without_commit = listed(8, "orbit/issue-10", "opened", ID);
    without_commit.as_object_mut().unwrap().remove("sha");
    gitlab.state.lock().unwrap().merge_requests = vec![without_commit.clone()];
    let (status, body) = resolve(item, "absence", "the push never arrived").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        message(&body).contains("has not finished updating merge request !8"),
        "{body}"
    );
    without_commit["state"] = json!("closed");
    gitlab.state.lock().unwrap().merge_requests = vec![without_commit];
    let (status, body) = resolve(item, "absence", "the push never arrived").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["resolution"]["outcome"]["branches"][0]["closedPullRequests"],
        json!([8]),
        "{body}"
    );
    assert_eq!(body["item"]["recoveryHold"], Value::Null, "{body}");
    assert!(action(&body, "retry").0, "{body}");

    // ---- 5. The connection is removed ----
    let (run, item, execution, dispatched, digest) = begin(11).await;
    let push = intent(&dispatched, &digest, "repo.push", "orbit/issue-11");
    record(execution, push.clone()).await;
    record(execution, confirmed(&push, None)).await;
    finish(run, execution, terminal).await;
    assert_eq!(item_of(item).await["hold"], "write_attempted");
    let asked = gitlab.state.lock().unwrap().reads.len();
    sqlx::query("DELETE FROM connections WHERE id = $1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    let view = item_of(item).await;
    for name in [
        "refresh",
        "reconcile",
        "resolve_absence",
        "run",
        "retry",
        "requeue",
    ] {
        assert!(!action(&view, name).0, "{name}: {view}");
    }
    assert!(
        action(&view, "resolve_absence")
            .1
            .contains("GitLab cannot be read"),
        "{view}"
    );
    for kind in ["absence", "reconciled"] {
        let (status, body) = resolve(item, kind, "the connection is gone").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }
    // Closing is what remains, and it needs no database edit. It records that
    // GitLab was not read.
    assert!(action(&view, "close").0, "{view}");
    let (status, body) = resolve(item, "closed", "branch removed by hand in the project").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json!([
            body["hold"],
            body["resolution"]["outcome"]["remote"]["read"],
            // The attempt recorded no merge request, which the comparison of its
            // records calls "missing". GitLab was not read, so the closure says
            // unreadable and keeps that comparison beside it.
            body["resolution"]["verification"]["status"],
            body["resolution"]["verification"]["comparison"]["status"]
        ]),
        json!(["operator_closed", false, "unreadable", "missing"]),
        "{body}"
    );
    assert_eq!(
        gitlab.state.lock().unwrap().reads.len(),
        asked,
        "nothing was read without a connection"
    );
    refused_everywhere(item, run).await;

    // Every read carried the connection's credential, and recovery wrote nothing.
    let state = gitlab.state.lock().unwrap();
    assert_eq!(state.untokened, Vec::<String>::new());
    assert!(
        state
            .writes
            .iter()
            .all(|(method, path, _)| method == "PUT" && path.contains("/issues/")),
        "only issue labels were written: {:?}",
        state.writes
    );
}

/// #703: work under a completion policy is handed only to a worker whose credited
/// declaration covers what the policy asks. Any other worker leaves it queued, work
/// without a policy is dispatched as before, and what the worker declared is kept on
/// the execution it took.
#[tokio::test]
async fn policy_work_waits_for_a_worker_that_guarantees_broker_only_access() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let (_, run, execution) = github_policy_run(&app, "acme/app#12").await;
    let needed = json!([
        "github:check_receipts",
        "github:exact_review",
        "github:write_receipts",
        "github:broker_only_writes"
    ]);
    // Frozen with the run, copied to its execution, and shown on it.
    assert_eq!(
        store.get_team_run(org, run).await.unwrap().input["workerRequirement"],
        needed
    );
    let (status, shown) = send(&app.router, get(&format!("/api/v1/executions/{execution}"))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["requiredGuarantees"], needed);
    assert!(shown.get("workerGuarantees").is_none(), "{shown}");

    let claimed = |body: &Value| {
        body["execution"]["execution"]["id"]
            .as_str()
            .map(str::to_owned)
    };
    let current = current_guarantees();
    let token = worker_token(store, org, "undeclared").await;
    // A worker from before the declaration, one from before #703, one that declares
    // for another code host, one that claims an adapter's guarantee as well as an
    // unknown version, and one whose home held a GitHub login.
    let receipts_only = json!({"version": 2, "codeHosts": {
        "github": ["check_receipts", "exact_review", "write_receipts"]}});
    let gitlab_only = json!(orbit_domain::guarantees::WorkerGuarantees::of_this_build([
        orbit_domain::work::CodeHostKind::Gitlab
    ]));
    let mut future = current.clone();
    future["version"] = json!(9);
    // #703: a worker built before the keychain test declares every name, under the
    // declaration version before. The API cannot know that it tested less, so it
    // credits nothing of it.
    let mut before_keychain_test = current.clone();
    before_keychain_test["version"] = json!(1);
    for (worker, declared) in [
        ("old", None),
        ("before-keychain-test", Some(before_keychain_test)),
        ("pre-703", Some(receipts_only.clone())),
        ("gitlab-only", Some(gitlab_only)),
        ("future", Some(future)),
        ("found-a-login", Some(receipts_only.clone())),
    ] {
        let (status, body) = send(&app.router, claim_declaring(&token, worker, declared)).await;
        assert_eq!(status, StatusCode::OK, "{worker}: {body}");
        assert_eq!(claimed(&body), None, "{worker} took policy work: {body}");
    }
    // A worker that declares everything, under a profile that gives `gh` a token:
    // the control plane would hand the harness a GitHub credential, so it does not
    // credit the worker's word. The same for a profile whose environment mapping sets
    // a variable `gh` reads.
    let gh = cli_profile(&app, "gives gh a token", false, true, json!([])).await;
    let mapped = cli_profile(
        &app,
        "maps a token",
        false,
        false,
        json!([{"envVar": "GITHUB_TOKEN", "value": "not-a-real-token"}]),
    )
    .await;
    // And for a profile that maps a variable of any name to a GitHub connection: the
    // work waits for another worker instead of being claimed and then refused.
    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .unwrap();
    let carried = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            &format!("carried-{}", Uuid::now_v7()),
            &json!({}),
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .id;
    let connected = cli_profile(
        &app,
        "maps a connection",
        false,
        false,
        json!([{"envVar": "DEPLOY_KEY", "connectionId": carried}]),
    )
    .await;
    for (profile, worker) in [
        (gh, "gh-profile"),
        (mapped, "mapping-profile"),
        (connected, "connection-profile"),
    ] {
        let (profile_token, _) = profile_worker_token(&app, Some(profile), worker).await;
        let (status, body) = send(
            &app.router,
            claim_declaring(&profile_token, worker, Some(current.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(claimed(&body), None, "{worker} took policy work: {body}");
    }
    // A profile that gives `glab` a token is no obstacle for GitHub work.
    let glab = cli_profile(&app, "gives glab a token", true, false, json!([])).await;
    let (glab_token, _) = profile_worker_token(&app, Some(glab), "glab-profile").await;
    let (status, body) = send(
        &app.router,
        claim_declaring(&glab_token, "glab-profile", Some(current.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(claimed(&body), Some(execution.to_string()), "{body}");
    // It is told how to run it, and what it was credited with is on the execution:
    // all four for GitHub, and for GitLab not the one its profile rules out.
    assert_eq!(
        body["execution"]["brokerOnly"],
        json!({"codeHost": "github", "profile": "supervised_change"})
    );
    let kept: Value = sqlx::query_scalar("SELECT worker_guarantees FROM executions WHERE id = $1")
        .bind(execution)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    assert_eq!(kept["codeHosts"]["github"], current["codeHosts"]["github"]);
    assert_eq!(
        kept["codeHosts"]["gitlab"],
        json!(["check_receipts", "exact_review", "write_receipts"])
    );

    // Work without a policy has no requirement: a worker that declares nothing
    // takes it, as before. (The agent runs one execution at a time.)
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(execution)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let plain = queue_execution(&app, "plain-703").await;
    let (status, shown) = send(&app.router, get(&format!("/api/v1/executions/{plain}"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown["requiredGuarantees"], json!([]));
    let (status, body) = send(&app.router, claim_declaring(&token, "old", None)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(claimed(&body), Some(plain.to_string()), "{body}");
    assert!(body["execution"].get("brokerOnly").is_none(), "{body}");
}

/// #702, #703: the same refusals for GitLab work, each for GitLab's own reason. The
/// requirement is frozen with the run under GitLab's name. A worker that declares
/// nothing, an unknown version, receipts only or GitHub only leaves the work queued,
/// and so does a profile that gives `glab` a token, sets a variable `glab` reads, or
/// maps a variable to a GitLab connection. A profile that gives `gh` a token is no
/// obstacle. A worker launched for one execution is refused at its context fetch.
#[tokio::test]
async fn gitlab_policy_work_waits_for_a_worker_that_guarantees_broker_only_access() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let gitlab = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;
    let change = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":["cargo-test-v1"]}});
    let (team, connection) = gitlab.team(&app, Some(&change)).await;
    give_credential(&app, connection, "glpat-not-a-real-credential-702").await;
    gitlab.state.lock().unwrap().project_extra = Some(json!({"permissions": {
        "project_access": {"access_level": 30}, "group_access": null}}));

    let (run, execution) = start_policy_item(&app, team, &format!("{project}#31")).await;
    let needed = json!([
        "gitlab:check_receipts",
        "gitlab:exact_review",
        "gitlab:write_receipts",
        "gitlab:broker_only_writes"
    ]);
    assert_eq!(
        store.get_team_run(org, run).await.unwrap().input["workerRequirement"],
        needed
    );
    let (status, shown) = send(&app.router, get(&format!("/api/v1/executions/{execution}"))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["requiredGuarantees"], needed);

    let claimed = |body: &Value| {
        body["execution"]["execution"]["id"]
            .as_str()
            .map(str::to_owned)
    };
    // Worker ids are unique across the shared test database.
    let unique = Uuid::now_v7().simple().to_string();
    let current = current_guarantees();
    let token = worker_token(store, org, "undeclared-gitlab").await;
    let receipts_only = json!({"version": 2, "codeHosts": {
        "gitlab": ["check_receipts", "exact_review", "write_receipts"]}});
    let github_only = json!(orbit_domain::guarantees::WorkerGuarantees::of_this_build([
        orbit_domain::work::CodeHostKind::Github
    ]));
    let mut future = current.clone();
    future["version"] = json!(9);
    for (worker, declared) in [
        ("old", None),
        ("receipts-only", Some(receipts_only.clone())),
        ("github-only", Some(github_only)),
        ("future", Some(future)),
    ] {
        let worker = format!("{worker}-{unique}");
        let (status, body) = send(&app.router, claim_declaring(&token, &worker, declared)).await;
        assert_eq!(status, StatusCode::OK, "{worker}: {body}");
        assert_eq!(claimed(&body), None, "{worker} took policy work: {body}");
    }
    // A worker that declares everything is not credited under a profile that would
    // hand the harness a GitLab credential.
    let glab = cli_profile(&app, "gives glab a token", true, false, json!([])).await;
    let mapped = cli_profile(
        &app,
        "maps a GitLab token",
        false,
        false,
        json!([{"envVar": "GITLAB_TOKEN", "value": "not-a-real-token"}]),
    )
    .await;
    let connector = store
        .get_connector_by_slug(org, "gitlab")
        .await
        .unwrap()
        .unwrap();
    let carried = store
        .create_connection(
            org,
            connector.id,
            &format!("carried-{unique}"),
            &json!({}),
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .id;
    let connected = cli_profile(
        &app,
        "maps a GitLab connection",
        false,
        false,
        json!([{"envVar": "DEPLOY_KEY", "connectionId": carried}]),
    )
    .await;
    for (profile, worker) in [
        (glab, "glab-profile"),
        (mapped, "mapping-profile"),
        (connected, "connection-profile"),
    ] {
        let worker = format!("{worker}-{unique}");
        let (profile_token, _) = profile_worker_token(&app, Some(profile), &worker).await;
        let (status, body) = send(
            &app.router,
            claim_declaring(&profile_token, &worker, Some(current.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(claimed(&body), None, "{worker} took policy work: {body}");
    }
    // Still queued, and never handed to anyone.
    let state: String = sqlx::query_scalar("SELECT status FROM executions WHERE id = $1")
        .bind(execution)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "queued");

    // A profile that gives `gh` a token is no obstacle for GitLab work.
    let gh = cli_profile(&app, "gives gh a token", false, true, json!([])).await;
    let gh_worker = format!("gh-profile-{unique}");
    let (gh_token, _) = profile_worker_token(&app, Some(gh), &gh_worker).await;
    let (status, body) = send(
        &app.router,
        claim_declaring(&gh_token, &gh_worker, Some(current.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(claimed(&body), Some(execution.to_string()), "{body}");
    assert_eq!(
        body["execution"]["brokerOnly"],
        json!({"codeHost": "gitlab", "profile": "supervised_change"})
    );
    // What it was credited with is on the execution: all four for GitLab, and for
    // GitHub not the one its profile rules out.
    let kept: Value = sqlx::query_scalar("SELECT worker_guarantees FROM executions WHERE id = $1")
        .bind(execution)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept["codeHosts"]["gitlab"], current["codeHosts"]["gitlab"]);
    assert_eq!(
        kept["codeHosts"]["github"],
        json!(["check_receipts", "exact_review", "write_receipts"])
    );
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(execution)
        .execute(&pool)
        .await
        .unwrap();

    // A worker launched for one execution declares when it fetches the context. One
    // that does not cover GitLab is handed nothing, and the run ends with the reason.
    let (launched_token, token_id) =
        profile_worker_token(&app, None, &format!("launched-{unique}")).await;
    let (_, second) = start_policy_item(&app, team, &format!("{project}#32")).await;
    store
        .claim_execution_for_launch(second, "launched", token_id)
        .await
        .unwrap()
        .unwrap();
    let (status, body) = send(
        &app.router,
        context_declaring(&launched_token, second, Some(receipts_only)),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("does not guarantee broker_only_writes.")
            && message.contains("Nothing was run"),
        "{message}"
    );
    for key in ["spec", "env", "grants", "execution"] {
        assert!(body.get(key).is_none(), "{body}");
    }
    let state: String = sqlx::query_scalar("SELECT status FROM executions WHERE id = $1")
        .bind(second)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "failed");
    // None of this wrote to GitLab.
    assert!(gitlab.writes().is_empty());
}

/// #703: a worker started for one execution never sends a claim. It declares when it
/// fetches the execution's context, and one that does not cover the policy is handed
/// nothing: the run ends with the reason before any credential or task leaves.
#[tokio::test]
async fn a_launched_worker_that_does_not_cover_the_policy_is_handed_nothing() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;

    let pool = raw_pool().await;
    let (team, _, first) = github_policy_run(&app, "acme/app#21").await;
    let (token, token_id) = profile_worker_token(&app, None, "launched").await;
    let receipts_only = json!({"version": 2, "codeHosts": {
        "github": ["check_receipts", "exact_review", "write_receipts"]}});

    for (execution, declared, lacks) in [
        (
            first,
            None,
            "check_receipts, exact_review, write_receipts and broker_only_writes",
        ),
        (
            start_policy_item(&app, team, "acme/app#22").await.1,
            Some(receipts_only),
            "broker_only_writes",
        ),
    ] {
        store
            .claim_execution_for_launch(execution, "launched", token_id)
            .await
            .unwrap()
            .unwrap();
        let (status, body) =
            send(&app.router, context_declaring(&token, execution, declared)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(&format!("does not guarantee {lacks}."))
                && message.contains("Nothing was run"),
            "{message}"
        );
        // Nothing of the execution was handed out with the refusal.
        for key in ["spec", "env", "grants", "execution"] {
            assert!(body.get(key).is_none(), "{body}");
        }
        let (state, error): (String, Value) =
            sqlx::query_as("SELECT status, error FROM executions WHERE id = $1")
                .bind(execution)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(state, "failed");
        assert!(
            error["message"].as_str().unwrap().contains(lacks),
            "{error}"
        );
    }

    // One that covers it gets the context, and its declaration is kept.
    let (_, covered) = start_policy_item(&app, team, "acme/app#23").await;
    store
        .claim_execution_for_launch(covered, "launched", token_id)
        .await
        .unwrap()
        .unwrap();
    let (status, body) = send(
        &app.router,
        context_declaring(&token, covered, Some(current_guarantees())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["brokerOnly"]["profile"], "supervised_change");
    assert_eq!(
        body["execution"]["workerGuarantees"],
        current_guarantees(),
        "{body}"
    );
    let (status, body) = send(
        &app.router,
        context_declaring(&token, covered, Some(current_guarantees())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Every fetch declares. With the docker driver the worker that claimed is not the
    // one whose harness runs: a container that declares nothing gets nothing, though
    // a declaration is already on record, and the run ends with the reason.
    let (status, body) = send(&app.router, context_declaring(&token, covered, None)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.get("spec").is_none() && body.get("env").is_none(),
        "{body}"
    );
    let state: String = sqlx::query_scalar("SELECT status FROM executions WHERE id = $1")
        .bind(covered)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "failed");
}

/// #703: a run under a completion policy is given no credential for its code host.
/// A team variable that `gh` reads, or one of any name mapped to a GitHub
/// connection, refuses the start. A variable whose value is the credential of a
/// GitHub connection, the run's own or another, refuses the context. Each names
/// the variable and none repeats a value.
#[tokio::test]
async fn a_policy_run_is_refused_a_code_host_credential_in_its_environment() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    const SECRET: &str = "ghp-not-a-real-credential-703";
    let (team, _) = github_outcome_fixture(&app).await;
    let mut definition = store.get_agent_team(org, team).await.unwrap().definition;
    let connection: Uuid = definition["workSource"]["connectionId"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    give_credential(&app, connection, SECRET).await;
    definition["workSource"]["completionPolicy"] = serde_json::from_str(GITHUB_CHANGE).unwrap();
    let by_name = store
        .create_env_mapping(
            org,
            None,
            "cli token",
            "",
            &json!([{"envVar": "GH_TOKEN", "value": "anything"}]),
        )
        .await
        .unwrap();
    // A second GitHub connection of the organization, with its own credential: a
    // token for the same code host, whichever connection the run is bound to.
    const OTHER: &str = "ghp-not-a-real-credential-703-other";
    let github = store
        .get_connector_by_slug(org, "github")
        .await
        .unwrap()
        .unwrap();
    let other = store
        .create_connection(
            org,
            github.id,
            &format!("second-{}", Uuid::now_v7()),
            &json!({}),
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .id;
    give_credential(&app, other, OTHER).await;
    let by_connection = store
        .create_env_mapping(
            org,
            None,
            "deploy key",
            "",
            &json!([{"envVar": "DEPLOY_KEY", "connectionId": other}]),
        )
        .await
        .unwrap();
    let by_value = store
        .create_env_mapping(
            org,
            None,
            "pasted key",
            "",
            &json!([{"envVar": "PASTED_KEY", "value": OTHER}]),
        )
        .await
        .unwrap();
    let set_mappings = |ids: Value| {
        let mut definition = definition.clone();
        definition["envMappingIds"] = ids;
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE agent_teams SET definition = $1 WHERE id = $2")
                .bind(&definition)
                .bind(team)
                .execute(&pool)
                .await
                .unwrap();
        }
    };

    // By name: refused at the start, with the fix. No run and no execution exist.
    set_mappings(json!([by_name.id])).await;
    let (status, body, item) = run_queue_item(&app, team, "acme/app#31", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("An environment mapping of the team sets GH_TOKEN")
            && message.contains("gets no GitHub credential")
            && message.contains("Remove that variable"),
        "{message}"
    );
    let runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM team_runs WHERE team_id = $1")
        .bind(team)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(runs, 0);
    let (state, reason): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM team_queue_items WHERE id = $1")
            .bind(item)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(state, "failed", "{reason:?}");
    assert!(reason.unwrap().contains("GH_TOKEN"));

    // By what it is mapped to: a variable of any name that carries the credential
    // of a GitHub connection, here not even the run's own. Refused at the start.
    set_mappings(json!([by_connection.id])).await;
    let (status, body, _) = run_queue_item(&app, team, "acme/app#34", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(
            "An environment mapping of the team sets DEPLOY_KEY to the credential of a GitHub \
             connection"
        ),
        "{message}"
    );
    let runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM team_runs WHERE team_id = $1")
        .bind(team)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(runs, 0);

    // By value: a credential pasted as a literal. Neither the name nor the mapping
    // says anything, so the start passes. The context is refused and the run fails
    // with the reason; the worker is handed nothing.
    set_mappings(json!([by_value.id])).await;
    let (_, execution) = start_policy_item(&app, team, "acme/app#32").await;
    let token = worker_token(store, org, "value-worker").await;
    let (status, body) = send(
        &app.router,
        claim_declaring(&token, "value-worker", Some(current_guarantees())),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("sets PASTED_KEY to the credential of a GitHub connection"),
        "{message}"
    );
    assert!(
        !body.to_string().contains(SECRET) && !body.to_string().contains(OTHER),
        "{body}"
    );
    let (state, error): (String, Value) =
        sqlx::query_as("SELECT status, error FROM executions WHERE id = $1")
            .bind(execution)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(state, "failed");
    assert!(error.to_string().contains("PASTED_KEY") && !error.to_string().contains(OTHER));
    let events: Vec<Value> =
        sqlx::query_scalar("SELECT data FROM execution_events WHERE execution_id = $1")
            .bind(execution)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(!json!(events).to_string().contains(OTHER));

    // The same team without a policy runs as before: the variable is handed over.
    let mut plain = definition.clone();
    plain["workSource"]
        .as_object_mut()
        .unwrap()
        .remove("completionPolicy");
    plain["envMappingIds"] = json!([by_name.id]);
    sqlx::query("UPDATE agent_teams SET definition = $1 WHERE id = $2")
        .bind(&plain)
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    let (_, unbound) = start_policy_item(&app, team, "acme/app#33").await;
    let (status, body) = send(&app.router, claim_declaring(&token, "value-worker", None)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["execution"]["execution"]["id"],
        json!(unbound.to_string())
    );
    assert_eq!(
        body["execution"]["env"],
        json!([{"envVar": "GH_TOKEN", "value": "anything"}])
    );
}

#[tokio::test]
async fn gitlab_profile_requires_opt_in_and_matching_server_at_capture() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let fixture = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;
    let policy = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":["node-test-v1"]}});
    let (team, connection) = fixture.team(&app, Some(&policy)).await;
    give_credential(&app, connection, "fixture-access").await;
    {
        let mut state = fixture.state.lock().unwrap();
        state.project_extra = Some(json!({"visibility":"private","issues_enabled":true,
          "merge_requests_enabled":true,"archived":false,
          "permissions":{"project_access":{"access_level":30},"group_access":null}}));
        state.version = Some(json!({"version":"19.6.4","enterprise":false}));
    }
    let ready = || async {
        let (status, view) = send(
            &app.router,
            get(&format!("/api/v1/agent-teams/{team}/readiness")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        view["verifiable"].clone()
    };
    assert_eq!(ready().await, false);
    sqlx::query("UPDATE connections SET config = config || $1 WHERE id = $2")
        .bind(json!({"deliveryProfile":"gitlab-ce-19.6.4-project-v1"}))
        .bind(connection)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    assert_eq!(ready().await, true);
    let (run, _) = start_policy_item(&app, team, &format!("{project}#7")).await;
    let input = app.store.get_team_run(app.org_id, run).await.unwrap().input;
    assert_eq!(
        input["gitlabDeliveryProfile"],
        "gitlab-ce-19.6.4-project-v1"
    );
    fixture.state.lock().unwrap().version = Some(json!({"version":"19.6.5","enterprise":false}));
    assert_eq!(ready().await, false);
    let (status, body, _) = run_queue_item(
        &app,
        team,
        &format!("{project}#8"),
        json!({"gitlabDeliveryProfile":"gitlab-ce-19.6.4-project-v1"}),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let other = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let input = app
        .store
        .get_team_run(app.org_id, other)
        .await
        .unwrap()
        .input;
    assert!(input.get("gitlabDeliveryProfile").is_none());
    assert!(fixture.writes().is_empty());
}

/// A worker that the claim passes over is not called eligible, whatever it declares: one
/// for another harness, one of a setup that is off or serves other agents, and one that
/// was started for a single run. A team that starts its own workers needs none online.
#[tokio::test]
async fn readiness_follows_the_claim_and_the_teams_own_workers() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let (store, org) = (&app.store, app.org_id);
    let gitlab = GitlabIntentFixture::start().await;
    let read = json!({"version":"v1","goal":{"kind":"read_only"}});
    let (team, connection) = gitlab.team(&app, Some(&read)).await;
    give_credential(&app, connection, "glpat-not-a-real-credential-997").await;
    gitlab.state.lock().unwrap().project_extra = Some(json!({"permissions": {
        "project_access": {"access_level": 20}, "group_access": null}}));
    let mut definition = store.get_agent_team(org, team).await.unwrap().definition;
    definition["connectionIds"] = json!([connection]);
    let save = |definition: Value| async move {
        sqlx::query("UPDATE agent_teams SET definition = $1 WHERE id = $2")
            .bind(&definition)
            .bind(team)
            .execute(store.pool())
            .await
            .unwrap();
    };
    save(definition.clone()).await;
    let router = std::cell::RefCell::new(app.router.clone());
    let readiness = || async {
        let router = router.borrow().clone();
        let (status, body) = send(
            &router,
            get(&format!("/api/v1/agent-teams/{team}/readiness")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    };
    let no_worker = |view: &Value| {
        view["problems"]
            .as_array()
            .unwrap()
            .iter()
            .find(|problem| problem["code"] == "no_worker")
            .cloned()
    };

    // One worker of a setup, online for the team's harness: it may take the work.
    let profile = d2_profile(&app, &format!("ready-{}", Uuid::now_v7())).await;
    let issued = orbit_security::issue_worker_token();
    let token = store
        .create_worker_token(
            org,
            Some(profile),
            "setup-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let worker = format!("setup-worker-{}", Uuid::now_v7());
    let guarantees = Some(current_guarantees());
    heartbeat_declaring(
        &app,
        &issued.token,
        &worker,
        &["git"],
        guarantees,
        json!([]),
    )
    .await;
    let set = |sql: &'static str| async move {
        sqlx::query(sql)
            .bind(profile)
            .execute(store.pool())
            .await
            .unwrap();
    };
    set("UPDATE worker_profiles SET env_mappings = '[]' WHERE id = $1").await;
    let view = readiness().await;
    assert_eq!(view["workers"][0]["eligible"], true, "{view}");
    assert_eq!(view["workers"][0]["notServed"], Value::Null, "{view}");

    // What the claim would refuse, one at a time.
    for (change, undo, why) in [
        (
            "UPDATE worker_profiles SET harness_kind = 'pi' WHERE id = $1",
            "UPDATE worker_profiles SET harness_kind = 'mock' WHERE id = $1",
            "does not run the mock harness",
        ),
        (
            "UPDATE worker_profiles SET enabled = false WHERE id = $1",
            "UPDATE worker_profiles SET enabled = true WHERE id = $1",
            "belongs to a worker setup that is turned off",
        ),
        (
            "UPDATE worker_profiles SET agent_scope = 'selected' WHERE id = $1",
            "UPDATE worker_profiles SET agent_scope = 'all' WHERE id = $1",
            "belongs to a worker setup that does not serve the team's first agent",
        ),
    ] {
        set(change).await;
        let view = readiness().await;
        assert_eq!(view["workers"][0]["eligible"], false, "{why}: {view}");
        assert_eq!(view["workers"][0]["notServed"], why, "{view}");
        let problem = no_worker(&view).expect(why);
        assert_eq!(problem["blocking"], true, "{view}");
        assert!(
            problem["message"].as_str().unwrap().contains(why),
            "{problem}"
        );
        set(undo).await;
        assert_eq!(readiness().await["workers"][0]["eligible"], true);
    }
    // A setup limited to its team does not serve another team's private agent.
    let agent: Uuid = definition["steps"][0]["agentId"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let owner = owner_user(&app).await.id;
    make_private(store, org, "agents", agent, owner).await;
    assert_eq!(readiness().await["workers"][0]["eligible"], false);
    store
        .set_resource_visibility(org, "agents", agent, "org", None)
        .await
        .unwrap();
    // Started for one other run: it never asks for work.
    let launch = store
        .create_worker_launch_with_replicas(
            org,
            profile,
            "single",
            "local",
            "image",
            Some(token.id),
            None,
            true,
            1,
        )
        .await
        .unwrap();
    store
        .set_worker_launch_single_execution(launch.id, Uuid::now_v7())
        .await
        .unwrap();
    let view = readiness().await;
    assert_eq!(
        view["workers"][0]["notServed"], "was started for one other run",
        "{view}"
    );
    assert_eq!(view["workers"][0]["eligible"], false, "{view}");

    // The team starts its own workers, so none has to be online, as long as they can be
    // started: with a launcher, and a setup that is on and runs the team's harness.
    definition["workerProfileId"] = json!(profile);
    definition["autoLaunch"] = json!(true);
    save(definition.clone()).await;
    let view = readiness().await;
    assert_eq!(no_worker(&view).unwrap()["blocking"], true, "{view}");
    let mut state = app.state.clone();
    state.launcher_url = Some("http://127.0.0.1:9".into());
    state.launcher_token = Some("launcher".into());
    *router.borrow_mut() = build_router(state);
    let view = readiness().await;
    let problem = no_worker(&view).unwrap();
    assert_eq!(problem["blocking"], false, "{view}");
    assert!(
        problem["message"]
            .as_str()
            .unwrap()
            .contains("starts a worker"),
        "{problem}"
    );
    assert_eq!(view["ready"], true, "{view}");
    for (change, undo) in [
        (
            "UPDATE worker_profiles SET enabled = false WHERE id = $1",
            "UPDATE worker_profiles SET enabled = true WHERE id = $1",
        ),
        (
            "UPDATE worker_profiles SET harness_kind = 'pi' WHERE id = $1",
            "UPDATE worker_profiles SET harness_kind = 'mock' WHERE id = $1",
        ),
        // The setup would hand the harness a token for the code host.
        (
            "UPDATE worker_profiles SET allow_glab = true WHERE id = $1",
            "UPDATE worker_profiles SET allow_glab = false WHERE id = $1",
        ),
    ] {
        set(change).await;
        let view = readiness().await;
        assert_eq!(no_worker(&view).unwrap()["blocking"], true, "{view}");
        assert_eq!(view["ready"], false, "{view}");
        set(undo).await;
    }
    definition["workerProfileId"] = json!(Uuid::now_v7());
    save(definition).await;
    let view = readiness().await;
    assert_eq!(no_worker(&view).unwrap()["blocking"], true, "{view}");
}

/// #703: an issue-only read is offered no write to its code host, and readiness says
/// before start what stands in the way: the instance, what the credential may do
/// there, which check needs which runtime and which worker may take the work. It
/// reads and never writes, and it does not repeat the credential.
#[tokio::test]
async fn gitlab_readiness_and_the_issue_only_profile() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    const SECRET: &str = "glpat-not-a-real-credential-703";
    let gitlab = GitlabIntentFixture::start().await;
    let project = GitlabIntentFixture::PROJECT;
    let read = json!({"version":"v1","goal":{"kind":"read_only"}});
    let change = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":["cargo-test-v1"]}});
    let (team, connection) = gitlab.team(&app, Some(&read)).await;
    give_credential(&app, connection, SECRET).await;
    // The connection offers reads and writes, and the team hands it to its agents.
    sqlx::query("UPDATE connections SET scopes = $1 WHERE id = $2")
        .bind(vec![
            "issues.get",
            "issues.comment",
            "repo.checkout",
            "repo.push",
            "merge_requests.create",
        ])
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    let mut definition = store.get_agent_team(org, team).await.unwrap().definition;
    definition["connectionIds"] = json!([connection]);
    let save = |definition: Value| {
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE agent_teams SET definition = $1 WHERE id = $2")
                .bind(&definition)
                .bind(team)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    save(definition.clone()).await;
    let level = |level: u64| {
        gitlab.state.lock().unwrap().project_extra = Some(json!({"permissions": {
            "project_access": {"access_level": level}, "group_access": null}}));
    };
    let readiness = || async {
        let (status, body) = send(
            &app.router,
            get(&format!("/api/v1/agent-teams/{team}/readiness")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.to_string().contains(SECRET), "{body}");
        body
    };

    // No worker yet, a Reporter token, a read-only policy.
    level(20);
    let view = readiness().await;
    assert_eq!(view["codeHost"], "gitlab");
    assert_eq!(view["host"], json!(gitlab.origin()));
    assert_eq!(view["hostConfigured"], true);
    assert_eq!(view["target"], project);
    assert_eq!(view["profile"], "issue_read");
    assert_eq!(view["permission"]["status"], "sufficient", "{view}");
    assert_eq!(view["permission"]["access"], "Reporter (20)");
    // The GitLab adapter guarantees nothing yet: said, with who owes what.
    assert_eq!(view["verifiable"], false);
    let owed = view["missingGuarantees"].as_array().unwrap();
    assert!(
        !owed.is_empty() && owed.iter().all(|m| m["owedBy"] == "adapter"),
        "{view}"
    );
    assert_eq!(view["checks"], json!([]));
    // An issue-only read is shown no write, whatever the agent's autonomy allows.
    let decisions: Vec<(&str, &str)> = view["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["capability"].as_str().unwrap(),
                c["decision"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(decisions.len(), 3);
    assert_eq!(decisions[1], ("repo.push", "deny"));
    assert_eq!(decisions[2], ("merge_requests.create", "deny"));
    assert_eq!(view["workers"], json!([]));
    let codes = problem_codes(&view);
    assert!(codes.contains(&("no_worker".into(), true)), "{view}");
    assert!(
        // The adapter's gap does not stop the work: it bounds the result.
        codes.contains(&("adapter_guarantees".into(), false)),
        "{view}"
    );
    assert_eq!(view["ready"], false);
    // Reading it wrote nothing to GitLab.
    assert!(gitlab.writes().is_empty());

    // Two workers: one clean, one whose home holds a netrc and a gh login. The
    // report is bounded: an unknown kind and an unknown code host are dropped.
    // Worker ids are unique across the shared test database.
    let run = Uuid::now_v7().simple().to_string();
    let (clean_id, reachable_id) = (format!("clean-{run}"), format!("reachable-{run}"));
    let token = worker_token(store, org, "ready-worker").await;
    let other = worker_token(store, org, "reachable-worker").await;
    heartbeat_declaring(
        &app,
        &token,
        clean_id.as_str(),
        &["git", "node"],
        Some(current_guarantees()),
        json!([]),
    )
    .await;
    let reachable = json!({"version": 2, "codeHosts": {
        "github": ["check_receipts", "exact_review", "write_receipts"],
        "gitlab": ["check_receipts", "exact_review", "write_receipts"]}});
    heartbeat_declaring(
        &app,
        &other,
        reachable_id.as_str(),
        &["git", "node", "cargo"],
        Some(reachable),
        json!([
            {"kind": "netrc", "codeHosts": ["github", "gitlab"], "location": "~/.netrc"},
            {"kind": "gh_login", "codeHosts": ["github"], "location": "~/.config/gh/hosts.yml"},
            {"kind": "keychain", "codeHosts": ["gitlab"], "location": "login"},
            {"kind": "ssh_key", "codeHosts": ["forgejo"], "location": "~/.ssh/id"}
        ]),
    )
    .await;
    let view = readiness().await;
    let workers = view["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2, "{view}");
    assert_eq!(workers[0]["workerId"], clean_id.as_str());
    assert_eq!(workers[0]["eligible"], true, "{view}");
    assert_eq!(workers[0]["version"], "9.9.9");
    assert_eq!(workers[1]["workerId"], reachable_id.as_str());
    assert_eq!(workers[1]["eligible"], false);
    assert_eq!(
        workers[1]["missingGuarantees"],
        json!(["broker_only_writes"])
    );
    // Only what reaches this code host is listed for it.
    assert_eq!(
        workers[1]["isolation"],
        json!([{"kind": "netrc", "codeHosts": ["github", "gitlab"], "location": "~/.netrc"}])
    );
    assert!(
        !problem_codes(&view)
            .iter()
            .any(|(code, _)| code == "no_worker"),
        "{view}"
    );
    // Nothing blocks any more: the work can start, and it cannot end verified.
    assert_eq!(view["ready"], true, "{view}");
    assert_eq!(view["verifiable"], false);
    // Stop revokes the worker's token: it can take no work, however recent its heartbeat (#950).
    let revoke = |revoked: bool| {
        sqlx::query(
            "UPDATE worker_tokens SET revoked_at = CASE WHEN $1 THEN now() END
             WHERE id = (SELECT token_id FROM worker_heartbeats WHERE worker_id = $2)",
        )
        .bind(revoked)
        .bind(&clean_id)
        .execute(&pool)
    };
    revoke(true).await.unwrap();
    let stopped = readiness().await;
    let clean = stopped["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|worker| worker["workerId"] == clean_id.as_str())
        .unwrap();
    assert_eq!(clean["live"], false, "{clean}");
    assert_eq!(clean["eligible"], false, "{clean}");
    assert_eq!(stopped["ready"], false, "{stopped}");
    revoke(false).await.unwrap();
    // The workers list shows the same declaration and the bounded findings.
    let (status, listed) = send(&app.router, get("/api/v1/workers")).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let reachable_view = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|worker| worker["workerId"] == reachable_id.as_str())
        .unwrap();
    assert_eq!(
        reachable_view["isolation"].as_array().unwrap().len(),
        2,
        "{listed}"
    );
    assert_eq!(
        reachable_view["guarantees"]["codeHosts"]["gitlab"],
        json!(["check_receipts", "exact_review", "write_receipts"])
    );

    // #703, an upgrade of the API before its workers: a worker of the declaration
    // version before is online. Readiness says that it is older, not that it found
    // something or declares nothing, and it is not eligible. The workers above are
    // of this version.
    let outdated_id = format!("outdated-{run}");
    let outdated = worker_token(store, org, "outdated-worker").await;
    let mut version_before = current_guarantees();
    version_before["version"] = json!(1);
    heartbeat_declaring(
        &app,
        &outdated,
        outdated_id.as_str(),
        &["git", "node"],
        Some(version_before.clone()),
        json!([]),
    )
    .await;
    let worker_view = |view: &Value, id: &str| {
        view["workers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|worker| worker["workerId"] == id)
            .cloned()
            .unwrap()
    };
    let view = readiness().await;
    let shown = worker_view(&view, &outdated_id);
    assert_eq!(shown["declaration"], "older", "{shown}");
    assert_eq!(shown["eligible"], false, "{shown}");
    assert_eq!(shown["missingGuarantees"], json!(["broker_only_writes"]));
    assert_eq!(shown["isolation"], json!([]));
    assert_eq!(worker_view(&view, &clean_id)["declaration"], "current");
    assert_eq!(worker_view(&view, &reachable_id)["declaration"], "current");

    // The run: the clean worker takes it, and its harness is offered the read only.
    let (_, execution) = start_policy_item(&app, team, &format!("{project}#7")).await;
    // The older worker asks first and is handed nothing: the run stays queued.
    let (status, body) = send(
        &app.router,
        claim_declaring(&outdated, outdated_id.as_str(), Some(version_before)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["execution"].is_null(), "{body}");
    assert_eq!(
        store.get_execution(org, execution).await.unwrap().status,
        "queued"
    );
    // Replaced by a worker of this version under the same name: eligible.
    heartbeat_declaring(
        &app,
        &outdated,
        outdated_id.as_str(),
        &["git", "node"],
        Some(current_guarantees()),
        json!([]),
    )
    .await;
    let shown = worker_view(&readiness().await, &outdated_id);
    assert_eq!(shown["declaration"], "current", "{shown}");
    assert_eq!(shown["eligible"], true, "{shown}");
    let (status, body) = send(
        &app.router,
        claim_declaring(
            &other,
            reachable_id.as_str(),
            Some(json!({"version": 2, "codeHosts": {
            "gitlab": ["check_receipts", "exact_review", "write_receipts"]}})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["execution"].is_null(), "{body}");
    let (status, body) = send(
        &app.router,
        claim_declaring(&token, clean_id.as_str(), Some(current_guarantees())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let context = &body["execution"];
    assert_eq!(context["execution"]["id"], json!(execution.to_string()));
    assert_eq!(
        context["brokerOnly"],
        json!({"codeHost": "gitlab", "profile": "issue_read"})
    );
    let binding = context["spec"]["connectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|binding| binding["connector"] == "gitlab")
        .unwrap();
    assert_eq!(
        binding["capabilities"],
        json!(["issues.get", "repo.checkout"])
    );
    let granted: Vec<&str> = context["grants"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|grant| grant["connector"] == "gitlab")
        .map(|grant| grant["capability"].as_str().unwrap())
        .collect();
    assert_eq!(granted, ["issues.get", "repo.checkout"]);
    assert!(!body.to_string().contains(SECRET), "{body}");
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(execution)
        .execute(&pool)
        .await
        .unwrap();

    // A supervised change: the same token is short of Developer, the check needs
    // cargo, and the clean worker does not have it.
    definition["workSource"]["completionPolicy"] = change.clone();
    save(definition.clone()).await;
    let view = readiness().await;
    assert_eq!(view["profile"], "supervised_change");
    assert_eq!(
        view["checks"],
        json!([{"id": "cargo-test-v1", "runtime": "cargo"}])
    );
    assert_eq!(view["permission"]["status"], "insufficient");
    assert!(
        view["permission"]["detail"]
            .as_str()
            .unwrap()
            .contains("Reporter access to acme/platform/api; this work needs Developer"),
        "{view}"
    );
    let clean = &view["workers"].as_array().unwrap()[0];
    assert_eq!(clean["workerId"], clean_id.as_str());
    assert_eq!(clean["missingTools"], json!(["cargo"]));
    assert_eq!(clean["eligible"], false);
    let codes = problem_codes(&view);
    assert!(codes.contains(&("permission".into(), true)), "{view}");
    assert!(codes.contains(&("no_worker".into(), true)), "{view}");
    // With Developer access the permission is no longer a problem, and the writes
    // are decided by the agent's autonomy again.
    level(30);
    let view = readiness().await;
    assert_eq!(view["permission"]["status"], "sufficient");
    assert_eq!(view["permission"]["access"], "Developer (30)");
    // Access a token's user has through the project's group counts as GitLab reports
    // it: the higher of the two levels, and a group role that is short stays short.
    let through_group = |group: u64| {
        gitlab.state.lock().unwrap().project_extra = Some(json!({"permissions": {
            "project_access": null, "group_access": {"access_level": group}}}));
    };
    through_group(30);
    let view = readiness().await;
    assert_eq!(view["permission"]["status"], "sufficient", "{view}");
    assert_eq!(view["permission"]["access"], "Developer (30)");
    through_group(20);
    let view = readiness().await;
    assert_eq!(view["permission"]["status"], "insufficient", "{view}");
    assert_eq!(view["permission"]["access"], "Reporter (20)");
    assert!(
        problem_codes(&view).contains(&("permission".into(), true)),
        "{view}"
    );
    gitlab.state.lock().unwrap().project_extra = Some(json!({"permissions": {
        "project_access": {"access_level": 20}, "group_access": {"access_level": 40}}}));
    let view = readiness().await;
    assert_eq!(view["permission"]["access"], "Maintainer (40)", "{view}");
    assert_eq!(view["permission"]["status"], "sufficient");
    level(30);
    // The same binding keeps its writes for a supervised change.
    let (_, execution) = start_policy_item(&app, team, &format!("{project}#8")).await;
    heartbeat_declaring(
        &app,
        &token,
        clean_id.as_str(),
        &["git", "node", "cargo"],
        Some(current_guarantees()),
        json!([]),
    )
    .await;
    let (_, body) = send(
        &app.router,
        claim_declaring(&token, clean_id.as_str(), Some(current_guarantees())),
    )
    .await;
    assert_eq!(
        body["execution"]["execution"]["id"],
        json!(execution.to_string()),
        "{body}"
    );
    assert_eq!(
        body["execution"]["brokerOnly"]["profile"],
        "supervised_change"
    );
    let binding = body["execution"]["spec"]["connectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|binding| binding["connector"] == "gitlab")
        .unwrap();
    assert_eq!(
        binding["capabilities"].as_array().unwrap().len(),
        5,
        "{body}"
    );

    // A revoked grant: GitLab refuses the token. Readiness says so and what to do.
    gitlab.state.lock().unwrap().lookup_status = Some(401);
    let view = readiness().await;
    assert_eq!(view["permission"]["status"], "refused");
    assert!(
        view["permission"]["detail"]
            .as_str()
            .unwrap()
            .contains("refused the credential (401)"),
        "{view}"
    );
    gitlab.state.lock().unwrap().lookup_status = Some(404);
    let view = readiness().await;
    assert!(
        view["permission"]["detail"]
            .as_str()
            .unwrap()
            .contains("cannot see acme/platform/api on GitLab (404)"),
        "{view}"
    );
    gitlab.state.lock().unwrap().lookup_status = None;

    // Group visibility proves no project role. Never probe outside the configured scope.
    let lookups = gitlab.state.lock().unwrap().lookups;
    let mut grouped = definition.clone();
    grouped["workSource"]
        .as_object_mut()
        .unwrap()
        .remove("project");
    grouped["workSource"]["groupId"] = json!("acme/platform");
    save(grouped.clone()).await;
    assert_eq!(readiness().await["permission"]["status"], "refused");
    assert_eq!(gitlab.state.lock().unwrap().lookups, lookups);
    sqlx::query("UPDATE connections SET config = config || $1 WHERE id = $2")
        .bind(json!({"allowedGroups":["acme/platform","42","43"]}))
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    gitlab.state.lock().unwrap().token = Some(SECRET.into());
    let view = readiness().await;
    assert_eq!(view["permission"]["status"], "unknown", "{view}");
    assert_eq!(view["permission"]["access"], "Group visible");
    gitlab.state.lock().unwrap().lookup_status = Some(401);
    assert_eq!(readiness().await["permission"]["status"], "refused");
    gitlab.state.lock().unwrap().lookup_status = None;
    for (group, expected) in [("42", "unknown"), ("43", "unreadable")] {
        grouped["workSource"]["groupId"] = json!(group);
        save(grouped.clone()).await;
        assert_eq!(readiness().await["permission"]["status"], expected);
    }
    assert_eq!(gitlab.state.lock().unwrap().lookups, lookups + 4);
    save(definition.clone()).await;

    // A credential the secret store no longer has: nothing goes to GitLab without it.
    // Readiness names the gap and an item is not started.
    let lookups = gitlab.state.lock().unwrap().lookups;
    let stored: Option<String> =
        sqlx::query_scalar("SELECT credential_ref FROM connections WHERE id = $1")
            .bind(connection)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("UPDATE connections SET credential_ref = $1 WHERE id = $2")
        .bind(orbit_security::new_secret_ref("connection"))
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    let (status, body, _) = run_queue_item(&app, team, &format!("{project}#71"), json!({})).await;
    assert_eq!(gitlab.state.lock().unwrap().lookups, lookups);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("credential is missing"),
        "{body}"
    );
    let view = readiness().await;
    assert!(
        problem_codes(&view).contains(&("host".into(), true)),
        "{view}"
    );
    assert!(view.to_string().contains("credential is missing"), "{view}");
    sqlx::query("UPDATE connections SET credential_ref = $1 WHERE id = $2")
        .bind(stored)
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();

    // A connection that names no host: nothing is resolved or sent anywhere, the
    // readiness says what to set, and an item is not started.
    let lookups = gitlab.state.lock().unwrap().lookups;
    sqlx::query("UPDATE connections SET config = '{}'::jsonb WHERE id = $1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    let view = readiness().await;
    assert_eq!(view["hostConfigured"], false);
    assert_eq!(view["host"], Value::Null);
    assert_eq!(view["permission"]["status"], "not_checked");
    assert!(
        problem_codes(&view).contains(&("host_default".into(), true)),
        "{view}"
    );
    let (status, body, _) = run_queue_item(&app, team, &format!("{project}#9"), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("the GitLab connection sets no baseUrl"),
        "{body}"
    );
    assert_eq!(gitlab.state.lock().unwrap().lookups, lookups);
    assert!(gitlab.writes().is_empty());

    // A team without a code-host source has nothing to be ready for.
    let bare = make_team(&app, vec![app.agent_id], json!({})).await;
    let (status, view) = send(
        &app.router,
        get(&format!("/api/v1/agent-teams/{bare}/readiness")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["codeHost"], Value::Null);
    assert_eq!(problem_codes(&view), [("no_work_source".to_owned(), true)]);
}

/// #703: the same readiness for GitHub, with GitHub's own words for access, and the
/// repository check of the connection kept.
#[tokio::test]
async fn github_readiness_reports_repository_access_and_scope() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    const SECRET: &str = "ghp-not-a-real-credential-703b";
    let access = Arc::new(std::sync::Mutex::new(json!({"pull": true, "push": false})));
    let seen: Arc<std::sync::Mutex<Vec<(String, String, bool)>>> = Arc::default();
    let revoked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (shared, record, gone) = (access.clone(), seen.clone(), revoked.clone());
    let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let (shared, record, gone) = (shared.clone(), record.clone(), gone.clone());
        async move {
            let authorized = request
                .headers()
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                == Some(&format!("Bearer {SECRET}"));
            record.lock().unwrap().push((
                request.method().to_string(),
                request.uri().path().to_owned(),
                authorized,
            ));
            if gone.load(std::sync::atomic::Ordering::SeqCst) {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"message": "Bad credentials"})),
                );
            }
            (
                StatusCode::OK,
                axum::Json(
                    json!({"full_name": "acme/app", "permissions": *shared.lock().unwrap()}),
                ),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let github = store
        .get_connector_by_slug(org, "github")
        .await
        .unwrap()
        .unwrap();
    let connection = store
        .create_connection(
            org,
            github.id,
            &format!("readiness-{}", Uuid::now_v7()),
            &json!({"baseUrl": format!("http://{addr}"), "allowedRepositories": ["acme/app"]}),
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .id;
    let team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": connection,
            "repository": "acme/app", "pollSeconds": 3600,
            "completionPolicy": serde_json::from_str::<Value>(GITHUB_CHANGE).unwrap()
        } }),
    )
    .await;
    let readiness = || async {
        let (status, body) = send(
            &app.router,
            get(&format!("/api/v1/agent-teams/{team}/readiness")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.to_string().contains(SECRET), "{body}");
        body
    };

    // No credential: nothing is asked of GitHub, and the gap is named.
    let view = readiness().await;
    assert_eq!(view["codeHost"], "github");
    assert_eq!(view["host"], json!(format!("http://{addr}")));
    assert_eq!(view["scope"], json!(["acme/app"]));
    assert_eq!(view["profile"], "supervised_change");
    assert_eq!(view["permission"]["status"], "not_checked");
    assert!(
        problem_codes(&view).contains(&("no_credential".into(), true)),
        "{view}"
    );
    assert!(seen.lock().unwrap().is_empty());
    // GitHub's adapter covers a version 1 policy: with a worker that declares its
    // part, nothing is missing.
    assert_eq!(view["verifiable"], true, "{view}");
    assert_eq!(view["missingGuarantees"], json!([]));
    assert_eq!(
        view["checks"],
        json!([{"id": "node-test-v1", "runtime": "node"}])
    );
    // What the broker would allow the first agent on GitHub is shown by name, as
    // for GitLab, and a supervised change is not shown the issue-only denial.
    let decisions: Vec<(&str, &str)> = view["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["capability"].as_str().unwrap(),
                c["decision"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        decisions.iter().map(|d| d.0).collect::<Vec<_>>(),
        ["issues.get", "repo.push", "pulls.create"],
        "{view}"
    );
    // Without a binding the agent has no GitHub tool at all.
    assert!(decisions.iter().all(|d| d.1 == "deny"), "{view}");
    // With the connection handed to the team's agents, the decisions are what the
    // broker would give this agent: the read is allowed, and at autonomy level 2 the
    // writes are denied by its autonomy, whatever the connection offers.
    let pool = raw_pool().await;
    sqlx::query("UPDATE connections SET scopes = $1 WHERE id = $2")
        .bind(vec![
            "issues.get",
            "repo.checkout",
            "repo.push",
            "pulls.create",
        ])
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE agent_teams SET definition = jsonb_set(definition, '{connectionIds}', $1) WHERE id = $2",
    )
    .bind(json!([connection]))
    .bind(team)
    .execute(&pool)
    .await
    .unwrap();
    let bound = readiness().await;
    assert_eq!(
        bound["capabilities"],
        json!([
            {"capability": "issues.get", "decision": "allow"},
            {"capability": "repo.push", "decision": "deny"},
            {"capability": "pulls.create", "decision": "deny"},
        ]),
        "{bound}"
    );
    // The team's agent runs on the mock harness. That is said, never passed off as
    // a run that changes something.
    assert!(
        problem_codes(&view).contains(&("mock_harness".into(), false)),
        "{view}"
    );
    assert!(
        !problem_codes(&view)
            .iter()
            .any(|(code, _)| code == "host_default"),
        "{view}"
    );

    // A connection without a baseUrl goes to the public GitHub, and readiness says
    // so. Nothing is sent there: the connection has no credential.
    let public = store
        .create_connection(
            org,
            github.id,
            &format!("readiness-public-{}", Uuid::now_v7()),
            &json!({"allowedRepositories": ["acme/app"]}),
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .id;
    let public_team = make_team(
        &app,
        vec![app.agent_id],
        json!({ "workSource": {
            "provider": "github", "enabled": true, "connectionId": public,
            "repository": "acme/app", "pollSeconds": 3600,
            "completionPolicy": serde_json::from_str::<Value>(GITHUB_CHANGE).unwrap()
        } }),
    )
    .await;
    // The host is named also when it may not be used, so what is said does not depend on
    // how, or whether, this machine resolves it.
    let mut refusing = app.state.clone();
    refusing.outbound = orbit_security::OutboundPolicy::new(true, "192.0.2.0/24").allowlist_only();
    let (status, defaulted) = send(
        &build_router(refusing),
        get(&format!("/api/v1/agent-teams/{public_team}/readiness")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{defaulted}");
    assert!(
        problem_codes(&defaulted).contains(&("host".into(), true)),
        "{defaulted}"
    );
    assert_eq!(defaulted["hostConfigured"], false, "{defaulted}");
    assert_eq!(defaulted["host"], "https://github.com", "{defaulted}");
    assert_eq!(defaulted["permission"]["status"], "not_checked");
    let notice = defaulted["problems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|problem| problem["code"] == "host_default")
        .unwrap_or_else(|| panic!("{defaulted}"));
    assert_eq!(notice["blocking"], false);
    assert!(
        notice["message"].as_str().unwrap().contains("the public"),
        "{notice}"
    );
    assert!(seen.lock().unwrap().is_empty());

    give_credential(&app, connection, SECRET).await;
    let view = readiness().await;
    assert_eq!(view["permission"]["status"], "insufficient", "{view}");
    assert_eq!(view["permission"]["access"], "pull");
    assert!(
        view["permission"]["detail"]
            .as_str()
            .unwrap()
            .contains("this work needs push"),
        "{view}"
    );
    *access.lock().unwrap() = json!({"pull": true, "push": true});
    let view = readiness().await;
    assert_eq!(view["permission"]["status"], "sufficient");
    assert_eq!(view["permission"]["access"], "push");
    // A credential GitHub reports nothing for is unknown, never assumed sufficient.
    *access.lock().unwrap() = Value::Null;
    let view = readiness().await;
    assert_eq!(view["permission"]["status"], "unknown");
    // A grant GitHub no longer accepts is named as refused, with what to do.
    revoked.store(true, std::sync::atomic::Ordering::SeqCst);
    let view = readiness().await;
    assert_eq!(view["permission"]["status"], "refused", "{view}");
    assert!(
        view["permission"]["detail"]
            .as_str()
            .unwrap()
            .contains("revoked or expired"),
        "{view}"
    );
    assert_eq!(view["ready"], false, "{view}");
    // Seeing the team does not show its connection: someone who may not see the
    // connection is told nothing of it, and GitHub is not asked on their behalf.
    store
        .set_resource_visibility(org, "connections", connection, "private", None)
        .await
        .unwrap();
    let viewer = operator(&app, &format!("readiness-{}@test.local", Uuid::now_v7())).await;
    let viewer_token = token_for(store, org, viewer.id, "readiness-viewer").await;
    let asked = seen.lock().unwrap().len();
    let (status, hidden) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/agent-teams/{team}/readiness"),
            &viewer_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{hidden}");
    assert_eq!(hidden["host"], Value::Null, "{hidden}");
    assert_eq!(hidden["scope"], json!([]), "{hidden}");
    assert_eq!(hidden["permission"]["status"], "not_checked", "{hidden}");
    assert!(
        problem_codes(&hidden).contains(&("connection_hidden".into(), false)),
        "{hidden}"
    );
    assert!(!hidden.to_string().contains(&addr.to_string()), "{hidden}");
    assert_eq!(seen.lock().unwrap().len(), asked);
    // Every request was one read of the repository, with the connection's credential.
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 4, "{seen:?}");
    assert!(seen.iter().all(|(method, path, authorized)| method == "GET"
        && path == "/repos/acme/app"
        && *authorized));

    // The preview answers for GitLab as for GitHub, and refuses another name.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/github-preview",
            json!({"agentId": app.agent_id, "codeHost": "gitlab"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["createPr"], "deny");
    let (status, _) = send(
        &app.router,
        post(
            "/api/v1/github-preview",
            json!({"agentId": app.agent_id, "codeHost": "forgejo"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

fn auto_run_source() -> orbit_api::work_sources::WorkSourceDefinition {
    serde_json::from_value(json!({
        "provider": "github",
        "enabled": true,
        "repository": "acme/issues",
        "autoRun": true,
        "maxItems": 5
    }))
    .unwrap()
}

async fn interrupted_source_claims(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = fixture.team(&app, connection, false).await;
    let team = store.get_agent_team(org, team_id).await.unwrap();

    // Window A: the process stops after the item is stored and before the label write.
    fixture.issue(1, &["ready", "keep"]);
    fixture.interrupt_claim(&app, &team, connection, 1).await;
    let item = store.list_team_queue(org, team_id, 10, None).await.unwrap();
    assert_eq!(item.len(), 1, "the stored item survives the interruption");
    assert!(
        store
            .claim_team_queue_item(org, item[0].id)
            .await
            .unwrap()
            .is_none(),
        "window A: an item whose source claim never happened must not start"
    );

    // Window B: GitHub applies the label write and the answer is lost.
    fixture.issue(2, &["ready", "keep"]);
    fixture.lose_answer_for(2);
    orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone())
        .await
        .unwrap();
    assert_eq!(fixture.labels(2), ["agent-in-progress", "keep"]);
    let items = store.list_team_queue(org, team_id, 10, None).await.unwrap();
    let keys: Vec<&str> = items
        .iter()
        .map(|item| item.external_key.as_str())
        .collect();
    assert_eq!(
        keys,
        ["acme/app#1", "acme/app#2"],
        "window B: the issue was claimed at the source, so its item must not be discarded"
    );
    // That same poll settled window A first: the issue still had its source label, so
    // the claim was written, from the labels read at that moment.
    assert_eq!(fixture.labels(1), ["agent-in-progress", "keep"]);
    assert_eq!(fixture.writes(), [1, 2]);
    // Each claim is one request to the issue itself. GitLab changes labels by name, so
    // no other label on the issue can be overwritten.
    let claim_writes = fixture.write_requests();
    if provider == "github" {
        // The claim label is added, then the ready label removed: two requests that
        // name one label each, never the list.
        let seen: Vec<(String, String, Value)> = claim_writes.clone();
        let expected: Vec<(String, String, Value)> = [1, 2]
            .into_iter()
            .flat_map(|number| {
                let labels = format!("/repos/acme/app/issues/{number}/labels");
                [
                    (
                        "POST".to_string(),
                        labels.clone(),
                        json!({"labels": ["agent-in-progress"]}),
                    ),
                    ("DELETE".to_string(), format!("{labels}/ready"), Value::Null),
                ]
            })
            .collect();
        assert_eq!(seen, expected);
    } else {
        assert_eq!(claim_writes.len(), 2);
    }
    if provider == "gitlab" {
        for (number, (method, path, body)) in [1, 2].into_iter().zip(&claim_writes) {
            assert_eq!(
                (method.as_str(), path.as_str()),
                (
                    "PUT",
                    format!("/projects/acme%2Fapp/issues/{number}").as_str()
                )
            );
            assert_eq!(
                body,
                &json!({"add_labels": "agent-in-progress", "remove_labels": "ready"})
            );
        }
    }
    assert_eq!(items[0].claim_state.as_deref(), Some("claimed"));
    // Window B's item waits: not startable by hand or by auto-run, and the operator
    // sees why.
    let lost = &items[1];
    assert_eq!(
        (
            lost.claim_state.as_deref(),
            lost.claim_attempts,
            lost.status.as_str()
        ),
        (Some("claiming"), 1, "pending")
    );
    assert!(lost.claim_error.as_deref().unwrap().contains("502"));
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/queue/{}/run", lost.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("claim at the work source is not confirmed"));
    let startable: Vec<String> = store
        .list_pending_team_queue(org, team_id, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.external_key)
        .collect();
    assert_eq!(startable, ["acme/app#1"]);
    let poll_error = store
        .get_agent_team(org, team_id)
        .await
        .unwrap()
        .last_poll_error
        .unwrap();
    assert!(
        poll_error.contains("acme/app#2 is not confirmed"),
        "{poll_error}"
    );

    // Not due yet: a poll reads the listing and nothing else.
    let reads = fixture.reads();
    orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone())
        .await
        .unwrap();
    assert_eq!(fixture.reads(), reads + 1);
    // Once due, one read of the issue confirms the claim. No second label write.
    fixture.make_claims_due(team_id).await;
    orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone())
        .await
        .unwrap();
    assert_eq!(fixture.reads(), reads + 3);
    assert_eq!(fixture.writes(), [1, 2]);
    let items = store.list_team_queue(org, team_id, 10, None).await.unwrap();
    assert_eq!(items.len(), 2);
    for item in &items {
        assert_eq!(item.claim_state.as_deref(), Some("claimed"));
        assert!(store
            .claim_team_queue_item(org, item.id)
            .await
            .unwrap()
            .is_some());
    }
    // Ordinary manual work has no source claim and starts as before.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/queue"),
            json!({ "items": [{ "externalKey": "manual-1", "payload": { "task": "by hand" } }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body[0]["claimState"].is_null(), "{body}");
    let manual = Uuid::parse_str(body[0]["id"].as_str().unwrap()).unwrap();
    assert!(store
        .claim_team_queue_item(org, manual)
        .await
        .unwrap()
        .is_some());
}

async fn unconfirmed_source_claims(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let pool = raw_pool().await;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = fixture.team(&app, connection, false).await;
    let team = store.get_agent_team(org, team_id).await.unwrap();
    let poll = || orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone());
    let item = |number: u64| {
        let store = store.clone();
        async move {
            store
                .list_team_queue(org, team_id, 50, None)
                .await
                .unwrap()
                .into_iter()
                .find(|item| item.external_key == format!("acme/app#{number}"))
        }
    };
    let decide = |id: Uuid, action: &'static str| {
        send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{team_id}/queue/{id}/claim"),
                json!({ "action": action }),
            ),
        )
    };

    // The ready label disappeared and no claim label is there: nobody can tell from
    // the source whose issue it is. The item is kept, blocked and shown.
    fixture.issue(3, &["keep"]);
    fixture.interrupt_claim(&app, &team, connection, 3).await;
    // Closed in the meantime.
    fixture.issue(4, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 4).await;
    fixture.close(4);
    poll().await.unwrap();
    let (three, four) = (item(3).await.unwrap(), item(4).await.unwrap());
    assert_eq!(three.claim_state.as_deref(), Some("ambiguous"));
    assert!(three
        .claim_error
        .as_deref()
        .unwrap()
        .contains("neither the source labels"));
    assert_eq!(four.claim_state.as_deref(), Some("ambiguous"));
    assert!(four.claim_error.as_deref().unwrap().contains("closed"));
    assert_eq!(
        fixture.writes(),
        Vec::<u64>::new(),
        "nothing is written on a guess"
    );
    let note = store
        .get_agent_team(org, team_id)
        .await
        .unwrap()
        .last_poll_error
        .unwrap();
    assert!(
        note.contains("2 queue item(s)") && note.contains("Recheck, confirm or cancel"),
        "{note}"
    );
    assert!(store
        .claim_team_queue_item(org, three.id)
        .await
        .unwrap()
        .is_none());
    // The operator confirms one and cancels the other. Neither is discarded silently.
    let (status, body) = decide(three.id, "confirm").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["claimState"], "claimed");
    assert_eq!(decide(three.id, "confirm").await.0, StatusCode::CONFLICT);
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/queue/{}/cancel", four.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(decide(four.id, "recheck").await.0, StatusCode::CONFLICT);
    assert!(store
        .claim_team_queue_item(org, three.id)
        .await
        .unwrap()
        .is_some());

    // Provider errors: one read per due check, with a growing wait, then the operator.
    fixture.issue(5, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 5).await;
    fixture.fail_reads(Some(503));
    let mut waits = Vec::new();
    for attempt in 1..=4 {
        let reads = fixture.reads();
        // The listing fails as well, so the poll reports an error; the claim check ran.
        let _ = poll().await;
        assert_eq!(
            fixture.reads(),
            reads + 2,
            "one issue read and one listing read"
        );
        let five = item(5).await.unwrap();
        assert_eq!(
            (five.claim_state.as_deref(), five.claim_attempts),
            (Some("claiming"), attempt)
        );
        waits.push((five.claim_next_at.unwrap() - chrono::Utc::now()).num_seconds() as f64 / 60.0);
        // Not due: the next poll does not read the issue.
        let _ = poll().await;
        assert_eq!(fixture.reads(), reads + 3);
        fixture.make_claims_due(team_id).await;
    }
    for (wait, expected) in waits.iter().zip([1.0, 5.0, 30.0, 120.0]) {
        assert!((wait - expected).abs() < 0.2, "{waits:?}");
    }
    let _ = poll().await;
    let five = item(5).await.unwrap();
    assert_eq!(
        (five.claim_state.as_deref(), five.claim_attempts),
        (Some("ambiguous"), 5)
    );
    assert!(five
        .claim_error
        .as_deref()
        .unwrap()
        .contains("could not read the issue"));
    // Ambiguous items are not checked again on their own.
    let reads = fixture.reads();
    let _ = poll().await;
    assert_eq!(fixture.reads(), reads + 1);
    // The operator asks for a recheck once the provider is back: the claim is written.
    fixture.fail_reads(None);
    let (status, body) = decide(five.id, "recheck").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["claimState"].as_str(), body["claimAttempts"].as_i64()),
        (Some("claiming"), Some(0))
    );
    poll().await.unwrap();
    assert_eq!(
        item(5).await.unwrap().claim_state.as_deref(),
        Some("claimed")
    );
    assert_eq!(fixture.labels(5), ["agent-in-progress"]);

    // A refusal proves nothing changed at the source: the item is withdrawn, the poll
    // does not try again, and the next poll starts over.
    fixture.issue(6, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 6).await;
    fixture.refuse_writes(Some(403));
    let writes = fixture.writes().len();
    poll().await.unwrap();
    assert!(item(6).await.is_none());
    assert_eq!(
        fixture.writes().len(),
        writes + 1,
        "one refused write in this poll"
    );
    assert_eq!(fixture.labels(6), ["ready"], "the issue is still offered");
    fixture.refuse_writes(None);
    poll().await.unwrap();
    assert_eq!(
        item(6).await.unwrap().claim_state.as_deref(),
        Some("claimed")
    );

    // Source switched off, or its connection gone: nothing is read or written, the
    // open claim stays blocked and visible, and it settles after the source is back.
    fixture.issue(7, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 7).await;
    let seven = item(7).await.unwrap();
    let definition = store.get_agent_team(org, team_id).await.unwrap().definition;
    let (reads, writes) = (fixture.reads(), fixture.writes().len());
    for (path, value) in [
        ("{workSource,enabled}", json!(false)),
        ("{workSource,connectionId}", json!(Uuid::now_v7())),
    ] {
        sqlx::query(
            "UPDATE agent_teams SET definition = jsonb_set($2, $3::text[], $4) WHERE id = $1",
        )
        .bind(team_id)
        .bind(&definition)
        .bind(path)
        .bind(&value)
        .execute(&pool)
        .await
        .unwrap();
        let changed = store.get_agent_team(org, team_id).await.unwrap();
        let _ = orbit_api::dispatcher::dispatch_team_now(&app.state, changed).await;
        assert_eq!((fixture.reads(), fixture.writes().len()), (reads, writes));
        assert_eq!(
            item(7).await.unwrap().claim_state.as_deref(),
            Some("claiming")
        );
        assert!(store
            .claim_team_queue_item(org, seven.id)
            .await
            .unwrap()
            .is_none());
    }
    sqlx::query("UPDATE agent_teams SET definition = $2 WHERE id = $1")
        .bind(team_id)
        .bind(&definition)
        .execute(&pool)
        .await
        .unwrap();
    // The source is repointed to another working connection: a claim made with the
    // first one is not settled with the second credential.
    let elsewhere = fixture.connection(&app).await;
    sqlx::query("UPDATE agent_teams SET definition = jsonb_set($2, '{workSource,connectionId}', $3) WHERE id = $1")
        .bind(team_id)
        .bind(&definition)
        .bind(json!(elsewhere))
        .execute(&pool)
        .await
        .unwrap();
    let repointed = store.get_agent_team(org, team_id).await.unwrap();
    orbit_api::dispatcher::dispatch_team_now(&app.state, repointed)
        .await
        .unwrap();
    let seven = item(7).await.unwrap();
    assert_eq!(seven.claim_state.as_deref(), Some("ambiguous"));
    assert!(seven
        .claim_error
        .as_deref()
        .unwrap()
        .contains("another connection"));
    assert_eq!(
        fixture.labels(7),
        ["ready"],
        "nothing was written with the other credential"
    );
    sqlx::query("UPDATE agent_teams SET definition = $2 WHERE id = $1")
        .bind(team_id)
        .bind(&definition)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(decide(seven.id, "recheck").await.0, StatusCode::OK);
    // A fresh state from the database alone, as after a restart: no event is needed.
    let restarted = app.state.clone();
    orbit_api::dispatcher::dispatch_team_now(&restarted, team.clone())
        .await
        .unwrap();
    assert_eq!(
        item(7).await.unwrap().claim_state.as_deref(),
        Some("claimed")
    );
}

async fn competing_pollers(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let first = fixture.team(&app, connection, false).await;
    let second = fixture.team(&app, connection, false).await;
    for number in 10..=13 {
        fixture.issue(number, &["ready"]);
    }
    let team = |id: Uuid| {
        let store = store.clone();
        async move { store.get_agent_team(org, id).await.unwrap() }
    };
    let poll = |team: orbit_store::models::AgentTeam| {
        orbit_api::dispatcher::dispatch_team_now(&app.state, team)
    };
    // Two replicas poll the first team while a third polls the second team.
    let (a, b, c) = tokio::join!(
        poll(team(first).await),
        poll(team(first).await),
        poll(team(second).await)
    );
    for result in [a, b, c] {
        result.unwrap();
    }
    let keys = |id: Uuid| {
        let store = store.clone();
        async move {
            store
                .list_team_queue(org, id, 50, None)
                .await
                .unwrap()
                .into_iter()
                .map(|item| {
                    assert_eq!(item.claim_state.as_deref(), Some("claimed"));
                    item.external_key
                })
                .collect::<Vec<_>>()
        }
    };
    let (mine, theirs) = (keys(first).await, keys(second).await);
    let mut all: Vec<String> = mine.iter().chain(&theirs).cloned().collect();
    all.sort();
    assert_eq!(
        all,
        ["acme/app#10", "acme/app#11", "acme/app#12", "acme/app#13"],
        "every issue has exactly one owner: {mine:?} {theirs:?}"
    );
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [10, 11, 12, 13], "one label write per issue");

    // Someone puts the ready label back on an issue a team still holds. The other
    // team does not take it over, and writes nothing.
    let (owner, other, held) = if mine.is_empty() {
        (second, first, theirs[0].clone())
    } else {
        (first, second, mine[0].clone())
    };
    let number: u64 = held.rsplit('#').next().unwrap().parse().unwrap();
    fixture.issue(number, &["ready", "agent-in-progress"]);
    poll(team(other).await).await.unwrap();
    assert!(!keys(other).await.contains(&held));
    assert_eq!(fixture.writes().len(), 4);
    // Once the owner gives the item up, the issue is free for the other team.
    let item = store
        .list_team_queue(org, owner, 50, None)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.external_key == held)
        .unwrap();
    // Cancelling gives the claim up at the source: the claim label goes, by name, and
    // nothing else on the issue changes (#700).
    let (status, cancelled) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{owner}/queue/{}/cancel", item.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    assert_eq!(fixture.labels(number), ["ready"]);
    assert_eq!(
        fixture.state.lock().unwrap().removals.last().cloned(),
        Some((number, "agent-in-progress".to_string()))
    );
    assert_eq!(fixture.writes().len(), 4);
    poll(team(other).await).await.unwrap();
    assert!(keys(other).await.contains(&held));
    assert_eq!(fixture.writes().len(), 5);
    // The former owner cannot revive its item while the other team holds the issue.
    for action in ["requeue", "retry"] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{owner}/queue/{}/{action}", item.id),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("another team now holds this issue"));
    }
    let item = store.get_team_queue_item(org, item.id).await.unwrap();
    assert_eq!(item.status, "cancelled");
}

/// A code host fixture for claim tests that speaks the GitHub or the GitLab issue API:
/// issues with labels, a counted label write that can lose its answer or refuse, and a
/// counted issue read. Every request is recorded, so a scenario can state its bounds.
#[derive(Clone)]
struct ClaimFixture {
    provider: &'static str,
    state: Arc<std::sync::Mutex<ClaimFixtureState>>,
    addr: Arc<std::sync::OnceLock<std::net::SocketAddr>>,
}

#[derive(Default)]
struct ClaimFixtureState {
    issues: std::collections::BTreeMap<u64, (Vec<String>, bool)>,
    /// Apply the next label write to this issue, then answer 502.
    lose_answer: Option<u64>,
    /// Answer label writes with this status without applying them.
    refuse_writes: Option<u16>,
    /// Answer every read (list and issue) with this status.
    fail_reads: Option<u16>,
    /// Hold every listing answer back this long.
    listing_delay: Option<std::time::Duration>,
    /// One entry per claim or outcome write that adds labels: GitLab's `PUT`, and on
    /// GitHub the `POST` to the issue's labels. Removals on GitHub are in `removals`.
    writes: Vec<u64>,
    /// Issue and label of every request that only removes: GitHub's `DELETE` of a
    /// label, and a GitLab `PUT` without `add_labels`.
    removals: Vec<(u64, String)>,
    /// GitHub only: apply the next `POST` of labels to this issue, then answer 502.
    lose_add_answer: Option<u64>,
    /// GitHub only: answer the removal of a label with this status without applying it.
    refuse_removals: Option<u16>,
    /// Somebody else's edit: this label is added to the issue just before the next
    /// write to it is applied (#700).
    edit_before_write: Option<(u64, String)>,
    /// The stable id of the repository or project. 4242 unless a test changes it.
    repository_id: Option<u64>,
    /// GitLab only: issues are returned without the address the instance knows them
    /// under (#700).
    hide_web_url: bool,
    /// GitHub only: answer the read of the repository with this status.
    fail_repository: Option<u16>,
    repository_reads: usize,
    /// Issue and credential of every label write, in order.
    write_tokens: Vec<(u64, String)>,
    reads: usize,
    /// Method, raw path, query and body of every request, in order.
    requests: Vec<(String, String, String, String)>,
}

impl ClaimFixture {
    /// The one repository (GitHub) or project (GitLab) the fixture serves.
    const TARGET: &'static str = "acme/app";

    fn listing_path(provider: &str) -> &'static str {
        match provider {
            "gitlab" => "/projects/acme%2Fapp/issues",
            _ => "/repos/acme/app/issues",
        }
    }

    async fn start(provider: &'static str) -> Self {
        let fixture = Self {
            provider,
            state: Arc::default(),
            addr: Arc::default(),
        };
        let shared = fixture.state.clone();
        let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let shared = shared.clone();
            async move {
                let gitlab = provider == "gitlab";
                let method = request.method().clone();
                let path = request.uri().path().to_string();
                let query = request.uri().query().unwrap_or_default().to_string();
                let credential = request
                    .headers()
                    .get(if gitlab { "private-token" } else { "authorization" })
                    .and_then(|value| value.to_str().ok())
                    .map(|value| value.trim_start_matches("Bearer ").to_string())
                    .unwrap_or_default();
                let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                    .await
                    .unwrap_or_default();
                let listing = Self::listing_path(provider);
                let delay = {
                    let mut state = shared.lock().unwrap();
                    state.requests.push((
                        method.to_string(),
                        path.clone(),
                        query.clone(),
                        String::from_utf8_lossy(&body).into_owned(),
                    ));
                    state.listing_delay.filter(|_| path == listing)
                };
                if let Some(delay) = delay {
                    tokio::time::sleep(delay).await;
                }
                let mut state = shared.lock().unwrap();
                let repository_id = state.repository_id.unwrap_or(4242);
                let hide_web_url = state.hide_web_url;
                let site = (!hide_web_url).then_some("https://example.test/acme/app");
                if gitlab && method == axum::http::Method::GET && path.eq_ignore_ascii_case("/projects/acme%2Fapp") {
                    return (StatusCode::OK, axum::Json(json!({"id":repository_id,"web_url":site})));
                }
                // GitHub: the repository itself, read once per poll that claims (#700).
                if !gitlab && method == axum::http::Method::GET && path == "/repos/acme/app" {
                    state.repository_reads += 1;
                    if let Some(status) = state.fail_repository {
                        return (
                            StatusCode::from_u16(status).unwrap(),
                            axum::Json(json!({"message": "unavailable"})),
                        );
                    }
                    return (
                        StatusCode::OK,
                        axum::Json(json!({"id": repository_id, "full_name": Self::TARGET, "html_url":site})),
                    );
                }
                let record = |number: u64, labels: &[String], closed: bool| {
                    if gitlab {
                        json!({"iid": number, "id": 9000 + number, "title": format!("t{number}"),
                            "project_id": repository_id,
                            "state": if closed { "closed" } else { "opened" },
                            "web_url": if hide_web_url { Value::Null } else { json!(format!("https://example.test/{number}")) },
                            "references": {"full": format!("{}#{number}", Self::TARGET)},
                            "labels": labels})
                    } else {
                        json!({"number": number, "title": format!("t{number}"),
                            "state": if closed { "closed" } else { "open" },
                            "html_url": format!("https://example.test/{number}"),
                            "labels": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()})
                    }
                };
                // Anything but the listing and one issue is a request the dispatcher
                // must not make.
                let number = path
                    .strip_prefix(listing)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .and_then(|number| number.parse::<u64>().ok());
                if method == axum::http::Method::GET {
                    state.reads += 1;
                    if let Some(status) = state.fail_reads {
                        return (
                            StatusCode::from_u16(status).unwrap(),
                            axum::Json(json!({"message": "unavailable"})),
                        );
                    }
                    if path == listing {
                        if gitlab {
                            for expected in [
                                "state=opened",
                                "order_by=created_at",
                                "sort=asc",
                                "per_page=50",
                                "labels=ready",
                            ] {
                                assert!(query.split('&').any(|pair| pair == expected), "{query}");
                            }
                        }
                        let listed: Vec<Value> = state
                            .issues
                            .iter()
                            .filter(|(_, (labels, closed))| {
                                !closed && labels.iter().any(|l| l == "ready")
                            })
                            .map(|(number, (labels, closed))| record(*number, labels, *closed))
                            .collect();
                        return (StatusCode::OK, axum::Json(json!(listed)));
                    }
                    let Some(number) = number else {
                        return (
                            StatusCode::NOT_FOUND,
                            axum::Json(json!({"message": format!("the fixture has no {path}")})),
                        );
                    };
                    let (labels, closed) = state.issues[&number].clone();
                    return (StatusCode::OK, axum::Json(record(number, &labels, closed)));
                }
                // Label writes. GitLab: one `PUT` with names to add and to remove.
                // GitHub: `POST …/labels` adds, `DELETE …/labels/{name}` removes one;
                // the whole list is never written (`PATCH` is not served).
                let rest = path
                    .strip_prefix(listing)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .unwrap_or_default()
                    .to_string();
                let mut parts = rest.splitn(3, '/');
                let number = parts.next().and_then(|n| n.parse::<u64>().ok());
                let (labels_path, label) = (parts.next() == Some("labels"), parts.next());
                let kind = match (gitlab, method.as_str(), labels_path, label) {
                    (true, "PUT", false, None) => Some("put"),
                    (false, "POST", true, None) => Some("add"),
                    (false, "DELETE", true, Some(_)) => Some("remove"),
                    _ => None,
                };
                let (Some(number), Some(kind)) = (number, kind) else {
                    return (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({"message": format!("the fixture has no {method} {path}")})),
                    );
                };
                let label = label.map(|l| l.replace("%20", " ").replace("%3A", ":"));
                state.write_tokens.push((number, credential));
                let only_removes = kind == "put"
                    && serde_json::from_slice::<Value>(&body)
                        .is_ok_and(|body| body.get("add_labels").is_none());
                if kind == "remove" {
                    state.removals.push((number, label.clone().unwrap()));
                } else if only_removes {
                    let body = serde_json::from_slice::<Value>(&body).unwrap();
                    let labels = body["remove_labels"].as_str().unwrap_or_default();
                    state.removals.push((number, labels.to_string()));
                } else {
                    state.writes.push(number);
                }
                let refused = match kind {
                    "remove" => state.refuse_removals.or(state.refuse_writes),
                    _ => state.refuse_writes,
                };
                if let Some(status) = refused {
                    return (
                        StatusCode::from_u16(status).unwrap(),
                        axum::Json(json!({"message": "refused"})),
                    );
                }
                if let Some((_, extra)) = state
                    .edit_before_write
                    .take_if(|(issue, _)| *issue == number)
                {
                    state.issues.get_mut(&number).unwrap().0.push(extra);
                }
                let body = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                let current = state.issues[&number].0.clone();
                let labels: Vec<String> = match kind {
                    "put" => {
                        // GitLab changes labels by name; the others stay as they are.
                        let list = |field: &str| -> Vec<String> {
                            body[field]
                                .as_str()
                                .unwrap_or_default()
                                .split(',')
                                .filter(|label| !label.is_empty())
                                .map(str::to_string)
                                .collect()
                        };
                        let (add, remove) = (list("add_labels"), list("remove_labels"));
                        let mut labels: Vec<String> = current
                            .iter()
                            .filter(|label| !remove.contains(label) && !add.contains(label))
                            .cloned()
                            .collect();
                        labels.extend(add);
                        labels
                    }
                    "add" => {
                        let mut labels = current;
                        for label in body["labels"].as_array().unwrap() {
                            let label = label.as_str().unwrap().to_string();
                            if !labels.contains(&label) {
                                labels.push(label);
                            }
                        }
                        labels
                    }
                    _ => {
                        let label = label.unwrap();
                        if !current.iter().any(|l| l.eq_ignore_ascii_case(&label)) {
                            return (
                                StatusCode::NOT_FOUND,
                                axum::Json(json!({"message": "Label does not exist"})),
                            );
                        }
                        current
                            .into_iter()
                            .filter(|l| !l.eq_ignore_ascii_case(&label))
                            .collect()
                    }
                };
                state.issues.get_mut(&number).unwrap().0 = labels;
                // The answer that is lost is the last one of a claim: GitLab's `PUT`,
                // and on GitHub the removal that follows the `POST`.
                let lost = match kind {
                    "add" => state.lose_add_answer.take_if(|n| *n == number).is_some(),
                    _ => state.lose_answer.take_if(|n| *n == number).is_some(),
                };
                if lost {
                    return (
                        StatusCode::BAD_GATEWAY,
                        axum::Json(json!({"message": "bad gateway"})),
                    );
                }
                let id = if gitlab { "iid" } else { "number" };
                (StatusCode::OK, axum::Json(json!({ id: number })))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fixture.addr.set(listener.local_addr().unwrap()).unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        fixture
    }

    async fn connection(&self, app: &TestApp) -> Uuid {
        self.connection_for(app, app.org_id, None).await
    }

    /// A connection of `org` to the fixture, with its own credential when one is named.
    async fn connection_for(&self, app: &TestApp, org: Uuid, token: Option<&str>) -> Uuid {
        self.connection_at(app, org, token, "127.0.0.1").await
    }

    /// A connection that reaches this stand-in under another name of the same machine.
    async fn connection_at(
        &self,
        app: &TestApp,
        org: Uuid,
        token: Option<&str>,
        host: &str,
    ) -> Uuid {
        let connector = app
            .store
            .get_connector_by_slug(org, self.provider)
            .await
            .unwrap()
            .unwrap();
        let credential = match token {
            Some(token) => {
                let reference = format!("secret://connection/{}", Uuid::now_v7());
                app.store
                    .put_secret(
                        Some(org),
                        &reference,
                        &orbit_security::SecretValue::new(token),
                        "claims",
                    )
                    .await
                    .unwrap();
                Some(reference)
            }
            None => None,
        };
        app.store
            .create_connection(
                org,
                connector.id,
                &format!("claims-{}", Uuid::now_v7()),
                &json!({ "baseUrl": format!("http://{host}:{}", self.addr.get().unwrap().port()) }),
                &[],
                credential.as_deref(),
                None,
            )
            .await
            .unwrap()
            .id
    }

    /// A team on the fixture's repository that only this test polls: created disabled
    /// and marked as just polled, so another test's global tick leaves it alone.
    async fn team(&self, app: &TestApp, connection: Uuid, auto_run: bool) -> Uuid {
        self.team_in(app, app.org_id, connection, auto_run).await
    }

    async fn team_for(&self, app: &TestApp, org: Uuid, connection: Uuid) -> Uuid {
        self.team_in(app, org, connection, false).await
    }

    async fn team_in(&self, app: &TestApp, org: Uuid, connection: Uuid, auto_run: bool) -> Uuid {
        let target = if self.provider == "gitlab" {
            "project"
        } else {
            "repository"
        };
        let team = app
            .store
            .create_agent_team(
                org,
                "T",
                "",
                &json!({
                    "mode": "pipeline",
                    "instructions": "do the work",
                    "steps": [{ "agentId": app.agent_id }],
                    "workSource": {
                        "provider": self.provider, "enabled": false, "connectionId": connection,
                        target: Self::TARGET, "labels": ["ready"], "maxItems": 5,
                        "pollSeconds": 86400, "autoRun": auto_run
                    }
                }),
                None,
            )
            .await
            .unwrap()
            .id;
        sqlx::query(
            "UPDATE agent_teams SET last_poll_at = now(),
             definition = jsonb_set(definition, '{workSource,enabled}', 'true') WHERE id = $1",
        )
        .bind(team)
        .execute(&raw_pool().await)
        .await
        .unwrap();
        team
    }

    /// The queue key of an issue: the same shape for both code hosts.
    fn key(&self, number: u64) -> String {
        format!("{}#{number}", Self::TARGET)
    }

    fn issue(&self, number: u64, labels: &[&str]) {
        self.state.lock().unwrap().issues.insert(
            number,
            (labels.iter().map(|l| l.to_string()).collect(), false),
        );
    }

    /// The issue's labels, sorted. Both code hosts edit them by name.
    fn labels(&self, number: u64) -> Vec<String> {
        let mut labels = self.state.lock().unwrap().issues[&number].0.clone();
        labels.sort();
        labels
    }

    /// Somebody else adds a label, now.
    fn add_label(&self, number: u64, label: &str) {
        let mut state = self.state.lock().unwrap();
        state.issues.get_mut(&number).unwrap().0.push(label.into());
    }

    /// Somebody else adds a label just before the next write to the issue is applied.
    fn edit_before_write(&self, number: u64, label: &str) {
        self.state.lock().unwrap().edit_before_write = Some((number, label.into()));
    }

    /// The id the source names for the repository (4242 when `None`), and the status
    /// GitHub answers a read of the repository with.
    fn repository(&self, id: Option<u64>, fail: Option<u16>) {
        let mut state = self.state.lock().unwrap();
        state.repository_id = id;
        state.fail_repository = fail;
    }

    fn removals(&self) -> Vec<(u64, String)> {
        self.state.lock().unwrap().removals.clone()
    }

    fn lose_answer_for(&self, number: u64) {
        self.state.lock().unwrap().lose_answer = Some(number);
    }

    fn writes(&self) -> Vec<u64> {
        self.state.lock().unwrap().writes.clone()
    }

    fn reads(&self) -> usize {
        self.state.lock().unwrap().reads
    }

    /// Method, path and body of every request that was not a read.
    fn write_requests(&self) -> Vec<(String, String, Value)> {
        self.state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|(method, ..)| method != "GET")
            .map(|(method, path, _, body)| {
                (
                    method.clone(),
                    path.clone(),
                    serde_json::from_str(body).unwrap_or(Value::Null),
                )
            })
            .collect()
    }

    fn close(&self, number: u64) {
        self.state
            .lock()
            .unwrap()
            .issues
            .get_mut(&number)
            .unwrap()
            .1 = true;
    }

    fn fail_reads(&self, status: Option<u16>) {
        self.state.lock().unwrap().fail_reads = status;
    }

    fn refuse_writes(&self, status: Option<u16>) {
        self.state.lock().unwrap().refuse_writes = status;
    }

    fn delay_listing(&self, delay: Option<std::time::Duration>) {
        self.state.lock().unwrap().listing_delay = delay;
    }

    /// Window A: store the item as the dispatcher does, then stop before the label
    /// write, as a crash or a cancelled task would.
    async fn interrupt_claim(
        &self,
        app: &TestApp,
        team: &orbit_store::models::AgentTeam,
        connection: Uuid,
        number: u64,
    ) {
        interrupt_source_claim(
            &app.store,
            team,
            connection,
            &self.key(number),
            Self::TARGET,
            number,
        )
        .await;
    }

    async fn make_claims_due(&self, team: Uuid) {
        sqlx::query(
            "UPDATE team_queue_items SET claim_next_at = now() WHERE team_id = $1 AND claim_next_at IS NOT NULL",
        )
        .bind(team)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    }
}

/// Store a source item and stop exactly before its claim is written, as a process
/// that dies there would. The claim step reports that it was reached and then never
/// finishes; a wall-clock timeout in its place raced the insert on a slow database.
async fn interrupt_source_claim(
    store: &orbit_store::Store,
    team: &orbit_store::models::AgentTeam,
    connection: Uuid,
    key: &str,
    target: &str,
    number: u64,
) {
    let (reached, at_claim) = tokio::sync::oneshot::channel::<()>();
    let payload = json!({ "task": format!("t{number}"), "number": number });
    let owner = format!("owner:{}:{key}", team.org_id);
    let claim = orbit_api::dispatcher::enqueue_then_claim(
        store,
        team,
        connection,
        key,
        &owner,
        Some(target),
        &payload,
        1,
        move || async move {
            let _ = reached.send(());
            std::future::pending::<anyhow::Result<()>>().await
        },
    );
    tokio::pin!(claim);
    tokio::select! {
        _ = &mut claim => panic!("the claim finished; it was to be interrupted"),
        stored = at_claim => stored.expect("the item was stored and its claim begun"),
    }
}

/// Polls one claim fixture team and returns the error the poll stored, if any.
async fn poll_source(app: &TestApp, org: Uuid, team: Uuid) -> Option<String> {
    let record = app.store.get_agent_team(org, team).await.unwrap();
    let _ = orbit_api::dispatcher::dispatch_team_now(&app.state, record).await;
    app.store
        .get_agent_team(org, team)
        .await
        .unwrap()
        .last_poll_error
}

async fn source_item(
    app: &TestApp,
    org: Uuid,
    team: Uuid,
    key: &str,
) -> Option<orbit_store::team_queue::TeamQueueItem> {
    app.store
        .list_team_queue(org, team, 100, None)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.external_key == key)
}

async fn cancel_source_item(app: &TestApp, team: Uuid, item: Uuid) -> Value {
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "cancelled", "{body}");
    body
}

/// Makes every waiting claim and release of a team due, as time passing would.
async fn make_claims_due(team: Uuid) {
    sqlx::query(
        "UPDATE team_queue_items SET
           claim_next_at = CASE WHEN claim_next_at IS NULL THEN NULL ELSE now() END,
           release_next_at = CASE WHEN release_next_at IS NULL THEN NULL ELSE now() END
         WHERE team_id = $1",
    )
    .bind(team)
    .execute(&raw_pool().await)
    .await
    .unwrap();
}

async fn one_owner_across_connections(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let a = fixture
        .connection_for(&app, org, Some("credential-a"))
        .await;
    let b = fixture
        .connection_for(&app, org, Some("credential-b"))
        .await;
    // Both teams start their work on their own, so a second owner would show as a
    // second run.
    let first = auto_start_team(&app, &fixture, a).await;
    let second = auto_start_team(&app, &fixture, b).await;
    for number in 20..=23 {
        fixture.issue(number, &["ready", "keep"]);
    }
    // Two replicas per team, all at the same time.
    tokio::join!(
        poll_source(&app, org, first),
        poll_source(&app, org, second),
        poll_source(&app, org, first),
        poll_source(&app, org, second)
    );
    // Database: four items for four issues, each claimed, each under a key that names
    // the organization, the instance and the repository's id, never a path or a
    // connection.
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT team_id, external_key, owner_key, claim_state FROM team_queue_items
         WHERE team_id = ANY($1) ORDER BY external_key",
    )
    .bind(vec![first, second])
    .fetch_all(&raw_pool().await)
    .await
    .unwrap();
    assert_eq!(rows.len(), 4, "{rows:?}");
    let tokens = fixture.state.lock().unwrap().write_tokens.clone();
    for (number, (team, key, owner, claim)) in (20..).zip(&rows) {
        assert_eq!((key, claim.as_str()), (&fixture.key(number), "claimed"));
        assert!(
            owner.starts_with(&format!("{org}:{provider}:http://127.0.0.1")),
            "{owner}"
        );
        assert!(owner.ends_with(&format!(":4242#{number}")), "{owner}");
        assert!(!owner.contains("acme"), "{owner}");
        assert_eq!(fixture.labels(number), ["agent-in-progress", "keep"]);
        // Every write to the issue used the credential of the team that owns it.
        let expected = if *team == first {
            "credential-a"
        } else {
            "credential-b"
        };
        let used: Vec<&str> = tokens
            .iter()
            .filter(|(issue, _)| *issue == number)
            .map(|(_, token)| token.as_str())
            .collect();
        assert!(
            !used.is_empty() && used.iter().all(|token| *token == expected),
            "{used:?}"
        );
    }
    // Stand-in: one claim per issue and nothing else. GitHub takes two requests that
    // name one label each; GitLab one request that names both.
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [20, 21, 22, 23]);
    let mut removals = fixture.removals();
    removals.sort();
    if provider == "github" {
        let ready = |number| (number, "ready".to_string());
        assert_eq!(removals, [ready(20), ready(21), ready(22), ready(23)]);
        // The repository is read at most once per poll, and only to claim.
        let reads = fixture.state.lock().unwrap().repository_reads;
        assert!((1..=4).contains(&reads), "{reads}");
    } else {
        assert!(removals.is_empty(), "{removals:?}");
        assert_eq!(fixture.state.lock().unwrap().repository_reads, 0);
    }
    // One start per issue: four runs, each attached to the one item of its issue.
    assert_eq!(started_runs(first).await + started_runs(second).await, 4);
    let started: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT owner_key) FROM team_queue_items
         WHERE team_id = ANY($1) AND status = 'running' AND team_run_id IS NOT NULL",
    )
    .bind(vec![first, second])
    .fetch_one(&raw_pool().await)
    .await
    .unwrap();
    assert_eq!(started, 4);
}

/// #700: one GitLab instance behind two addresses. The owner key names the address
/// of the connection, so it differs; the instance reports one address of its own, and
/// that is what makes the two the same.
#[tokio::test]
async fn one_gitlab_instance_behind_two_addresses_has_one_owner_per_issue() {
    let Some(mut app) = test_app_allowing_loopback().await else {
        return;
    };
    app.state.outbound = orbit_security::OutboundPolicy::new(true, "127.0.0.1,localhost");
    let org = app.org_id;
    let fixture = ClaimFixture::start("gitlab").await;
    let a = fixture
        .connection_at(&app, org, Some("credential-a"), "127.0.0.1")
        .await;
    let b = fixture
        .connection_at(&app, org, Some("credential-b"), "localhost")
        .await;
    let first = auto_start_team(&app, &fixture, a).await;
    let second = auto_start_team(&app, &fixture, b).await;
    // Both addresses reach the stand-in: an empty poll through each reports nothing.
    assert_eq!(poll_source(&app, org, first).await, None);
    assert_eq!(poll_source(&app, org, second).await, None);
    assert!(fixture.reads() >= 2);
    for number in 40..=43 {
        fixture.issue(number, &["ready", "keep"]);
    }
    // Two replicas per team, all at once, as in the test with one address.
    tokio::join!(
        poll_source(&app, org, first),
        poll_source(&app, org, second),
        poll_source(&app, org, first),
        poll_source(&app, org, second)
    );
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT team_id, external_key, owner_key, declared_key FROM team_queue_items
         WHERE team_id = ANY($1) ORDER BY external_key",
    )
    .bind(vec![first, second])
    .fetch_all(&raw_pool().await)
    .await
    .unwrap();
    // Four items for four issues, not eight.
    assert_eq!(rows.len(), 4, "{rows:?}");
    for (number, (_, key, owner, declared)) in (40..).zip(&rows) {
        assert_eq!(key, &fixture.key(number));
        // The owner key names the address the team used ...
        assert!(
            owner.contains("http://127.0.0.1:") || owner.contains("http://localhost:"),
            "{owner}"
        );
        // ... and the declared key the address the instance reports.
        assert_eq!(
            declared,
            &format!("{org}:gitlab:declared:example.test:4242#{number}")
        );
    }
    // The stand-in saw one claim per issue.
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [40, 41, 42, 43]);
    assert_eq!(started_runs(first).await + started_runs(second).await, 4);

    // An issue that the first address holds is refused through the second, with the
    // reason, and nothing is written. The ready label is put back to make it listed.
    let (owner_team, held) = (rows[0].0, 40);
    let other = if owner_team == first { second } else { first };
    fixture.add_label(held, "ready");
    // The claim label is still on it, as on every claimed issue: the reason names
    // the other address, not a label that nobody owns.
    assert!(fixture
        .labels(held)
        .contains(&"agent-in-progress".to_string()));
    let before = fixture.writes().len();
    let reason = poll_source(&app, org, other).await.unwrap_or_default();
    assert!(
        reason.contains("is not claimed: the GitLab instance reports the same address")
            && reason.contains("Use one address for one instance"),
        "{reason}"
    );
    assert_eq!(fixture.writes().len(), before, "the refused claim wrote");
    assert!(source_item(&app, org, other, &fixture.key(held))
        .await
        .is_none());

    // The same refusal when the label is gone (somebody took it off, thinking the
    // issue was free): the store refuses the item itself.
    fixture
        .state
        .lock()
        .unwrap()
        .issues
        .get_mut(&held)
        .unwrap()
        .0
        .retain(|l| l != "agent-in-progress");
    let reason = poll_source(&app, org, other).await.unwrap_or_default();
    assert!(
        reason.contains("is not claimed: the GitLab instance reports the same address"),
        "{reason}"
    );
    assert_eq!(fixture.writes().len(), before, "the refused claim wrote");
    assert!(source_item(&app, org, other, &fixture.key(held))
        .await
        .is_none());

    // An instance that does not say which address it knows an issue under is not
    // identified: its work is not claimed through any address, and the reason says so.
    fixture.state.lock().unwrap().hide_web_url = true;
    fixture.issue(44, &["ready"]);
    for team in [first, second] {
        let reason = poll_source(&app, org, team).await.unwrap_or_default();
        assert!(
            reason.contains("GitLab did not report the address it knows this issue under"),
            "{reason}"
        );
        assert!(source_item(&app, org, team, &fixture.key(44))
            .await
            .is_none());
    }
    assert_eq!(fixture.labels(44), ["ready"]);
}

async fn claims_and_releases_keep_other_labels(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let a = fixture
        .connection_for(&app, org, Some("credential-a"))
        .await;
    let b = fixture
        .connection_for(&app, org, Some("credential-b"))
        .await;
    let first = fixture.team_for(&app, org, a).await;
    let second = fixture.team_for(&app, org, b).await;
    let key = fixture.key(30);
    fixture.issue(30, &["ready", "keep"]);
    // Somebody labels the issue while the claim is on its way.
    fixture.edit_before_write(30, "urgent");
    assert_eq!(poll_source(&app, org, first).await, None);
    assert_eq!(fixture.labels(30), ["agent-in-progress", "keep", "urgent"]);

    // The ready label comes back while the first team holds the issue. The second
    // team reaches it through another connection, leaves it alone and writes nothing.
    fixture.add_label(30, "ready");
    let before = (fixture.writes().len(), fixture.removals().len());
    assert_eq!(poll_source(&app, org, second).await, None);
    assert!(source_item(&app, org, second, &key).await.is_none());
    assert_eq!((fixture.writes().len(), fixture.removals().len()), before);

    // The owner cancels while somebody else edits the issue again. The release takes
    // the claim label off and nothing else: one request that names that label.
    fixture.edit_before_write(30, "triage");
    let item = source_item(&app, org, first, &key).await.unwrap();
    let cancelled = cancel_source_item(&app, first, item.id).await;
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    assert!(cancelled.get("releaseError").is_none(), "{cancelled}");
    assert_eq!(fixture.labels(30), ["keep", "ready", "triage", "urgent"]);
    let release = fixture.write_requests().last().cloned().unwrap();
    if provider == "github" {
        let path = "/repos/acme/app/issues/30/labels/agent-in-progress";
        assert_eq!(release, ("DELETE".into(), path.into(), Value::Null));
    } else {
        let body = json!({"remove_labels": "agent-in-progress"});
        assert_eq!(
            release,
            ("PUT".into(), "/projects/acme%2Fapp/issues/30".into(), body)
        );
    }
    assert_eq!(fixture.removals().last().unwrap().0, 30);
    assert_eq!(fixture.writes().len(), before.0, "a release adds nothing");

    // The issue is free: the second team claims it with its own credential.
    assert_eq!(poll_source(&app, org, second).await, None);
    let taken = source_item(&app, org, second, &key).await.unwrap();
    assert_eq!(taken.claim_state.as_deref(), Some("claimed"));
    assert_eq!(
        fixture.labels(30),
        ["agent-in-progress", "keep", "triage", "urgent"]
    );
    let last = fixture.state.lock().unwrap().write_tokens.last().cloned();
    assert_eq!(last, Some((30, "credential-b".to_string())));
    // The former owner cannot take it back, and is told no more than that.
    for action in ["requeue", "retry"] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{first}/queue/{}/{action}", item.id),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert_eq!(
            body["error"]["message"],
            "another team now holds this issue"
        );
    }
    // Cancelling the new owner's item while the label is the only thing left of the
    // old claim: its release removes the label once, the old item's never again.
    let before = fixture.removals().len();
    let cancelled = cancel_source_item(&app, second, taken.id).await;
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    assert_eq!(fixture.removals().len(), before + 1);
    assert_eq!(fixture.labels(30), ["keep", "triage", "urgent"]);

    // A release that is still waiting when another team takes the issue: the label on
    // the issue is then the new owner's, and the old item's release leaves it alone.
    fixture.issue(31, &["ready"]);
    assert_eq!(poll_source(&app, org, first).await, None);
    let key = fixture.key(31);
    let old = source_item(&app, org, first, &key).await.unwrap();
    fixture.fail_reads(Some(503));
    let cancelled = cancel_source_item(&app, first, old.id).await;
    assert_eq!(cancelled["releaseState"], "pending", "{cancelled}");
    fixture.fail_reads(None);
    let owner: String = sqlx::query_scalar("SELECT owner_key FROM team_queue_items WHERE id = $1")
        .bind(old.id)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    let orbit_store::team_queue::SourceEnqueue::Stored(new) = app
        .store
        .enqueue_source_item(org, second, b, &key, &owner, None, &json!({}), 1)
        .await
        .unwrap()
    else {
        panic!("the issue is free once its owner is cancelled");
    };
    assert!(app.store.confirm_source_claim(new.id).await.unwrap());
    let before = fixture.write_requests().len();
    make_claims_due(first).await;
    poll_source(&app, org, first).await;
    let old = source_item(&app, org, first, &key).await.unwrap();
    assert_eq!(old.release_state.as_deref(), Some("released"));
    assert_eq!(fixture.write_requests().len(), before, "nothing is removed");
    assert_eq!(fixture.labels(31), ["agent-in-progress"]);
    assert_eq!(started_runs(first).await + started_runs(second).await, 0);
}

/// The work ledger's pass over the queue (#739), run in the middle of a scenario
/// with a real claim on a source: it sends the source nothing, changes no row of the
/// team's queue, and leaves every item with a record that says what the queue says.
async fn ledger_follows(app: &TestApp, fixture: &ClaimFixture, team: Uuid) {
    let pool = app.store.pool();
    let queue = || async {
        sqlx::query_scalar::<_, Value>(
            "SELECT COALESCE(jsonb_agg(to_jsonb(q) ORDER BY q.id), '[]'::jsonb) \
             FROM team_queue_items q WHERE q.team_id = $1",
        )
        .bind(team)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let (before, sent) = (queue().await, fixture.state.lock().unwrap().requests.len());
    // A pass takes a bounded number of items, oldest first, and other tests of this
    // suite leave ended items in the same database: as many passes as it takes.
    for _ in 0..50 {
        orbit_api::work_runs::follow_queues_with(&app.state, true)
            .await
            .unwrap();
        let unrecorded: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM team_queue_items q WHERE q.team_id = $1 AND NOT EXISTS \
             (SELECT 1 FROM work_items w WHERE w.queue_item_id = q.id)",
        )
        .bind(team)
        .fetch_one(pool)
        .await
        .unwrap();
        if unrecorded == 0 {
            break;
        }
    }
    assert_eq!(
        before,
        queue().await,
        "the pass writes nothing of the queue"
    );
    assert_eq!(
        sent,
        fixture.state.lock().unwrap().requests.len(),
        "and sends the source nothing"
    );
    type Row = (
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT q.external_key, q.status, q.recovery_hold, w.state, w.outcome \
             FROM team_queue_items q LEFT JOIN work_items w ON w.queue_item_id = q.id \
             WHERE q.team_id = $1",
    )
    .bind(team)
    .fetch_all(pool)
    .await
    .unwrap();
    assert!(!rows.is_empty());
    // One record for each item, however often the source was polled and the pass
    // ran: the same issue read again is the same item and the same work.
    let (items, keys): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(DISTINCT external_key) FROM team_queue_items WHERE team_id = $1",
    )
    .bind(team)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((items, keys), (rows.len() as i64, rows.len() as i64));
    for (key, status, hold, state, outcome) in rows {
        let expected = match (status.as_str(), hold.is_some()) {
            ("running", _) => ("active", None),
            ("succeeded", _) => ("settled", Some("completed")),
            (_, true) => ("uncertain", None),
            ("pending", _) => ("blocked", None),
            (ended, _) => ("settled", Some(ended)),
        };
        assert_eq!(
            (state.as_deref(), outcome.as_deref()),
            (Some(expected.0), expected.1),
            "{key}: {status}, hold {hold:?}"
        );
    }
}

async fn cancelled_claims(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let org = app.org_id;
    let store = &app.store;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture
        .connection_for(&app, org, Some("credential-a"))
        .await;
    let team = fixture.team_for(&app, org, connection).await;
    let record = store.get_agent_team(org, team).await.unwrap();
    let shared = &app;
    let item = |number: u64| {
        let key = fixture.key(number);
        async move { source_item(shared, org, team, &key).await.unwrap() }
    };
    let claim_removals = || {
        let mut issues: Vec<u64> = fixture
            .removals()
            .into_iter()
            .filter(|(_, label)| label == "agent-in-progress")
            .map(|(issue, _)| issue)
            .collect();
        issues.sort();
        issues
    };

    // 40: cancelled while the claim is being written. Nothing is on the issue yet, so
    // there is nothing to give up: one read, no write.
    fixture.issue(40, &["ready"]);
    interrupt_source_claim(
        store,
        &record,
        connection,
        &fixture.key(40),
        ClaimFixture::TARGET,
        40,
    )
    .await;
    let reads = fixture.reads();
    let cancelled = cancel_source_item(&app, team, item(40).await.id).await;
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    assert_eq!(fixture.reads(), reads + 1);
    assert!(fixture.write_requests().is_empty());
    // The write lands after all and is confirmed late. The label it left is taken off
    // at the next poll.
    fixture.issue(40, &["agent-in-progress", "keep"]);
    assert!(store.confirm_source_claim(item(40).await.id).await.unwrap());
    assert_eq!(item(40).await.release_state.as_deref(), Some("pending"));
    poll_source(&app, org, team).await;
    assert_eq!(item(40).await.release_state.as_deref(), Some("released"));
    assert_eq!(fixture.labels(40), ["keep"]);
    assert_eq!(claim_removals(), [40]);

    ledger_follows(&app, &fixture, team).await;
    // 41: the claim was written but its answer was lost, so it is not confirmed. The
    // label may be somebody else's: it stays, and the operator is told why.
    fixture.issue(41, &["ready"]);
    fixture.lose_answer_for(41);
    poll_source(&app, org, team).await;
    assert_eq!(item(41).await.claim_state.as_deref(), Some("claiming"));
    assert_eq!(fixture.labels(41), ["agent-in-progress"]);
    let cancelled = cancel_source_item(&app, team, item(41).await.id).await;
    assert_eq!(cancelled["releaseState"], "kept", "{cancelled}");
    assert!(
        cancelled["releaseError"]
            .as_str()
            .unwrap()
            .contains("never confirmed"),
        "{cancelled}"
    );
    assert_eq!(fixture.labels(41), ["agent-in-progress"]);
    assert_eq!(claim_removals(), [40]);

    ledger_follows(&app, &fixture, team).await;
    // 42 to 45 are claimed and confirmed.
    for number in 42..=45 {
        fixture.issue(number, &["ready", "keep"]);
    }
    poll_source(&app, org, team).await;
    for number in 42..=45 {
        assert_eq!(item(number).await.claim_state.as_deref(), Some("claimed"));
    }

    ledger_follows(&app, &fixture, team).await;
    // 42: the source is down when the item is cancelled. The cancellation stands, the
    // release waits, and a later poll (a restart changes nothing: the state is in the
    // database) finishes it.
    fixture.fail_reads(Some(503));
    let cancelled = cancel_source_item(&app, team, item(42).await.id).await;
    assert_eq!(cancelled["releaseState"], "pending", "{cancelled}");
    assert!(
        cancelled["releaseError"].as_str().unwrap().contains("503"),
        "{cancelled}"
    );
    assert_eq!(fixture.labels(42), ["agent-in-progress", "keep"]);
    // Not before its wait is over.
    fixture.fail_reads(None);
    poll_source(&app, org, team).await;
    assert_eq!(item(42).await.release_state.as_deref(), Some("pending"));
    make_claims_due(team).await;
    poll_source(&app, org, team).await;
    let released = item(42).await;
    assert_eq!(
        (released.release_state.as_deref(), released.release_error),
        (Some("released"), None)
    );
    assert_eq!(fixture.labels(42), ["keep"]);
    assert_eq!(claim_removals(), [40, 42]);
    ledger_follows(&app, &fixture, team).await;
    // The item is requeued, and somebody else puts a claim label on the issue. That
    // label was never this item's: cancelling again reads and removes nothing.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{}/requeue", released.id),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["status"].as_str(), body["claimState"].as_str()),
        (Some("pending"), Some("claimed"))
    );
    fixture.issue(42, &["agent-in-progress", "keep"]);
    let requests = fixture.state.lock().unwrap().requests.len();
    let cancelled = cancel_source_item(&app, team, released.id).await;
    assert!(cancelled.get("releaseState").is_none(), "{cancelled}");
    assert_eq!(fixture.state.lock().unwrap().requests.len(), requests);
    assert_eq!(fixture.labels(42), ["agent-in-progress", "keep"]);

    ledger_follows(&app, &fixture, team).await;
    // 43: the source refuses the removal. Asking again would not change that.
    if provider == "github" {
        fixture.state.lock().unwrap().refuse_removals = Some(403);
    } else {
        fixture.refuse_writes(Some(403));
    }
    let cancelled = cancel_source_item(&app, team, item(43).await.id).await;
    assert_eq!(cancelled["releaseState"], "kept", "{cancelled}");
    assert!(
        cancelled["releaseError"]
            .as_str()
            .unwrap()
            .starts_with("the source refused to remove the label"),
        "{cancelled}"
    );
    assert_eq!(fixture.labels(43), ["agent-in-progress", "keep"]);
    fixture.state.lock().unwrap().refuse_removals = None;
    fixture.refuse_writes(None);

    ledger_follows(&app, &fixture, team).await;
    // 44: the source stays down. The release is tried a bounded number of times, then
    // the label is kept for the operator.
    fixture.fail_reads(Some(503));
    cancel_source_item(&app, team, item(44).await.id).await;
    let tries = orbit_store::team_queue::RELEASE_BACKOFF_MINUTES.len();
    for attempt in 0..tries {
        assert_eq!(
            item(44).await.release_state.as_deref(),
            Some("pending"),
            "{attempt}"
        );
        make_claims_due(team).await;
        poll_source(&app, org, team).await;
    }
    let kept = item(44).await;
    assert_eq!(kept.release_state.as_deref(), Some("kept"));
    assert!(kept.release_error.unwrap().contains("503"));
    let reads = fixture.reads();
    make_claims_due(team).await;
    poll_source(&app, org, team).await;
    fixture.fail_reads(None);
    // Decided: no further read of that issue (the poll's listing is the one read).
    assert_eq!(fixture.reads(), reads + 1);
    assert_eq!(fixture.labels(44), ["agent-in-progress", "keep"]);

    ledger_follows(&app, &fixture, team).await;
    // 45: somebody already took the claim label off. Nothing to write.
    fixture.issue(45, &["keep"]);
    let cancelled = cancel_source_item(&app, team, item(45).await.id).await;
    assert_eq!(cancelled["releaseState"], "released", "{cancelled}");
    ledger_follows(&app, &fixture, team).await;
    // Over the whole scenario the claim label was asked off three issues: 40 and 42
    // (released) and 43 (refused).
    assert_eq!(claim_removals(), [40, 42, 43]);

    // An item that never had a claim has no release, and none of this started a run.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue"),
            json!({ "items": [{ "externalKey": "manual-1", "payload": { "task": "by hand" } }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let manual = source_item(&app, org, team, "manual-1").await.unwrap();
    let cancelled = cancel_source_item(&app, team, manual.id).await;
    assert!(cancelled.get("releaseState").is_none(), "{cancelled}");
    assert_eq!(started_runs(team).await, 0);
    ledger_follows(&app, &fixture, team).await;
}

/// Team runs started for a team: the attempts that actually began.
async fn started_runs(team: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id = $1")
        .bind(team)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap()
}

/// Key, status, claim state and whether a run is attached, for every item of a team.
async fn queue_states(app: &TestApp, team: Uuid) -> Vec<(String, String, Option<String>, bool)> {
    let mut items: Vec<_> = app
        .store
        .list_team_queue(app.org_id, team, 100, None)
        .await
        .unwrap()
        .into_iter()
        .map(|item| {
            (
                item.external_key,
                item.status,
                item.claim_state,
                item.team_run_id.is_some(),
            )
        })
        .collect();
    items.sort();
    items
}

/// A claim fixture team that starts work on its own, as its owner.
async fn auto_start_team(app: &TestApp, fixture: &ClaimFixture, connection: Uuid) -> Uuid {
    let team = fixture.team(app, connection, true).await;
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            &format!("autostart-{}@test.local", Uuid::now_v7()),
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    app.store
        .assign_resource_owner(app.org_id, "agent_teams", team, owner.id)
        .await
        .unwrap();
    team
}

async fn automatic_start(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = auto_start_team(&app, &fixture, connection).await;
    let team = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    let poll = || orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone());
    let state = |key: u64, status: &str, claim: &str, run: bool| {
        (
            fixture.key(key),
            status.to_string(),
            Some(claim.to_string()),
            run,
        )
    };

    // One clean claim, and one whose answer is lost after the source applied it.
    fixture.issue(30, &["ready"]);
    fixture.issue(31, &["ready"]);
    fixture.lose_answer_for(31);
    poll().await.unwrap();
    assert_eq!(
        queue_states(&app, team_id).await,
        [
            state(30, "running", "claimed", true),
            state(31, "pending", "claiming", false)
        ]
    );
    assert_eq!(started_runs(team_id).await, 1);
    // Polling again before the check is due starts nothing.
    poll().await.unwrap();
    assert_eq!(started_runs(team_id).await, 1);

    // A claim interrupted before its label write is settled first and then started;
    // the lost answer is still waiting.
    fixture.issue(32, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 32).await;
    assert_eq!(started_runs(team_id).await, 1);
    poll().await.unwrap();
    assert_eq!(
        queue_states(&app, team_id).await,
        [
            state(30, "running", "claimed", true),
            state(31, "pending", "claiming", false),
            state(32, "running", "claimed", true)
        ]
    );
    assert_eq!(started_runs(team_id).await, 2);

    // Once due, one read confirms the lost claim and the same poll starts it.
    fixture.make_claims_due(team_id).await;
    poll().await.unwrap();
    assert_eq!(
        queue_states(&app, team_id).await,
        [
            state(30, "running", "claimed", true),
            state(31, "running", "claimed", true),
            state(32, "running", "claimed", true)
        ]
    );
    assert_eq!(started_runs(team_id).await, 3);
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [30, 31, 32], "one label write per issue");
    for number in [30, 31, 32] {
        assert_eq!(fixture.labels(number), ["agent-in-progress"]);
    }
    // Nothing further happens on later polls.
    poll().await.unwrap();
    assert_eq!(started_runs(team_id).await, 3);
    assert_eq!(fixture.writes().len(), 3);
}

async fn scan_time_budget(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = fixture.team(&app, connection, false).await;
    let team = store.get_agent_team(org, team_id).await.unwrap();
    let within = |budget: u64| {
        orbit_api::dispatcher::dispatch_team_within(
            &app.state,
            team.clone(),
            std::time::Duration::from_millis(budget),
        )
    };
    let after = || async {
        let team = store.get_agent_team(org, team_id).await.unwrap();
        (
            team.last_poll_error.unwrap_or_default(),
            team.work_source_page,
        )
    };

    // The listing answers after the budget has passed: the page was read, and the
    // claim that would follow is not started. The budget also has to cover what a
    // poll does before it asks for the page (reading the connection and its
    // credential); with 100 ms a loaded CI runner spent it there and read nothing.
    fixture.issue(40, &["ready"]);
    fixture.delay_listing(Some(std::time::Duration::from_millis(1500)));
    within(1000).await.unwrap();
    assert_eq!((fixture.reads(), fixture.writes().len()), (1, 0));
    assert!(queue_states(&app, team_id).await.is_empty());
    let (note, cursor) = after().await;
    assert!(
        note.contains("ran out of time on page 1 after 1 records") && note.contains("next poll"),
        "{note}"
    );
    assert_eq!(cursor, 1);

    // No time at all: nothing is requested, and a claim that is due is not checked.
    fixture.delay_listing(None);
    fixture.issue(41, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 41).await;
    within(0).await.unwrap();
    assert_eq!((fixture.reads(), fixture.writes().len()), (1, 0));
    let (note, cursor) = after().await;
    assert!(note.contains("Inspected 0 records on 0 pages"), "{note}");
    assert_eq!(cursor, 1);
    assert_eq!(
        queue_states(&app, team_id).await,
        [(
            fixture.key(41),
            "pending".to_string(),
            Some("claiming".to_string()),
            false
        )]
    );

    // The next poll with the normal budget does the work that was left.
    orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone())
        .await
        .unwrap();
    let states = queue_states(&app, team_id).await;
    assert_eq!(
        states
            .iter()
            .map(|(key, _, claim, _)| (key.clone(), claim.clone()))
            .collect::<Vec<_>>(),
        [
            (fixture.key(40), Some("claimed".to_string())),
            (fixture.key(41), Some("claimed".to_string()))
        ]
    );
    let mut writes = fixture.writes();
    writes.sort();
    assert_eq!(writes, [40, 41]);
    assert_eq!(after().await, (String::new(), 1));
}

async fn lost_access(provider: &'static str) {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let fixture = ClaimFixture::start(provider).await;
    let connection = fixture.connection(&app).await;
    let team_id = auto_start_team(&app, &fixture, connection).await;
    let team = store.get_agent_team(org, team_id).await.unwrap();
    let poll = || orbit_api::dispatcher::dispatch_team_now(&app.state, team.clone());
    let note = || async {
        store
            .get_agent_team(org, team_id)
            .await
            .unwrap()
            .last_poll_error
            .unwrap_or_default()
    };

    // The credential may still list issues but no longer change them.
    fixture.issue(50, &["ready"]);
    fixture.refuse_writes(Some(403));
    poll().await.unwrap();
    assert!(
        queue_states(&app, team_id).await.is_empty(),
        "a refused claim leaves no item behind"
    );
    assert_eq!(fixture.labels(50), ["ready"]);
    assert!(note().await.contains("403"), "{}", note().await);
    assert_eq!(started_runs(team_id).await, 0);

    // The project is hidden from the credential altogether: reads and writes answer
    // 404. An open claim stays blocked, with a bounded number of requests.
    fixture.issue(51, &["ready"]);
    fixture.interrupt_claim(&app, &team, connection, 51).await;
    fixture.refuse_writes(Some(404));
    fixture.fail_reads(Some(404));
    let (reads, writes) = (fixture.reads(), fixture.writes().len());
    let polled = poll().await;
    assert_eq!(
        (fixture.reads(), fixture.writes().len()),
        (reads + 2, writes),
        "one issue read and one listing read, no write: {polled:?} {}",
        note().await
    );
    let items = store.list_team_queue(org, team_id, 10, None).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0].claim_state.as_deref(), items[0].claim_attempts),
        (Some("claiming"), 1)
    );
    assert!(items[0]
        .claim_error
        .as_deref()
        .unwrap()
        .contains("could not read the issue"));
    assert!(store
        .claim_team_queue_item(org, items[0].id)
        .await
        .unwrap()
        .is_none());
    assert_eq!(started_runs(team_id).await, 0);

    // Access is restored: both issues are claimed, confirmed and only then started.
    fixture.refuse_writes(None);
    fixture.fail_reads(None);
    fixture.make_claims_due(team_id).await;
    poll().await.unwrap();
    let states = queue_states(&app, team_id).await;
    assert_eq!(
        states,
        [50, 51].map(|number| (
            fixture.key(number),
            "running".to_string(),
            Some("claimed".to_string()),
            true
        ))
    );
    assert_eq!(started_runs(team_id).await, 2);
}

/// #699: a counting GitLab stand-in with several projects, served under `/api/v4` as
/// the real API is. It records every listing (scope and page) and every label write
/// (project and IID), and refuses a path whose project or group is not one encoded
/// segment.
#[derive(Clone, Default)]
struct GitlabSource {
    state: Arc<std::sync::Mutex<GitlabSourceState>>,
    addr: Arc<std::sync::OnceLock<std::net::SocketAddr>>,
}

#[derive(Default)]
struct GitlabSourceState {
    /// In creation order: project path, IID, labels, and whether the record carries
    /// its project reference.
    records: Vec<(String, u64, Vec<String>, bool)>,
    /// Numeric project ids GitLab accepts in place of a path.
    project_ids: std::collections::BTreeMap<String, String>,
    /// Scope (`groups/<path>` or `projects/<path or id>`) and page of every listing.
    listings: Vec<(String, u32)>,
    /// Project as addressed, IID, added and removed labels of every label write.
    writes: Vec<(String, u64, String, String)>,
    /// Project as addressed and IID of every single-issue read.
    reads: Vec<(String, u64)>,
    /// Answer listings with this status and these headers.
    throttle: Option<(u16, Vec<(&'static str, &'static str)>)>,
    ignore_page: bool,
    requests: usize,
}

/// A stable id per project path, as GitLab's issue records carry it (`project_id`).
fn project_id(path: &str) -> u64 {
    1 + path.bytes().fold(0u64, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as u64)
    }) % 1_000_000
}

impl GitlabSource {
    async fn start() -> Self {
        let fixture = Self::default();
        let shared = fixture.state.clone();
        let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let shared = shared.clone();
            async move {
                use axum::response::IntoResponse;
                let method = request.method().clone();
                let path = request.uri().path().to_string();
                let query = request.uri().query().unwrap_or_default().to_string();
                let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                    .await
                    .unwrap_or_default();
                let mut state = shared.lock().unwrap();
                state.requests += 1;
                let decode = |value: &str| value.replace("%2F", "/").replace("%2C", ",");
                let missing = || {
                    (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({"message": format!("404 no {method} {path}")})),
                    )
                        .into_response()
                };
                let Some(rest) = path.strip_prefix("/api/v4/") else {
                    return missing();
                };
                // `<kind>/<one encoded segment>/issues[/<iid>]`: a nested path that is
                // not encoded has more segments and is refused, as GitLab would.
                let segments: Vec<&str> = rest.split('/').collect();
                let (kind, scope, iid) = match segments.as_slice() {
                    [kind @ ("groups" | "projects"), scope, "issues"] => (*kind, decode(scope), None),
                    ["projects", scope, "issues", iid] => {
                        ("projects", decode(scope), iid.parse::<u64>().ok())
                    }
                    _ => return missing(),
                };
                let project = state
                    .project_ids
                    .get(&scope)
                    .cloned()
                    .unwrap_or_else(|| scope.clone());
                if let Some(iid) = iid {
                    let Some(at) = state
                        .records
                        .iter()
                        .position(|record| record.0 == project && record.1 == iid)
                    else {
                        return missing();
                    };
                    if method == axum::http::Method::PUT {
                        let body = serde_json::from_slice::<Value>(&body).unwrap();
                        let field = |name: &str| body[name].as_str().unwrap_or_default().to_string();
                        let (add, remove) = (field("add_labels"), field("remove_labels"));
                        let labels = &mut state.records[at].2;
                        labels.retain(|label| !remove.split(',').any(|removed| removed == label));
                        for label in add.split(',').filter(|label| !label.is_empty()) {
                            if !labels.iter().any(|existing| existing == label) {
                                labels.push(label.to_string());
                            }
                        }
                        state.writes.push((scope, iid, add, remove));
                        return axum::Json(json!({"iid": iid})).into_response();
                    }
                    state.reads.push((scope, iid));
                    let record = &state.records[at];
                    return axum::Json(json!({"iid": iid, "state": "opened", "title": "t",
                        "project_id": project_id(&record.0),
                        "labels": record.2, "references": {"full": format!("{}#{iid}", record.0)}}))
                    .into_response();
                }
                let value = |name: &str| {
                    query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
                        .map(decode)
                        .unwrap_or_default()
                };
                assert_eq!(
                    (value("state"), value("order_by"), value("sort"), value("per_page")),
                    ("opened".into(), "created_at".into(), "asc".into(), "50".into()),
                    "{query}"
                );
                let page: u32 = value("page").parse().unwrap();
                state.listings.push((format!("{kind}/{scope}"), page));
                if let Some((status, headers)) = state.throttle.clone() {
                    let mut response = (
                        StatusCode::from_u16(status).unwrap(),
                        axum::Json(json!({"message": "Retry later"})),
                    )
                        .into_response();
                    for (name, value) in headers {
                        response
                            .headers_mut()
                            .insert(name, axum::http::HeaderValue::from_static(value));
                    }
                    return response;
                }
                let wanted: Vec<String> = value("labels")
                    .split(',')
                    .filter(|label| !label.is_empty())
                    .map(str::to_string)
                    .collect();
                let page = if state.ignore_page { 1 } else { page } as usize;
                let listed: Vec<Value> = state
                    .records
                    .iter()
                    .enumerate()
                    .filter(|(_, (path, _, labels, _))| {
                        let in_scope = if kind == "groups" {
                            path.starts_with(&format!("{scope}/"))
                        } else {
                            *path == project
                        };
                        in_scope && wanted.iter().all(|label| labels.contains(label))
                    })
                    .skip((page - 1) * 50)
                    .take(50)
                    .map(|(at, (path, iid, labels, named))| {
                        let mut record = json!({"id": 1000 + at, "iid": iid, "state": "opened",
                            "project_id": project_id(path),
                            "title": format!("{path} {iid}"), "labels": labels,
                            "web_url": format!("https://gitlab.example.test/{path}/-/issues/{iid}")});
                        if *named {
                            record["references"] = json!({"full": format!("{path}#{iid}")});
                        }
                        record
                    })
                    .collect();
                axum::Json(json!(listed)).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fixture.addr.set(listener.local_addr().unwrap()).unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        fixture
    }

    async fn connection(&self, app: &TestApp, allowed_projects: &[&str]) -> Uuid {
        let gitlab = app
            .store
            .get_connector_by_slug(app.org_id, "gitlab")
            .await
            .unwrap()
            .unwrap();
        let mut config =
            json!({ "baseUrl": format!("http://{}/api/v4", self.addr.get().unwrap()) });
        if !allowed_projects.is_empty() {
            config["allowedProjects"] = json!(allowed_projects);
        }
        app.store
            .create_connection(
                app.org_id,
                gitlab.id,
                &format!("gitlab-{}", Uuid::now_v7()),
                &config,
                &[],
                None,
                None,
            )
            .await
            .unwrap()
            .id
    }

    /// A team that only this test polls (see `ClaimFixture::team`). `target` is the
    /// `project` or `groupId` part of the work source.
    async fn team(&self, app: &TestApp, connection: Uuid, target: Value, max_items: i64) -> Uuid {
        let mut source = json!({
            "provider": "gitlab", "enabled": false, "connectionId": connection,
            "labels": ["ready"], "maxItems": max_items, "pollSeconds": 86400
        });
        for (key, value) in target.as_object().unwrap() {
            source[key] = value.clone();
        }
        let team = make_team(app, vec![app.agent_id], json!({ "workSource": source })).await;
        sqlx::query(
            "UPDATE agent_teams SET last_poll_at = now(),
             definition = jsonb_set(definition, '{workSource,enabled}', 'true') WHERE id = $1",
        )
        .bind(team)
        .execute(&raw_pool().await)
        .await
        .unwrap();
        team
    }

    fn set(&self, records: Vec<(String, u64, Vec<String>, bool)>) {
        let mut state = self.state.lock().unwrap();
        state.records = records;
        state.writes.clear();
        state.reads.clear();
    }

    fn labels(&self, project: &str, iid: u64) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .records
            .iter()
            .find(|record| record.0 == project && record.1 == iid)
            .unwrap()
            .2
            .clone()
    }

    fn writes(&self) -> Vec<(String, u64, String, String)> {
        self.state.lock().unwrap().writes.clone()
    }

    /// One poll: the listings it requested, and the team's note and cursor afterwards.
    async fn poll(&self, app: &TestApp, team: Uuid) -> (Vec<(String, u32)>, Option<String>, i32) {
        self.state.lock().unwrap().listings.clear();
        let record = app.store.get_agent_team(app.org_id, team).await.unwrap();
        orbit_api::dispatcher::dispatch_team_now(&app.state.clone(), record)
            .await
            .unwrap();
        let after = app.store.get_agent_team(app.org_id, team).await.unwrap();
        let listings = self.state.lock().unwrap().listings.clone();
        (listings, after.last_poll_error, after.work_source_page)
    }
}

async fn queue_keys(app: &TestApp, team: Uuid) -> Vec<String> {
    queue_states(app, team)
        .await
        .into_iter()
        .map(|(key, ..)| key)
        .collect()
}

/// #701: a code host that keeps each issue's labels and comments and counts every
/// request. It speaks GitHub's or GitLab's REST shapes; the scenarios are the same.
#[derive(Clone)]
struct HostComment {
    id: u64,
    author: u64,
    body: String,
    /// GitLab's note about an event, such as a label change.
    system: bool,
    /// Written long before any plan.
    old: bool,
}

#[derive(Default)]
struct IssueHostState {
    gitlab: bool,
    labels: std::collections::BTreeMap<u64, Vec<String>>,
    comments: std::collections::BTreeMap<u64, Vec<HostComment>>,
    next_id: u64,
    /// Token to account, and whether the host says so when asked.
    accounts: std::collections::HashMap<String, (u64, bool)>,
    /// `comment-lost` and `labels-lost` apply one write and lose its answer.
    /// `labels-race` lets a person add `urgent` just before one label write. The
    /// others stay until removed: `comment-refused` and `labels-refused` answer 403,
    /// `add-refused` answers 403 to a label write that adds a label, `remove-down`
    /// answers 500 to a GitHub label removal, `no-access` answers 404 to everything
    /// about an issue.
    faults: Vec<&'static str>,
    /// Comment write requests received, per issue, whatever became of them.
    posts: std::collections::BTreeMap<u64, usize>,
    /// Label write requests received: GitLab's body, or what GitHub's request named.
    label_writes: Vec<(u64, Value)>,
    /// Queries of the comment list, per issue.
    listings: Vec<(u64, String)>,
    /// Requests per issue, of any kind.
    touched: std::collections::BTreeMap<u64, usize>,
    /// Times the host was asked which account a token belongs to.
    account_reads: usize,
    /// GitLab issue requests that named the project by its path, not its id.
    by_path: usize,
    unexpected: Vec<String>,
}

#[derive(Clone)]
struct IssueHost {
    state: Arc<std::sync::Mutex<IssueHostState>>,
    addr: std::net::SocketAddr,
}

impl IssueHost {
    const WRITER: u64 = 41;
    const ROTATED: u64 = 42;
    const HIDDEN: u64 = 43;
    const STRANGER: u64 = 77;
    /// The GitLab project's id. A recorded operation names the project by it.
    const PROJECT_ID: u64 = 4712;

    async fn start(gitlab: bool) -> Self {
        let state: Arc<std::sync::Mutex<IssueHostState>> = Arc::default();
        {
            let mut state = state.lock().unwrap();
            state.gitlab = gitlab;
            state.next_id = 1000;
            for (token, account) in [
                ("token-a", (Self::WRITER, true)),
                ("token-b", (Self::ROTATED, true)),
                ("token-hidden", (Self::HIDDEN, false)),
            ] {
                state.accounts.insert(token.into(), account);
            }
        }
        let shared = state.clone();
        let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let shared = shared.clone();
            async move {
                let method = request.method().to_string();
                let path = request.uri().path().to_string();
                let query = request.uri().query().unwrap_or_default().to_string();
                // Read before the body: a borrow of the request must not outlive this.
                let token = {
                    let header = |name: &str| {
                        request
                            .headers()
                            .get(name)
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned)
                    };
                    header("private-token").or_else(|| {
                        header("authorization")
                            .and_then(|v| v.strip_prefix("Bearer ").map(str::to_owned))
                    })
                };
                let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                    .await
                    .unwrap_or_default();
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let mut guard = shared.lock().unwrap();
                let state = &mut *guard;
                let gitlab = state.gitlab;
                let answer = |status: u16, body: Value| {
                    (StatusCode::from_u16(status).unwrap(), axum::Json(body))
                };
                let account = token.as_deref().and_then(|t| state.accounts.get(t)).copied();
                let path = path.strip_prefix("/api/v4").unwrap_or(&path).to_string();
                if path == "/user" {
                    state.account_reads += 1;
                    return match account {
                        Some((id, true)) => answer(200, json!({"id": id})),
                        _ => answer(403, json!({"message": "fixture"})),
                    };
                }
                let parts: Vec<&str> = path.split('/').collect();
                let at = parts.iter().position(|part| *part == "issues");
                let expected = if gitlab {
                    let by_path = path.starts_with("/projects/acme%2Fplatform%2Fapi/issues/");
                    state.by_path += usize::from(by_path);
                    by_path || path.starts_with("/projects/4712/issues/")
                } else {
                    path.starts_with("/repos/acme/app/issues/")
                };
                let number = at
                    .and_then(|at| parts.get(at + 1))
                    .and_then(|n| n.parse::<u64>().ok());
                let (Some(at), Some(issue), true) = (at, number, expected) else {
                    state.unexpected.push(format!("{method} {path}"));
                    return answer(404, json!({"message": "fixture"}));
                };
                *state.touched.entry(issue).or_default() += 1;
                let tail = &parts[at + 2..];
                let fault = |state: &IssueHostState, name: &str| state.faults.contains(&name);
                let once = |state: &mut IssueHostState, name: &str| {
                    let had = state.faults.contains(&name);
                    state.faults.retain(|f| *f != name);
                    had
                };
                if fault(state, "no-access") {
                    return answer(404, json!({"message": "404 Not Found"}));
                }
                state
                    .labels
                    .entry(issue)
                    .or_insert_with(|| vec!["agent-in-progress".into(), "keep".into()]);
                let shown = |state: &IssueHostState| {
                    let labels = state.labels[&issue].clone();
                    if gitlab {
                        json!({"iid": issue, "labels": labels})
                    } else {
                        json!({"number": issue, "labels": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()})
                    }
                };
                let written = |comment: &HostComment| {
                    let at = if comment.old {
                        "2020-01-01T00:00:00Z".to_string()
                    } else {
                        chrono::Utc::now().to_rfc3339()
                    };
                    if gitlab {
                        json!({"id": comment.id, "body": comment.body, "system": comment.system,
                            "author": {"id": comment.author}, "created_at": at})
                    } else {
                        json!({"id": comment.id, "body": comment.body, "user": {"id": comment.author},
                            "created_at": at})
                    }
                };
                let comments = if gitlab { "notes" } else { "comments" };
                match (method.as_str(), tail) {
                    ("GET", []) => answer(200, shown(state)),
                    ("GET", [list]) if *list == comments => {
                        state.listings.push((issue, query.clone()));
                        let param = |name: &str| {
                            query
                                .split('&')
                                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                                .and_then(|value| value.parse::<usize>().ok())
                        };
                        let size = param("per_page").unwrap_or(if gitlab { 20 } else { 30 });
                        let page = param("page").unwrap_or(1);
                        let mut all = state.comments.get(&issue).cloned().unwrap_or_default();
                        if gitlab {
                            // Newest first; what was written before the plan comes last.
                            all.sort_by_key(|c| (c.old, std::cmp::Reverse(c.id)));
                        } else {
                            all.retain(|c| !c.old);
                        }
                        let listed: Vec<Value> = all
                            .iter()
                            .skip((page - 1) * size)
                            .take(size)
                            .map(written)
                            .collect();
                        answer(200, json!(listed))
                    }
                    ("POST", [list]) if *list == comments => {
                        *state.posts.entry(issue).or_default() += 1;
                        if fault(state, "comment-refused") {
                            return answer(403, json!({"message": "fixture"}));
                        }
                        state.next_id += 1;
                        let comment = HostComment {
                            id: state.next_id,
                            author: account.map(|(id, _)| id).unwrap_or(0),
                            body: body["body"].as_str().unwrap_or_default().to_owned(),
                            system: false,
                            old: false,
                        };
                        let created = written(&comment);
                        state.comments.entry(issue).or_default().push(comment);
                        if once(state, "comment-lost") {
                            return answer(502, Value::Null);
                        }
                        answer(201, created)
                    }
                    // GitLab: one request names the labels to add and to remove.
                    ("PUT", []) if gitlab => {
                        state.label_writes.push((issue, body.clone()));
                        let adds = body.get("add_labels").is_some();
                        if fault(state, "labels-refused") || (adds && fault(state, "add-refused"))
                        {
                            return answer(403, json!({"message": "fixture"}));
                        }
                        let list = |name: &str| -> Vec<String> {
                            body[name]
                                .as_str()
                                .unwrap_or_default()
                                .split(',')
                                .filter(|label| !label.is_empty())
                                .map(str::to_string)
                                .collect()
                        };
                        let (add, remove) = (list("add_labels"), list("remove_labels"));
                        let raced = once(state, "labels-race");
                        let labels = state.labels.get_mut(&issue).unwrap();
                        if raced {
                            labels.push("urgent".into());
                        }
                        labels.retain(|label| !remove.contains(label));
                        for label in add {
                            if !labels.contains(&label) {
                                labels.push(label);
                            }
                        }
                        if once(state, "labels-lost") {
                            return answer(502, Value::Null);
                        }
                        answer(200, shown(state))
                    }
                    ("POST", [labels]) if !gitlab && *labels == "labels" => {
                        state
                            .label_writes
                            .push((issue, json!({"add": body["labels"]})));
                        if fault(state, "labels-refused") || fault(state, "add-refused") {
                            return answer(403, json!({"message": "fixture"}));
                        }
                        let raced = once(state, "labels-race");
                        let labels = state.labels.get_mut(&issue).unwrap();
                        if raced {
                            labels.push("urgent".into());
                        }
                        for label in body["labels"].as_array().unwrap() {
                            let label = label.as_str().unwrap().to_owned();
                            if !labels.contains(&label) {
                                labels.push(label);
                            }
                        }
                        if once(state, "labels-lost") {
                            return answer(502, Value::Null);
                        }
                        answer(200, json!([]))
                    }
                    ("DELETE", [labels, name]) if !gitlab && *labels == "labels" => {
                        state.label_writes.push((issue, json!({"remove": name})));
                        if fault(state, "labels-refused") {
                            return answer(403, json!({"message": "fixture"}));
                        }
                        if fault(state, "remove-down") {
                            return answer(500, Value::Null);
                        }
                        state
                            .labels
                            .get_mut(&issue)
                            .unwrap()
                            .retain(|label| label != name);
                        answer(200, json!([]))
                    }
                    _ => {
                        state.unexpected.push(format!("{method} {path}"));
                        answer(404, json!({"message": "fixture"}))
                    }
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        Self { state, addr }
    }

    fn gitlab(&self) -> bool {
        self.state.lock().unwrap().gitlab
    }

    fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn repository(&self) -> &'static str {
        if self.gitlab() {
            "acme/platform/api"
        } else {
            "acme/app"
        }
    }

    /// A team whose work source is this host, without a completion policy, that
    /// polls nothing during the test. Returns the team and the credential reference.
    async fn team(&self, app: &TestApp, token: &str) -> (Uuid, String) {
        let gitlab = self.gitlab();
        let slug = if gitlab { "gitlab" } else { "github" };
        let connector = app
            .store
            .get_connector_by_slug(app.org_id, slug)
            .await
            .unwrap()
            .unwrap();
        let reference = orbit_security::new_secret_ref("connection");
        self.use_token(app, &reference, token).await;
        let base = if gitlab {
            format!("{}/api/v4", self.origin())
        } else {
            self.origin()
        };
        let connection = app
            .store
            .create_connection(
                app.org_id,
                connector.id,
                &format!("issue-host-{}", Uuid::now_v7()),
                &json!({ "baseUrl": base }),
                &[],
                Some(&reference),
                None,
            )
            .await
            .unwrap()
            .id;
        let mut source = json!({
            "provider": slug, "enabled": true, "connectionId": connection,
            "labels": ["ready"], "pollSeconds": 86400
        });
        source[if gitlab { "project" } else { "repository" }] = json!(self.repository());
        let team = make_team(app, vec![app.agent_id], json!({ "workSource": source })).await;
        sqlx::query("UPDATE agent_teams SET last_poll_at = now() WHERE id = $1")
            .bind(team)
            .execute(&raw_pool().await)
            .await
            .unwrap();
        (team, reference)
    }

    /// Rotate the connection's credential.
    async fn use_token(&self, app: &TestApp, reference: &str, token: &str) {
        app.store
            .put_secret(
                Some(app.org_id),
                reference,
                &orbit_security::SecretValue::new(token),
                "test",
            )
            .await
            .unwrap();
    }

    fn fault(&self, name: &'static str) {
        self.state.lock().unwrap().faults.push(name);
    }

    fn clear_faults(&self) {
        self.state.lock().unwrap().faults.clear();
    }

    fn labels(&self, issue: u64) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .labels
            .get(&issue)
            .cloned()
            .unwrap_or_default()
    }

    fn add_label(&self, issue: u64, label: &str) {
        self.state
            .lock()
            .unwrap()
            .labels
            .entry(issue)
            .or_insert_with(|| vec!["agent-in-progress".into(), "keep".into()])
            .push(label.into());
    }

    fn comments(&self, issue: u64) -> Vec<HostComment> {
        self.state
            .lock()
            .unwrap()
            .comments
            .get(&issue)
            .cloned()
            .unwrap_or_default()
    }

    /// A comment somebody else writes, or one from before the plan.
    fn write(&self, issue: u64, author: u64, body: &str, system: bool, old: bool) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.next_id += 1;
        let id = state.next_id;
        state.comments.entry(issue).or_default().push(HostComment {
            id,
            author,
            body: body.into(),
            system,
            old,
        });
        id
    }

    fn remove_comment(&self, issue: u64, id: u64) {
        self.state
            .lock()
            .unwrap()
            .comments
            .entry(issue)
            .or_default()
            .retain(|comment| comment.id != id);
    }

    fn posts(&self, issue: u64) -> usize {
        self.state
            .lock()
            .unwrap()
            .posts
            .get(&issue)
            .copied()
            .unwrap_or_default()
    }

    fn label_writes(&self, issue: u64) -> Vec<Value> {
        self.state
            .lock()
            .unwrap()
            .label_writes
            .iter()
            .filter(|(at, _)| *at == issue)
            .map(|(_, body)| body.clone())
            .collect()
    }

    fn listings(&self, issue: u64) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .listings
            .iter()
            .filter(|(at, _)| *at == issue)
            .map(|(_, query)| query.clone())
            .collect()
    }

    fn touched(&self, issue: u64) -> usize {
        self.state
            .lock()
            .unwrap()
            .touched
            .get(&issue)
            .copied()
            .unwrap_or_default()
    }
}

/// What a planned issue synchronization is for.
struct PlannedSync {
    run: Uuid,
    marker: Uuid,
    body: String,
}

/// Record the operations of a finished run for `issue`, as the outcome code does
/// when a delivery result is decided. The run is a direct one: nothing here depends
/// on how the run ended.
async fn plan_sync(
    app: &TestApp,
    host: &IssueHost,
    team: Uuid,
    issue: u64,
    comment: bool,
    pinned: Option<(&str, Option<&str>)>,
) -> PlannedSync {
    use orbit_contracts::issue_sync::{comment_marker, label_plan, SyncOperation};
    use orbit_store::issue_sync::{IssueSyncTarget, NewIssueSync};
    let run = start_run(app, team).await;
    let marker = Uuid::new_v4();
    let body = format!(
        "ORBIT agent team completed this issue.\n\n{}",
        comment_marker(marker)
    );
    let (add, remove) = label_plan(
        "done",
        "agent-in-progress",
        "agent-done",
        "agent-failed",
        &["ready".to_string()],
    );
    let mut operations = vec![];
    if comment {
        operations.push(NewIssueSync {
            operation: SyncOperation::Comment,
            outcome: "done",
            marker,
            body: Some(&body),
            add_labels: &[],
            remove_labels: &[],
        });
    }
    operations.push(NewIssueSync {
        operation: SyncOperation::Labels,
        outcome: "done",
        marker,
        body: None,
        add_labels: &add,
        remove_labels: &remove,
    });
    let own = if host.gitlab() { "gitlab" } else { "github" };
    let (provider, instance) = pinned.unwrap_or((own, None));
    app.store
        .plan_issue_sync(
            &IssueSyncTarget {
                org_id: app.org_id,
                team_id: team,
                team_run_id: run,
                queue_item_id: Uuid::now_v7(),
                provider,
                instance,
                // As the product plans it: a GitLab run is bound to the project's id.
                repository_id: host.gitlab().then_some(IssueHost::PROJECT_ID),
                repository: host.repository(),
                issue,
                replace: false,
            },
            &operations,
        )
        .await
        .unwrap();
    PlannedSync { run, marker, body }
}

/// The operator's "Update issue": attempts what is outstanding now. Returns the
/// status and, by operation name, each operation as the API shows it afterwards.
async fn update_issue(app: &TestApp, run: Uuid) -> (StatusCode, Value, Value) {
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run}/issue-sync/retry"),
            json!({}),
        ),
    )
    .await;
    let (_, listed) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{run}/issue-sync")),
    )
    .await;
    let of = |name: &str| {
        listed
            .as_array()
            .unwrap()
            .iter()
            .find(|operation| operation["operation"] == name)
            .cloned()
            .unwrap_or(Value::Null)
    };
    (status, of("comment"), of("labels"))
}

/// #997: the database not answering says nothing about the run or its team. The issue is
/// tried again, instead of being settled with "The run no longer exists."
#[tokio::test]
async fn an_issue_sync_survives_a_failed_read_of_its_run_or_team() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let pool = raw_pool().await;
    let host = IssueHost::start(false).await;
    let (team, _) = host.team(&app, "token-a").await;
    for (issue, table) in [(1, "team_runs"), (2, "agent_teams")] {
        let planned = plan_sync(&app, &host, team, issue, false, None).await;
        sqlx::query("UPDATE team_runs SET input = input - 'definition' WHERE id = $1")
            .bind(planned.run)
            .execute(&pool)
            .await
            .unwrap();
        // This store finds a view that cannot be read in place of the table.
        let schema = format!("broken_{}", Uuid::now_v7().simple());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA {schema};
             CREATE VIEW {schema}.{table} AS
                 SELECT * FROM public.{table} WHERE 1 / (length(id::text) - 36) > 0"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let mut broken = app.state.clone();
        broken.store = orbit_store::Store::new(
            sqlx::PgPool::connect_with(
                orbit_store::test_database_url()
                    .unwrap()
                    .parse::<sqlx::postgres::PgConnectOptions>()
                    .unwrap()
                    .options([("search_path", format!("{schema},public"))]),
            )
            .await
            .unwrap(),
            None,
        );
        // Due only now: a pass of another test must not take it first.
        sqlx::query("UPDATE team_issue_sync SET next_attempt_at = now() WHERE team_run_id = $1")
            .bind(planned.run)
            .execute(&pool)
            .await
            .unwrap();
        orbit_api::issue_sync::run_due_in(&broken, Some(app.org_id))
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
        let (_, listed) = send(
            &app.router,
            get(&format!("/api/v1/team-runs/{}/issue-sync", planned.run)),
        )
        .await;
        assert_eq!(listed[0]["state"], "pending", "{table}: {listed}");
        assert_eq!(listed[0]["attempts"], 1, "{table}: {listed}");
        let (_, _, labels) = update_issue(&app, planned.run).await;
        assert_eq!(labels["state"], "synchronized", "{table}: {labels}");
    }
}

/// #701: the completion comment and the labels are separate durable operations on
/// both code hosts, a marked comment counts only from an account ORBIT wrote as, and
/// no retry posts a second comment or sends a label it does not own.
async fn issue_sync_is_reconciled_per_operation(gitlab: bool) {
    use orbit_contracts::issue_sync::MarkerHold;
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let pool = raw_pool().await;
    let host = IssueHost::start(gitlab).await;
    let (team, reference) = host.team(&app, "token-a").await;
    let name = if gitlab { "GitLab" } else { "GitHub" };
    let done = ["keep", "agent-done"];
    let mut runs = vec![];
    let mut next = 0u64;
    let mut plan = |comment: bool| {
        next += 1;
        (next, comment)
    };
    let writers = |run: Uuid| {
        let pool = &pool;
        async move {
            sqlx::query_as::<_, (Vec<i64>, bool, Option<String>, String)>(
                "SELECT writer_ids, writer_unknown, instance, provider FROM team_issue_sync
                 WHERE team_run_id = $1 AND operation = 'comment'",
            )
            .bind(run)
            .fetch_one(pool)
            .await
            .unwrap()
        }
    };
    let marked = |issue: u64, marker: Uuid| {
        host.comments(issue)
            .into_iter()
            .filter(|c| c.body.contains(&marker.to_string()))
            .collect::<Vec<_>>()
    };

    // One comment and the labels, each on its own. The label the source does not
    // own stays, and the request names only what has to change.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    let (status, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(labels["state"], "synchronized", "{labels}");
    let on_issue = marked(issue, planned.marker);
    assert_eq!(on_issue.len(), 1);
    assert_eq!(
        (on_issue[0].author, on_issue[0].body.as_str()),
        (IssueHost::WRITER, planned.body.as_str())
    );
    assert_eq!(comment["remoteId"], json!(on_issue[0].id));
    assert_eq!(host.labels(issue), done);
    let expected_writes = if gitlab {
        vec![json!({"add_labels": "agent-done", "remove_labels": "agent-in-progress"})]
    } else {
        vec![
            json!({"add": ["agent-done"]}),
            json!({"remove": "agent-in-progress"}),
        ]
    };
    assert_eq!(host.label_writes(issue), expected_writes);
    // The account and the instance the comment went out to are on record.
    let (ids, unknown, instance, provider) = writers(planned.run).await;
    assert_eq!((ids, unknown), (vec![IssueHost::WRITER as i64], false));
    assert_eq!(instance.as_deref(), Some(host.origin().as_str()));
    assert_eq!(provider, if gitlab { "gitlab" } else { "github" });
    // Nothing is outstanding: a repair has nothing to do and writes nothing.
    let (status, ..) = update_issue(&app, planned.run).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(host.posts(issue), 1);
    assert_eq!(host.label_writes(issue).len(), expected_writes.len());

    // A lost answer: the comment is on the issue, ORBIT does not know. The labels
    // are not held back by it. The retry finds its own comment and posts nothing.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "pending", "{comment}");
    assert_eq!(
        comment["reason"],
        json!(format!("{name} answered 502 to the comment."))
    );
    assert_eq!(labels["state"], "synchronized");
    assert_eq!(host.labels(issue), done);
    let (status, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(
        comment["remoteId"],
        json!(marked(issue, planned.marker)[0].id)
    );
    assert_eq!(
        (host.posts(issue), marked(issue, planned.marker).len()),
        (1, 1)
    );

    // The credential is rotated to another account between the lost answer and the
    // retry. The comment is recognised by the account it was sent as.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "pending");
    host.use_token(&app, &reference, "token-b").await;
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(
        (host.posts(issue), marked(issue, planned.marker).len()),
        (1, 1)
    );
    assert_eq!(
        writers(planned.run).await.0,
        vec![IssueHost::WRITER as i64],
        "no write went out as the new account"
    );
    host.use_token(&app, &reference, "token-a").await;

    // A copied marker. Someone repeats the marker in a comment of their own and the
    // original is gone: that is not ORBIT's comment. It is held, not accepted and
    // not answered with a second comment, however often the repair is asked for.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    let original = marked(issue, planned.marker)[0].id;
    host.remove_comment(issue, original);
    let copy = host.write(issue, IssueHost::STRANGER, &planned.body, false, false);
    for _ in 0..2 {
        let (status, comment, _) = update_issue(&app, planned.run).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(comment["state"], "needs_review", "{comment}");
        assert_eq!(comment["reason"], json!(MarkerHold::ForeignAuthor.reason()));
        assert_eq!(comment["hold"], "foreign_marker");
        assert!(comment.get("nextAttemptAt").is_none(), "{comment}");
        assert!(comment.get("remoteId").is_none(), "{comment}");
    }
    assert_eq!(host.posts(issue), 1);
    // The person removes the copy and asks again: now nothing carries the marker,
    // and the one comment is posted.
    host.remove_comment(issue, copy);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert!(comment.get("hold").is_none(), "{comment}");
    let on_issue = marked(issue, planned.marker);
    assert_eq!((host.posts(issue), on_issue.len()), (2, 1));
    assert_eq!(on_issue[0].author, IssueHost::WRITER);

    // A copy next to the original changes nothing: ORBIT's own comment is the one
    // recorded, and the copy is mentioned.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    let original = marked(issue, planned.marker)[0].id;
    host.write(issue, IssueHost::STRANGER, &planned.body, false, false);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(comment["remoteId"], json!(original));
    assert_eq!(
        comment["reason"],
        "Another comment on the issue repeats this run's marker."
    );
    assert_eq!(host.posts(issue), 1);

    // The comment is there twice from ORBIT's own account: held until one is gone.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    let extra = host.write(issue, IssueHost::WRITER, &planned.body, false, false);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "needs_review");
    assert_eq!(comment["reason"], json!(MarkerHold::Duplicate.reason()));
    assert_eq!(comment["hold"], "duplicate_comment");
    host.remove_comment(issue, extra);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized");
    assert_eq!(host.posts(issue), 1);

    // The marker is on the issue before ORBIT sent anything: nobody could have it
    // from ORBIT's comment, so it is held whoever wrote it.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.write(issue, IssueHost::WRITER, &planned.body, false, false);
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "needs_review", "{comment}");
    assert_eq!(comment["reason"], json!(MarkerHold::ForeignAuthor.reason()));
    assert_eq!(labels["state"], "synchronized");
    assert_eq!(host.posts(issue), 0);

    // A credential whose account the code host does not reveal. An answered write
    // needs no author. After a lost answer the marked comment cannot be attributed,
    // so it is held; it is never posted again.
    host.use_token(&app, &reference, "token-hidden").await;
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    let (ids, unknown, ..) = writers(planned.run).await;
    assert_eq!((ids, unknown), (vec![], true));
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    for _ in 0..2 {
        let (_, comment, _) = update_issue(&app, planned.run).await;
        assert_eq!(comment["state"], "needs_review", "{comment}");
        assert_eq!(comment["reason"], json!(MarkerHold::UnknownWriter.reason()));
        assert_eq!(comment["hold"], "unknown_writer");
    }
    assert_eq!(host.posts(issue), 1);
    host.use_token(&app, &reference, "token-a").await;

    // An operation whose write went out before accounts were recorded keeps the
    // earlier rule: the marker decides.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    sqlx::query(
        "UPDATE team_issue_sync SET write_sent_at = now() WHERE team_run_id = $1 AND operation = 'comment'",
    )
    .bind(planned.run)
    .execute(&pool)
    .await
    .unwrap();
    let earlier = host.write(issue, IssueHost::ROTATED, &planned.body, false, false);
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(comment["remoteId"], json!(earlier));
    assert_eq!(host.posts(issue), 0);

    // Pagination. The lost comment sits between 250 others, with a system note that
    // repeats the marker and, on GitLab, hundreds of notes from before the plan. It
    // is found in pages of 100, and the old notes are not read.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    for at in 0..400 {
        host.write(
            issue,
            IssueHost::STRANGER,
            &format!("old {at}"),
            false,
            true,
        );
    }
    for at in 0..120 {
        host.write(
            issue,
            IssueHost::STRANGER,
            &format!("before {at}"),
            false,
            false,
        );
    }
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    let own = marked(issue, planned.marker)[0].id;
    for at in 0..130 {
        host.write(
            issue,
            IssueHost::STRANGER,
            &format!("after {at}"),
            false,
            false,
        );
    }
    if gitlab {
        host.write(issue, IssueHost::STRANGER, &planned.body, true, false);
    }
    let before = host.listings(issue).len();
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "synchronized", "{comment}");
    assert_eq!(comment["remoteId"], json!(own));
    assert_eq!(host.posts(issue), 1);
    let pages = host.listings(issue)[before..].to_vec();
    // 251 comments (252 with the system note): three pages, and the fourth is
    // never asked for because the third is short or ends in an old note.
    assert_eq!(pages.len(), 3, "{pages:?}");
    for (at, query) in pages.iter().enumerate() {
        assert!(query.contains("per_page=100"), "{query}");
        assert!(query.contains(&format!("page={}", at + 1)), "{query}");
        if gitlab {
            assert!(
                query.contains("sort=desc")
                    && query.contains("order_by=created_at")
                    && query.contains("activity_filter=only_comments"),
                "{query}"
            );
        } else {
            assert!(query.contains("since="), "{query}");
        }
    }

    // More comments than ORBIT reads, and a write that was never confirmed: it
    // cannot tell, says so, and posts nothing.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-lost");
    update_issue(&app, planned.run).await;
    host.remove_comment(issue, marked(issue, planned.marker)[0].id);
    for at in 0..1000 {
        host.write(
            issue,
            IssueHost::STRANGER,
            &format!("noise {at}"),
            false,
            false,
        );
    }
    let (_, comment, _) = update_issue(&app, planned.run).await;
    assert_eq!(comment["state"], "needs_review", "{comment}");
    assert_eq!(
        comment["reason"],
        "The issue has too many comments to tell whether the completion comment was posted."
    );
    assert!(
        comment.get("hold").is_none(),
        "an unconfirmed write, not a hold"
    );
    assert_eq!(host.posts(issue), 1);

    // Missing permissions. A refusal changed nothing: each operation says what was
    // refused, is retried on the schedule and ends as failed, not as uncertain.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("comment-refused");
    host.fault("labels-refused");
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(
        (&comment["state"], &comment["reason"]),
        (
            &json!("pending"),
            &json!(format!("{name} answered 403 to the comment."))
        )
    );
    assert_eq!(
        (&labels["state"], &labels["reason"]),
        (
            &json!("pending"),
            &json!(format!("{name} answered 403 to the label update."))
        )
    );
    for _ in 0..orbit_contracts::issue_sync::SYNC_BACKOFF_MINUTES.len() {
        sqlx::query(
            "UPDATE team_issue_sync SET next_attempt_at = now() WHERE team_run_id = $1 AND state = 'pending'",
        )
        .bind(planned.run)
        .execute(&pool)
        .await
        .unwrap();
        orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id))
            .await
            .unwrap();
    }
    let (_, listed) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{}/issue-sync", planned.run)),
    )
    .await;
    for operation in listed.as_array().unwrap() {
        assert_eq!(operation["state"], "failed", "{operation}");
        assert!(operation.get("nextAttemptAt").is_none());
    }
    assert!(marked(issue, planned.marker).is_empty());
    assert_eq!(host.labels(issue), ["agent-in-progress", "keep"]);
    // Access is granted: the repair writes each once.
    host.clear_faults();
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("synchronized"), &json!("synchronized"))
    );
    assert_eq!(marked(issue, planned.marker).len(), 1);
    assert_eq!(host.labels(issue), done);

    // No access at all answers 404, as GitLab does for a project the token cannot
    // see: a refusal like any other, named by what was asked.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("no-access");
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(
        comment["reason"],
        json!(format!("{name} answered 404 to the comment list."))
    );
    assert_eq!(
        labels["reason"],
        json!(format!("{name} answered 404 to the issue read."))
    );
    assert_eq!(host.posts(issue), 0);
    host.clear_faults();
    let (_, comment, labels) = update_issue(&app, planned.run).await;
    assert_eq!(
        (&comment["state"], &labels["state"]),
        (&json!("synchronized"), &json!("synchronized"))
    );

    // Partial success of a label update, and a person's label added meanwhile.
    let (issue, with) = plan(false);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    if gitlab {
        // The one request arrived and its answer was lost: the next attempt reads
        // the issue, finds nothing left to do and sends nothing.
        host.fault("labels-lost");
        let (_, _, labels) = update_issue(&app, planned.run).await;
        assert_eq!(
            (&labels["state"], &labels["reason"]),
            (
                &json!("pending"),
                &json!("GitLab answered 502 to the label update.")
            )
        );
        host.add_label(issue, "urgent");
        let (_, _, labels) = update_issue(&app, planned.run).await;
        assert_eq!(labels["state"], "synchronized", "{labels}");
        assert_eq!(host.label_writes(issue).len(), 1);
    } else {
        // The label was added and the removal failed: the next attempt sends only
        // the removal.
        host.fault("remove-down");
        let (_, _, labels) = update_issue(&app, planned.run).await;
        assert_eq!(
            (&labels["state"], &labels["reason"]),
            (
                &json!("pending"),
                &json!("GitHub answered 500 to the label update.")
            )
        );
        assert_eq!(
            host.labels(issue),
            ["agent-in-progress", "keep", "agent-done"]
        );
        host.clear_faults();
        host.add_label(issue, "urgent");
        let (_, _, labels) = update_issue(&app, planned.run).await;
        assert_eq!(labels["state"], "synchronized", "{labels}");
        assert_eq!(
            host.label_writes(issue)[2..],
            [json!({"remove": "agent-in-progress"})]
        );
    }
    assert_eq!(host.labels(issue), ["keep", "agent-done", "urgent"]);
    // A label added between ORBIT's read and its write stays: the write names its
    // own labels only.
    let (issue, with) = plan(false);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    host.fault("labels-race");
    let (_, _, labels) = update_issue(&app, planned.run).await;
    assert_eq!(labels["state"], "synchronized", "{labels}");
    assert_eq!(host.labels(issue), ["keep", "urgent", "agent-done"]);

    // Concurrent repairs and a scheduled pass: one comment, one label update.
    let (issue, with) = plan(true);
    let planned = plan_sync(&app, &host, team, issue, with, None).await;
    runs.push(planned.run);
    let (first, second, third, pass) = tokio::join!(
        update_issue(&app, planned.run),
        update_issue(&app, planned.run),
        update_issue(&app, planned.run),
        orbit_api::issue_sync::run_due_in(&app.state, Some(app.org_id)),
    );
    pass.unwrap();
    assert!(
        [first.0, second.0, third.0].contains(&StatusCode::OK),
        "one of them did the work"
    );
    let (_, listed) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{}/issue-sync", planned.run)),
    )
    .await;
    for operation in listed.as_array().unwrap() {
        assert_eq!(operation["state"], "synchronized", "{operation}");
    }
    assert_eq!(
        (host.posts(issue), marked(issue, planned.marker).len()),
        (1, 1)
    );
    assert_eq!(host.label_writes(issue), expected_writes);
    assert_eq!(host.labels(issue), done);

    // An operation belongs to the code host and the instance it was planned for.
    // A team pointed elsewhere since then sends nothing anywhere.
    let other = if gitlab { "github" } else { "gitlab" };
    for (pinned, reason) in [
        (
            (
                if gitlab { "gitlab" } else { "github" },
                Some("https://elsewhere.example.test"),
            ),
            "The work source connection now points at another instance.",
        ),
        (
            (other, None),
            "The team's work source now points at another code host.",
        ),
    ] {
        let (issue, with) = plan(true);
        let planned = plan_sync(&app, &host, team, issue, with, Some(pinned)).await;
        runs.push(planned.run);
        let (_, comment, labels) = update_issue(&app, planned.run).await;
        for operation in [&comment, &labels] {
            assert_eq!(
                (&operation["state"], &operation["reason"]),
                (&json!("failed"), &json!(reason)),
                "{operation}"
            );
        }
        assert_eq!(host.touched(issue), 0);
    }

    // Every request was about one of these issues, and no run was started, stepped
    // or repeated by any of the repairs: each still has the one execution it began
    // with.
    assert_eq!(host.state.lock().unwrap().unexpected, Vec::<String>::new());
    // Every recorded GitLab operation named the project by its id.
    assert_eq!(host.state.lock().unwrap().by_path, 0);
    for run in runs {
        assert_eq!(
            app.store
                .team_run_execution_statuses(run)
                .await
                .unwrap()
                .len(),
            1
        );
    }
}

/// #701, the path that did not change: a team without a completion policy has no
/// stored decision, so its issue is updated in one pass when the run ends, on both
/// code hosts. No operations are recorded and there is nothing to repair on its own.
/// The labels the pass takes off go before the comment and the done label after it,
/// so a refused label update fails the pass before the comment. A posted comment is
/// recorded on the run, so a pass repeated because its done label was refused writes
/// only the labels.
async fn runs_without_a_policy_keep_the_single_pass(gitlab: bool) {
    // This test counts comments while its run is pending; no global pass may replay it.
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let store = &app.store;
    let host = IssueHost::start(gitlab).await;
    let (team, _) = host.team(&app, "token-a").await;
    let replay = |run: Uuid| {
        let app = &app;
        async move {
            let run = app.store.get_team_run(app.org_id, run).await.unwrap();
            orbit_api::team_runs::replay_outcome(&app.state, &run).await
        }
    };
    let start = |issue: u64| {
        let (app, key) = (&app, format!("{}#{issue}", host.repository()));
        async move {
            let (status, body, item) =
                run_queue_item(app, team, &key, json!({"task": "do it"})).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
            app.store
                .finish_team_run(run, "succeeded", Some(&json!({"summary": "done"})), None)
                .await
                .unwrap()
                .unwrap();
            (run, item)
        }
    };

    // One pass: the claim label off, the comment, the done label, each label by
    // name. The label the source does not own stays.
    let (run, item) = start(1).await;
    replay(run).await.unwrap();
    let closed = store.get_team_queue_item(app.org_id, item).await.unwrap();
    assert_eq!(
        (closed.status.as_str(), closed.delivery.as_deref()),
        ("succeeded", None)
    );
    let comments = host.comments(1);
    assert_eq!(comments.len(), 1);
    // Plain text without a marker: nothing looks for this comment again.
    assert_eq!(comments[0].body, "ORBIT agent team completed this issue.");
    assert_eq!(host.labels(1), ["keep", "agent-done"]);
    // No recorded operations, so the run page shows no issue state and a repair has
    // nothing to act on. The pass never asks which account it writes as.
    let (_, listed) = send(
        &app.router,
        get(&format!("/api/v1/team-runs/{run}/issue-sync")),
    )
    .await;
    assert_eq!(listed, json!([]));
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run}/issue-sync/retry"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(host.state.lock().unwrap().account_reads, 0);
    // The done label means the pass was applied: a replay writes nothing.
    replay(run).await.unwrap();
    assert_eq!(host.posts(1), 1);

    // The label update is refused, so the pass fails before the comment and the item
    // stays open. A repetition posts nothing until the labels can be written; then
    // the comment is posted once.
    let (run, item) = start(2).await;
    host.fault("labels-refused");
    assert!(replay(run).await.is_err());
    assert_eq!(
        store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap()
            .status,
        "running"
    );
    assert!(replay(run).await.is_err());
    assert_eq!(host.posts(2), 0, "no comment while the labels are refused");
    host.clear_faults();
    replay(run).await.unwrap();
    assert_eq!((host.posts(2), host.comments(2).len()), (1, 1));
    assert_eq!(host.labels(2), ["keep", "agent-done"]);
    assert_eq!(
        store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap()
            .status,
        "succeeded"
    );
    replay(run).await.unwrap();
    assert_eq!(host.posts(2), 1);

    // Only the done label is refused: the claim label is off and the comment posted
    // by then. Each repetition writes the done label again and posts nothing, also
    // once the label can be written.
    let (run, item) = start(3).await;
    host.fault("add-refused");
    for _ in 0..3 {
        assert!(replay(run).await.is_err());
    }
    assert_eq!(host.posts(3), 1, "the comment was repeated with the pass");
    host.clear_faults();
    replay(run).await.unwrap();
    assert_eq!((host.posts(3), host.comments(3).len()), (1, 1));
    assert_eq!(host.labels(3), ["keep", "agent-done"]);
    assert_eq!(
        store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap()
            .status,
        "succeeded"
    );
    assert_eq!(host.state.lock().unwrap().unexpected, Vec::<String>::new());
}

// --- #703: broker-only access and provider readiness -------------------------------

/// A claim as a worker sends it, with the declaration given (or none).
fn claim_declaring(token: &str, worker: &str, guarantees: Option<Value>) -> Request<Body> {
    let mut body = json!({"workerId": worker, "harnesses": ["mock"], "target": "local"});
    if let Some(guarantees) = guarantees {
        body["guarantees"] = guarantees;
    }
    worker_request("POST", "/api/v1/worker/claim", token, Some(body))
}

/// The context of an execution as a worker started for it fetches it, declaring
/// `guarantees` in the header, or nothing.
pub(super) fn context_declaring(
    token: &str,
    execution: Uuid,
    guarantees: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/worker/executions/{execution}/context"))
        .header("authorization", format!("Bearer {token}"));
    if let Some(guarantees) = guarantees {
        builder = builder.header(
            orbit_contracts::WORKER_GUARANTEES_HEADER,
            guarantees.to_string(),
        );
    }
    builder.body(Body::empty()).unwrap()
}

/// A worker token of a profile, and the token's id.
pub(super) async fn profile_worker_token(
    app: &TestApp,
    profile: Option<Uuid>,
    name: &str,
) -> (String, Uuid) {
    let issued = orbit_security::issue_worker_token();
    let record = app
        .store
        .create_worker_token(
            app.org_id,
            profile,
            name,
            &issued.prefix,
            &issued.hash,
            &["mock".to_string()],
        )
        .await
        .unwrap();
    (issued.token, record.id)
}

/// A mock worker profile that gives `gh` and/or `glab` a token, with inline
/// environment mappings.
async fn cli_profile(app: &TestApp, name: &str, glab: bool, gh: bool, mappings: Value) -> Uuid {
    app.store
        .create_worker_profile(
            app.org_id,
            None,
            name,
            "mock",
            "local",
            "process",
            "orbit-worker",
            "test",
            "all",
            &[],
            None,
            &json!({}),
            &mappings,
            &json!({}),
            false,
            false,
            glab,
            gh,
            &json!({}),
        )
        .await
        .unwrap()
        .id
}

/// Give a connection a credential.
async fn give_credential(app: &TestApp, connection: Uuid, value: &str) {
    let reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new(value),
            "test",
        )
        .await
        .unwrap();
    sqlx::query("UPDATE connections SET credential_ref = $1 WHERE id = $2")
        .bind(&reference)
        .bind(connection)
        .execute(&raw_pool().await)
        .await
        .unwrap();
}

const GITHUB_CHANGE: &str = r#"{"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main","headPrefix":"orbit/","requiredChecks":["node-test-v1"]}}"#;

/// A GitHub team with a tested-change policy and one queued item started: the team,
/// its run and the run's one execution.
async fn github_policy_run(app: &TestApp, key: &str) -> (Uuid, Uuid, Uuid) {
    let (team, _) = github_outcome_fixture(app).await;
    let mut source = app
        .store
        .get_agent_team(app.org_id, team)
        .await
        .unwrap()
        .definition["workSource"]
        .clone();
    source["completionPolicy"] = serde_json::from_str(GITHUB_CHANGE).unwrap();
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team}"),
            json!({"workSource": source}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (run, execution) = start_policy_item(app, team, key).await;
    (team, run, execution)
}

async fn start_policy_item(app: &TestApp, team: Uuid, key: &str) -> (Uuid, Uuid) {
    let (status, body, _) = run_queue_item(app, team, key, json!({})).await;
    assert!(status.is_success(), "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let execution: Uuid = sqlx::query_scalar(
        "SELECT id FROM executions WHERE team_run_id = $1 AND status = 'queued'",
    )
    .bind(run)
    .fetch_one(&raw_pool().await)
    .await
    .unwrap();
    (run, execution)
}

/// One heartbeat of a worker, with what it declares and found.
async fn heartbeat_declaring(
    app: &TestApp,
    token: &str,
    worker: &str,
    tools: &[&str],
    guarantees: Option<Value>,
    isolation: Value,
) {
    let mut body = json!({
        "workerId": worker, "harnesses": ["mock"], "target": "local", "version": "9.9.9",
        "tools": tools.iter().map(|slug| json!({"slug": slug})).collect::<Vec<_>>(),
        "isolation": isolation,
    });
    if let Some(guarantees) = guarantees {
        body["guarantees"] = guarantees;
    }
    let (status, body) = send(
        &app.router,
        worker_request("POST", "/api/v1/worker/heartbeat", token, Some(body)),
    )
    .await;
    assert!(status.is_success(), "{body}");
}

fn problem_codes(readiness: &Value) -> Vec<(String, bool)> {
    readiness["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| {
            (
                problem["code"].as_str().unwrap().to_owned(),
                problem["blocking"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// #670: a price list is the operator's own and is never rewritten, a verdict is a
/// reviewer's decision, and the measures of a window come back with what is unknown
/// left unknown.
#[tokio::test]
async fn task_measures_prices_and_verdicts_over_the_api() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let pool = raw_pool().await;

    // A price list is checked as a whole.
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/model-prices",
            json!({
                "version": " ", "currency": "eur", "effectiveFrom": "2026-11-01T00:00:00Z",
                "prices": [
                    {"model": "sonnet", "basis": "metered", "inputMicrosPerMillion": 1},
                    {"model": "acme/flat", "basis": "subscription", "inputMicrosPerMillion": 5},
                    {"model": "acme/flat", "basis": "estimated", "outputMicrosPerMillion": -1}
                ]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let paths: Vec<&str> = body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "version",
            "currency",
            "prices[0].model",
            "prices[1].basis",
            "prices[2].model",
            "prices[2].inputMicrosPerMillion"
        ]
    );
    let list = json!({
        "version": "2026-11", "currency": "EUR", "effectiveFrom": "2026-11-01T00:00:00Z",
        "prices": [
            {"model": "anthropic/sonnet", "basis": "metered",
             "inputMicrosPerMillion": 3_000_000, "outputMicrosPerMillion": 15_000_000},
            {"model": "acme/flat", "basis": "subscription"}
        ]
    });
    let (status, body) = send(&app.router, post("/api/v1/model-prices", list.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["prices"].as_array().unwrap().len(), 2);
    // The same version again: refused, and nothing is replaced.
    let (status, body) = send(&app.router, post("/api/v1/model-prices", list)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = send(&app.router, get("/api/v1/model-prices")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["prices"].as_array().unwrap().len(), 2);
    assert_eq!(body["prices"][0]["basis"], "subscription", "{body}");

    // One task: an item with one attempt, an execution with tokens and a known model.
    let owner = app
        .store
        .ensure_user(
            app.org_id,
            "measures-owner@test.local",
            "Owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();
    sqlx::query("UPDATE agent_versions SET spec = jsonb_set(spec, '{model}', $2) WHERE id = $1")
        .bind(version.id)
        .bind(json!({"management": "platform", "provider": "anthropic", "model": "sonnet"}))
        .execute(&pool)
        .await
        .unwrap();
    let team = make_team(&app, vec![agent.id], json!({})).await;
    let item = app
        .store
        .try_enqueue_team_item(
            app.org_id,
            team,
            "acme/app#7",
            Some("acme/app"),
            &json!({}),
            1,
        )
        .await
        .unwrap()
        .unwrap();
    let run = app
        .store
        .create_team_run(
            app.org_id,
            team,
            &json!({"queueItemId": item.id, "startedBy": "automatic"}),
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE team_runs SET created_at = now() - interval '2 hours',
                finished_at = now() - interval '1 hour', status = 'succeeded',
                delivery = '{\"result\":\"completed\"}' WHERE id = $1",
    )
    .bind(run.id)
    .execute(&pool)
    .await
    .unwrap();
    let execution = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "x" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(owner.id),
            idempotency_key: None,
            team_run_id: Some(run.id),
            team_step_index: Some(0),
        })
        .await
        .unwrap();
    sqlx::query(
        "UPDATE executions SET created_at = now() - interval '2 hours', status = 'succeeded',
                finished_at = now() - interval '1 hour',
                usage = '{\"inputTokens\":100000,\"outputTokens\":10000}' WHERE id = $1",
    )
    .bind(execution.id)
    .execute(&pool)
    .await
    .unwrap();

    // Before a verdict: delivered, and nobody has said it is accepted.
    let (status, body) = send(&app.router, get("/api/v1/task-measures")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"]["tasks"], 1, "{body}");
    assert_eq!(body["total"]["byDisposition"]["unresolved"], 1);
    assert_eq!(body["total"]["acceptedChanges"], 0);
    assert_eq!(
        body["total"]["costPerAcceptedChange"]["noValue"],
        "no_accepted_change"
    );
    assert_eq!(body["tasks"][0]["disposition"], "unresolved");

    // A verdict is one of three words, on an item of that team.
    let verdict = format!("/api/v1/agent-teams/{team}/queue/{}/verdict", item.id);
    let (status, _) = send(&app.router, post(&verdict, json!({"verdict": "merged"}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let other_team = make_team(&app, vec![agent.id], json!({})).await;
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{other_team}/queue/{}/verdict", item.id),
            json!({"verdict": "accepted"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Someone who may read and not decide can see the measures and not set a verdict
    // or a price.
    let viewer = app
        .store
        .ensure_user(
            app.org_id,
            "measures-viewer@test.local",
            "Viewer",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, viewer.id, "measures-viewer").await;
    let (status, _) = send(
        &app.router,
        auth_post(&verdict, &token, json!({"verdict": "accepted"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &app.router,
        auth_post(
            "/api/v1/model-prices",
            &token,
            json!({
                "version": "2027-01", "currency": "EUR", "effectiveFrom": "2027-01-01T00:00:00Z",
                "prices": [{"model": "acme/other", "basis": "subscription"}]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = send(&app.router, auth_get("/api/v1/task-measures", &token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"]["tasks"], 1);

    let (status, body) = send(&app.router, post(&verdict, json!({"verdict": "accepted"}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["verdict"], "accepted");

    let (status, body) = send(&app.router, get("/api/v1/task-measures")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let total = &body["total"];
    assert_eq!(total["byDisposition"]["accepted_by_human"], 1, "{body}");
    assert_eq!(total["byDisposition"]["unresolved"], 0);
    assert_eq!(
        (&total["acceptedChanges"], &total["mergedChanges"]),
        (&json!(1), &json!(0))
    );
    // 0.30 + 0.15, metered, for one accepted change.
    assert_eq!(total["cost"]["byCurrency"]["EUR"]["meteredMicros"], 450_000);
    assert_eq!(total["costPerAcceptedChange"]["byCurrency"]["EUR"], 450_000);
    assert_eq!(total["costPerAcceptedChange"]["lowerBound"], false);
    assert_eq!(total["costPerAcceptedChange"]["noValue"], Value::Null);
    let task = &body["tasks"][0];
    assert_eq!(task["key"], format!("item:{}", item.id));
    assert_eq!(task["stableKey"], false);
    assert_eq!(task["deliverySeconds"], 3600);
    // Not observed is not zero.
    assert_eq!(task["activeHumanSeconds"], Value::Null);
    assert_eq!(task["correctiveEdits"], Value::Null);
    assert_eq!(task["firstResultSeconds"], Value::Null);
    assert_eq!(body["tasksOmitted"], 0);
    assert_eq!(body["segments"].as_array().unwrap().len(), 1);
    assert_eq!(task["interventions"], 0);

    // A person cancels the item and retries it: two interventions, read from what the
    // queue's own handlers record.
    for action in ["cancel", "retry"] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{team}/queue/{}/{action}", item.id),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{action}: {body}");
    }
    let (_, body) = send(&app.router, get("/api/v1/task-measures")).await;
    assert_eq!(body["tasks"][0]["interventions"], 2, "{body}");
    assert_eq!(body["total"]["interventions"], 2);

    // The window: a filter on another team, an end before the task, and limits.
    let (_, body) = send(
        &app.router,
        get(&format!("/api/v1/task-measures?teamId={other_team}")),
    )
    .await;
    assert_eq!(body["total"]["tasks"], 0, "{body}");
    assert_eq!(
        body["total"]["costPerAcceptedChange"]["noValue"],
        "no_accepted_change"
    );
    let (status, body) = send(
        &app.router,
        get("/api/v1/task-measures?from=2020-01-01T00:00:00Z&until=2020-06-01T00:00:00Z"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"]["tasks"], 0);
    for query in [
        "from=2020-06-01T00:00:00Z&until=2020-01-01T00:00:00Z",
        "from=2020-01-01T00:00:00Z&until=2021-06-01T00:00:00Z",
        "from=2999-01-01T00:00:00Z",
    ] {
        let (status, body) =
            send(&app.router, get(&format!("/api/v1/task-measures?{query}"))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}: {body}");
        assert_eq!(body["error"]["code"], "validation_error");
    }
    // An end in the future is the present: the window is closed when it is read.
    let (status, body) = send(
        &app.router,
        get("/api/v1/task-measures?until=2999-01-01T00:00:00Z"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let until: chrono::DateTime<chrono::Utc> = body["until"].as_str().unwrap().parse().unwrap();
    assert!(until <= chrono::Utc::now());
    assert_eq!(body["total"]["tasks"], 1);
}

#[tokio::test]
async fn saving_overlapping_sources_checks_the_reported_instance() {
    for provider in ["gitlab", "github"] {
        let Some(mut app) = test_app_allowing_loopback().await else {
            return;
        };
        app.state.outbound = orbit_security::OutboundPolicy::new(true, "127.0.0.1,localhost");
        let fixture = ClaimFixture::start(provider).await;
        let first = fixture
            .connection_at(&app, app.org_id, Some("read-a"), "127.0.0.1")
            .await;
        let second = fixture
            .connection_at(&app, app.org_id, Some("read-b"), "localhost")
            .await;
        fixture.team(&app, first, false).await;
        let key = if provider == "gitlab" {
            "project"
        } else {
            "repository"
        };
        let save = |connection: Uuid, enabled: bool| {
            post(
                "/api/v1/agent-teams",
                json!({
                    "name":format!("guard-{}",Uuid::now_v7()),"mode":"pipeline","instructions":"Read",
                    "steps":[{"agentId":app.agent_id}],"workSource":{"enabled":enabled,"provider":provider,"connectionId":connection,key:ClaimFixture::TARGET,"labels":["ready"]}
                }),
            )
        };
        for missing in [false, true] {
            fixture.state.lock().unwrap().hide_web_url = missing;
            let (status, body) = send(&app.router, save(second, true)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert!(
                body.to_string().contains("overlapping work sources"),
                "{body}"
            );
            assert!(!body.to_string().contains("example.test"));
        }
        for request in [save(first, true), save(second, false)] {
            let (status, body) = send(&app.router, request).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
    }
}

/// Readiness names the setup of a worker, and what that worker can reach, only to somebody
/// who may see the setup. The list of workers does the same.
#[tokio::test]
async fn readiness_does_not_describe_a_worker_setup_the_caller_cannot_see() {
    let Some(app) = test_app_allowing_loopback().await else {
        return;
    };
    let gitlab = GitlabIntentFixture::start().await;
    let read = json!({"version":"v1","goal":{"kind":"read_only"}});
    let (team, _) = gitlab.team(&app, Some(&read)).await;
    share_org(&app, "agent_teams", team).await;
    let fx = d2_fixture(&app).await;
    sqlx::query("UPDATE worker_profiles SET env_mappings = '[]', allow_glab = true WHERE id = $1")
        .bind(fx.profile_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    app.store
        .create_worker_token(
            app.org_id,
            Some(fx.profile_id),
            "team-a-worker",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let worker = format!("team-a-worker-{}", Uuid::now_v7());
    heartbeat_declaring(
        &app,
        &issued.token,
        &worker,
        &["git"],
        Some(current_guarantees()),
        json!([{ "kind": "glab_login", "codeHosts": ["gitlab"], "location": "~/.config/glab-cli/config.yml" }]),
    )
    .await;
    let path = format!("/api/v1/agent-teams/{team}/readiness");
    for (request, visible) in [
        (get(&path), true),
        (auth_get(&path, &fx.mallory_token), false),
    ] {
        let (status, body) = send(&app.router, request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let row = body["workers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["workerId"] == worker)
            .unwrap();
        assert_eq!(row["profile"] == "Team A worker", visible, "{row}");
        assert_eq!(row["profile"].is_null(), !visible, "{row}");
        assert_eq!(row["isolation"] != json!([]), visible, "{row}");
        assert_eq!(row["profileHandsOutToken"], visible, "{row}");
    }
}
