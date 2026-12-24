//! Licence phases, premium features and the limits on agents, workers and executions.
use super::*;

fn expired_license() -> LicenseStatus {
    let mut status = licensed(&["custom_roles", "teams"], json!({}));
    status.valid = false;
    status.tier = "community".into();
    status.features.clear();
    status.available_features.clear();
    status.expires_at = Some(Utc::now() - Duration::days(40));
    status.days_remaining = Some(-40);
    status.grace = false;
    status.error = Some("license expired".into());
    status
}

#[tokio::test]
async fn community_license_blocks_team_and_sharing_writes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let token = "test-token";
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/teams",
            token,
            json!({ "name": "Ops", "slug": "ops" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(body["error"]["code"], "license_required");

    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/sharing/agents/{}", app.agent_id),
            token,
            json!({ "visibility": "private" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(body["error"]["code"], "license_required");
}

#[tokio::test]
async fn license_usage_counts_every_organization() {
    let generous = json!({
        "seats": 1_000_000,
        "agents": 1_000_000,
        "workers": 1_000_000,
        "executionsPerDay": 1_000_000
    });
    let Some(app) = test_app_with_license(true, Some(licensed(&["teams"], generous))).await else {
        return;
    };
    let slug = format!("license-org-{}", Uuid::now_v7());
    let org = app
        .store
        .create_organization(
            &slug,
            "Second org",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap();
    app.store
        .ensure_user(org.id, "second@test.local", "Second", UserRole::Owner)
        .await
        .unwrap();
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(definition()).unwrap();
    app.store
        .create_agent(org.id, None, &definition)
        .await
        .unwrap();

    // The tests share one database and run in parallel, so the installation-wide totals
    // move while this test runs and a before/after comparison fails whenever another
    // test archives an agent or removes a user in between. Only this test touches these
    // two organizations, so their own counts are stable: a total that spans
    // organizations is at least their sum, and a count scoped to the caller's
    // organization would fall short of it.
    let pool = app.store.pool();
    let mut seats = 0;
    let mut agents = 0;
    for org_id in [app.org_id, org.id] {
        let org_seats: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM users WHERE org_id = $1 AND status = 'active'",
        )
        .bind(org_id)
        .fetch_one(pool)
        .await
        .unwrap();
        let org_agents: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM agents WHERE org_id = $1 AND status <> 'archived'",
        )
        .bind(org_id)
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(
            org_seats >= 1 && org_agents >= 1,
            "each organization needs a seat and an agent for the sum to prove anything: \
             {org_seats} seats, {org_agents} agents"
        );
        seats += org_seats;
        agents += org_agents;
    }

    let (status, body) = send(&app.router, get("/api/v1/license")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["usage"]["seats"].as_i64().unwrap() >= seats,
        "seats must aggregate all orgs (these two hold {seats}): {body}"
    );
    assert!(
        body["usage"]["agents"].as_i64().unwrap() >= agents,
        "agents must aggregate all orgs (these two hold {agents}): {body}"
    );
}

#[tokio::test]
async fn zero_limits_reject_creates_with_402() {
    let Some(app) = test_app_with_license(
        true,
        Some(licensed(&[], json!({ "agents": 0, "executionsPerDay": 0 }))),
    )
    .await
    else {
        return;
    };

    let (status, body) = send(&app.router, post("/api/v1/agents", definition())).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .contains("agents"));

    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{}/executions", app.agent_id),
            json!({ "task": "blocked by license" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .contains("executions_per_day"));
}

#[tokio::test]
async fn execution_limit_lock_is_inactive_without_a_limit() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    // `create_execution_with_limit` takes this lock. Without a configured limit it is a
    // no-op: no advisory lock and no count.
    let guard = app
        .state
        .license_limit_lock("executions_per_day")
        .await
        .unwrap();
    assert!(guard.is_none());
    drop(guard);

    // Leave room for the executions other tests have already created in this database.
    let used = app
        .store
        .count_all_executions_since_installation(Utc::now() - Duration::hours(24))
        .await
        .unwrap();
    // Leave slack for executions created concurrently by other tests in the shared DB.
    app.state.license =
        LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": used + 1000 })));
    let guard = app
        .state
        .license_limit_lock("executions_per_day")
        .await
        .unwrap();
    assert!(guard.is_some());
    drop(guard);

    // Under the limit, `create_execution_with_limit` counts under the lock and creates.
    let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent)
        .await
        .unwrap();
    let execution = app
        .state
        .create_execution_with_limit(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: agent.id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "within the license limit" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: None,
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    assert_eq!(execution.agent_id, agent.id);
}

#[tokio::test]
async fn execution_limit_skips_scheduled_trigger_without_failing_it() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let trigger = app
        .store
        .create_trigger(
            app.org_id,
            None,
            app.agent_id,
            "schedule",
            None,
            json!({ "cron": "* * * * *" }),
            true,
        )
        .await
        .unwrap();

    // A zero limit blocks every new execution without disabling the trigger.
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": 0 })));
    orbit_api::background::fire_trigger(&app.state, trigger.clone())
        .await
        .expect("a skipped tick is not a trigger failure");

    let (executions, _, _) = app
        .store
        .list_executions(app.org_id, 50, None, None, Some(app.agent_id), None, None)
        .await
        .unwrap();
    assert!(executions.is_empty(), "no execution may be created");

    let current = app.store.get_trigger(app.org_id, trigger.id).await.unwrap();
    assert!(current.enabled, "the trigger must stay enabled");
    let failures: i32 =
        sqlx::query_scalar("SELECT consecutive_failures FROM triggers WHERE id = $1")
            .bind(trigger.id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(failures, 0, "a skipped tick must not count as a failure");

    let (logs, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("execution.license_skipped"))
        .await
        .unwrap();
    assert_eq!(logs.len(), 1, "the skip must be reported");
    assert_eq!(logs[0].target_type.as_deref(), Some("trigger"));
    assert_eq!(logs[0].target_id, Some(trigger.id));
}

#[tokio::test]
async fn execution_limit_skips_runtime_tick_without_stopping_it() {
    let Some(mut app) = test_app(false).await else {
        return;
    };
    let _serial = RUNTIME_TICK_LOCK.lock().await;
    let user_id = app.state.dev_identity.as_ref().unwrap().user_id;
    let agent_id = create_demo_agent(&app.store, app.org_id, user_id).await;
    let runtime = app
        .store
        .create_agent_runtime(app.org_id, agent_id, "t", "mock", 60, Some(user_id))
        .await
        .unwrap();

    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": 0 })));
    orbit_api::background::runtime_tick(&app.state)
        .await
        .expect("runtime tick itself succeeds");

    let (executions, _, _) = app
        .store
        .list_executions(app.org_id, 50, None, None, Some(agent_id), None, None)
        .await
        .unwrap();
    assert!(executions.is_empty(), "no execution may be created");

    let row = runtime_row(&app, agent_id).await;
    assert_eq!(row.status, "running", "the runtime must stay enabled");
    assert_eq!(row.last_execution_id, None);
    assert!(row.last_error.as_deref().unwrap().contains("license limit"));
    let failures: i32 =
        sqlx::query_scalar("SELECT consecutive_failures FROM agent_runtimes WHERE id = $1")
            .bind(runtime.id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(failures, 0, "a skipped tick must not count as a failure");
    assert!(row.next_run_at > chrono::Utc::now());

    let (logs, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("execution.license_skipped"))
        .await
        .unwrap();
    assert_eq!(logs.len(), 1, "the skip must be reported");
    assert_eq!(logs[0].target_type.as_deref(), Some("agent_runtime"));
    assert_eq!(logs[0].target_id, Some(runtime.id));
}

#[tokio::test]
async fn opencode_import_respects_agent_limit() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let current = app.store.count_agents_installation().await.unwrap();
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "agents": current })));
    app.router = build_router(app.state.clone());

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/import/opencode",
            json!({
                "kind": "agent",
                "filename": "blocked.md",
                "content": "---\nname: Blocked Import\n---\nYou are a test agent.\n",
                "activate": true,
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    // Other tests share this database, so check the imported row rather than the global
    // count that they may have changed concurrently.
    let imported: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agents WHERE org_id = $1 AND name = 'Blocked Import'",
    )
    .bind(app.org_id)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    assert_eq!(imported, 0, "no agent may be created");
}

#[tokio::test]
async fn reactivating_archived_agent_respects_agent_limit() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let user_id = app.state.dev_identity.as_ref().unwrap().user_id;
    let archived = app.agent_id;
    create_demo_agent(&app.store, app.org_id, user_id).await;
    app.store
        .set_agent_status(app.org_id, archived, orbit_domain::AgentStatus::Archived)
        .await
        .unwrap();

    // The replacement fills the only available slot; restoring the archived agent would
    // exceed the installation-wide count.
    let current = app.store.count_agents_installation().await.unwrap();
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "agents": current })));
    app.router = build_router(app.state.clone());

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/agents/{archived}/activate"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    assert_eq!(
        app.store
            .get_agent(app.org_id, archived)
            .await
            .unwrap()
            .status,
        "archived"
    );
}

/// A bulk restore preview counts the seats its earlier rows would take: with one seat
/// left it reports one archived agent restorable and refuses the next, as the real
/// request would, instead of promising both.
#[tokio::test]
async fn a_bulk_restore_preview_counts_the_seats_it_would_take() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let mut archived = Vec::new();
    for _ in 0..2 {
        let id = create_demo_agent(&app.store, app.org_id, owner.id).await;
        app.store
            .set_agent_status(app.org_id, id, orbit_domain::AgentStatus::Archived)
            .await
            .unwrap();
        archived.push(id);
    }
    let current = app.store.count_agents_installation().await.unwrap();
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "agents": current + 1 })));
    app.router = build_router(app.state.clone());
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agents/bulk/activate",
            json!({ "ids": archived, "dryRun": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated = body["updated"].as_array().map_or(0, Vec::len);
    assert!(updated <= 1, "one seat left: {body}");
    assert!(
        body["failed"]
            .as_array()
            .is_some_and(|failed| failed.iter().any(|f| f["code"] == "license_limit")),
        "{body}"
    );
    for id in archived {
        let agent = app.store.get_agent(app.org_id, id).await.unwrap();
        assert_eq!(agent.status, "archived", "a preview writes nothing");
    }
}

#[tokio::test]
async fn concurrent_agent_creates_cannot_race_past_the_limit() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(url) = orbit_store::test_database_url() else {
        return;
    };
    // Derive the limit from the current installation-wide count: one slot is available.
    // Five connections for six contenders is intentional: failed try-lock attempts must
    // release their transaction before sleeping, or the lock holder cannot finish.
    let store = Store::connect(&url, 5).await.unwrap();
    let current = store.count_agents_installation().await.unwrap();
    let Some(app) =
        test_app_with_license(true, Some(licensed(&[], json!({ "agents": current + 1 })))).await
    else {
        return;
    };

    let mut tasks = Vec::new();
    for index in 0..6 {
        let router = app.router.clone();
        let mut body = definition();
        body["metadata"]["name"] = json!(format!("Concurrent agent {index}"));
        tasks.push(tokio::spawn(async move {
            send(&router, post("/api/v1/agents", body)).await
        }));
    }
    let mut created = 0;
    let mut limited = 0;
    for task in tasks {
        let (status, body) = task.await.unwrap();
        if status == StatusCode::CREATED {
            created += 1;
        } else {
            assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
            assert_eq!(body["error"]["code"], "license_limit");
            limited += 1;
        }
    }
    assert!(
        created <= 1,
        "at most one create may pass the lock: {created}"
    );
    assert!(
        limited >= 1,
        "the remaining creates must be refused: {limited}"
    );
}

/// A launcher stub that reports each request on `seen` and answers after `delay`.
async fn slow_launcher(
    delay: std::time::Duration,
) -> (String, tokio::sync::mpsc::UnboundedReceiver<()>) {
    let (seen, received) = tokio::sync::mpsc::unbounded_channel();
    let mock = axum::Router::new().route(
        "/launches",
        axum::routing::post(move || {
            let seen = seen.clone();
            async move {
                let _ = seen.send(());
                tokio::time::sleep(delay).await;
                axum::Json(json!({ "status": "running", "runtimeId": "pod-1", "workerId": "w-1" }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    (format!("http://{addr}"), received)
}

/// Create and enable a worker profile through the API; returns its id.
async fn enabled_worker_profile(router: &axum::Router, prefix: &str) -> String {
    let (status, created) = send(
        router,
        post(
            "/api/v1/worker-profiles",
            json!({
                "name": format!("{prefix}-{}", Uuid::now_v7()),
                "harnessKind": "mock",
                "target": "kubernetes",
                "authSecretName": "orbit-pi-auth",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    let (status, body) = send(
        router,
        post(&format!("/api/v1/worker-profiles/{id}/enable"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    id
}

#[tokio::test]
async fn worker_limit_guard_is_inactive_without_a_limit() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // An unlimited license takes no advisory lock and counts nothing for launches (#396).
    assert!(app.state.worker_limit_guard(1).await.unwrap().is_none());
    assert!(app
        .state
        .license_limit_lock("workers")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn worker_launch_releases_the_license_lock_before_calling_the_launcher() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let current = app
        .store
        .count_active_worker_launches_installation()
        .await
        .unwrap();
    app.state.license =
        LicenseHandle::from_status(licensed(&[], json!({ "workers": current + 1000 })));
    let (url, mut received) = slow_launcher(std::time::Duration::from_secs(5)).await;
    app.state.launcher_url = Some(url);
    app.state.launcher_token = Some("launcher-token".into());
    let router = build_router(app.state.clone());
    let profile = enabled_worker_profile(&router, "slow-launch").await;

    let first = {
        let router = router.clone();
        tokio::spawn(async move {
            send(
                &router,
                post(
                    &format!("/api/v1/worker-profiles/{profile}/launch"),
                    json!({}),
                ),
            )
            .await
        })
    };
    // The first launch is now inside the launcher call...
    tokio::time::timeout(std::time::Duration::from_secs(10), received.recv())
        .await
        .expect("the launcher must be called")
        .unwrap();
    // ...and a second launch's limit check does not wait for it.
    let guard = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        app.state.worker_limit_guard(1),
    )
    .await
    .expect("the worker limit lock must not be held across the launcher call")
    .unwrap();
    assert!(guard.is_some());
    drop(guard);

    let (status, body) = first.await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn concurrent_worker_launches_cannot_race_past_the_limit() {
    let _serial = WORKER_LAUNCH_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let (url, _received) = slow_launcher(std::time::Duration::from_millis(200)).await;
    app.state.launcher_url = Some(url);
    app.state.launcher_token = Some("launcher-token".into());
    let unlimited = build_router(app.state.clone());
    let first = enabled_worker_profile(&unlimited, "race-a").await;
    let second = enabled_worker_profile(&unlimited, "race-b").await;

    // One slot is available installation-wide.
    let current = app
        .store
        .count_active_worker_launches_installation()
        .await
        .unwrap();
    app.state.license =
        LicenseHandle::from_status(licensed(&[], json!({ "workers": current + 1 })));
    let router = build_router(app.state.clone());

    let mut tasks = Vec::new();
    for profile in [first, second] {
        let router = router.clone();
        tasks.push(tokio::spawn(async move {
            send(
                &router,
                post(
                    &format!("/api/v1/worker-profiles/{profile}/launch"),
                    json!({}),
                ),
            )
            .await
        }));
    }
    let mut created = 0;
    let mut limited = 0;
    for task in tasks {
        let (status, body) = task.await.unwrap();
        if status == StatusCode::CREATED {
            created += 1;
        } else {
            assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
            assert_eq!(body["error"]["code"], "license_limit");
            limited += 1;
        }
    }
    // Other tests share this database and may add launches concurrently, so the second
    // launch is always refused but the first may be too.
    assert!(
        created <= 1,
        "at most one launch may pass the lock: {created}"
    );
    assert!(limited >= 1, "the other launch must be refused: {limited}");
}

#[tokio::test]
async fn concurrent_idempotent_execution_at_the_limit_returns_the_first_execution() {
    let Some(mut app) = test_app(true).await else {
        return;
    };
    let path = format!("/api/v1/agents/{}/executions", app.agent_id);
    let key = format!("limit-race-{}", Uuid::now_v7());
    let request = |key: &str| {
        Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .header("idempotency-key", key)
            .body(Body::from(
                json!({ "task": "idempotent at the limit" }).to_string(),
            ))
            .unwrap()
    };
    // A duplicate runs at a zero limit, so only the lookup under the lock can save it
    // from a 402 (#396). It takes the per-agent lock before the licence lock, so insert
    // the first row directly while the duplicate waits: sending the first request through
    // a second router would deadlock on that per-agent lock (#433).
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "executionsPerDay": 0 })));
    let limited = build_router(app.state.clone());

    let held = app
        .state
        .license_limit_lock("executions_per_day")
        .await
        .unwrap()
        .expect("a configured limit takes the lock");
    let duplicate = {
        let router = limited.clone();
        let request = request(&key);
        tokio::spawn(async move { send(&router, request).await })
    };
    // Let the duplicate miss both lookups and queue on the licence lock. It holds its
    // agent's lock from before the second lookup until it ends, and PostgreSQL shows
    // that lock, so wait for it instead of guessing how long a busy machine takes to
    // get there (#665). What is left after that is three short queries.
    let pool = raw_pool().await;
    let agent_lock = format!("agent-executions:{}", app.agent_id);
    let mut waited = 0;
    while !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND granted
           AND classid::bigint = (hashtext($1)::bigint & 4294967295))",
    )
    .bind(&agent_lock)
    .fetch_one(&pool)
    .await
    .unwrap()
    {
        waited += 1;
        assert!(waited < 1000, "the duplicate never took its agent's lock");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent)
        .await
        .unwrap();
    let first = app
        .store
        .create_execution(orbit_store::executions::NewExecution {
            org_id: app.org_id,
            agent_id: app.agent_id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "idempotent at the limit" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: None,
            idempotency_key: Some(&key),
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap();
    drop(held);

    let (status, body) = duplicate.await.unwrap();
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["id"], first.id.to_string());
}

#[tokio::test]
async fn activating_an_agent_archived_concurrently_respects_agent_limit() {
    let _serial = AGENT_COUNT_LOCK.lock().await;
    let Some(mut app) = test_app(true).await else {
        return;
    };
    // At a zero limit, restoring any archived agent is refused.
    app.state.license = LicenseHandle::from_status(licensed(&[], json!({ "agents": 0 })));
    let router = build_router(app.state.clone());
    let agent_id = app.agent_id;

    let held = app
        .state
        .license_limit_lock("agents")
        .await
        .unwrap()
        .expect("a configured limit takes the lock");
    // The request reads the agent while it is still active...
    let activate = {
        let router = router.clone();
        tokio::spawn(async move {
            send(
                &router,
                post(&format!("/api/v1/agents/{agent_id}/activate"), json!({})),
            )
            .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    // ...and it is archived before the request gets the lock.
    app.store
        .set_agent_status(app.org_id, agent_id, orbit_domain::AgentStatus::Archived)
        .await
        .unwrap();
    drop(held);

    let (status, body) = activate.await.unwrap();
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_limit");
    assert_eq!(
        app.store
            .get_agent(app.org_id, agent_id)
            .await
            .unwrap()
            .status,
        "archived"
    );
}

#[tokio::test]
async fn reserved_license_flags_are_not_advertised() {
    let flags = [
        "custom_roles",
        "teams",
        "resource_permissions",
        "shared_connections",
        "quotas",
        "marketplace",
    ];
    let Some(app) = test_app_with_license(true, Some(licensed(&flags, json!({})))).await else {
        return;
    };

    let (status, body) = send(&app.router, get("/api/v1/license")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["license"]["features"].as_array().unwrap().len(), 6);
    assert_eq!(
        body["license"]["availableFeatures"],
        json!(["custom_roles", "teams", "resource_permissions"])
    );
    assert!(body["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|warning| warning
            .as_str()
            .unwrap_or_default()
            .contains("not available")));

    // Airgapped startup: no activation call or vendor network client is involved; /meta
    // exposes the same checked status to the web app.
    let (status, meta) = send(&app.router, get("/api/v1/meta")).await;
    assert_eq!(status, StatusCode::OK, "{meta}");
    assert_eq!(
        meta["license"]["availableFeatures"],
        json!(["custom_roles", "teams", "resource_permissions"])
    );
    // #449: /meta is public; customer, licence id, limits and dates are not in it.
    let keys: Vec<&String> = meta["license"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["availableFeatures", "tier", "valid"], "{meta}");
}

#[tokio::test]
async fn premium_feature_returns_402_without_the_flag() {
    let Some(app) = test_app_with_license(true, Some(licensed(&["teams"], json!({})))).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/roles",
            json!({ "name": format!("lic-role-{}", Uuid::now_v7()), "permissions": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_required");
}

#[tokio::test]
async fn grace_allows_premium_writes_and_expiry_rejects_them() {
    let mut grace = licensed(&["custom_roles"], json!({}));
    grace.grace = true;
    grace.expires_at = Some(Utc::now() - Duration::days(1));
    grace.days_remaining = Some(-1);
    grace.grace_ends_at = Some(Utc::now() + Duration::days(5));
    let Some(grace_app) = test_app_with_license(true, Some(grace)).await else {
        return;
    };
    let (status, body) = send(&grace_app.router, get("/api/v1/license")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["license"]["grace"], true);
    assert!(body["license"]["graceEndsAt"].is_string());
    assert!(body["license"]["daysRemaining"].as_i64().unwrap() <= 0);
    let (status, body) = send(
        &grace_app.router,
        post(
            "/api/v1/roles",
            json!({ "name": format!("grace-role-{}", Uuid::now_v7()), "permissions": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let Some(expired_app) = test_app_with_license(true, Some(expired_license())).await else {
        return;
    };
    let (status, body) = send(&expired_app.router, get("/api/v1/license")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["license"]["valid"], false);
    assert_eq!(body["license"]["tier"], "community");
    assert_eq!(body["license"]["grace"], false);
    let (status, body) = send(
        &expired_app.router,
        post(
            "/api/v1/roles",
            json!({ "name": format!("expired-role-{}", Uuid::now_v7()), "permissions": ["agents:read"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "license_required");
}

#[tokio::test]
async fn license_phase_transitions_are_audited() {
    let Some(app) = test_app(true).await else {
        return;
    };
    for (from, to) in [("active", "grace"), ("grace", "expired")] {
        orbit_api::background::audit_license_transition(&app.state, from, to).await;
    }
    let (entries, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("license.phase_changed"))
        .await
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].metadata["from"], "grace");
    assert_eq!(entries[0].metadata["to"], "expired");
    assert_eq!(entries[1].metadata["from"], "active");
    assert_eq!(entries[1].metadata["to"], "grace");
}
