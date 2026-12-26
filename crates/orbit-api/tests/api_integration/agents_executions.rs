//! Agents and executions: CRUD and versions, starting and rerunning executions,
//! idempotency, concurrency, placement, harness selection and schedule occurrences.
use super::*;

#[tokio::test]
async fn agent_crud_validation_and_export() {
    let Some(app) = test_app(true).await else {
        return;
    };

    let (status, body) = send(&app.router, get("/api/v1/agents?limit=10")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["harness"], "mock");

    let (status, body) = send(&app.router, post("/api/v1/agents", definition())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    assert_eq!(body["telegram_test"], Value::Null);
    assert_eq!(body["spec"]["autonomy"]["level"], 2);

    // Unknown harness → validation error envelope.
    let mut invalid = definition();
    invalid["spec"]["harness"]["type"] = json!("not-a-harness");
    let (status, body) = send(&app.router, post("/api/v1/agents", invalid)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "validation_error");

    // Semantic validation (bad cron) → 422 with field details.
    let mut invalid = definition();
    invalid["spec"]["triggers"] = json!([{ "type": "schedule", "cron": "nope" }]);
    invalid["metadata"]["name"] = json!("Invalid Agent");
    let (status, body) = send(&app.router, post("/api/v1/agents", invalid)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "validation_error");
    assert!(body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|issue| issue["path"].as_str().unwrap_or("").contains("triggers")));

    // Export
    let (status, _) = send(&app.router, get(&format!("/api/v1/agents/{id}/export"))).await;
    assert_eq!(status, StatusCode::OK);

    // 404 envelope
    let (status, body) = send(
        &app.router,
        get(&format!("/api/v1/agents/{}", Uuid::now_v7())),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
async fn unsupported_output_cap_blocks_save_and_legacy_runs_but_preserves_reads() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut capped = definition();
    capped["spec"]["resources"]["maxOutputTokens"] = json!(42);
    let (status, body) = send(&app.router, post("/api/v1/agents", capped)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body["error"]["details"][0]["path"],
        "spec.resources.maxOutputTokens"
    );

    // Simulate an existing version from before validation was tightened.
    sqlx::query("UPDATE agent_versions SET spec = jsonb_set(spec, '{resources,maxOutputTokens}', '42') WHERE agent_id = $1")
        .bind(app.agent_id).execute(app.store.pool()).await.unwrap();
    let url = format!("/api/v1/agents/{}", app.agent_id);
    let (status, agent) = send(&app.router, get(&url)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(agent["spec"]["resources"]["maxOutputTokens"], 42);
    assert_eq!(
        send(&app.router, get(&format!("{url}/export"))).await.0,
        StatusCode::OK
    );
    let (status, body) = send(
        &app.router,
        post(
            &format!("{url}/executions"),
            json!({"task":"test","harness":"mock"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body["error"]["details"][0]["path"],
        "spec.resources.maxOutputTokens"
    );
    assert_eq!(execution_count(app.store.pool(), app.agent_id).await, 0);
}

#[tokio::test]
async fn platform_models_on_claude_code_block_saves_and_runs_but_preserve_reads() {
    let Some(app) = test_app(true).await else {
        return;
    };
    app.store
        .create_provider(
            app.org_id,
            None,
            "cc-platform",
            "openai_compatible",
            &json!({ "baseUrl": "http://127.0.0.1:9/v1", "model": "m" }),
            None,
            true,
        )
        .await
        .unwrap();
    let harness = json!({ "type": "claude_code", "executionMode": "on_demand", "config": {} });
    let platform = json!({ "management": "platform", "provider": "cc-platform", "model": "m" });
    let mut claude = definition();
    claude["spec"]["harness"] = harness.clone();
    claude["spec"]["model"] = platform.clone();
    let (status, body) = send(&app.router, post("/api/v1/agents", claude.clone())).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "spec.model.management");

    // An agent that pins no harness saves with a platform model whatever the default
    // is (a run picks its harness), and so do harness management on Claude Code and a
    // platform model on OpenCode.
    let mut unpinned = claude.clone();
    unpinned["spec"].as_object_mut().unwrap().remove("harness");
    unpinned["metadata"]["name"] = json!("Unpinned platform agent");
    let (status, body) = send(&app.router, post("/api/v1/agents", unpinned)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mut harness_managed = claude.clone();
    harness_managed["spec"]["model"] = json!({ "management": "harness" });
    let (status, body) = send(&app.router, post("/api/v1/agents", harness_managed)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mut opencode = claude.clone();
    opencode["spec"]["harness"]["type"] = json!("opencode");
    opencode["metadata"]["name"] = json!("OpenCode platform agent");
    let (status, created) = send(&app.router, post("/api/v1/agents", opencode)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");

    // Moving that agent to Claude Code is refused like a create.
    let url = format!("/api/v1/agents/{}", created["id"].as_str().unwrap());
    let (status, body) = send(
        &app.router,
        patch_json(&url, json!({ "definition": claude })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "spec.model.management");

    // An agent stored before the check still reads and lists, and its runs are refused.
    sqlx::query(
        "UPDATE agent_versions SET spec = jsonb_set(jsonb_set(spec, '{harness}', $2), '{model}', $3) WHERE agent_id = $1",
    )
    .bind(app.agent_id)
    .bind(&harness)
    .bind(&platform)
    .execute(app.store.pool())
    .await
    .unwrap();
    let url = format!("/api/v1/agents/{}", app.agent_id);
    let (status, agent) = send(&app.router, get(&url)).await;
    assert_eq!(status, StatusCode::OK, "{agent}");
    assert_eq!(agent["spec"]["model"]["management"], "platform");
    let (status, list) = send(&app.router, get("/api/v1/agents")).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(
        list.to_string().contains(&app.agent_id.to_string()),
        "{list}"
    );
    let (status, body) = send(
        &app.router,
        post(&format!("{url}/executions"), json!({ "task": "test" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "spec.model.management");
    assert_eq!(execution_count(app.store.pool(), app.agent_id).await, 0);
}

#[tokio::test]
async fn oversized_tasks_are_rejected_before_the_harness() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "x".repeat(150 * 1024) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["path"] == "task")));
}

#[tokio::test]
async fn run_task_is_stored_as_the_single_run_instruction() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let task = "AURORA-259-API-UNIQUE-RUN-INSTRUCTION";
    let configured = "AURORA-259-API-CONFIGURED-SYSTEM-INSTRUCTIONS";
    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .body(Body::from(json!({ "task": task }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let execution = app
        .store
        .get_execution(app.org_id, execution_id)
        .await
        .unwrap();
    let input = execution.input;
    assert_eq!(input["task"], task);
    assert_eq!(input["task"].as_str().unwrap().matches(task).count(), 1);
    // Configured system instructions live in the agent spec, never in run input.
    assert!(input.get("instructions").is_none());
    assert!(!input.to_string().contains(configured));
}

#[tokio::test]
async fn execution_creation_is_idempotent_and_streams_events() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let request = |key: &str| {
        Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .header("idempotency-key", key)
            .body(Body::from(json!({ "task": "test task" }).to_string()))
            .unwrap()
    };
    let (status, body) = send(&app.router, request("api-test-idem")).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution_id = body["id"].as_str().unwrap().to_string();
    assert_eq!(body["status"], "queued");

    let (status, body2) = send(&app.router, request("api-test-idem")).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body2["id"], body["id"]);

    // Simulate the worker's durable writes so we can verify read endpoints.
    let execution_id = Uuid::parse_str(&execution_id).unwrap();
    app.store
        .claim_execution(execution_id, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(execution_id, Some("session-test"))
        .await
        .unwrap();
    app.store
        .append_execution_event(
            app.org_id,
            execution_id,
            "log",
            orbit_domain::LogLevel::Info,
            "hello from test",
            &json!({}),
        )
        .await
        .unwrap();
    app.store
        .finish_execution(
            execution_id,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({ "ok": true })),
            None,
            None,
            Some("session-test"),
        )
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        get(&format!("/api/v1/executions/{execution_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "succeeded");
    assert_eq!(body["output"]["ok"], true);

    let (status, body) = send(
        &app.router,
        get(&format!("/api/v1/executions/{execution_id}/events")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["message"] == "hello from test"));

    // SSE replay includes snapshot, the stored event and a done marker.
    let response = app
        .router
        .clone()
        .oneshot(get(&format!(
            "/api/v1/executions/{execution_id}/events/stream"
        )))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // The envelope middleware must leave streams alone.
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "text/event-stream"
    );
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("event: snapshot"), "{text}");
    assert!(text.contains("event: execution.event"), "{text}");
    assert!(text.contains("event: done"), "{text}");
}

/// A YAML escape in Markdown frontmatter decodes to NUL after the JSON extractor's check
/// (#438). PostgreSQL text cannot store one, so the import refuses it with 422 instead of
/// a storage error.
#[tokio::test]
async fn markdown_imports_refuse_nul_from_frontmatter_escapes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for (kind, frontmatter, field) in [
        ("agent", "name: \"Bad\\0 Agent\"", "name"),
        (
            "agent",
            "name: Agent\ndescription: \"bad\\0\"",
            "description",
        ),
        ("agent", "name: Agent\nmodel: \"p/m\\0\"", "model"),
        ("skill", "name: \"Bad\\0 Skill\"", "name"),
        (
            "skill",
            "name: Skill\ndescription: \"bad\\0\"",
            "description",
        ),
    ] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/import/opencode",
                json!({
                    "kind": kind,
                    "filename": "nul.md",
                    "content": format!("---\n{frontmatter}\n---\nDo the work.\n"),
                }),
            ),
        )
        .await;
        assert_envelope(
            status,
            &body,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
        );
        assert_eq!(body["error"]["details"][0]["path"], field, "{kind}: {body}");
    }
}

/// An imported skill follows the rules of a saved one, so it can be saved again.
#[tokio::test]
async fn an_imported_skill_has_a_name_that_can_be_saved() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let name = "n".repeat(121);
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/import/opencode",
            json!({
                "kind": "skill",
                "filename": "SKILL.md",
                "content": format!("---\nname: {name}\n---\nDo the work.\n"),
            }),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    assert_eq!(body["error"]["details"][0]["path"], "name", "{body}");
}

/// #438: NUL characters, unknown worker-token harnesses and triggers on archived agents
/// are refused with 4xx instead of a 500 or a resource that can never work.
#[tokio::test]
async fn invalid_text_harnesses_and_archived_triggers_are_refused() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut nul = definition();
    nul["metadata"]["name"] = json!("bad\u{0000}name");
    let (status, body) = send(&app.router, post("/api/v1/agents", nul)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "body");
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/skills",
            json!({ "name": "x", "slug": "x", "content": "a\u{0000}" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/model-prices",
            json!({
                "version": "2026\u{0000}", "currency": "EUR",
                "effectiveFrom": "2026-11-01T00:00:00Z",
                "prices": [{"model": "acme/m", "basis": "metered", "inputMicrosPerMillion": 1}],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/worker-tokens",
            json!({ "name": "t", "harnesses": ["zzz"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"][0]["message"]
        .as_str()
        .unwrap()
        .contains("zzz"));

    app.store
        .set_agent_status(
            app.org_id,
            app.agent_id,
            orbit_domain::AgentStatus::Archived,
        )
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/triggers",
            json!({ "agentId": app.agent_id, "kind": "manual", "config": {} }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

/// A worker for the mock harness that has just reported. Returns its token id.
async fn online_worker(app: &TestApp, worker_id: &str) -> Uuid {
    let harnesses = ["mock".to_string()];
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            None,
            worker_id,
            &issued.prefix,
            &issued.hash,
            &harnesses,
        )
        .await
        .unwrap();
    let worker_id = format!("{worker_id}-{}", app.org_id);
    assert!(app
        .store
        .upsert_worker_heartbeat(app.org_id, token.id, &worker_id, &harnesses, "local", None)
        .await
        .unwrap());
    token.id
}

/// ADR 0032: a run that no online worker can take does not keep its agent from starting
/// another. They may not pile up, and once workers come online the agent still runs only
/// as many at a time as its limit allows.
#[tokio::test]
async fn a_run_without_a_worker_does_not_block_its_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let agent = bound_agent(&app, owner.id, None, None).await;
    let path = format!("/api/v1/agents/{agent}/executions");
    let start = || {
        send(
            &app.router,
            auth_post(&path, "test-token", json!({ "task": "t" })),
        )
    };

    for _ in 0..orbit_domain::MAX_RUNS_WITHOUT_WORKER {
        let (status, body) = start().await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    }
    let (status, body) = start().await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("no online worker can take them"),
        "{message}"
    );

    // A worker that was started for one other run never asks for these.
    let token = online_worker(&app, "late-worker").await;
    sqlx::query(
        "WITH setup AS (INSERT INTO worker_profiles (id, org_id, name, harness_kind) \
             VALUES ($1, $2, 'single', 'mock') RETURNING id, org_id) \
         INSERT INTO worker_launches (id, org_id, profile_id, name, target, image, status, \
             single_execution, single_execution_id, worker_token_id) \
         SELECT $1, org_id, id, 'single', 'local', 'x:1', 'running', true, $1, $3 FROM setup",
    )
    .bind(Uuid::now_v7())
    .bind(app.org_id)
    .bind(token)
    .execute(app.store.pool())
    .await
    .unwrap();
    let load = app.store.agent_load(app.org_id, agent, 60).await.unwrap();
    assert_eq!((load.active, load.without_worker), (0, 10));
    sqlx::query("DELETE FROM worker_launches WHERE org_id = $1")
        .bind(app.org_id)
        .execute(app.store.pool())
        .await
        .unwrap();

    // It can take any run: what waits counts again.
    let load = app.store.agent_load(app.org_id, agent, 60).await.unwrap();
    assert_eq!((load.active, load.without_worker), (10, 0));
    let (status, body) = start().await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body.to_string().contains("maxConcurrentExecutions is 1"));

    // Many claims at once still give the agent one run at a time, every time.
    let harnesses = ["mock".to_string()];
    let agents = [agent];
    for _ in 0..3 {
        let claims = (0..8).map(|index| {
            let (store, org, harnesses, agents) =
                (app.store.clone(), app.org_id, &harnesses, &agents);
            async move {
                store
                    .claim_next_queued(
                        org,
                        &format!("w{index}"),
                        harnesses,
                        "local",
                        agents,
                        None,
                        None,
                    )
                    .await
                    .unwrap()
            }
        });
        let taken: Vec<_> = futures::future::join_all(claims)
            .await
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(taken.len(), 1);
        // A launch for one execution keeps to the limit too.
        let waiting: Uuid = sqlx::query_scalar(
            "SELECT id FROM executions WHERE agent_id = $1 AND status = 'queued' LIMIT 1",
        )
        .bind(agent)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
        assert!(matches!(
            app.store
                .claim_execution_for_launch(waiting, "launched", token)
                .await,
            Err(orbit_store::StoreError::Conflict(_))
        ));
        sqlx::query("UPDATE executions SET status = 'succeeded' WHERE id = $1")
            .bind(taken[0].id)
            .execute(&raw_pool().await)
            .await
            .unwrap();
    }
}

/// Two workers that ask at the same time get two runs of the same agent. The first is
/// held between taking its run and its commit, the moment the second used to go away
/// with nothing.
#[tokio::test]
async fn workers_that_ask_together_get_runs_of_one_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let mut value = definition();
    value["spec"]["resources"] = json!({ "maxConcurrentExecutions": 2 });
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(value).unwrap();
    let (agent, version) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();
    for _ in 0..3 {
        sqlx::query(
            "INSERT INTO executions (id, org_id, agent_id, agent_version_id, agent_name,
                                     harness_kind, trigger_source, status, input)
             VALUES ($1, $2, $3, $4, 'Two at once', 'mock', 'manual', 'queued', '{\"task\":\"t\"}')",
        )
        .bind(Uuid::now_v7())
        .bind(app.org_id)
        .bind(agent.id)
        .bind(version.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    }
    let pool = raw_pool().await;
    let mut turn = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('agent-claims:' || $1::text), 0)")
        .bind(agent.id)
        .execute(&mut *turn)
        .await
        .unwrap();
    let claim = |worker: &'static str| {
        let (store, org, agents) = (app.store.clone(), app.org_id, [agent.id]);
        tokio::spawn(async move {
            store
                .claim_next_queued(
                    org,
                    worker,
                    &["mock".to_string()],
                    "local",
                    &agents,
                    None,
                    None,
                )
                .await
                .unwrap()
        })
    };
    let waiting = |count: i64| {
        let pool = &pool;
        async move {
            for _ in 0..200 {
                let waiters: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_locks
                     WHERE locktype = 'advisory' AND NOT granted
                       AND classid = hashtext('agent-claims:' || $1::text)::bit(32)::bigint::oid",
                )
                .bind(agent.id)
                .fetch_one(pool)
                .await
                .unwrap();
                if waiters >= count {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
    };
    let first = claim("w1");
    waiting(1).await;
    let second = claim("w2");
    waiting(2).await;
    turn.commit().await.unwrap();
    let first = first.await.unwrap().expect("a run for the first worker");
    let second = second.await.unwrap().expect("a run for the second worker");
    assert_ne!(first.id, second.id);
    // The limit of the agent still holds.
    assert!(claim("w3").await.unwrap().is_none());
}

/// A worker that asks while nothing is queued is answered before the credentials of its
/// setup are looked up: a setup that cannot be read shows whether they were.
#[tokio::test]
async fn an_idle_claim_does_not_look_up_the_setups_credentials() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let profile = d2_profile(&app, &format!("idle-{}", Uuid::now_v7())).await;
    sqlx::query("UPDATE worker_profiles SET env_mappings = '[\"broken\"]' WHERE id = $1")
        .bind(profile)
        .execute(app.store.pool())
        .await
        .unwrap();
    let issued = orbit_security::issue_worker_token();
    app.store
        .create_worker_token(
            app.org_id,
            Some(profile),
            "idle",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let claim = || {
        send(
            &app.router,
            worker_request(
                "POST",
                "/api/v1/worker/claim",
                &issued.token,
                Some(json!({
                    "workerId": "idle", "harnesses": ["mock"], "target": "local",
                    "guarantees": current_guarantees(),
                })),
            ),
        )
    };
    let (status, body) = claim().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["execution"], Value::Null);

    // With work in the queue the setup is read, and its error is reported.
    queue_execution(&app, "work").await;
    let (status, body) = claim().await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
}

/// A follow-up keeps which run it continues, and may only name a run of the same agent.
#[tokio::test]
async fn a_follow_up_keeps_the_run_it_continues() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let agent = bound_agent(&app, owner.id, None, None).await;
    let other = bound_agent(&app, owner.id, None, None).await;
    let start = |agent: Uuid, body: Value| {
        let router = app.router.clone();
        async move {
            let path = format!("/api/v1/agents/{agent}/executions");
            send(&router, auth_post(&path, "test-token", body)).await
        }
    };
    let (_, first) = start(agent, json!({ "task": "first" })).await;
    let (status, next) = start(agent, json!({ "task": "next", "continues": first["id"] })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{next}");
    assert_eq!(next["input"]["continues"], first["id"]);
    assert!(first["input"].get("continues").is_none());
    for (agent, earlier) in [(other, first["id"].clone()), (agent, json!(Uuid::now_v7()))] {
        let (status, body) = start(agent, json!({ "task": "x", "continues": earlier })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
}

/// #433: the concurrency limit and the hourly quota are counted and inserted under one
/// per-agent lock, so a burst of parallel requests cannot all pass the count.
#[tokio::test]
async fn parallel_requests_respect_agent_concurrency_and_quota() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app
        .store
        .list_users(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == "owner")
        .unwrap();

    async fn burst(app: &TestApp, agent: Uuid, n: usize) -> Vec<StatusCode> {
        let requests = (0..n).map(|index| {
            let router = app.router.clone();
            async move {
                send(
                    &router,
                    auth_post(
                        &format!("/api/v1/agents/{agent}/executions"),
                        "test-token",
                        json!({ "task": format!("slow parallel {index}") }),
                    ),
                )
                .await
                .0
            }
        });
        futures::future::join_all(requests).await
    }

    // With a worker online a queued run counts against the limit.
    online_worker(&app, "burst-worker").await;

    // maxConcurrentExecutions: 1 (the default definition).
    let single = bound_agent(&app, owner.id, None, None).await;
    let statuses = burst(&app, single, 20).await;
    let accepted = statuses
        .iter()
        .filter(|status| **status == StatusCode::ACCEPTED)
        .count();
    assert_eq!(accepted, 1, "{statuses:?}");
    assert!(
        statuses
            .iter()
            .all(|status| *status == StatusCode::ACCEPTED
                || *status == StatusCode::TOO_MANY_REQUESTS),
        "{statuses:?}"
    );
    assert_eq!(
        app.store
            .agent_load(app.org_id, single, 60)
            .await
            .unwrap()
            .active,
        1
    );

    // Hourly quota of 3 with room for 20 concurrent runs: exactly 3 are created.
    let mut value = definition();
    value["spec"]["resources"]["maxConcurrentExecutions"] = json!(20);
    value["spec"]["autonomy"]["maxExecutionsPerHour"] = json!(3);
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(value).unwrap();
    let (quota, _) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, quota.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    let statuses = burst(&app, quota.id, 20).await;
    let accepted = statuses
        .iter()
        .filter(|status| **status == StatusCode::ACCEPTED)
        .count();
    assert_eq!(accepted, 3, "{statuses:?}");
    let since = chrono::Utc::now() - chrono::Duration::hours(1);
    assert_eq!(
        app.store
            .count_executions_since(app.org_id, quota.id, since)
            .await
            .unwrap(),
        3
    );
}

#[tokio::test]
async fn same_agent_queues_on_different_harnesses() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut value = definition();
    value["spec"].as_object_mut().unwrap().remove("harness");
    value["spec"]["resources"]["maxConcurrentExecutions"] = json!(2);
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(value).unwrap();
    let owner = app
        .store
        .list_users(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == "owner")
        .unwrap();
    let (agent, _) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    app.store
        .set_platform_setting(
            "harness_default",
            &json!({ "default": "mock" }),
            Some(owner.id),
        )
        .await
        .unwrap();

    let (status, first) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{}/executions", agent.id),
            "test-token",
            json!({ "task": "default harness" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(first["harnessKind"], "mock");

    let (status, second) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{}/executions", agent.id),
            "test-token",
            json!({ "task": "pi override", "harness": "pi" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(second["harnessKind"], "pi");
}

#[tokio::test]
async fn a2a_publishes_cards_and_maps_tasks_to_executions() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent_id = app.agent_id;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{agent_id}/a2a"),
            json!({ "enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert!(body["cardUrl"]
        .as_str()
        .unwrap()
        .ends_with("/.well-known/agent-card.json"));

    let (status, card) = send(
        &app.router,
        get(&format!(
            "/a2a/agents/{agent_id}/.well-known/agent-card.json"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["protocolVersion"], "0.3.0");
    assert!(card["url"]
        .as_str()
        .unwrap()
        .ends_with(&format!("/a2a/agents/{agent_id}/invoke")));

    // A2A version negotiation is explicit in the response and card.
    let versioned_request = Request::builder()
        .uri(format!(
            "/a2a/agents/{agent_id}/.well-known/agent-card.json"
        ))
        .header("a2a-version", "1.0.0")
        .body(Body::empty())
        .unwrap();
    let versioned_response = app.router.clone().oneshot(versioned_request).await.unwrap();
    assert_eq!(versioned_response.status(), StatusCode::OK);
    assert_eq!(versioned_response.headers()["a2a-version"], "1.0.0");
    let versioned_card: Value = serde_json::from_slice(
        &versioned_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(
        versioned_card["supportedInterfaces"][0]["protocolVersion"],
        "1.0"
    );

    let message_id = Uuid::now_v7().to_string();
    let send_body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "message/send",
        "params": { "message": {
            "kind": "message", "messageId": message_id, "role": "user",
            "contextId": "ctx-1", "parts": [{ "kind": "text", "text": "hello there" }]
        }}
    });
    let mut nul = send_body.clone();
    nul["params"]["message"]["parts"][0]["text"] = json!("hello\u{0000}");
    for path in ["", "/invoke"] {
        let uri = format!("/a2a/agents/{agent_id}{path}");
        let (status, body) = send(&app.router, post(&uri, nul.clone())).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let (status, sent) = send(
        &app.router,
        post(&format!("/a2a/agents/{agent_id}"), send_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let task_id = sent["result"]["id"].as_str().unwrap().to_string();
    assert!(task_id.starts_with("agent:"), "{sent}");
    assert_eq!(sent["result"]["contextId"], "ctx-1");
    assert_eq!(sent["result"]["status"]["state"], "submitted");

    // The same A2A message id returns the same task (idempotent retry).
    let (status, retried) = send(
        &app.router,
        post(&format!("/a2a/agents/{agent_id}"), send_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["result"]["id"], sent["result"]["id"]);

    let (status, polled) = send(
        &app.router,
        post(
            &format!("/a2a/agents/{agent_id}"),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tasks/get", "params": { "id": task_id } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{polled}");
    assert_eq!(polled["result"]["id"], sent["result"]["id"]);

    let (status, cancelled) = send(
        &app.router,
        post(
            &format!("/a2a/agents/{agent_id}"),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tasks/cancel", "params": { "id": task_id } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["result"]["status"]["state"], "canceled");

    // A later message in the same agent/context resumes the recorded session.
    let execution_id = task_id.rsplit(':').next().unwrap().parse::<Uuid>().unwrap();
    sqlx::query(
        "UPDATE executions SET session_ref = 'a2a-session-1', status = 'succeeded', finished_at = now() WHERE id = $1",
    )
        .bind(execution_id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let (status, next) = send(
        &app.router,
        post(
            &format!("/a2a/agents/{agent_id}"),
            json!({
                "jsonrpc": "2.0", "id": 9, "method": "message/send",
                "params": { "message": {
                    "kind": "message", "messageId": Uuid::now_v7().to_string(), "role": "user",
                    "contextId": "ctx-1", "parts": [{ "kind": "text", "text": "follow up" }]
                }}
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{next}");
    let next_execution = next["result"]["id"]
        .as_str()
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let resumed = app
        .store
        .get_execution(app.org_id, next_execution)
        .await
        .unwrap();
    assert_eq!(resumed.session_ref.as_deref(), Some("a2a-session-1"));

    // Two reads of a finished task name the same artifact and message.
    sqlx::query("UPDATE executions SET output = '{\"text\": \"done\"}' WHERE id = $1")
        .bind(execution_id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let mut reads = Vec::new();
    for id in 0..2 {
        let (status, read) = send(
            &app.router,
            post(
                &format!("/a2a/agents/{agent_id}"),
                json!({ "jsonrpc": "2.0", "id": id, "method": "tasks/get", "params": { "id": task_id } }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert!(
            read["result"]["artifacts"][0]["artifactId"].is_string(),
            "{read}"
        );
        reads.push(read["result"].clone());
    }
    assert_eq!(reads[0]["artifacts"], reads[1]["artifacts"]);
    assert_eq!(
        reads[0]["status"]["message"]["messageId"],
        reads[1]["status"]["message"]["messageId"]
    );

    // Pre-0.3 A2A clients (including older LiteLLM discovery) use agent.json.
    for path in [
        format!("/a2a/agents/{agent_id}/.well-known/agent.json"),
        format!("/a2a/agents/{agent_id}/invoke/.well-known/agent.json"),
    ] {
        let (status, legacy) = send(&app.router, get(&path)).await;
        assert_eq!(status, StatusCode::OK, "{path}: {legacy}");
        assert_eq!(legacy["url"], card["url"]);
    }

    // Unpublishing makes the card disappear.
    let (status, _) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{agent_id}/a2a"),
            json!({ "enabled": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app.router,
        get(&format!(
            "/a2a/agents/{agent_id}/.well-known/agent-card.json"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A task id names its agent or team: `agent:<A>:<run>` reaches only runs of A. A forged
/// id with another agent's run is not found, so a published agent cannot be used to read
/// (or cancel) the runs of a private one.
#[tokio::test]
async fn a2a_task_ids_reach_only_runs_of_their_own_agent_or_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let published = app.agent_id;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{published}/a2a"),
            json!({ "enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let private = create_demo_agent(&app.store, app.org_id, owner.id).await;
    make_private(&app.store, app.org_id, "agents", private, owner.id).await;
    let hidden_run = seed_execution(&app.store, app.org_id, private).await;
    let forged = format!("agent:{published}:{hidden_run}");

    let member = operator(&app, "a2a-forger@test.local").await;
    let member_token = token_for(&app.store, app.org_id, member.id, "a2a").await;
    for token in [member_token.as_str(), "test-token"] {
        for method in ["tasks/get", "tasks/resubscribe", "tasks/cancel"] {
            let (status, body) = send(
                &app.router,
                auth_post(
                    &format!("/a2a/agents/{published}"),
                    token,
                    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": { "id": forged } }),
                ),
            )
            .await;
            assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
            assert!(!body.to_string().contains("seeded"), "{method}: {body}");
        }
    }
    let untouched = app
        .store
        .get_execution(app.org_id, hidden_run)
        .await
        .unwrap();
    assert_eq!(untouched.status, "queued");

    // Team task ids are bound to their team the same way.
    let published_team = make_team(&app, vec![app.agent_id], json!({})).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{published_team}/a2a"),
            json!({ "enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let other_team = make_team(&app, vec![app.agent_id], json!({})).await;
    let other_run = start_run(&app, other_team).await;
    let before = app.store.get_team_run(app.org_id, other_run).await.unwrap();
    for method in ["tasks/get", "tasks/cancel"] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/a2a/teams/{published_team}"),
                json!({
                    "jsonrpc": "2.0", "id": 2, "method": method,
                    "params": { "id": format!("team:{published_team}:{other_run}") }
                }),
            ),
        )
        .await;
        assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    }
    let after = app.store.get_team_run(app.org_id, other_run).await.unwrap();
    assert_eq!(after.status, before.status, "{after:?}");
}

/// An A2A endpoint answers only for runs of its own resource: a task id of another
/// published agent, sent to this agent's endpoint, is not found there.
#[tokio::test]
async fn a2a_endpoints_answer_only_for_their_own_tasks() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let first = app.agent_id;
    let second = create_demo_agent(&app.store, app.org_id, owner.id).await;
    for agent in [first, second] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agents/{agent}/a2a"),
                json!({ "enabled": true }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let run = seed_execution(&app.store, app.org_id, second).await;
    let task_id = format!("agent:{second}:{run}");
    let ask = |agent: Uuid, method: &str| {
        post(
            &format!("/a2a/agents/{agent}"),
            json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": { "id": task_id } }),
        )
    };
    let (status, body) = send(&app.router, ask(second, "tasks/get")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for method in ["tasks/get", "tasks/resubscribe", "tasks/cancel"] {
        let (status, body) = send(&app.router, ask(first, method)).await;
        assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    }
    let untouched = app.store.get_execution(app.org_id, run).await.unwrap();
    assert_eq!(untouched.status, "queued");
}

/// Every A2A method answers with the task, so it needs the permission that reads the
/// run through the REST API: executions:read for an agent, harnesses:read for a team.
#[tokio::test]
async fn a2a_methods_need_the_permission_that_reads_the_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    for path in [
        format!("/api/v1/agents/{}/a2a", app.agent_id),
        format!("/api/v1/agent-teams/{team}/a2a"),
    ] {
        let (status, body) = send(&app.router, post(&path, json!({ "enabled": true }))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let get = json!({ "jsonrpc": "2.0", "id": 1, "method": "tasks/get",
                      "params": { "id": format!("agent:{}:{}", app.agent_id, Uuid::now_v7()) } });
    let team_get = json!({ "jsonrpc": "2.0", "id": 1, "method": "tasks/get",
                           "params": { "id": format!("team:{team}:{}", Uuid::now_v7()) } });
    let agent_path = format!("/a2a/agents/{}", app.agent_id);
    let team_path = format!("/a2a/teams/{team}");
    let without_executions = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "a2a-no-executions",
        &["agents:read", "harnesses:read"],
    )
    .await;
    let without_harnesses = token_with_scopes(
        &app.store,
        app.org_id,
        owner.id,
        "a2a-no-harnesses",
        &["agents:read", "executions:read"],
    )
    .await;
    let (status, body) = send(
        &app.router,
        auth_post(&agent_path, &without_executions, get.clone()),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = send(
        &app.router,
        auth_post(&team_path, &without_harnesses, team_get.clone()),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    // The 1.0 name of a method needs the same permission (#990).
    for (path, token, call) in [
        (&agent_path, &without_executions, &get),
        (&team_path, &without_harnesses, &team_get),
    ] {
        let mut call = call.clone();
        call["method"] = json!("GetTask");
        let mut request = auth_post(path, token, call);
        request
            .headers_mut()
            .insert("a2a-version", "1.0".parse().unwrap());
        let (status, body) = send(&app.router, request).await;
        assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    }
    // With the permission, an unknown task is simply not found.
    let (status, body) = send(&app.router, auth_post(&agent_path, &without_harnesses, get)).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    let (status, body) = send(
        &app.router,
        auth_post(&team_path, &without_executions, team_get),
    )
    .await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
}

#[tokio::test]
async fn a_claude_code_agent_can_start_an_execution() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut definition = definition();
    definition["spec"]["harness"] = json!({
        "type": "claude_code",
        "executionMode": "on_demand",
        "placement": "auto",
        "config": {}
    });
    definition["metadata"]["name"] = json!("Claude Code start test");
    let (status, agent) = send(&app.router, post("/api/v1/agents", definition)).await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let agent_id = agent["id"].as_str().unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{agent_id}/executions"),
            json!({ "task": "say hello" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["harnessKind"], "claude_code");
}

/// Run again is this person's own run in a new conversation: it does not claim to come
/// from a 24/7 agent, does not continue another run and does not take over an A2A context.
#[tokio::test]
async fn a_rerun_is_started_by_the_caller_in_a_new_conversation() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "first" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let original: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    sqlx::query(
        "UPDATE executions SET status = 'succeeded', finished_at = now(), session_ref = 'theirs',
                input = input || $2 WHERE id = $1",
    )
    .bind(original)
    .bind(json!({
        "provenance": { "source": "runtime", "subject": Uuid::now_v7() },
        "continues": Uuid::now_v7(),
        "payload": { "a2a": { "contextId": "context-1" } },
    }))
    .execute(app.store.pool())
    .await
    .unwrap();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/executions/{original}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let rerun: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let input = app
        .store
        .get_execution(app.org_id, rerun)
        .await
        .unwrap()
        .input;
    assert!(
        input["provenance"]["source"]
            .as_str()
            .unwrap()
            .starts_with("user:"),
        "{input}"
    );
    assert!(input["provenance"]["subject"].is_null(), "{input}");
    assert!(input.get("continues").is_none(), "{input}");
    assert_eq!(input["payload"]["a2a"]["contextId"], "context-1");
    sqlx::query("UPDATE executions SET session_ref = 'rerun' WHERE id = $1")
        .bind(rerun)
        .execute(app.store.pool())
        .await
        .unwrap();
    assert_eq!(
        app.store
            .find_a2a_context_session(app.org_id, app.agent_id, "context-1")
            .await
            .unwrap()
            .as_deref(),
        Some("theirs")
    );
}

#[tokio::test]
async fn rerun_applies_the_execute_preflight() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, "pf-rerun-alice@test.local").await;
    let bob = operator(&app, "pf-rerun-bob@test.local").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    // Alice owns the connection and shares it org-wide; bob's agent binds it.
    let connection = webhook_connection(&app, "Shared hook", alice.id).await;
    share_org(&app, "connections", connection).await;
    let agent = bound_agent(&app, bob.id, Some(connection), None).await;

    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{agent}/executions"),
            &bob_token,
            json!({ "task": "first" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let execution_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    app.store
        .request_execution_cancel(app.org_id, execution_id)
        .await
        .unwrap();

    // Baseline: rerun works while bob can use the connection.
    let rerun = format!("/api/v1/executions/{execution_id}/rerun");
    let (status, body) = send(&app.router, auth_post(&rerun, &bob_token, json!({}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let second: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    app.store
        .request_execution_cancel(app.org_id, second)
        .await
        .unwrap();

    // Connection access revoked (alice makes it private again): the rerun is refused.
    make_private(&app.store, app.org_id, "connections", connection, alice.id).await;
    let (status, body) = send(&app.router, auth_post(&rerun, &bob_token, json!({}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        body["error"]["details"][0]["path"],
        "spec.connectors[0].connectionId"
    );

    // Quota: maxExecutionsPerHour is enforced with 429.
    let limited = bound_agent(&app, bob.id, None, Some(1)).await;
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{limited}/executions"),
            &bob_token,
            json!({ "task": "once" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let first: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    app.store
        .request_execution_cancel(app.org_id, first)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/executions/{first}/rerun"),
            &bob_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");

    // A harness that cannot run executions blocks the rerun.
    let planned = HarnessRegistry::builtin()
        .descriptors()
        .into_iter()
        .find(|descriptor| descriptor.kind == orbit_domain::HarnessKind::Generic)
        .expect("generic descriptor");
    assert_ne!(planned.implementation_status.as_str(), "available");
    app.store.upsert_harness_descriptor(&planned).await.unwrap();
    let plain = bound_agent(&app, bob.id, None, None).await;
    let agent_row = app.store.get_agent(app.org_id, plain).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent_row)
        .await
        .unwrap();
    let blocked = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: plain,
            agent_version_id: version.id,
            agent_name: &agent_row.name,
            harness_kind: orbit_domain::HarnessKind::Generic,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "x" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: Some(bob.id),
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    app.store
        .request_execution_cancel(app.org_id, blocked.id)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/executions/{}/rerun", blocked.id),
            &bob_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "harness");
}

#[tokio::test]
async fn restrictive_network_blocks_manual_and_scheduled_starts() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let url = format!("/api/v1/agents/{}", app.agent_id);
    let trigger = app
        .store
        .create_trigger(
            app.org_id,
            None,
            app.agent_id,
            "schedule",
            None,
            json!({"cron":"* * * * *"}),
            true,
        )
        .await
        .unwrap();
    for network in [
        json!({"mode":"denied"}),
        json!({"mode":"allowlist","allowedHosts":["example.org"]}),
    ] {
        let mut def = definition();
        def["spec"]["resources"]["network"] = network.clone();
        let (status, body) = send(&app.router, post("/api/v1/agents", def)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"]["details"][0]["path"],
            "spec.resources.network.mode"
        );
        sqlx::query("UPDATE agent_versions SET spec=jsonb_set(spec,'{resources,network}',$2) WHERE agent_id=$1").bind(app.agent_id).bind(network.clone()).execute(app.store.pool()).await.unwrap();
        assert_eq!(
            send(&app.router, get(&url)).await.1["spec"]["resources"]["network"]["mode"],
            network["mode"]
        );
        assert_eq!(
            send(&app.router, get(&format!("{url}/export"))).await.0,
            StatusCode::OK
        );
        let (status, body) = send(
            &app.router,
            post(
                &format!("{url}/executions"),
                json!({"task":"test","harness":"mock"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, body) = send(
            &app.router,
            post(&format!("{url}/runtime/restart"), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(
            orbit_api::background::fire_trigger(&app.state, trigger.clone())
                .await
                .is_err()
        );
    }
    assert_eq!(execution_count(app.store.pool(), app.agent_id).await, 0);
}

#[tokio::test]
async fn github_preview_distinguishes_broker_and_cli_for_agent_and_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let user = owner_user(&app).await;
    let (status, result) = send(
        &app.router,
        post("/api/v1/github-preview", json!({"agentId":app.agent_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result[0]["bound"], false);
    assert_eq!(result[0]["push"], "deny");
    let github = app
        .store
        .get_connector_by_slug(app.org_id, "github")
        .await
        .unwrap()
        .unwrap();
    let reference = orbit_security::new_secret_ref("connection");
    app.store
        .put_secret(
            Some(app.org_id),
            &reference,
            &orbit_security::SecretValue::new("sentinel-token"),
            "test",
        )
        .await
        .unwrap();
    let caps = vec!["issues.get".to_string(), "repo.push".to_string()];
    let conn = app
        .store
        .create_connection(
            app.org_id,
            github.id,
            "GH",
            &json!({"allowedRepositories":["example/test"]}),
            &caps,
            Some(&reference),
            Some(user.id),
        )
        .await
        .unwrap();
    let mut def = definition();
    def["metadata"]["name"] = json!("Preview");
    def["spec"]["autonomy"]["level"] = json!(3);
    def["spec"]["connectors"] =
        json!([{"connector":"github","connectionId":conn.id,"capabilities":caps}]);
    let (agent, _) = app
        .store
        .create_agent(
            app.org_id,
            Some(user.id),
            &serde_json::from_value(def).unwrap(),
        )
        .await
        .unwrap();
    let team = app
        .store
        .create_agent_team(
            app.org_id,
            "Preview",
            "",
            &json!({"steps":[{"agentId":app.agent_id}],"connectionIds":[conn.id]}),
            Some(user.id),
        )
        .await
        .unwrap();
    for enabled in [false, true] {
        let profile = app
            .store
            .create_worker_profile(
                app.org_id,
                None,
                &format!("preview-{enabled}"),
                "mock",
                "local",
                "process",
                "orbit-worker",
                "dev",
                "all",
                &[],
                None,
                &json!({}),
                &json!([]),
                &json!({}),
                false,
                false,
                false,
                enabled,
                &json!({}),
            )
            .await
            .unwrap();
        for mut body in [json!({"agentId":agent.id}), json!({"teamId":team.id})] {
            let (_, unknown) =
                send(&app.router, post("/api/v1/github-preview", body.clone())).await;
            assert!(unknown[0]["directCli"].is_null());
            body["profileId"] = json!(profile.id);
            let (status, result) =
                send(&app.router, post("/api/v1/github-preview", body.clone())).await;
            assert_eq!(status, StatusCode::OK, "{result}");
            assert!(!result.to_string().contains("sentinel-token"));
            let row = &result[0];
            assert_eq!(row["directCli"], enabled, "{result}");
            assert_eq!(row["repositories"], json!(["example/test"]));
            assert_eq!(row["readIssue"], "allow");
            assert_eq!(
                row["push"],
                if body.get("teamId").is_some() {
                    "deny"
                } else {
                    "require_approval"
                }
            );
            assert_eq!(row["createPr"], "deny");
        }
    }
    // A connection that only reads keeps its credential from `gh`, whatever the worker
    // setup allows (ADR 0031), and offers no writes.
    sqlx::query("UPDATE connections SET scopes = '{issues.get}' WHERE id = $1")
        .bind(conn.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    for body in [json!({"agentId":agent.id}), json!({"teamId":team.id})] {
        let (status, result) = send(&app.router, post("/api/v1/github-preview", body)).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result[0]["directCli"], false, "{result}");
        assert_eq!(result[0]["readIssue"], "allow", "{result}");
        assert_eq!(result[0]["push"], "deny", "{result}");
    }
}

#[tokio::test]
async fn agent_update_can_return_to_an_earlier_configuration() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut original = definition();
    original["metadata"]["name"] = json!("Revert API Agent");
    let (status, body) = send(&app.router, post("/api/v1/agents", original.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    let patch = |definition: Value| {
        Request::builder()
            .method("PATCH")
            .uri(format!("/api/v1/agents/{id}"))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "definition": definition }).to_string()))
            .unwrap()
    };

    let mut changed = original.clone();
    changed["spec"]["autonomy"]["level"] = json!(3);
    let (status, body) = send(&app.router, patch(changed)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 2);

    // Undoing the change is saved as version 3 instead of being refused.
    let (status, body) = send(&app.router, patch(original.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 3);
    assert_eq!(body["spec"]["autonomy"]["level"], 2);

    // Saving the current configuration again stays a metadata-only update.
    let (status, body) = send(&app.router, patch(original)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 3);
}

#[tokio::test]
async fn execution_event_list_accepts_kind_tool_and_q_filters() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, execution) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "event filters" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{execution}");
    let execution_id = execution["id"].as_str().unwrap();
    for (kind, message, data) in [
        (
            "tool_call",
            "github.issues_list executed",
            json!({ "tool": "github_issues_list", "connector": "github" }),
        ),
        ("output", "the answer", json!({})),
        (
            "error",
            "issues.comment failed",
            json!({ "capability": "issues.comment" }),
        ),
    ] {
        app.store
            .append_execution_event(
                app.org_id,
                Uuid::parse_str(execution_id).unwrap(),
                kind,
                orbit_domain::LogLevel::Info,
                message,
                &data,
            )
            .await
            .unwrap();
    }

    assert_eq!(execution_events(&app, execution_id, "").await.len(), 4); // includes the queued status event
    assert_eq!(
        execution_events(&app, execution_id, "&kind=tool_call,error")
            .await
            .len(),
        2
    );
    assert_eq!(
        execution_events(&app, execution_id, "&tool=GITHUB")
            .await
            .len(),
        1
    );
    assert_eq!(
        execution_events(&app, execution_id, "&q=answer")
            .await
            .len(),
        1
    );
    assert_eq!(
        execution_events(&app, execution_id, "&kind=error&tool=issues.comment")
            .await
            .len(),
        1
    );
    assert_eq!(
        execution_events(&app, execution_id, "&afterSeq=3")
            .await
            .len(),
        1
    );

    let (status, body) = send(
        &app.router,
        get(&format!(
            "/api/v1/executions/{execution_id}/events?kind=bogus"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");
}

/// Start work asks where a run should execute; the answer used to be dropped.
#[tokio::test]
async fn execution_placement_can_be_chosen_per_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let run = |body: Value| {
        let router = app.router.clone();
        let agent = app.agent_id;
        async move {
            send(
                &router,
                post(&format!("/api/v1/agents/{agent}/executions"), body),
            )
            .await
        }
    };

    let (status, body) = run(json!({ "task": "on kubernetes", "placement": "kubernetes" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["placement"], "kubernetes");
    let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();

    // A local worker must not pick it up; a kubernetes worker does.
    let claimed = app
        .store
        .claim_next_queued(
            app.org_id,
            "w-local",
            &["mock".into()],
            "local",
            &[],
            None,
            None,
        )
        .await
        .unwrap();
    assert!(claimed.is_none(), "a local worker claimed a kubernetes run");
    let claimed = app
        .store
        .claim_next_queued(
            app.org_id,
            "w-k8s",
            &["mock".into()],
            "kubernetes",
            &[],
            None,
            None,
        )
        .await
        .unwrap()
        .expect("a kubernetes worker claims it");
    assert_eq!(claimed.id, id);
    sqlx::query("UPDATE executions SET status = 'succeeded', finished_at = now() WHERE id = $1")
        .bind(id)
        .execute(&raw_pool().await)
        .await
        .unwrap();

    // Without a choice the agent's own placement applies (auto for the demo agent).
    let (status, body) = run(json!({ "task": "anywhere" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["placement"], "auto");

    let (status, body) = run(json!({ "task": "nowhere", "placement": "the moon" })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "placement");
}

/// Two people edit the same agent: the second save must not silently overwrite the first.
#[tokio::test]
async fn agent_update_refuses_an_edit_based_on_an_older_version() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, created) = send(&app.router, post("/api/v1/agents", definition())).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["currentVersion"], 1);
    let path = format!("/api/v1/agents/{id}");
    let edit = |system: &str, expected: Option<i64>| {
        let mut body = definition();
        body["spec"]["instructions"]["system"] = json!(system);
        let mut request = json!({ "definition": body });
        if let Some(version) = expected {
            request["expectedVersion"] = json!(version);
        }
        auth_patch(&path, "test-token", request)
    };

    // Alice saves from version 1: version 2.
    let (status, body) = send(&app.router, edit("Alice's instructions", Some(1))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 2);

    // Bob also started from version 1: refused, and nothing is written.
    let (status, body) = send(&app.router, edit("Bob's instructions", Some(1))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("version 1") && message.contains("version 2"),
        "{message}"
    );
    let (_, current) = send(&app.router, get(&path)).await;
    assert_eq!(current["currentVersion"], 2);
    assert_eq!(
        current["spec"]["instructions"]["system"],
        "Alice's instructions"
    );

    // After reloading, Bob's edit from version 2 goes through.
    let (status, body) = send(&app.router, edit("Bob's instructions", Some(2))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 3);

    // Clients that do not send a version keep the old last-write-wins behaviour.
    let (status, body) = send(&app.router, edit("No version sent", None)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["currentVersion"], 4);
}

/// #322: replay only returns an execution of the agent the caller targets, and keys the
/// platform generates cannot be supplied by callers.
#[tokio::test]
async fn idempotent_replay_is_scoped_to_the_target_agent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let request = |key: &str| {
        Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .header("idempotency-key", key)
            .body(Body::from(json!({ "task": "replay" }).to_string()))
            .unwrap()
    };
    let key = format!("client-{}", Uuid::now_v7());
    let (status, first) = send(&app.router, request(&key)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    let (status, again) = send(&app.router, request(&key)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{again}");
    assert_eq!(again["id"], first["id"], "same agent, same key: replay");

    // #989: Start work sends the same form again after a reload. The run it gets back may
    // hold the agent's only slot, or have ended.
    let first_id = Uuid::parse_str(first["id"].as_str().unwrap()).unwrap();
    app.store
        .claim_execution(first_id, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(first_id, None)
        .await
        .unwrap();
    let another = format!("client-{}", Uuid::now_v7());
    let (status, body) = send(&app.router, request(&another)).await;
    assert_ne!(
        status,
        StatusCode::ACCEPTED,
        "the agent is at its limit: {body}"
    );
    let (status, again) = send(&app.router, request(&key)).await;
    assert_eq!((status, &again["id"]), (StatusCode::ACCEPTED, &first["id"]));
    app.store
        .finish_execution(
            first_id,
            orbit_domain::ExecutionStatus::Succeeded,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let (status, again) = send(&app.router, request(&key)).await;
    assert_eq!((status, &again["id"]), (StatusCode::ACCEPTED, &first["id"]));
    assert_eq!(again["status"], "succeeded");

    let other = create_demo_agent(&app.store, app.org_id, owner_user(&app).await.id).await;
    let (status, body) = send(
        &app.router,
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/agents/{other}/executions"))
            .header("content-type", "application/json")
            .header("idempotency-key", &key)
            .body(Body::from(json!({ "task": "replay" }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(!body.to_string().contains(first["id"].as_str().unwrap()));

    for reserved in ["team:x:0", "trigger:x:1", "runtime:x:first", "Rerun:x:y"] {
        let (status, body) = send(&app.router, request(reserved)).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{reserved}: {body}"
        );
    }
}

#[tokio::test]
async fn schedule_outcomes_preserve_failures_and_report_team_contention() {
    use orbit_api::background::{fire_trigger, FireOutcome};
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let t = store
        .create_trigger(
            app.org_id,
            None,
            app.agent_id,
            "schedule",
            None,
            json!({"cron":"* * * * *"}),
            true,
        )
        .await
        .unwrap();
    let mut broken = t.clone();
    broken.agent_id = None;
    assert!(fire_trigger(&app.state, broken).await.is_err());
    // Saved by a newer ORBIT: not this trigger's failure, so it is not switched off for it.
    let mut newer = t.clone();
    newer.harness_kind = Some("not-known-here".into());
    assert_eq!(
        fire_trigger(&app.state, newer).await.unwrap(),
        FireOutcome::Skipped("no_harness")
    );
    store
        .set_agent_status(app.org_id, app.agent_id, orbit_domain::AgentStatus::Paused)
        .await
        .unwrap();
    assert_eq!(
        fire_trigger(&app.state, t.clone()).await.unwrap(),
        FireOutcome::Skipped("inactive")
    );
    let streak = || {
        sqlx::query_scalar::<_, i32>("SELECT consecutive_failures FROM triggers WHERE id=$1")
            .bind(t.id)
            .fetch_one(store.pool())
    };
    assert_eq!(streak().await.unwrap(), 1);
    assert_eq!(execution_count(store.pool(), app.agent_id).await, 0);
    store
        .set_agent_status(app.org_id, app.agent_id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    assert!(matches!(
        fire_trigger(&app.state, t.clone()).await.unwrap(),
        FireOutcome::Started(_)
    ));
    assert_eq!(streak().await.unwrap(), 0);
    // No worker took that run, so the next tick waits for it instead of adding one.
    assert_eq!(
        fire_trigger(&app.state, t.clone()).await.unwrap(),
        FireOutcome::Skipped("previous_run_queued")
    );
    assert_eq!(execution_count(store.pool(), app.agent_id).await, 1);
    let user = owner_user(&app).await;
    let team = store
        .create_agent_team(
            app.org_id,
            "Busy",
            "",
            &json!({"steps":[{"agentId":app.agent_id}]}),
            Some(user.id),
        )
        .await
        .unwrap();
    let tt = store
        .create_team_trigger(
            app.org_id,
            None,
            team.id,
            "schedule",
            json!({"cron":"* * * * *"}),
            true,
        )
        .await
        .unwrap();
    store
        .create_team_run(app.org_id, team.id, &json!({}), Some(user.id))
        .await
        .unwrap();
    assert_eq!(
        fire_trigger(&app.state, tt).await.unwrap(),
        FireOutcome::Skipped("team_busy")
    );
    assert_eq!(execution_count(store.pool(), app.agent_id).await, 1);
    let metrics = app.state.metrics.render(&[]);
    for line in [
        "orbit_scheduler_triggers_fired_total 1",
        "orbit_scheduler_triggers_failed_total 1",
        r#"orbit_scheduler_triggers_skipped_total{reason="inactive"} 1"#,
        r#"orbit_scheduler_triggers_skipped_total{reason="team_busy"} 1"#,
    ] {
        assert!(metrics.lines().any(|l| l == line), "{line} missing");
    }
    assert_eq!(
        store
            .list_audit_logs(app.org_id, 10, None, Some("trigger.skipped"))
            .await
            .unwrap()
            .0
            .len(),
        4
    );
}

/// #997: a limit that clears by itself skips a team's tick, like an agent's. Counted as a
/// failure it switched the schedule off for good after five ticks.
#[tokio::test]
async fn a_temporary_limit_skips_a_team_schedule_without_a_failure() {
    use orbit_api::background::{fire_trigger, FireOutcome};
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let user = owner_user(&app).await;
    let mut limited = app.state.clone();
    limited.license = LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": 0 })));
    let spent = bound_agent(&app, user.id, None, Some(1)).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{spent}/executions"),
            json!({ "task": "uses the hour's only run" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let cases = [
        (&limited, app.agent_id, json!({}), "license_limit"),
        (&app.state, spent, json!({}), "hourly_quota"),
        (
            &app.state,
            app.agent_id,
            json!({ "harness": "opencode" }),
            "harness_unavailable",
        ),
    ];
    sqlx::query(
        "INSERT INTO harnesses (id, org_id, kind, name, description, enabled, \
         implementation_status, capabilities, config) \
         VALUES ($1, $2, 'opencode', 'OpenCode', '', false, 'available', '{}', '{}')",
    )
    .bind(Uuid::now_v7())
    .bind(app.org_id)
    .execute(store.pool())
    .await
    .unwrap();
    for (state, agent, mut definition, reason) in cases {
        definition["steps"] = json!([{ "agentId": agent }]);
        let team = store
            .create_agent_team(app.org_id, reason, "", &definition, Some(user.id))
            .await
            .unwrap();
        let trigger = store
            .create_team_trigger(
                app.org_id,
                None,
                team.id,
                "schedule",
                json!({ "cron": "* * * * *" }),
                true,
            )
            .await
            .unwrap();
        for _ in 0..5 {
            assert_eq!(
                fire_trigger(state, trigger.clone()).await.unwrap(),
                FireOutcome::Skipped(reason)
            );
        }
        let trigger = store.get_trigger(app.org_id, trigger.id).await.unwrap();
        assert!(trigger.enabled, "{reason}");
        let failures: i32 =
            sqlx::query_scalar("SELECT consecutive_failures FROM triggers WHERE id = $1")
                .bind(trigger.id)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(failures, 0, "{reason}");
        let (runs, _, _) = store
            .list_team_runs(app.org_id, None, Some(team.id), None, None, 50, None)
            .await
            .unwrap();
        assert!(runs.is_empty(), "{reason}: a skipped tick leaves no run");
    }
}

#[tokio::test]
async fn occurrence_recovery_reuses_runs_and_drains_a_crashed_batch() {
    use orbit_api::background::{dispatch_pending, fire_trigger, FireOutcome};
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    // Online, so the runs that wait count against the agent's limit.
    online_worker(&app, "recovery-worker").await;
    let user = owner_user(&app).await;
    let team = store
        .create_agent_team(
            org,
            "Recover",
            "",
            &json!({"steps":[{"agentId":app.agent_id}]}),
            Some(user.id),
        )
        .await
        .unwrap();
    let first = store
        .create_trigger(
            org,
            None,
            app.agent_id,
            "schedule",
            None,
            json!({"cron":"* * * * *"}),
            true,
        )
        .await
        .unwrap();
    let second = store
        .create_team_trigger(
            org,
            None,
            team.id,
            "schedule",
            json!({"cron":"* * * * *"}),
            true,
        )
        .await
        .unwrap();
    let third = store
        .create_trigger(
            org,
            None,
            app.agent_id,
            "schedule",
            None,
            json!({"cron":"0 * * * *"}),
            true,
        )
        .await
        .unwrap();
    for (i, t) in [&first, &second, &third].iter().enumerate() {
        sqlx::query("UPDATE triggers SET next_run_at=now()-interval '10 minutes'+$2*interval '1 second' WHERE id=$1").bind(t.id).bind(i as i32).execute(store.pool()).await.unwrap();
    }
    store.claim_due_triggers(1000).await.unwrap();
    // Simulate exit after creation but before the scheduler acknowledges either run.
    for t in [&first, &second] {
        let current = store.get_trigger(org, t.id).await.unwrap();
        assert!(matches!(
            fire_trigger(&app.state, current).await.unwrap(),
            FireOutcome::Started(_)
        ));
    }
    let a = store.next_pending_fire(Some(org)).await.unwrap().unwrap();
    let b = store.next_pending_fire(Some(org)).await.unwrap().unwrap();
    assert_ne!(a.trigger_id, b.trigger_id);
    let (a, b) = tokio::join!(
        dispatch_pending(&app.state, a),
        dispatch_pending(&app.state, b)
    );
    assert!(matches!(a.unwrap(), FireOutcome::Started(_)));
    assert!(matches!(b.unwrap(), FireOutcome::Started(_)));
    let c = store.next_pending_fire(Some(org)).await.unwrap().unwrap();
    assert_eq!(
        dispatch_pending(&app.state, c).await.unwrap(),
        FireOutcome::Skipped("concurrency")
    );
    assert!(store.next_pending_fire(Some(org)).await.unwrap().is_none());
    assert_eq!(execution_count(store.pool(), app.agent_id).await, 2);
    assert_eq!(
        store
            .list_team_runs(org, None, Some(team.id), None, None, 10, None)
            .await
            .unwrap()
            .0
            .len(),
        1
    );
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT outcome FROM schedule_occurrences WHERE org_id=$1 ORDER BY scheduled_at",
    )
    .bind(org)
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(rows, ["started", "started", "skipped"]);

    // #989: the schedules lead to the run each one started, an execution or a team run.
    let (runs, _, _) = store
        .list_team_runs(org, None, Some(team.id), None, None, 10, None)
        .await
        .unwrap();
    let (_, body) = send(&app.router, get("/api/v1/triggers?limit=100")).await;
    let row = |id: Uuid| {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id.to_string())
            .cloned()
            .unwrap()
    };
    let started = row(first.id);
    assert_eq!(started["lastRunStatus"], "queued", "{started}");
    let run = started["lastRunId"].as_str().unwrap().to_string();
    let (status, execution) = send(&app.router, get(&format!("/api/v1/executions/{run}"))).await;
    assert_eq!(status, StatusCode::OK, "{execution}");
    assert_eq!(execution["triggerId"], first.id.to_string());
    let of_team = row(second.id);
    assert_eq!(of_team["lastRunId"], runs[0].id.to_string(), "{of_team}");
    assert_eq!(of_team["lastRunStatus"], "running", "{of_team}");
    assert_eq!(of_team["lastRunWaitingForApproval"], false);
    // It was only skipped so far.
    assert!(row(third.id)["lastRunId"].is_null());
    // A later occurrence that is skipped moves the schedule's last time, not its last run.
    sqlx::query(
        "WITH skipped AS (INSERT INTO schedule_occurrences(org_id,trigger_id,scheduled_at,agent_id,outcome,finished_at)
             SELECT org_id, id, now(), agent_id, 'skipped', now() FROM triggers WHERE id = $1)
         UPDATE triggers SET last_fired_at = now() WHERE id = $1",
    )
    .bind(first.id)
    .execute(store.pool())
    .await
    .unwrap();
    let (_, body) = send(&app.router, get("/api/v1/triggers?limit=100")).await;
    let items = body["items"].as_array().unwrap();
    let after = items
        .iter()
        .find(|row| row["id"] == first.id.to_string())
        .unwrap();
    assert_ne!(after["lastFiredAt"], started["lastFiredAt"]);
    for field in ["lastRunId", "lastRunAt", "lastRunStatus"] {
        assert!(started[field].is_string(), "{started}");
        assert_eq!(after[field], started[field], "{field}");
    }

    store
        .create_approval(
            org,
            Uuid::parse_str(&run).unwrap(),
            json!({ "capability": "x" }),
            Some(chrono::Utc::now() + chrono::Duration::seconds(600)),
        )
        .await
        .unwrap();
    let (_, body) = send(&app.router, get("/api/v1/triggers?limit=100")).await;
    let waiting: Vec<_> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["lastRunWaitingForApproval"] == true)
        .map(|row| row["id"].clone())
        .collect();
    assert_eq!(waiting, [json!(first.id)]);
}

/// #989: a run is found again by its ID and by what its actions were aimed at.
#[tokio::test]
async fn a_run_is_found_by_its_id_and_by_what_its_actions_named() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut value = definition();
    value["spec"]["resources"]["maxConcurrentExecutions"] = json!(3);
    let (status, agent) = send(&app.router, post("/api/v1/agents", value)).await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let agent = agent["id"].as_str().unwrap().to_string();
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/agents/{agent}/activate"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut runs = Vec::new();
    for task in ["first", "second"] {
        let path = format!("/api/v1/agents/{agent}/executions");
        let (status, body) = send(&app.router, post(&path, json!({ "task": task }))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        runs.push(Uuid::parse_str(body["id"].as_str().unwrap()).unwrap());
    }
    let call = |run: Uuid, data: Value| {
        let store = app.store.clone();
        let org = app.org_id;
        async move {
            store
                .append_execution_event(
                    org,
                    run,
                    "tool_call",
                    orbit_domain::LogLevel::Info,
                    "call",
                    &data,
                )
                .await
                .unwrap();
        }
    };
    let on = |repo: &str, number: u32| json!({ "capability": "issues.get", "arguments": { "owner": "example", "repo": repo, "number": number } });
    for data in [on("docs", 42), on("docs", 42), on("docs", 43)] {
        call(runs[0], data).await;
    }
    call(runs[1], on("site", 42)).await;

    let find = |q: String| {
        let router = app.router.clone();
        async move {
            let (status, body) = send(&router, get(&format!("/api/v1/executions?q={q}"))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let found: Vec<String> = body["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|run| run["id"].as_str().unwrap().to_string())
                .collect();
            assert_eq!(
                body["total"],
                found.len(),
                "the count follows the list: {body}"
            );
            found
        }
    };
    let first = [runs[0].to_string()];
    let second = [runs[1].to_string()];
    assert_eq!(find(runs[0].to_string()).await, first);
    assert_eq!(find(runs[1].to_string().to_uppercase()).await, second);
    assert_eq!(find("example/docs".into()).await, first);
    assert_eq!(find("Example/Docs%20%2343".into()).await, first);
    assert_eq!(find("example/site".into()).await, second);
    assert_eq!(find("example/".into()).await.len(), 2);
    assert_eq!(find(Uuid::now_v7().to_string()).await.len(), 0);
    // A few letters that happen to be in an ID are no match: they are a word to look for.
    let part = runs[0].to_string()[..4].to_string();
    assert_eq!(find(part).await.len(), 0);
    let targets: Vec<String> =
        sqlx::query_scalar("SELECT unnest(action_targets) FROM executions WHERE id = $1")
            .bind(runs[0])
            .fetch_all(app.store.pool())
            .await
            .unwrap();
    assert_eq!(targets, ["example/docs #42", "example/docs #43"]);
}

/// #989: a 401 during a run fails the last check of the connection it used: only of one the
/// run was given, and not once someone has replaced the credential.
#[tokio::test]
async fn a_refused_credential_fails_the_check_of_the_runs_own_connection() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut ids = Vec::new();
    for name in ["Used", "Not given"] {
        let (status, body) = send(
            &app.router,
            post(
                "/api/v1/connections",
                json!({ "name": name, "connectorSlug": "github", "credential": "fixture-only" }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        ids.push(body["id"].as_str().unwrap().to_string());
    }
    let mut value = definition();
    value["metadata"]["name"] = json!("Refused fixture");
    value["spec"]["triggers"] = json!([]);
    value["spec"]["connectors"] =
        json!([{ "connector": "github", "connectionId": ids[0], "capabilities": ["issues.get"] }]);
    let (status, agent) = send(&app.router, post("/api/v1/agents", value)).await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let path = format!(
        "/api/v1/agents/{}/executions",
        agent["id"].as_str().unwrap()
    );
    let (status, run) = send(&app.router, post(&path, json!({ "task": "read" }))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    let token = worker_token(&app.store, app.org_id, "refused-worker").await;
    let claim = json!({ "workerId": "refused-worker", "harnesses": ["mock"], "target": "local", "connectors": ["github"] });
    let (_, claimed) = send(
        &app.router,
        worker_request("POST", "/api/v1/worker/claim", &token, Some(claim)),
    )
    .await;
    assert_eq!(claimed["execution"]["execution"]["id"], run["id"]);
    let events = format!(
        "/api/v1/worker/executions/{}/events",
        run["id"].as_str().unwrap()
    );
    let failed = |connection: &str, refused: bool| {
        let data = json!({ "capability": "issues.get", "connectionId": connection, "callOutcome": "not_applied", "credentialRefused": refused });
        let body =
            json!({ "kind": "tool_call", "level": "error", "message": "call", "data": data });
        let request = worker_request("POST", &events, &token, Some(body));
        let router = app.router.clone();
        async move {
            let (status, body) = send(&router, request).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
    };
    let check = |id: &str| {
        let (router, id) = (app.router.clone(), id.to_string());
        async move {
            let (_, body) = send(&router, get("/api/v1/connections?limit=500")).await;
            let rows = body["items"].as_array().unwrap().clone();
            let row = rows.into_iter().find(|row| row["id"] == id).unwrap();
            let message = row["lastCheckMessage"].as_str().unwrap_or_default();
            (
                row["status"].as_str().unwrap().to_string(),
                message.contains("401"),
            )
        }
    };
    let (fine, bad) = (("active".to_string(), false), ("error".to_string(), true));

    // A 403 or a 404 says nothing about the credential.
    failed(&ids[0], false).await;
    assert_eq!(check(&ids[0]).await, fine);
    // The run was never given this one, so it cannot speak about it.
    failed(&ids[1], true).await;
    assert_eq!(check(&ids[1]).await, fine);
    failed(&ids[0], true).await;
    assert_eq!(check(&ids[0]).await, bad);

    // Another name leaves the check alone; a new credential ends it, and the run that
    // still holds the old one does not bring it back.
    let path = format!("/api/v1/connections/{}", ids[0]);
    for (change, expected) in [
        (json!({ "name": "Used again" }), &bad),
        (json!({ "credential": "fixture-new" }), &fine),
    ] {
        let (status, body) = send(&app.router, patch_json(&path, change)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(&check(&ids[0]).await, expected);
    }
    failed(&ids[0], true).await;
    assert_eq!(check(&ids[0]).await, fine);
}

/// An occurrence whose start keeps failing with a temporary storage error stays
/// pending, and the other due schedules of the tick still fire instead of waiting
/// behind it tick after tick. The failed one fires on a later tick.
#[tokio::test]
async fn a_failing_occurrence_does_not_hold_back_other_due_schedules() {
    use orbit_api::background::{dispatch_pending_batch, FailedFires};
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let user = owner_user(&app).await;
    let other_agent = create_demo_agent(store, org, user.id).await;
    let mut triggers = Vec::new();
    for (i, agent) in [app.agent_id, other_agent].into_iter().enumerate() {
        // A yearly schedule, so no claim (of this test or the tests beside it) adds an
        // occurrence; the test records the due ones itself.
        let trigger = store
            .create_trigger(
                org,
                None,
                agent,
                "schedule",
                None,
                json!({"cron":"0 0 1 1 *"}),
                true,
            )
            .await
            .unwrap();
        // The first schedule's occurrence is the older one, so it is dispatched first.
        sqlx::query(
            "INSERT INTO schedule_occurrences(org_id,trigger_id,scheduled_at,agent_id) \
             VALUES ($1,$2,now()-interval '10 minutes'+$3*interval '1 second',$4)",
        )
        .bind(org)
        .bind(trigger.id)
        .bind(i as i32)
        .bind(agent)
        .execute(store.pool())
        .await
        .unwrap();
        triggers.push(trigger.id);
    }
    let (first, second) = (triggers[0], triggers[1]);
    // Every start of the first schedule fails as a serialization failure would, which
    // leaves its occurrence pending for a retry.
    let name = format!("fail_start_{}", first.simple());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION {name}() RETURNS trigger AS $$ BEGIN \
           IF NEW.trigger_id = '{first}' THEN \
             RAISE EXCEPTION 'could not serialize access' USING ERRCODE = '40001'; END IF; \
           RETURN NEW; END; $$ LANGUAGE plpgsql; \
         CREATE TRIGGER {name} BEFORE INSERT ON executions \
           FOR EACH ROW EXECUTE FUNCTION {name}();"
    )))
    .execute(store.pool())
    .await
    .unwrap();
    let mut failed = FailedFires::default();
    let tick = dispatch_pending_batch(&app.state, Some(org), &mut failed).await;
    drop(failed);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER {name} ON executions; DROP FUNCTION {name}();"
    )))
    .execute(store.pool())
    .await
    .unwrap();
    tick.unwrap();
    let outcome = |trigger: Uuid| async move {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT outcome FROM schedule_occurrences WHERE org_id=$1 AND trigger_id=$2",
        )
        .bind(org)
        .bind(trigger)
        .fetch_one(store.pool())
        .await
        .unwrap()
    };
    assert_eq!(outcome(second).await.as_deref(), Some("started"));
    assert_eq!(
        outcome(first).await,
        None,
        "the failed occurrence stays pending"
    );
    // A later tick retries it.
    let mut failed = FailedFires::default();
    dispatch_pending_batch(&app.state, Some(org), &mut failed)
        .await
        .unwrap();
    assert_eq!(outcome(first).await.as_deref(), Some("started"));
}

/// #997: a scheduled team run whose first step meets a temporary storage error is started
/// again on a later tick instead of ending as failed.
#[tokio::test]
async fn a_scheduled_team_run_survives_a_temporary_storage_error() {
    use orbit_api::background::{dispatch_pending_batch, FailedFires};
    let Some(app) = test_app(true).await else {
        return;
    };
    let store = &app.store;
    let org = app.org_id;
    let user = owner_user(&app).await;
    let team = store
        .create_agent_team(
            org,
            "Again",
            "",
            &json!({"steps":[{"agentId":app.agent_id}]}),
            Some(user.id),
        )
        .await
        .unwrap();
    let trigger = store
        .create_team_trigger(
            org,
            None,
            team.id,
            "schedule",
            json!({"cron":"0 0 1 1 *"}),
            true,
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO schedule_occurrences(org_id,trigger_id,scheduled_at,team_id) \
         VALUES ($1,$2,now()-interval '1 minute',$3)",
    )
    .bind(org)
    .bind(trigger.id)
    .bind(team.id)
    .execute(store.pool())
    .await
    .unwrap();
    let name = format!("fail_team_{}", team.id.simple());
    let agent = app.agent_id;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION {name}() RETURNS trigger AS $$ BEGIN \
           IF NEW.agent_id = '{agent}' THEN \
             RAISE EXCEPTION 'too many connections' USING ERRCODE = '53300'; END IF; \
           RETURN NEW; END; $$ LANGUAGE plpgsql; \
         CREATE TRIGGER {name} BEFORE INSERT ON executions \
           FOR EACH ROW EXECUTE FUNCTION {name}();"
    )))
    .execute(store.pool())
    .await
    .unwrap();
    let tick = dispatch_pending_batch(&app.state, Some(org), &mut FailedFires::default()).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER {name} ON executions; DROP FUNCTION {name}();"
    )))
    .execute(store.pool())
    .await
    .unwrap();
    tick.unwrap();
    let runs = || async {
        store
            .list_team_runs(org, None, Some(team.id), None, None, 10, None)
            .await
            .unwrap()
            .0
    };
    let waiting = runs().await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].status, "running", "{:?}", waiting[0].error);
    assert!(store
        .list_team_steps(waiting[0].id)
        .await
        .unwrap()
        .is_empty());

    dispatch_pending_batch(&app.state, Some(org), &mut FailedFires::default())
        .await
        .unwrap();
    let started = runs().await;
    assert_eq!((started.len(), started[0].id), (1, waiting[0].id));
    assert_eq!(store.list_team_steps(started[0].id).await.unwrap().len(), 1);
}

/// #997: a storage error while the preflight looks is not an answer about the run.
#[tokio::test]
async fn a_background_preflight_that_cannot_read_gives_no_verdict() {
    use orbit_api::preflight::{evaluate_background, BackgroundPreflight, BackgroundVerdict};
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let stranger = operator(&app, "stranger@test.local").await;
    make_private(&app.store, app.org_id, "agents", app.agent_id, owner.id).await;
    let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
    let spec: orbit_domain::AgentSpec =
        serde_json::from_value(definition()["spec"].clone()).unwrap();
    let check = |owner: Option<Uuid>| {
        let (state, agent, spec) = (&app.state, &agent, &spec);
        async move {
            evaluate_background(&BackgroundPreflight {
                state,
                org_id: app.org_id,
                owners: &[owner],
                agent,
                spec,
                harness: orbit_domain::HarnessKind::Mock,
                extra_connection_ids: &[],
                team: None,
            })
            .await
        }
    };
    assert!(matches!(
        check(Some(owner.id)).await,
        Ok(BackgroundVerdict::Allowed)
    ));
    assert!(matches!(
        check(Some(stranger.id)).await,
        Ok(BackgroundVerdict::Denied(_))
    ));
    app.store.pool().close().await;
    // With an owner the identity cannot be read, without one the harness cannot.
    for owner in [Some(owner.id), None] {
        assert!(check(owner).await.is_err_and(|error| error.is_transient()));
    }
    assert!(app.state.default_harness().await.is_err());
}

/// The shared preflight checks access before the agent's state: an archived agent the
/// identity cannot see answers like a missing one (404), not with "archived" (400),
/// which would tell the caller it exists.
#[tokio::test]
async fn preflight_hides_an_archived_agent_the_identity_cannot_see() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let org = app.org_id;
    let outsider = app
        .store
        .ensure_user(
            org,
            &format!("outsider-{}@test.local", Uuid::now_v7()),
            "Outsider",
            UserRole::Operator,
        )
        .await
        .unwrap();
    app.store
        .set_resource_visibility(org, "agents", app.agent_id, "private", None)
        .await
        .unwrap();
    app.store
        .set_agent_status(org, app.agent_id, orbit_domain::AgentStatus::Archived)
        .await
        .unwrap();
    let agent = app.store.get_agent(org, app.agent_id).await.unwrap();
    let version = app.store.get_current_version(org, &agent).await.unwrap();
    let spec: orbit_domain::AgentSpec = serde_json::from_value(version.spec).unwrap();
    let preflight = |access| orbit_api::preflight::Preflight {
        state: &app.state,
        org_id: org,
        access,
        agent: &agent,
        spec: &spec,
        harness: orbit_domain::HarnessKind::Mock,
        extra_connection_ids: &[],
    };
    let hidden = orbit_api::access::AccessScope::load_for_user(&app.state, org, outsider.id)
        .await
        .unwrap();
    let error = preflight(&hidden).authorize_access().await.unwrap_err();
    assert_eq!(error.status, StatusCode::NOT_FOUND, "{error}");
    // The owner sees the agent and is told why it cannot run.
    let owner = owner_user(&app).await;
    let visible = orbit_api::access::AccessScope::load_for_user(&app.state, org, owner.id)
        .await
        .unwrap();
    let error = preflight(&visible).authorize_access().await.unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_REQUEST, "{error}");
    assert!(error.message.contains("archived"), "{error}");
}

/// The Agents list filters on the server (search terms, team, visibility, attention),
/// counts per status under the other filters, and reports what each agent is doing.
#[tokio::test]
async fn agent_list_filters_counts_and_activity() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app
        .store
        .list_users(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == "owner")
        .unwrap();
    let failing = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let waiting = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let quiet = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let asking = create_demo_agent(&app.store, app.org_id, owner.id).await;
    for (id, name, description) in [
        (asking, "Asking publisher", "Pauses for a person"),
        (failing, "Failing nightly", "Ships 100% of builds"),
        (waiting, "Waiting deployer", "Needs a person"),
        (quiet, "Quiet reporter", "Writes the weekly report"),
    ] {
        app.store
            .update_agent_metadata(app.org_id, id, Some(name), Some(description), None)
            .await
            .unwrap();
    }
    let set_status = |id: Uuid, status: &'static str| {
        let pool = app.store.pool().clone();
        async move {
            sqlx::query(
                "UPDATE executions SET status = $2, finished_at = CASE WHEN $2 IN ('failed', 'succeeded') THEN now() END WHERE id = $1",
            )
            .bind(id)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let run = new_execution(&app, failing).await;
    set_status(run, "failed").await;
    let run = new_execution(&app, waiting).await;
    set_status(run, "awaiting_approval").await;
    // A worker keeps its run `running` while an action waits for a person: it needs one too.
    let run = new_execution(&app, asking).await;
    set_status(run, "running").await;
    sqlx::query(
        "INSERT INTO approvals (id, org_id, execution_id, requested_action) \
         VALUES ($1, $2, $3, '{}'::jsonb)",
    )
    .bind(Uuid::now_v7())
    .bind(app.org_id)
    .bind(run)
    .execute(app.store.pool())
    .await
    .unwrap();
    // The quiet agent's latest run failed, but it was archived: the run before it counts.
    let run = new_execution(&app, quiet).await;
    set_status(run, "succeeded").await;
    let run = new_execution(&app, quiet).await;
    set_status(run, "failed").await;
    sqlx::query("UPDATE executions SET archived_at = now() WHERE id = $1")
        .bind(run)
        .execute(app.store.pool())
        .await
        .unwrap();

    let ids = |body: &Value| -> Vec<Uuid> {
        let mut ids: Vec<Uuid> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().parse().unwrap())
            .collect();
        ids.sort();
        ids
    };
    let sorted = |mut ids: Vec<Uuid>| {
        ids.sort();
        ids
    };

    let (status, body) = send(&app.router, get("/api/v1/agents?attention=true")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), sorted(vec![failing, waiting, asking]));

    let (status, body) = send(&app.router, get("/api/v1/agents?limit=100")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let item = |id: Uuid| {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == json!(id.to_string()))
            .unwrap()
            .clone()
    };
    let failing_item = item(failing);
    assert_eq!(failing_item["activity"]["lastRun"]["status"], "failed");
    assert_eq!(failing_item["activity"]["needsAttention"], true);
    // Active with an enabled schedule.
    assert!(failing_item["activity"]["nextTriggerAt"].is_string());
    let waiting_item = item(waiting);
    assert_eq!(waiting_item["activity"]["awaitingApproval"], 1);
    assert_eq!(waiting_item["activity"]["needsAttention"], true);
    let asking_item = item(asking);
    assert_eq!(asking_item["activity"]["lastRun"]["status"], "running");
    assert_eq!(
        asking_item["activity"]["lastRun"]["waitingForApproval"],
        true
    );
    assert_eq!(asking_item["activity"]["running"], 0);
    assert_eq!(asking_item["activity"]["awaitingApproval"], 1);
    assert_eq!(asking_item["activity"]["needsAttention"], true);
    let quiet_item = item(quiet);
    assert_eq!(quiet_item["activity"]["lastRun"]["status"], "succeeded");
    assert_eq!(quiet_item["activity"]["needsAttention"], false);

    let (status, counts) = send(&app.router, get("/api/v1/agents/counts")).await;
    assert_eq!(status, StatusCode::OK, "{counts}");
    assert_eq!(counts["attention"], 3);
    assert!(counts["active"].as_i64().unwrap() >= 4);
    let (_, narrowed) = send(&app.router, get("/api/v1/agents/counts?q=nightly")).await;
    assert_eq!(narrowed["active"], 1);
    assert_eq!(narrowed["attention"], 1);

    // Every word must match the name, description, slug or harness; `%` is literal.
    let (_, body) = send(&app.router, get("/api/v1/agents?q=nightly%20mock")).await;
    assert_eq!(ids(&body), vec![failing]);
    let (_, body) = send(&app.router, get("/api/v1/agents?q=%25")).await;
    assert_eq!(ids(&body), vec![failing]);
    // New agents get the organization's default team; clear it on one.
    let team: Uuid = sqlx::query_scalar("SELECT owner_team_id FROM agents WHERE id = $1")
        .bind(failing)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET owner_team_id = NULL WHERE id = $1")
        .bind(quiet)
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, body) = send(&app.router, get("/api/v1/agents?team=none")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![quiet]);
    let (_, body) = send(
        &app.router,
        get(&format!("/api/v1/agents?team={team}&q=nightly")),
    )
    .await;
    assert_eq!(ids(&body), vec![failing]);
    let (_, body) = send(
        &app.router,
        get("/api/v1/agents?visibility=private&q=nightly"),
    )
    .await;
    assert!(ids(&body).is_empty());

    // A paused agent's schedules are skipped, so it has no next trigger.
    app.store
        .set_agent_status(app.org_id, quiet, orbit_domain::AgentStatus::Paused)
        .await
        .unwrap();
    let (_, body) = send(&app.router, get("/api/v1/agents?status=paused")).await;
    assert_eq!(ids(&body), vec![quiet]);
    assert!(body["items"][0]["activity"]["nextTriggerAt"].is_null());

    for path in [
        "/api/v1/agents?team=someone",
        "/api/v1/agents?visibility=public",
        "/api/v1/agents/counts?team=someone",
    ] {
        let (status, body) = send(&app.router, get(path)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(body["error"]["code"], "bad_request", "{body}");
    }
}

/// S-D31: the default harness and trigger harnesses must be available and enabled (the
/// rule the execution preflight applies).
#[tokio::test]
async fn default_and_trigger_harnesses_must_be_runnable() {
    let Some(app) = test_app(true).await else {
        return;
    };
    app.store
        .upsert_harness_descriptor(
            &HarnessRegistry::builtin()
                .descriptors()
                .into_iter()
                .find(|d| d.kind == orbit_domain::HarnessKind::Generic)
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        put(
            "/api/v1/settings/harness",
            json!({ "defaultHarness": "generic" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "defaultHarness");
    let (status, body) = send(
        &app.router,
        put(
            "/api/v1/settings/harness",
            json!({ "defaultHarness": "nope" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"]["details"][0]["message"]
        .as_str()
        .unwrap()
        .contains("unknown harness 'nope'"));

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/triggers",
            json!({ "agentId": app.agent_id, "kind": "manual", "harness": "generic",
                    "config": {} }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "harness");
}

/// U48: harness health comes from live worker heartbeats.
#[tokio::test]
async fn harness_health_follows_live_workers() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let health = |body: &Value, kind: &str| {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|harness| harness["kind"] == kind)
            .map(|harness| harness["health"].clone())
            .expect("harness listed")
    };
    let (status, body) = send(&app.router, get("/api/v1/harnesses")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(health(&body, "mock")["status"], "no_workers", "{body}");
    assert!(!body.to_string().contains("Phase 1"));

    let token = worker_token(&app.store, app.org_id, "health").await;
    let (status, _) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/heartbeat",
            &token,
            Some(json!({ "workerId": format!("health-{}", Uuid::now_v7()),
                         "harnesses": ["mock"], "target": "docker" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = send(&app.router, get("/api/v1/harnesses")).await;
    let mock = health(&body, "mock");
    assert_eq!(mock["status"], "healthy", "{body}");
    assert!(mock["reportedAt"].is_string());
}

/// A trigger PATCH changes only `enabled`. A field it cannot change is refused, not
/// answered with 200 and an audited no-op.
#[tokio::test]
async fn trigger_patch_refuses_fields_it_cannot_change() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, trigger) = send(
        &app.router,
        post(
            "/api/v1/triggers",
            json!({ "agentId": app.agent_id, "kind": "manual", "config": {} }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{trigger}");
    let path = format!("/api/v1/triggers/{}", trigger["id"].as_str().unwrap());
    let (status, body) = send(
        &app.router,
        patch_json(&path, json!({ "config": { "cron": "* * * * *" } })),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    let (status, body) = send(&app.router, patch_json(&path, json!({ "enabled": false }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
}

/// A spec-managed trigger has no owner of its own: who may change it follows the agent it
/// runs. The agent's owner may disable and delete it; someone who cannot see the agent
/// gets 404, as in the trigger list, and someone who sees it but cannot manage it 403.
#[tokio::test]
async fn spec_triggers_follow_the_access_of_the_agent_they_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, &format!("alice-{}@example.test", Uuid::now_v7())).await;
    let bob = operator(&app, &format!("bob-{}@example.test", Uuid::now_v7())).await;
    let agent_id = create_demo_agent(&app.store, app.org_id, alice.id).await;
    let trigger = app
        .store
        .list_triggers(app.org_id, Some(agent_id), None, None)
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("the definition's schedule trigger");
    assert!(trigger.owner_user_id.is_none());
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let path = format!("/api/v1/triggers/{}", trigger.id);
    let disable = json!({ "enabled": false });

    let (status, body) = send(&app.router, auth_patch(&path, &bob_token, disable.clone())).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");

    make_private(&app.store, app.org_id, "agents", agent_id, alice.id).await;
    let (status, body) = send(&app.router, auth_patch(&path, &bob_token, disable.clone())).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    let (status, body) = send(&app.router, auth_delete(&path, &bob_token)).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");

    let (status, body) = send(&app.router, auth_patch(&path, &alice_token, disable)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    let (status, body) = send(&app.router, auth_delete(&path, &alice_token)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

/// A trigger a user owns fires as that user, so only someone who manages the trigger
/// itself may turn it on: managing the agent it runs is not enough to re-enable another
/// user's trigger, though it is enough to stop it (disable or delete) on one's own
/// agent. The trigger's owner may still disable or delete it after losing sight of the
/// agent, but not enable it again.
#[tokio::test]
async fn owned_triggers_need_manage_on_the_trigger_itself() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, &format!("alice-{}@example.test", Uuid::now_v7())).await;
    let bob = operator(&app, &format!("bob-{}@example.test", Uuid::now_v7())).await;
    let carol = operator(&app, &format!("carol-{}@example.test", Uuid::now_v7())).await;
    let agent_id = create_demo_agent(&app.store, app.org_id, alice.id).await;
    // Alice owns the agent, which the organization sees.
    sqlx::query("UPDATE agents SET owner_user_id = $2, visibility = 'org' WHERE id = $1")
        .bind(agent_id)
        .bind(alice.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let trigger = app
        .store
        .create_trigger(app.org_id, None, agent_id, "manual", None, json!({}), false)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE triggers SET owner_user_id = $2, owner_team_id = NULL, visibility = 'org' \
         WHERE id = $1",
    )
    .bind(trigger.id)
    .bind(bob.id)
    .execute(app.store.pool())
    .await
    .unwrap();
    let token = |user: Uuid, name: &'static str| {
        let store = app.store.clone();
        let org_id = app.org_id;
        async move { token_for(&store, org_id, user, name).await }
    };
    let (alice_token, bob_token, carol_token) = (
        token(alice.id, "alice").await,
        token(bob.id, "bob").await,
        token(carol.id, "carol").await,
    );
    let path = format!("/api/v1/triggers/{}", trigger.id);
    let enable = json!({ "enabled": true });
    let disable = json!({ "enabled": false });

    // The agent's owner may not turn bob's trigger on, but may stop it on her agent.
    let (status, body) = send(&app.router, auth_patch(&path, &alice_token, enable.clone())).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = send(&app.router, auth_patch(&path, &bob_token, enable.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    let (status, body) = send(
        &app.router,
        auth_patch(&path, &alice_token, disable.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    let (status, body) = send(
        &app.router,
        auth_patch(&path, &carol_token, disable.clone()),
    )
    .await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let second = app
        .store
        .create_trigger(app.org_id, None, agent_id, "manual", None, json!({}), false)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE triggers SET owner_user_id = $2, owner_team_id = NULL, visibility = 'org' \
         WHERE id = $1",
    )
    .bind(second.id)
    .bind(bob.id)
    .execute(app.store.pool())
    .await
    .unwrap();
    let second_path = format!("/api/v1/triggers/{}", second.id);
    let (status, body) = send(&app.router, auth_delete(&second_path, &carol_token)).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");
    let (status, body) = send(&app.router, auth_delete(&second_path, &alice_token)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = send(&app.router, auth_patch(&path, &bob_token, enable.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Bob loses sight of the agent: he may stop his trigger, not start it again.
    make_private(&app.store, app.org_id, "agents", agent_id, alice.id).await;
    let (status, body) = send(
        &app.router,
        auth_patch(&path, &carol_token, disable.clone()),
    )
    .await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    let (status, body) = send(&app.router, auth_patch(&path, &bob_token, disable)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    let (status, body) = send(&app.router, auth_patch(&path, &bob_token, enable)).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    let (status, body) = send(&app.router, auth_delete(&path, &carol_token)).await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    let (status, body) = send(&app.router, auth_delete(&path, &bob_token)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

/// Starting a run of an agent the caller cannot see is not found, whether or not the
/// agent is archived: the archived state is not revealed before the access check.
#[tokio::test]
async fn running_a_hidden_archived_agent_is_not_found() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let alice = operator(&app, &format!("alice-{}@example.test", Uuid::now_v7())).await;
    let bob = operator(&app, &format!("bob-{}@example.test", Uuid::now_v7())).await;
    let agent_id = create_demo_agent(&app.store, app.org_id, alice.id).await;
    make_private(&app.store, app.org_id, "agents", agent_id, alice.id).await;
    sqlx::query("UPDATE agents SET status = 'archived' WHERE id = $1")
        .bind(agent_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let path = format!("/api/v1/agents/{agent_id}/executions");
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let (status, body) = send(
        &app.router,
        auth_post(&path, &bob_token, json!({ "task": "run" })),
    )
    .await;
    assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
    let alice_token = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let (status, body) = send(
        &app.router,
        auth_post(&path, &alice_token, json!({ "task": "run" })),
    )
    .await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
}

/// An idempotency key longer than 200 bytes is refused instead of being dropped, which
/// let a retry create a second execution.
#[tokio::test]
async fn an_overlong_idempotency_key_is_refused() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let key = "k".repeat(201);
    for path in [
        format!("/api/v1/agents/{}/executions", app.agent_id),
        format!("/api/v1/agent-teams/{team}/runs"),
    ] {
        for request in [
            post(&path, json!({ "task": "run", "idempotencyKey": key })),
            post_with_headers(
                &path,
                json!({ "task": "run" }),
                &[("idempotency-key", &key)],
            ),
        ] {
            let (status, body) = send(&app.router, request).await;
            assert_envelope(
                status,
                &body,
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation_error",
            );
            assert_eq!(body["error"]["details"][0]["path"], "idempotencyKey");
        }
    }
    // An A2A message id becomes part of such a key. It is refused under its own name.
    for (publish, path) in [
        (
            format!("/api/v1/agents/{}/a2a", app.agent_id),
            format!("/a2a/agents/{}", app.agent_id),
        ),
        (
            format!("/api/v1/agent-teams/{team}/a2a"),
            format!("/a2a/teams/{team}"),
        ),
    ] {
        let (status, body) = send(&app.router, post(&publish, json!({ "enabled": true }))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, body) = send(
            &app.router,
            post(
                &path,
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "message/send",
                    "params": { "message": {
                        "messageId": "m".repeat(190), "role": "user",
                        "parts": [{ "kind": "text", "text": "hello" }]
                    }}
                }),
            ),
        )
        .await;
        let message = body["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("messageId"), "{body}");
    }
    assert_eq!(execution_count(app.store.pool(), app.agent_id).await, 0);
}

/// #997: "Run again" pressed once more because the answer got lost returns the run the
/// first press started, also when that run used up the agent's quota.
#[tokio::test]
async fn a_repeated_rerun_with_one_key_starts_one_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let agent = bound_agent(&app, owner.id, None, Some(2)).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{agent}/executions"),
            json!({ "task": "once" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let original: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    app.store
        .request_execution_cancel(app.org_id, original)
        .await
        .unwrap();
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let team_run = start_run(&app, team).await;
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{team_run}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    make_private(&app.store, app.org_id, "agents", agent, owner.id).await;
    make_private(&app.store, app.org_id, "agent_teams", team, owner.id).await;
    let stranger = app
        .store
        .ensure_user(
            app.org_id,
            &format!("rerun-{}@example.test", Uuid::now_v7()),
            "Stranger",
            UserRole::Operator,
        )
        .await
        .unwrap();
    let stranger = token_for(&app.store, app.org_id, stranger.id, "stranger").await;

    for (path, id) in [
        (format!("/api/v1/executions/{original}/rerun"), "/id"),
        (format!("/api/v1/team-runs/{team_run}/rerun"), "/run/id"),
    ] {
        let again = |key: String| {
            let (path, router) = (path.clone(), &app.router);
            async move {
                send(
                    router,
                    post_with_headers(&path, json!({}), &[("idempotency-key", &key)]),
                )
                .await
            }
        };
        let (status, first) = again("press-1".into()).await;
        assert!(status.is_success(), "{first}");
        let (status, second) = again("press-1".into()).await;
        assert!(status.is_success(), "{second}");
        assert_eq!(first.pointer(id), second.pointer(id), "{path}");
        let (status, body) = again("k".repeat(201)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        // Knowing the key gives nothing to somebody who may not use the agent or team.
        let request = Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {stranger}"))
            .header("idempotency-key", "press-1")
            .body(Body::from("{}"))
            .unwrap();
        let (status, body) = send(&app.router, request).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
    // The longest key a client may send fits, also with what is stored in front of it.
    let (status, body) = send(
        &app.router,
        post_with_headers(
            &format!("/api/v1/team-runs/{team_run}/rerun"),
            json!({}),
            &[("idempotency-key", &"k".repeat(200))],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (runs, _, _) = app
        .store
        .list_team_runs(app.org_id, None, Some(team), None, None, 50, None)
        .await
        .unwrap();
    assert_eq!(runs.len(), 3);
    assert_eq!(execution_count(app.store.pool(), agent).await, 2);
}

/// The Overview, the menu and the executions list count the same runs: running, queued and
/// waiting apart; and the list narrows by text and period (#966).
#[tokio::test]
async fn counts_and_filters_of_runs_agree() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut value = definition();
    value["spec"]["resources"]["maxConcurrentExecutions"] = json!(3);
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(value).unwrap();
    let owner = owner_user(&app).await;
    let (agent, _) = app
        .store
        .create_agent(app.org_id, Some(owner.id), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    let path = format!("/api/v1/agents/{}/executions", agent.id);
    let mut runs = Vec::new();
    for task in ["count queued", "count running", "count 100% waiting"] {
        let (status, body) = send(
            &app.router,
            post(
                &path,
                json!({ "task": task, "name": format!("Named {task}") }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        runs.push(Uuid::parse_str(body["id"].as_str().unwrap()).unwrap());
    }
    for id in &runs[1..] {
        app.store.claim_execution(*id, "test-worker").await.unwrap();
        app.store.mark_execution_running(*id, None).await.unwrap();
    }
    let approval = app
        .store
        .create_approval(
            app.org_id,
            runs[2],
            json!({ "capability": "x" }),
            Some(chrono::Utc::now() + chrono::Duration::seconds(600)),
        )
        .await
        .unwrap();

    let (_, body) = send(&app.router, get("/api/v1/dashboard/summary")).await;
    let summary = body["summary"].clone();
    for (count, query) in [
        ("queuedExecutions", "status=queued"),
        (
            "runningExecutions",
            "status=dispatched,running&waiting=false",
        ),
        ("waitingExecutions", "waiting=true"),
    ] {
        let (status, list) = send(
            &app.router,
            get(&format!("/api/v1/executions?archived=false&{query}")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(summary[count], 1, "{count}: {summary}");
        assert_eq!(list["total"], summary[count], "{count}");
    }

    let total = |query: String| {
        let router = app.router.clone();
        async move {
            let (status, list) = send(&router, get(&format!("/api/v1/executions?{query}"))).await;
            assert_eq!(status, StatusCode::OK, "{list}");
            list["total"].as_i64().unwrap()
        }
    };
    assert_eq!(total("q=COUNT".into()).await, 3);
    assert_eq!(total("q=named%20count%20running".into()).await, 1);
    // `%` is a character, not a wildcard.
    assert_eq!(total("q=100%25".into()).await, 1);
    assert_eq!(total("q=0%25w".into()).await, 0);
    let soon = (chrono::Utc::now() + chrono::Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    assert_eq!(total(format!("q=count&since={soon}")).await, 0);
    assert_eq!(total(format!("q=count&until={soon}")).await, 3);

    // The request says what the run was asked, by whom, and with which version.
    let (_, body) = send(&app.router, get("/api/v1/approvals?status=pending")).await;
    let row = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == approval.id.to_string())
        .unwrap();
    assert_eq!(row["task"], "count 100% waiting");
    assert_eq!(row["agentVersion"], 1);
    assert!(row["requestedByEmail"].as_str().unwrap().contains('@'));

    // A role that decides but may not see people gets the same card without the name.
    let decider = app
        .store
        .ensure_user(
            app.org_id,
            &format!("decider-{}@example.test", Uuid::now_v7()),
            "Decider",
            orbit_domain::UserRole::Viewer,
        )
        .await
        .unwrap();
    let role = format!("Decider {}", Uuid::now_v7());
    app.store
        .create_custom_role(
            app.org_id,
            &role,
            &["agents:read", "executions:read", "approvals:decide"].map(String::from),
        )
        .await
        .unwrap();
    app.store
        .set_user_role_name(app.org_id, decider.id, &role)
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, decider.id, "decider").await;
    for path in [
        "/api/v1/approvals?status=pending".to_string(),
        format!("/api/v1/executions?q=count&agentId={}", agent.id),
    ] {
        let (status, body) = send(&app.router, auth_get(&path, &token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for row in body["items"].as_array().unwrap() {
            assert!(row["requestedByEmail"].is_null(), "{path}: {row}");
        }
    }

    // Rejected, and the run ends well all the same: it says an action was not done.
    app.store
        .decide_approval(app.org_id, approval.id, "rejected", owner.id, None)
        .await
        .unwrap();
    for id in &runs[1..] {
        app.store
            .finish_execution(
                *id,
                orbit_domain::ExecutionStatus::Succeeded,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
    }
    for (id, expected) in [(runs[1], false), (runs[2], true)] {
        let (_, run) = send(&app.router, get(&format!("/api/v1/executions/{id}"))).await;
        assert_eq!(run["status"], "succeeded");
        assert_eq!(run["actionNotDone"], expected, "{run}");
        assert_eq!(run["agentVersion"], 1);
    }

    // Refused by policy, or left unanswered past its time, reads the same; a request that
    // was withdrawn because the run ended does not.
    for (case, expected) in [
        ("refused", true),
        ("unanswered", true),
        ("withdrawn", false),
        ("refused, then the worker was lost", true),
    ] {
        let (status, body) = send(&app.router, post(&path, json!({ "task": case }))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
        app.store.claim_execution(id, "test-worker").await.unwrap();
        app.store.mark_execution_running(id, None).await.unwrap();
        if case.starts_with("refused") {
            app.store
                .append_execution_event(
                    app.org_id,
                    id,
                    "tool_call",
                    orbit_domain::LogLevel::Warn,
                    "denied",
                    &json!({ "decision": "deny" }),
                )
                .await
                .unwrap();
        } else {
            let seconds = if case == "unanswered" { -5 } else { 600 };
            app.store
                .create_approval(
                    app.org_id,
                    id,
                    json!({ "capability": "x" }),
                    Some(chrono::Utc::now() + chrono::Duration::seconds(seconds)),
                )
                .await
                .unwrap();
        }
        if case.ends_with("lost") {
            sqlx::query(
                "UPDATE executions SET started_at = now() - interval '1 hour' WHERE id = $1",
            )
            .bind(id)
            .execute(app.store.pool())
            .await
            .unwrap();
            let ended = app
                .store
                .reap_orphaned_executions_for_org(app.org_id, 60)
                .await
                .unwrap();
            assert!(ended.iter().any(|run| run.id == id), "{ended:?}");
        } else {
            app.store
                .finish_execution(
                    id,
                    orbit_domain::ExecutionStatus::Succeeded,
                    None,
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
        }
        let (_, run) = send(&app.router, get(&format!("/api/v1/executions/{id}"))).await;
        assert_eq!(run["actionNotDone"], expected, "{case}: {run}");
        assert_eq!(run["actionUnknown"], false, "{case}: {run}");
    }

    // A failed connector call says whether it may have been applied (UX-002). `hash`
    // names the call: the same one that works later was a retry.
    let failed = |hash: &str, outcome: &str| json!({ "capability": "issues.comment", "callHash": hash, "callOutcome": outcome });
    let worked = |hash: &str| json!({ "capability": "issues.comment", "callHash": hash });
    let mut refused = failed("a", "not_applied");
    refused["approvalRefused"] = json!(true);
    for (case, events, not_done, unknown) in [
        (
            "refused by the target",
            vec![failed("a", "not_applied")],
            true,
            false,
        ),
        ("lost answer", vec![failed("a", "unknown")], false, true),
        (
            "both",
            vec![failed("a", "unknown"), failed("b", "not_applied")],
            true,
            true,
        ),
        (
            "a retry that worked",
            vec![failed("a", "not_applied"), worked("a")],
            false,
            false,
        ),
        // The first may have been applied as well, so it stays open.
        (
            "repeated after a lost answer",
            vec![failed("a", "unknown"), worked("a")],
            false,
            true,
        ),
        (
            "another call worked",
            vec![failed("a", "not_applied"), worked("b")],
            true,
            false,
        ),
        (
            "it worked before",
            vec![worked("a"), failed("a", "not_applied")],
            true,
            false,
        ),
        ("its approval was withdrawn", vec![refused], false, false),
        (
            "an older worker",
            vec![json!({ "capability": "issues.comment", "error": "x" })],
            false,
            false,
        ),
        (
            "a step's own label",
            vec![json!({ "tool": "report_outcome", "outcome": "unknown" })],
            false,
            false,
        ),
    ] {
        let (status, body) = send(&app.router, post(&path, json!({ "task": case }))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
        app.store.claim_execution(id, "test-worker").await.unwrap();
        app.store.mark_execution_running(id, None).await.unwrap();
        for data in events {
            let level = orbit_domain::LogLevel::Error;
            app.store
                .append_execution_event(app.org_id, id, "tool_call", level, "call", &data)
                .await
                .unwrap();
        }
        app.store
            .finish_execution(
                id,
                orbit_domain::ExecutionStatus::Succeeded,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        for path in [
            format!("/api/v1/executions/{id}"),
            format!("/api/v1/executions?agentId={}&limit=1", agent.id),
        ] {
            let (_, body) = send(&app.router, get(&path)).await;
            let run = body["items"].get(0).unwrap_or(&body);
            assert_eq!(run["id"], id.to_string(), "{case}: {body}");
            assert_eq!(run["actionNotDone"], not_done, "{case}: {run}");
            assert_eq!(run["actionUnknown"], unknown, "{case}: {run}");
        }
    }

    // The approval that allowed the action says what became of it, and only that one.
    let (_, body) = send(&app.router, post(&path, json!({ "task": "approved" }))).await;
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    app.store.claim_execution(id, "test-worker").await.unwrap();
    app.store.mark_execution_running(id, None).await.unwrap();
    let mut allowed = Vec::new();
    for outcome in ["not_applied", "unknown", ""] {
        let action = json!({ "capability": "issues.comment" });
        let approval = app
            .store
            .create_approval(app.org_id, id, action, None)
            .await
            .unwrap();
        app.store
            .decide_approval(app.org_id, approval.id, "approved", owner.id, None)
            .await
            .unwrap();
        // An approval of another run is not this run's to change.
        for (run, name) in [(id, approval.id), (runs[1], approval.id)] {
            let mut data = if run == id {
                failed("x", outcome)
            } else {
                failed("x", "unknown")
            };
            data["approvalId"] = json!(name);
            let level = orbit_domain::LogLevel::Error;
            app.store
                .append_execution_event(app.org_id, run, "tool_call", level, "call", &data)
                .await
                .unwrap();
        }
        allowed.push((approval.id, outcome));
    }
    let (_, body) = send(
        &app.router,
        get(&format!(
            "/api/v1/approvals?status=decided&executionId={id}"
        )),
    )
    .await;
    for (approval, outcome) in allowed {
        let row = body["items"].as_array().unwrap().iter();
        let row = row
            .into_iter()
            .find(|row| row["id"] == approval.to_string())
            .unwrap();
        assert_eq!(
            row["callOutcome"].as_str().unwrap_or_default(),
            outcome,
            "{row}"
        );
    }

    // A paused agent can still be run by hand; only its schedules are skipped.
    app.store
        .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Paused)
        .await
        .unwrap();
    let (status, body) = send(&app.router, post(&path, json!({ "task": "by hand" }))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
}
