//! Agent teams: validation, runs and their steps, schedules, A2A team tasks and
//! workflows (branches, joins, loops).
use super::*;

/// #438: team validation names only the fields that are wrong, with the step's index.
/// A team run's harness is checked as its steps will choose it: a `harnessOverride` in
/// the run payload (the key step creation reads) wins over the team's harness. A bogus
/// one is refused at the start, and a usable one is not refused because the team's own
/// harness is disabled.
#[tokio::test]
async fn team_runs_check_the_harness_their_steps_will_use() {
    let Some(app) = test_app(true).await else {
        return;
    };
    sqlx::query(
        "INSERT INTO harnesses (id, org_id, kind, name, description, enabled, \
         implementation_status, capabilities, config) \
         VALUES ($1, $2, 'opencode', 'OpenCode', '', false, 'available', '{}', '{}')",
    )
    .bind(Uuid::now_v7())
    .bind(app.org_id)
    .execute(app.store.pool())
    .await
    .unwrap();
    let plain = make_team(&app, vec![app.agent_id], json!({})).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{plain}/runs"),
            json!({ "task": "go", "payload": { "harnessOverride": "nonsense" } }),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM team_runs WHERE team_id = $1")
        .bind(plain)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert_eq!(stored, 0, "the refused run is not stored");
    let team = make_team(&app, vec![app.agent_id], json!({ "harness": "opencode" })).await;
    let path = format!("/api/v1/agent-teams/{team}/runs");
    let (status, body) = send(&app.router, post(&path, json!({ "task": "go" }))).await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    let (status, body) = send(
        &app.router,
        post(
            &path,
            json!({ "task": "go", "payload": { "harnessOverride": "mock" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn team_validation_points_at_the_right_field() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "No steps", "mode": "pipeline" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let paths: Vec<&str> = body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|detail| detail["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["steps"]);

    let unknown = Uuid::now_v7();
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Bad agent", "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }, { "agentId": unknown }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "steps[1].agentId");
}

/// A team's harness, and a run's, is checked when it is given: an unknown harness is a
/// validation error on save and on start, not a run that is stored and then fails.
#[tokio::test]
async fn team_and_run_harness_names_are_validated_when_given() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Odd harness", "mode": "pipeline", "harness": "no-such-harness",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    assert_eq!(body["error"]["details"][0]["path"], "harness", "{body}");

    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    for field in ["harness", "harnessOverride"] {
        let (status, body) = send(
            &app.router,
            post(
                &format!("/api/v1/agent-teams/{team_id}/runs"),
                json!({ "task": "go", field: "no-such-harness" }),
            ),
        )
        .await;
        assert_envelope(
            status,
            &body,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
        );
        assert_eq!(body["error"]["details"][0]["path"], "harness", "{body}");
    }
    let (runs, _, _) = app
        .store
        .list_team_runs(app.org_id, None, Some(team_id), None, None, 10, None)
        .await
        .unwrap();
    assert!(runs.is_empty(), "{runs:?}");
}

/// A wrongly typed value in a team PATCH may be a credential put in the wrong field:
/// the error names its kind, not the value.
#[tokio::test]
async fn team_patch_errors_do_not_echo_values() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team_id}"),
            json!({ "autoLaunch": "sk-misplaced-value" }),
        ),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    );
    assert!(!body.to_string().contains("sk-misplaced-value"), "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "autoLaunch", "{body}");
}

#[tokio::test]
async fn a2a_publishes_and_runs_team_tasks() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/a2a"),
            json!({ "enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, sent) = send(
        &app.router,
        post(
            &format!("/a2a/teams/{team_id}/invoke"),
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "message/send",
                "params": { "message": {
                    "kind": "message", "messageId": Uuid::now_v7().to_string(), "role": "user",
                    "parts": [{ "kind": "text", "text": "do the work" }]
                }}
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert!(sent["result"]["id"].as_str().unwrap().starts_with("team:"));
}

#[tokio::test]
async fn team_schedule_trigger_is_created_and_listed_by_team() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(
        &app,
        vec![app.agent_id],
        json!({
            "repository": "acme/app", "branch": "develop",
            "repositories": [{ "repository": "acme/docs" }],
        }),
    )
    .await;

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/triggers",
            "test-token",
            json!({
                "teamId": team_id,
                "kind": "schedule",
                "config": { "cron": "0 9 * * 1-5", "task": "Daily review" }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["agentId"].is_null(), "{body}");
    assert_eq!(body["agentTeamId"], team_id.to_string());
    assert_eq!(body["config"]["task"], "Daily review");
    let trigger_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();

    let (status, listed) = send(
        &app.router,
        auth_get(&format!("/api/v1/triggers?teamId={team_id}"), "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["items"][0]["agentTeamId"], team_id.to_string());

    // The scheduler starts a normal team run from a due team trigger.
    sqlx::query("UPDATE triggers SET next_run_at = now() - interval '1 minute' WHERE id = $1")
        .bind(trigger_id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let trigger = app.store.get_trigger(app.org_id, trigger_id).await.unwrap();
    orbit_api::background::fire_trigger(&app.state, trigger)
        .await
        .unwrap();
    let (runs, _, _) = app
        .store
        .list_team_runs(app.org_id, None, Some(team_id), None, None, 10, None)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(
        runs[0].input["payload"]["triggerId"],
        trigger_id.to_string()
    );
    // It works on the team's repositories, as a run started by hand does.
    let step = app
        .store
        .current_team_step(runs[0].id)
        .await
        .unwrap()
        .unwrap();
    let execution = app
        .store
        .get_execution(app.org_id, step.execution_id.unwrap())
        .await
        .unwrap();
    let payload = &execution.input["payload"];
    assert_eq!(payload["repository"], "acme/app", "{payload}");
    assert_eq!(payload["branch"], "develop");
    // The list of one team shows the last run, as the whole list does.
    sqlx::query(
        "INSERT INTO schedule_occurrences \
             (org_id, trigger_id, scheduled_at, team_id, outcome, run_id, finished_at) \
         VALUES ($1, $2, now(), $3, 'started', $4, now())",
    )
    .bind(app.org_id)
    .bind(trigger_id)
    .bind(team_id)
    .bind(runs[0].id)
    .execute(app.store.pool())
    .await
    .unwrap();
    for path in [
        format!("/api/v1/triggers?teamId={team_id}"),
        "/api/v1/triggers".into(),
    ] {
        let (_, listed) = send(&app.router, auth_get(&path, "test-token")).await;
        let row = listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == trigger_id.to_string())
            .unwrap();
        assert_eq!(row["lastRunId"], runs[0].id.to_string(), "{path}: {row}");
        assert_eq!(row["lastRunStatus"], "running", "{path}");
    }
    assert_eq!(payload["repositories"][0]["repository"], "acme/docs");

    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/triggers",
            "test-token",
            json!({ "teamId": team_id, "kind": "webhook" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn team_definition_saves_and_syncs_schedule_triggers() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/agent-teams",
            "test-token",
            json!({
                "name": "Scheduled team",
                "mode": "pipeline",
                "instructions": "do the work",
                "steps": [{ "agentId": app.agent_id }],
                "triggers": [{ "type": "schedule", "cron": "0 9 * * 1-5", "task": "Daily review" }]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let team_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let (status, listed) = send(
        &app.router,
        auth_get(&format!("/api/v1/triggers?teamId={team_id}"), "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["items"][0]["config"]["task"], "Daily review");

    // Saving without the trigger removes the managed schedule.
    let (status, body) = send(
        &app.router,
        auth_json(
            "PATCH",
            &format!("/api/v1/agent-teams/{team_id}"),
            "test-token",
            json!({ "triggers": [] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, listed) = send(
        &app.router,
        auth_get(&format!("/api/v1/triggers?teamId={team_id}"), "test-token"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(listed["items"].as_array().unwrap().is_empty(), "{listed}");
}

/// #429: a native team stores its subagents as references; their system prompts never
/// appear in the run, step or execution read by team viewers.
#[tokio::test]
async fn native_team_runs_do_not_store_subagent_prompts() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let mut primary = definition();
    primary["metadata"]["name"] = json!("Native primary");
    primary["spec"]["harness"]["type"] = json!("opencode");
    let mut secret = definition();
    secret["metadata"]["name"] = json!("Private specialist");
    secret["spec"]["instructions"] =
        json!({ "system": "SECRET-SUBAGENT-PROMPT", "constraints": ["SECRET-CONSTRAINT"] });
    let mut ids = Vec::new();
    for body in [primary, secret] {
        let definition: orbit_domain::AgentDefinition = serde_json::from_value(body).unwrap();
        let (agent, _) = app
            .store
            .create_agent(app.org_id, None, &definition)
            .await
            .unwrap();
        app.store
            .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
            .await
            .unwrap();
        ids.push(agent.id);
    }
    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Native", "mode": "native",
                    "steps": [{ "agentId": ids[0] }, { "agentId": ids[1] }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team_id = team["id"].as_str().unwrap();
    let (status, detail) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "native run" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{detail}");
    let run_id = detail["run"]["id"].as_str().unwrap();
    let execution_id = detail["steps"][0]["executionId"].as_str().unwrap();
    let (_, run) = send(&app.router, get(&format!("/api/v1/team-runs/{run_id}"))).await;
    let (_, execution) = send(
        &app.router,
        get(&format!("/api/v1/executions/{execution_id}")),
    )
    .await;
    assert_eq!(
        execution["input"]["team"]["subagents"][0]["agentId"],
        ids[1].to_string()
    );
    for body in [&detail, &run, &execution] {
        let text = body.to_string();
        assert!(!text.contains("SECRET-SUBAGENT-PROMPT"), "{text}");
        assert!(!text.contains("SECRET-CONSTRAINT"), "{text}");
    }
}

/// #305: a step's model override reaches the worker context, so the step runs the model
/// (and provider credential) the team configured, not only the agent's own.
#[tokio::test]
async fn team_step_model_override_reaches_the_worker() {
    let Some(f) = provider_fixture().await else {
        return;
    };
    let issued = orbit_security::issue_worker_token();
    let token = f
        .app
        .store
        .create_worker_token(
            f.app.org_id,
            None,
            "override-test",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    // The step agent has no provider of its own; the team step names one.
    let team = make_team(&f.app, vec![f.app.agent_id], json!({})).await;
    let mut definition = f
        .app
        .store
        .get_agent_team(f.app.org_id, team)
        .await
        .unwrap()
        .definition;
    definition["steps"][0]["model"] =
        json!({ "management": "harness", "provider": f.provider_name });
    sqlx::query("UPDATE agent_teams SET definition = $2 WHERE id = $1")
        .bind(team)
        .bind(&definition)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let run_id = start_run(&f.app, team).await;
    let execution: Uuid = sqlx::query_scalar("SELECT id FROM executions WHERE team_run_id = $1")
        .bind(run_id)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap();
    f.app
        .store
        .claim_execution(execution, "override-worker")
        .await
        .unwrap();
    f.app
        .store
        .bind_execution_worker_token(execution, token.id)
        .await
        .unwrap();
    let (status, body) = send(
        &f.app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{execution}/context"),
            &issued.token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["model"]["credential"]["value"], "sk-victim-secret",
        "the step override's provider is used: {}",
        body["model"]
    );
}

#[tokio::test]
async fn team_run_task_is_not_mixed_with_configured_goal() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let task = "AURORA-259-TEAM-API-UNIQUE-RUN-INSTRUCTION";
    let goal = "AURORA-259-TEAM-API-CONFIGURED-GOAL";
    let team_id = make_team(&app, vec![app.agent_id], json!({ "instructions": goal })).await;
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": task }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run_id: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    let execution = app
        .store
        .get_execution(app.org_id, step.execution_id.unwrap())
        .await
        .unwrap();
    let input = execution.input;
    assert_eq!(input["task"], task);
    assert_eq!(input["task"].as_str().unwrap().matches(task).count(), 1);
    assert!(!input["task"].as_str().unwrap().contains(goal));
    // The configured goal is carried as system context, not as another task.
    assert_eq!(input["team"]["goal"], goal);
}

#[tokio::test]
async fn terminal_team_run_can_be_rerun_with_its_original_input() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let original_id = start_run(&app, team_id).await;
    app.store
        .finish_team_run(original_id, "failed", None, Some("boom"))
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{original_id}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rerun_id: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    assert_ne!(rerun_id, original_id);
    assert_eq!(body["run"]["input"]["rerunOf"], original_id.to_string());
    assert_eq!(body["run"]["input"]["task"], "go");
    assert_eq!(body["run"]["teamId"], team_id.to_string());

    // The new run is active, so it cannot itself be rerun yet.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{rerun_id}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

/// Someone who cannot use a team learns nothing about its runs from rerun or delivery
/// verification: both answer not found before saying whether the run is active.
#[tokio::test]
async fn a_private_teams_runs_are_not_found_for_rerun_and_verification() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let run_id = start_run(&app, team_id).await;
    make_private(&app.store, app.org_id, "agent_teams", team_id, owner.id).await;
    let member = operator(&app, "team-outsider@test.local").await;
    let token = token_for(&app.store, app.org_id, member.id, "outsider").await;
    for path in [
        format!("/api/v1/team-runs/{run_id}/rerun"),
        format!("/api/v1/team-runs/{run_id}/delivery/verify"),
    ] {
        let (status, body) = send(&app.router, auth_post(&path, &token, json!({}))).await;
        assert_envelope(status, &body, StatusCode::NOT_FOUND, "not_found");
        assert!(!body.to_string().contains("terminal"), "{path}: {body}");
    }
}

/// ADR 0023: nothing in this build runs a work contract. A caller cannot give a run
/// one, and a run that carries one (written by a later release, before a rollback) is
/// refused where its contract is read. It is never run again as work without a policy.
#[tokio::test]
async fn a_work_contract_is_not_taken_from_a_caller_and_not_run_again() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let contract = json!({"version": 1, "verified": true});

    // In the payload it is the caller's data and stays there.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({"task": "go", "payload": {"workContract": contract}}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    let stored = app.store.get_team_run(app.org_id, run).await.unwrap();
    assert!(
        stored.input.get("workContract").is_none(),
        "{}",
        stored.input
    );
    assert_eq!(
        orbit_contracts::binding::RunContract::of_run(run, &stored.input),
        Ok(orbit_contracts::binding::RunContract::Legacy)
    );
    // Beside the task it is not a field of the request, and is not stored.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({"task": "go", "workContract": contract}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["run"]["input"].get("workContract").is_none(), "{body}");

    // A stored run that carries one.
    app.store
        .finish_team_run(run, "failed", None, Some("boom"))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE team_runs SET input = jsonb_set(input, '{workContract}', $2) WHERE id = $1",
    )
    .bind(run)
    .bind(&contract)
    .execute(&raw_pool().await)
    .await
    .unwrap();
    let carried = app.store.get_team_run(app.org_id, run).await.unwrap();
    assert!(orbit_contracts::binding::RunContract::declared(
        &carried.input
    ));
    assert!(orbit_contracts::binding::RunContract::of_run(run, &carried.input).is_err());
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/rerun"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"]["message"],
        "this build does not run work contracts"
    );

    // A run in progress that carries one starts no further step.
    let second = make_team(&app, vec![app.agent_id, app.agent_id], json!({})).await;
    let midway = start_run(&app, second).await;
    sqlx::query(
        "UPDATE team_runs SET input = jsonb_set(input, '{workContract}', $2) WHERE id = $1",
    )
    .bind(midway)
    .bind(&contract)
    .execute(&raw_pool().await)
    .await
    .unwrap();
    succeed_current_step(&app, midway).await;
    let stored = app.store.get_team_run(app.org_id, midway).await.unwrap();
    let _ = orbit_api::team_runs::advance(&app.state, stored).await;
    let after = app.store.get_team_run(app.org_id, midway).await.unwrap();
    assert_eq!(after.status, "failed");
    assert!(
        after
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("this build does not run work contracts"),
        "{:?}",
        after.error
    );
    assert_eq!(app.store.list_team_steps(midway).await.unwrap().len(), 1);

    // When its outcome is applied it completes nothing, and says why.
    orbit_api::team_runs::replay_outcome(&app.state, &carried)
        .await
        .unwrap();
    let (_, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run}"))).await;
    let delivery = &body["run"]["delivery"];
    assert_eq!(delivery["result"], "incomplete", "{body}");
    assert_eq!(
        delivery["reason"],
        "This run carries a work contract, which this release does not run, so nothing can be verified."
    );
    assert_eq!(delivery["requirements"], json!([]), "{body}");
}

async fn advance_concurrently(
    state: &AppState,
    run: &orbit_store::TeamRun,
    n: usize,
) -> Vec<anyhow::Result<()>> {
    let mut tasks = Vec::new();
    for _ in 0..n {
        let state = state.clone();
        let run = run.clone();
        tasks.push(tokio::spawn(async move {
            orbit_api::team_runs::advance(&state, run).await
        }));
    }
    let mut out = Vec::new();
    for task in tasks {
        out.push(task.await.unwrap());
    }
    out
}

#[tokio::test]
async fn concurrent_advance_creates_one_execution_per_step() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id, app.agent_id], json!({})).await;
    let run_id = start_run(&app, team).await;
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    let results = advance_concurrently(&app.state, &run, 4).await;
    assert!(results.iter().all(|result| result.is_ok()), "{results:?}");
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(steps.len(), 2);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM executions WHERE team_run_id = $1 AND team_step_index = 1",
    )
    .bind(run_id)
    .fetch_one(&raw_pool().await)
    .await
    .unwrap();
    assert_eq!(count, 1, "exactly one execution for step 1");

    // Finishing the last step succeeds the run exactly once, even when raced.
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    advance_concurrently(&app.state, &run, 4).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "succeeded");
}

#[tokio::test]
async fn advance_resumes_after_step_finished_without_next_step() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id, app.agent_id], json!({})).await;
    let run_id = start_run(&app, team).await;
    // Simulate a tick that died right after finishing step 0.
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    app.store
        .finish_team_step(step.id, "succeeded", Some(&json!({ "x": 1 })), None)
        .await
        .unwrap()
        .unwrap();
    // A second finish is a no-op instead of overwriting.
    assert!(app
        .store
        .finish_team_step(step.id, "failed", None, Some("late"))
        .await
        .unwrap()
        .is_none());
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 2);
}

/// #393: a cancel that lands while the next step is being started, after the run was
/// seen running and before its execution exists, slips past both of the cancel's
/// sweeps. The step creator then finds the run ended and stops the step itself.
#[tokio::test]
async fn a_cancel_while_a_step_starts_stops_that_step() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let second = create_demo_agent(&app.store, app.org_id, owner.id).await;
    let team = make_team(&app, vec![app.agent_id, second], json!({})).await;
    let run_id = start_run(&app, team).await;
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();

    // Hold the second step's agent row. The step's execution refers to it, so its
    // insert waits for this transaction: after the advance lease was taken on a running
    // run, before anything of the step exists.
    let pool = raw_pool().await;
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM agents WHERE id = $1 FOR UPDATE")
        .bind(second)
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *hold)
        .await
        .unwrap();
    let state = app.state.clone();
    let advancing = tokio::spawn(async move { orbit_api::team_runs::advance(&state, run).await });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
        )
        .bind(holder)
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting {
            break;
        }
        assert!(
            !advancing.is_finished() && std::time::Instant::now() < deadline,
            "the advance never reached the second step's execution"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // The operator cancels now. Both sweeps run before the step's execution exists.
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run_id}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    hold.rollback().await.unwrap();
    advancing.await.unwrap().unwrap();

    let (status, started): (String, bool) = sqlx::query_as(
        "SELECT status, cancel_requested FROM executions \
         WHERE team_run_id = $1 AND team_step_index = 1",
    )
    .bind(run_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), started),
        ("cancelled", true),
        "the step's execution must not wait for a worker"
    );
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[1].status, "cancelled");
    assert_eq!(
        app.store
            .get_team_run(app.org_id, run_id)
            .await
            .unwrap()
            .status,
        "cancelled"
    );
}

/// #305: a step held back by its agent's hourly quota waits for the quota instead of
/// failing the run, and fails only when the longer limit window has passed.
#[tokio::test]
async fn a_temporary_limit_at_a_later_step_does_not_fail_the_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let limited = bound_agent(&app, owner, None, Some(1)).await;
    // Use up the second agent's hourly quota.
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{limited}/executions"),
            json!({ "task": "earlier" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");

    let team = make_team(&app, vec![app.agent_id, limited], json!({})).await;
    let run_id = start_run(&app, team).await;
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run.clone())
        .await
        .unwrap();
    assert_eq!(
        app.store
            .get_team_run(app.org_id, run_id)
            .await
            .unwrap()
            .status,
        "running",
        "a quota clears by itself"
    );
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 1);

    // Past the limit window the run fails visibly.
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    sqlx::query("UPDATE team_steps SET finished_at = now() - interval '2 hours' WHERE id = $1")
        .bind(step.id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    assert_eq!(
        app.store
            .get_team_run(app.org_id, run_id)
            .await
            .unwrap()
            .status,
        "failed"
    );
}

/// #305: while the current step's execution is still working, a tick does not write the
/// advance lease.
#[tokio::test]
async fn advancing_a_busy_run_takes_no_lease() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let run_id = start_run(&app, team).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    let claimed: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT advance_claimed_at FROM team_runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&raw_pool().await)
            .await
            .unwrap();
    assert!(claimed.is_none(), "a queued step needs no lease");
}

#[tokio::test]
async fn failed_next_step_start_is_retried_then_fails_the_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // The second step cannot be started (a non-client, i.e. retryable, error). Team-run
    // creation now rejects unknown step agents up front, and a deleted agent is a 404 that
    // fails the run immediately (see #191 notes), so corrupt the second agent's stored
    // spec: start_step then fails with an internal error.
    let owner = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let broken = create_demo_agent(&app.store, app.org_id, owner).await;
    let team = make_team(&app, vec![app.agent_id, broken], json!({})).await;
    let run_id = start_run(&app, team).await;
    sqlx::query("UPDATE agent_versions SET spec = '{}'::jsonb WHERE agent_id = $1")
        .bind(broken)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();

    // Within the retry window: error, run stays running, step stays succeeded (retryable).
    assert!(orbit_api::team_runs::advance(&app.state, run.clone())
        .await
        .is_err());
    let run_now = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run_now.status, "running");
    let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
    assert_eq!(step.status, "succeeded");
    // The lease was released, so the next tick retries.
    assert!(orbit_api::team_runs::advance(&app.state, run.clone())
        .await
        .is_err());

    // Past the window: the run fails with a clear error instead of retrying forever.
    sqlx::query("UPDATE team_steps SET finished_at = now() - interval '1 hour' WHERE id = $1")
        .bind(step.id)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    let run_now = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run_now.status, "failed");
    // The run's error is shown to people: it says what failed, without the parser's
    // account of the stored document.
    assert_eq!(
        run_now.error.as_deref(),
        Some("could not start step 2: stored agent configuration is invalid")
    );
}

/// A step of a team with no owner, in a run nobody asked for by name, is checked as the
/// step agent's owner, as the worker's context is later: an owner who may not use the
/// team stops it at the start instead of after the step's execution exists.
#[tokio::test]
async fn an_ownerless_teams_step_is_checked_as_the_agents_owner() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let carol = operator(&app, &format!("ownerless-{}@example.test", Uuid::now_v7())).await;
    let second = create_demo_agent(&app.store, app.org_id, carol.id).await;
    let team = make_team(&app, vec![app.agent_id, second], json!({})).await;
    let run_id = start_run(&app, team).await;
    let pool = raw_pool().await;
    sqlx::query(
        "UPDATE agent_teams SET owner_user_id = NULL, owner_team_id = NULL, \
         visibility = 'private' WHERE id = $1",
    )
    .bind(team)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE team_runs SET requested_by = NULL WHERE id = $1")
        .bind(run_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET owner_user_id = $2, visibility = 'org' WHERE id = $1")
        .bind(second)
        .bind(carol.id)
        .execute(&pool)
        .await
        .unwrap();
    succeed_current_step(&app, run_id).await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    let advanced = orbit_api::team_runs::advance(&app.state, run).await;

    let run_now = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert!(
        steps
            .iter()
            .all(|step| step.agent_id != second || step.execution_id.is_none()),
        "the second step's execution is not created: {advanced:?} {} {:?}",
        run_now.status,
        run_now.error
    );
    assert_eq!(run_now.status, "failed", "{:?}", run_now.error);
    assert!(
        run_now
            .error
            .as_deref()
            .unwrap_or("")
            .contains("agent team"),
        "{:?}",
        run_now.error
    );
}

/// A stored agent spec that no longer reads fails a team run's start with a generic
/// message; the parser's detail goes to the log, not into the response.
#[tokio::test]
async fn a_stored_spec_that_does_not_read_is_a_generic_server_error() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let broken = create_demo_agent(&app.store, app.org_id, owner).await;
    let team = make_team(&app, vec![broken], json!({})).await;
    sqlx::query("UPDATE agent_versions SET spec = '{}'::jsonb WHERE agent_id = $1")
        .bind(broken)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/runs"),
            json!({ "task": "go" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(
        body["error"]["message"], "stored agent configuration is invalid",
        "{body}"
    );
}

/// #432: PATCH keeps what it does not name, `null` clears, and a stale
/// `expectedUpdatedAt` is refused instead of overwriting another change.
#[tokio::test]
async fn team_patch_merges_and_refuses_stale_writes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({
                "name": "Merge", "mode": "pipeline", "instructions": "goal",
                "steps": [{ "agentId": app.agent_id }],
                "timeoutSeconds": 120, "repository": "acme/api",
                "autonomy": { "mode": "fixed", "level": 1 }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let id = team["id"].as_str().unwrap();
    let path = format!("/api/v1/agent-teams/{id}");

    let (status, renamed) = send(
        &app.router,
        auth_patch(&path, "orbit-dev-token", json!({ "name": "Renamed" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["name"], "Renamed");
    let definition = &renamed["definition"];
    assert_eq!(definition["timeoutSeconds"], 120);
    assert_eq!(definition["repository"], "acme/api");
    assert_eq!(definition["autonomy"]["level"], 1);
    assert_eq!(definition["instructions"], "goal");

    let (status, cleared) = send(
        &app.router,
        auth_patch(&path, "orbit-dev-token", json!({ "repository": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared["definition"]["repository"].is_null());
    assert_eq!(cleared["definition"]["timeoutSeconds"], 120);

    // Every wrong field at once, not one for each attempt.
    let (status, refused) = send(
        &app.router,
        auth_patch(
            &path,
            "orbit-dev-token",
            json!({ "timeoutSeconds": 0, "repository": "acme" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    let fields: Vec<_> = refused["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["path"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["timeoutSeconds", "repository"]);

    // A write based on an older read is refused; one based on the current read passes.
    let (status, body) = send(
        &app.router,
        auth_patch(
            &path,
            "orbit-dev-token",
            json!({ "name": "Stale", "expectedUpdatedAt": renamed["updatedAt"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = send(
        &app.router,
        auth_patch(
            &path,
            "orbit-dev-token",
            json!({ "name": "Fresh", "expectedUpdatedAt": cleared["updatedAt"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "Fresh");

    // Team changes and runs are audited.
    start_run(&app, id.parse().unwrap()).await;
    let (status, _) = send(&app.router, auth_delete(&path, "orbit-dev-token")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let team_id: Uuid = id.parse().unwrap();
    for action in ["team.created", "team.updated", "team.deleted"] {
        let (rows, _) = app
            .store
            .list_audit_logs(app.org_id, 10, None, Some(action))
            .await
            .unwrap();
        assert!(
            rows.iter().any(|row| row.target_id == Some(team_id)),
            "{action} not audited"
        );
    }
    let (rows, _) = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("team_run.started"))
        .await
        .unwrap();
    assert!(rows
        .iter()
        .any(|row| row.metadata["teamId"] == json!(team_id)));
}

#[tokio::test]
async fn team_runs_can_be_cancelled_directly() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let (item, run) = start_queue_run(&app, team, "gh#299c").await;
    let (execution, _, _) = run_execution(run).await;
    app.store
        .claim_execution(execution, "worker-299")
        .await
        .unwrap();

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["run"]["status"], "cancelled");
    let (_, _, cancel_requested) = run_execution(run).await;
    assert!(cancel_requested);
    assert_eq!(
        app.store
            .get_team_queue_item(app.org_id, item)
            .await
            .unwrap()
            .status,
        "cancelled",
        "the queue item of a cancelled run is cancelled too"
    );

    let (status, _) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/cancel"), json!({})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a finished run cannot be cancelled again"
    );
}

#[tokio::test]
async fn deleting_a_team_stops_its_executions() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let (_, run) = start_queue_run(&app, team, "gh#299d").await;
    let (execution, _, _) = run_execution(run).await;
    app.store
        .claim_execution(execution, "worker-299")
        .await
        .unwrap();

    let request = Request::builder()
        .method("DELETE")
        .uri(format!("/api/v1/agent-teams/{team}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let cancel_requested: bool =
        sqlx::query_scalar("SELECT cancel_requested FROM executions WHERE id = $1")
            .bind(execution)
            .fetch_one(&raw_pool().await)
            .await
            .unwrap();
    assert!(
        cancel_requested,
        "a detached execution must still be stopped"
    );
}

/// #997: a refused delete changes nothing, so the team's work goes on.
#[tokio::test]
async fn a_team_that_a_responsibility_uses_keeps_its_runs() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "delete-team").await;
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let run = start_run(&app, team).await;
    let spec = crate::responsibilities::with(
        crate::responsibilities::report("Hourly", app.agent_id, &[], owner.id),
        "/actor",
        json!({ "kind": "team", "id": team }),
    );
    let (status, body) = crate::responsibilities::create(&app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = send(
        &app.router,
        auth_delete(&format!("/api/v1/agent-teams/{team}"), &token),
    )
    .await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    assert!(body.to_string().contains("Hourly"), "{body}");
    let run = app.store.get_team_run(app.org_id, run).await.unwrap();
    assert_eq!(run.status, "running");
    let (_, status, cancel_requested) = run_execution(run.id).await;
    assert_eq!((status.as_str(), cancel_requested), ("queued", false));
}

// ---------------------------------------------------------------------------
// #216 memory retention and #215 launch archive guard
// ---------------------------------------------------------------------------

#[tokio::test]
async fn team_step_executions_cannot_be_rerun_alone() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let pool = raw_pool().await;
    let agent = app.store.get_agent(app.org_id, app.agent_id).await.unwrap();
    let version = app
        .store
        .get_current_version(app.org_id, &agent)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (input, key) in [
        (
            json!({ "task": "t", "team": { "connectionIds": [Uuid::now_v7()], "envMappingIds": [] } }),
            "team-step",
        ),
        (json!({ "task": "t" }), "plain"),
    ] {
        let key = format!("{key}-{}", Uuid::now_v7());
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
                input,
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
        fail_execution(&pool, execution.id).await;
        ids.push(execution.id);
    }

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/executions/{}/rerun", ids[0]), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("re-run the team"));

    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/executions/{}/rerun", ids[1]), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
}

// ---------------------------------------------------------------- team workflows (#9)

pub(super) fn workflow_node(id: &str, agent: Uuid, outcomes: &[&str]) -> Value {
    json!({ "id": id, "name": format!("Step {id}"), "agentId": agent, "outcomes": outcomes })
}

pub(super) fn workflow_edge(from: &str, to: &str, when: &str, outcome: Option<&str>) -> Value {
    json!({
        "id": format!("{from}-{to}-{when}-{}", outcome.unwrap_or("")),
        "from": from,
        "to": to,
        "when": when,
        "outcome": outcome,
    })
}

pub(super) async fn make_workflow_team(app: &TestApp, workflow: Value) -> (StatusCode, Value) {
    send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({
                "name": format!("Workflow {}", Uuid::now_v7()),
                "mode": "workflow",
                "instructions": "ship it",
                "workflow": workflow,
            }),
        ),
    )
    .await
}

/// End the running step of workflow step `node` with `status` and answer `text`, then
/// advance the run once.
async fn finish_workflow_step(
    app: &TestApp,
    run_id: Uuid,
    node: &str,
    status: orbit_domain::ExecutionStatus,
    text: &str,
) {
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    let step = steps
        .iter()
        .find(|step| step.node_id.as_deref() == Some(node) && step.status == "running")
        .unwrap_or_else(|| panic!("no running step for '{node}'"));
    let execution_id = step.execution_id.unwrap();
    app.store
        .claim_execution(execution_id, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(execution_id, None)
        .await
        .unwrap();
    let failed = status != orbit_domain::ExecutionStatus::Succeeded;
    app.store
        .finish_execution(
            execution_id,
            status,
            Some(&json!({ "text": text })),
            failed.then(|| json!({ "message": text })).as_ref(),
            None,
            None,
        )
        .await
        .unwrap();
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
}

async fn workflow_trace(app: &TestApp, run_id: Uuid) -> Vec<String> {
    app.store
        .list_team_steps(run_id)
        .await
        .unwrap()
        .iter()
        .map(|step| {
            format!(
                "{}#{}",
                step.node_id.clone().unwrap_or_default(),
                step.attempt
            )
        })
        .collect()
}

#[tokio::test]
async fn a_workflow_branches_on_an_outcome_and_loops_until_it_changes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                workflow_node("build", agent, &[]),
                workflow_node("test", agent, &["pass", "fail"]),
                workflow_node("fix", agent, &[]),
                workflow_node("deploy", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "build", "always", None),
                workflow_edge("build", "test", "success", None),
                workflow_edge("test", "deploy", "outcome", Some("pass")),
                workflow_edge("test", "fix", "outcome", Some("fail")),
                workflow_edge("fix", "test", "success", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    // The agent is used by four steps and listed once.
    assert_eq!(team["definition"]["steps"].as_array().unwrap().len(), 1);
    assert_eq!(
        team["definition"]["workflow"]["nodes"][1]["outcomes"],
        json!(["pass", "fail"])
    );
    let team_id: Uuid = team["id"].as_str().unwrap().parse().unwrap();
    let run_id = start_run(&app, team_id).await;
    assert_eq!(workflow_trace(&app, run_id).await, ["build#1"]);

    use orbit_domain::ExecutionStatus::Succeeded;
    finish_workflow_step(&app, run_id, "build", Succeeded, "built").await;
    // The test step is told how to report its outcome, as system context.
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    let execution = app
        .store
        .get_execution_by_id(steps[1].execution_id.unwrap())
        .await
        .unwrap();
    let goal = execution.input["team"]["goal"].as_str().unwrap();
    assert!(goal.starts_with("ship it"), "{goal}");
    assert!(goal.contains("OUTCOME: <pass | fail>"), "{goal}");
    assert_eq!(execution.input["task"], "go");
    assert_eq!(execution.input["payload"]["previous"]["text"], "built");

    finish_workflow_step(&app, run_id, "test", Succeeded, "2 failures\nOUTCOME: fail").await;
    // The fix step gets the test report without the line that was meant for the platform;
    // the step itself keeps its full answer.
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(
        steps[1].output.as_ref().unwrap()["text"],
        "2 failures\nOUTCOME: fail"
    );
    let fix = app
        .store
        .get_execution_by_id(steps[2].execution_id.unwrap())
        .await
        .unwrap();
    assert_eq!(fix.input["payload"]["previous"]["text"], "2 failures");
    finish_workflow_step(&app, run_id, "fix", Succeeded, "patched").await;
    finish_workflow_step(
        &app,
        run_id,
        "test",
        Succeeded,
        "green\n\n**OUTCOME: pass**",
    )
    .await;
    assert_eq!(
        workflow_trace(&app, run_id).await,
        ["build#1", "test#1", "fix#1", "test#2", "deploy#1"]
    );
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(steps[1].outcome.as_deref(), Some("fail"));
    assert_eq!(steps[3].outcome.as_deref(), Some("pass"));
    finish_workflow_step(&app, run_id, "deploy", Succeeded, "live").await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "succeeded");
    assert_eq!(run.output.unwrap()["text"], "live");

    // The run page reads the graph from the run and the new fields from its steps.
    let (status, detail) = send(&app.router, get(&format!("/api/v1/team-runs/{run_id}"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["steps"][3]["nodeId"], "test");
    assert_eq!(detail["steps"][3]["attempt"], 2);
    assert_eq!(detail["steps"][3]["outcome"], "pass");
    assert_eq!(
        detail["run"]["input"]["definition"]["workflow"]["edges"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}

/// The running step of workflow step `node`, with its execution claimed and running
/// as a worker would have it.
pub(super) async fn running_workflow_step(
    app: &TestApp,
    run_id: Uuid,
    node: &str,
) -> orbit_store::TeamStep {
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    let step = steps
        .into_iter()
        .find(|step| step.node_id.as_deref() == Some(node) && step.status == "running")
        .unwrap_or_else(|| panic!("no running step for '{node}'"));
    let execution_id = step.execution_id.unwrap();
    app.store
        .claim_execution(execution_id, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(execution_id, None)
        .await
        .unwrap();
    step
}

/// End a step that `running_workflow_step` started and advance the run once.
pub(super) async fn end_workflow_step(
    app: &TestApp,
    run_id: Uuid,
    step: &orbit_store::TeamStep,
    status: orbit_domain::ExecutionStatus,
    text: &str,
) {
    let failed = status != orbit_domain::ExecutionStatus::Succeeded;
    app.store
        .finish_execution(
            step.execution_id.unwrap(),
            status,
            Some(&json!({ "text": text })),
            failed.then(|| json!({ "message": text })).as_ref(),
            None,
            None,
        )
        .await
        .unwrap();
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
}

async fn report_outcome(
    app: &TestApp,
    token: &str,
    execution: Uuid,
    body: Value,
) -> (StatusCode, Value) {
    send(
        &app.router,
        worker_request(
            "POST",
            &format!("/api/v1/worker/executions/{execution}/step-outcome"),
            token,
            Some(body),
        ),
    )
    .await
}

async fn step_of(app: &TestApp, run_id: Uuid, id: Uuid) -> orbit_store::TeamStep {
    app.store
        .list_team_steps(run_id)
        .await
        .unwrap()
        .into_iter()
        .find(|step| step.id == id)
        .unwrap()
}

async fn outcome_workflow(app: &TestApp) -> Uuid {
    let agent = app.agent_id;
    let (status, team) = make_workflow_team(
        app,
        json!({
            "nodes": [
                workflow_node("test", agent, &["pass", "fail"]),
                workflow_node("fix", agent, &[]),
                workflow_node("deploy", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "test", "always", None),
                workflow_edge("test", "deploy", "outcome", Some("pass")),
                workflow_edge("test", "fix", "outcome", Some("fail")),
                workflow_edge("fix", "test", "success", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    team["id"].as_str().unwrap().parse().unwrap()
}

fn review_shape() -> Value {
    json!({
        "type": "object",
        "properties": {
            "verdict": { "type": "string", "enum": ["accept", "revise"] },
            "findings": { "type": "array", "items": { "type": "string", "maxLength": 200 }, "maxItems": 5 },
            "change": {
                "type": "object",
                "properties": { "branch": { "type": "string" }, "commits": { "type": "integer", "minimum": 0 } },
                "required": ["branch"]
            }
        },
        "required": ["verdict", "findings"],
        "additionalProperties": false
    })
}

fn data_node(id: &str, agent: Uuid, outcomes: &[&str], schema: Value) -> Value {
    let mut node = workflow_node(id, agent, outcomes);
    node["outputSchema"] = schema;
    node
}

/// #610: a step hands a typed object to the next step. Its shape is declared on the
/// step and checked when the team is saved, the object is checked against the run and
/// stored with the label or not at all, the next step receives it as input, and a step
/// that finishes without it fails instead of handing on nothing.
#[tokio::test]
async fn a_workflow_step_hands_typed_data_to_the_next_step() {
    let Some(app) = test_app(true).await else {
        return;
    };
    use orbit_domain::ExecutionStatus::Succeeded;
    let token = worker_token(&app.store, app.org_id, "data-worker").await;
    let agent = app.agent_id;
    let graph = |review: Value| {
        json!({
            "nodes": [review, workflow_node("fix", agent, &[]), workflow_node("ship", agent, &[])],
            "edges": [
                workflow_edge("start", "review", "always", None),
                workflow_edge("review", "ship", "outcome", Some("accept")),
                workflow_edge("review", "fix", "outcome", Some("revise")),
                workflow_edge("fix", "review", "success", None),
            ],
        })
    };

    // Saving: a keyword outside the subset is refused at the step, never ignored, and
    // so is data on a step with no outcome to report it with.
    let mut unsupported = review_shape();
    unsupported["properties"]["verdict"]["pattern"] = json!("^(a+)+$");
    for (review, says) in [
        (
            data_node("review", agent, &["accept", "revise"], unsupported),
            "`pattern` is not supported",
        ),
        (
            data_node(
                "review",
                agent,
                &["accept", "revise"],
                json!({ "type": "object", "properties": { "a": { "$ref": "https://example.test/s.json" } } }),
            ),
            "`type` is required",
        ),
    ] {
        let (status, body) = make_workflow_team(&app, graph(review)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(body.to_string().contains(says), "{body}");
        assert!(body.to_string().contains("outputSchema"), "{body}");
    }
    let (status, body) = make_workflow_team(
        &app,
        json!({
            "nodes": [data_node("review", agent, &[], review_shape())],
            "edges": [workflow_edge("start", "review", "always", None)],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body.to_string().contains("needs at least one outcome"),
        "{body}"
    );

    let (status, team) = make_workflow_team(
        &app,
        graph(data_node(
            "review",
            agent,
            &["accept", "revise"],
            review_shape(),
        )),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    assert_eq!(
        team.pointer("/definition/workflow/nodes/0/outputSchema"),
        Some(&review_shape()),
        "{team}"
    );
    let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;

    // The step's execution carries the shape, for the broker's tool, and is told how
    // to report.
    let step = running_workflow_step(&app, run_id, "review").await;
    let execution = step.execution_id.unwrap();
    let input = app
        .store
        .get_execution_by_id(execution)
        .await
        .unwrap()
        .input;
    assert_eq!(input["team"]["step"]["outputSchema"], review_shape());
    assert_eq!(
        orbit_contracts::step_result::step_output_schema(&input),
        Some(review_shape())
    );
    assert!(
        input["team"]["goal"]
            .as_str()
            .unwrap()
            .contains("hands data to the steps after it"),
        "{input}"
    );
    assert!(input["payload"]["previousData"].is_null(), "{input}");

    // Wrong data is refused in a way the agent can correct, and stores nothing: the
    // one report the step has is still to be made.
    for (data, code, says) in [
        (None, "step_data_required", "pass `data` with the outcome"),
        (
            Some(json!({ "verdict": "revise" })),
            "invalid_step_data",
            "data.findings is required",
        ),
        (
            Some(json!({ "verdict": "reject", "findings": [] })),
            "invalid_step_data",
            "data.verdict is one of: accept, revise",
        ),
        (
            Some(json!({ "verdict": "revise", "findings": [], "token": "x" })),
            "invalid_step_data",
            "data.token is not declared",
        ),
        (
            Some(json!({ "verdict": "revise", "findings": ["f".repeat(9000)] })),
            "invalid_step_data",
            "data is at most 8192 bytes",
        ),
        (
            Some(json!(["revise"])),
            "invalid_step_data",
            "data is an object",
        ),
    ] {
        let mut body = json!({ "outcome": "revise", "callId": "c0" });
        if let Some(data) = data {
            body["data"] = data;
        }
        let (status, answer) = report_outcome(&app, &token, execution, body.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {answer}");
        assert_eq!(answer["error"]["code"], code, "{answer}");
        assert!(
            answer["error"]["message"].as_str().unwrap().contains(says),
            "{answer}"
        );
    }
    let kept = step_of(&app, run_id, step.id).await;
    assert_eq!((kept.reported_outcome, kept.reported_data), (None, None));

    // The first whole report is stored: label and object together.
    let data = json!({
        "verdict": "revise",
        "findings": ["add() wraps on overflow"],
        "change": { "branch": "fix/add", "commits": 0 }
    });
    let first = json!({ "outcome": "revise", "callId": "c1", "data": data });
    let (status, body) = report_outcome(&app, &token, execution, first.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "outcome": "revise", "recorded": true }));
    // The same call again is the same call. With other data it is another report.
    let (status, body) = report_outcome(&app, &token, execution, first).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["recorded"], false, "{body}");
    let (status, body) = report_outcome(
        &app,
        &token,
        execution,
        json!({ "outcome": "revise", "callId": "c1", "data": { "verdict": "accept", "findings": [] } }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "outcome_already_reported", "{body}");
    assert_eq!(
        step_of(&app, run_id, step.id).await.reported_data,
        Some(data.clone())
    );

    // The step ends: it is routed by its report, and the next step receives the
    // object as input, named for what it is.
    end_workflow_step(&app, run_id, &step, Succeeded, "Reviewed.").await;
    assert_eq!(workflow_trace(&app, run_id).await, ["review#1", "fix#1"]);
    let fix = running_workflow_step(&app, run_id, "fix").await;
    let input = app
        .store
        .get_execution_by_id(fix.execution_id.unwrap())
        .await
        .unwrap()
        .input;
    assert_eq!(input["payload"]["previousData"], data, "{input}");
    let goal = input["team"]["goal"].as_str().unwrap();
    assert!(
        goal.contains("`previousData`") && goal.contains("own statement"),
        "{goal}"
    );
    // The run shows what was handed on.
    let (status, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run_id}"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = body["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|shown| shown["nodeId"] == "review")
        .unwrap();
    assert_eq!(shown["reportedData"], data, "{shown}");
    assert_eq!(shown["reportedVia"], "tool", "{shown}");

    // A step that hands on no data refuses data: nothing a schema did not describe
    // is stored.
    let (status, body) = report_outcome(
        &app,
        &token,
        fix.execution_id.unwrap(),
        json!({ "outcome": "done", "callId": "c1", "data": data }),
    )
    .await;
    assert!(status.is_client_error(), "{body}");
    assert_eq!(step_of(&app, run_id, fix.id).await.reported_data, None);
    end_workflow_step(&app, run_id, &fix, Succeeded, "Fixed.").await;

    // The second review names its outcome only in its answer. The line cannot carry
    // the object, so the step fails instead of handing the next step nothing.
    let again = running_workflow_step(&app, run_id, "review").await;
    let input = app
        .store
        .get_execution_by_id(again.execution_id.unwrap())
        .await
        .unwrap()
        .input;
    assert!(
        input["payload"]["previousData"].is_null(),
        "fix handed on no data: {input}"
    );
    end_workflow_step(
        &app,
        run_id,
        &again,
        Succeeded,
        "Fine now.\nOUTCOME: accept",
    )
    .await;
    let failed = step_of(&app, run_id, again.id).await;
    assert_eq!(failed.status, "needs_attention");
    assert_eq!(failed.outcome, None);
    assert!(
        failed
            .error
            .as_deref()
            .unwrap()
            .contains("without the data it hands on"),
        "{:?}",
        failed.error
    );
    assert_eq!(
        workflow_trace(&app, run_id).await,
        ["review#1", "fix#1", "review#2"],
        "nothing ships on an outcome without its data"
    );
    // It waits for a person. A chosen outcome has no data, so the only way on is to
    // run the step again; ending the run closes the step.
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "running");
    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run_id}/steps/{}/outcome", again.id),
            json!({ "outcome": "accept" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.to_string().contains("retry the step instead"),
        "{body}"
    );
    assert_eq!(
        step_of(&app, run_id, again.id).await.status,
        "needs_attention"
    );
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run_id}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(step_of(&app, run_id, again.id).await.status, "cancelled");

    // Two steps hand over to one: it receives each one's object by step name, and
    // `null` for the step that handed on none.
    let small = json!({ "type": "object", "properties": { "pages": { "type": "integer" } }, "required": ["pages"] });
    let (status, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                data_node("web", agent, &["done"], small.clone()),
                workflow_node("api", agent, &[]),
                workflow_node("join", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "web", "always", None),
                workflow_edge("start", "api", "always", None),
                workflow_edge("web", "join", "outcome", Some("done")),
                workflow_edge("api", "join", "success", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
    let web = running_workflow_step(&app, run_id, "web").await;
    let (status, body) = report_outcome(
        &app,
        &token,
        web.execution_id.unwrap(),
        json!({ "outcome": "done", "callId": "w1", "data": { "pages": 3 } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    end_workflow_step(&app, run_id, &web, Succeeded, "Web done.").await;
    finish_workflow_step(&app, run_id, "api", Succeeded, "API done.").await;
    let join = running_workflow_step(&app, run_id, "join").await;
    let input = app
        .store
        .get_execution_by_id(join.execution_id.unwrap())
        .await
        .unwrap()
        .input;
    assert_eq!(
        input["payload"]["previousData"],
        json!({ "Step web": { "pages": 3 }, "Step api": null }),
        "{input}"
    );
}

/// #610: a step reports its outcome through the broker. The label is checked against
/// the run, the first report stands and wins over the answer's line, and a step that
/// reports nothing that way is read from its answer as before.
#[tokio::test]
async fn a_workflow_step_reports_its_outcome_through_the_broker() {
    let Some(app) = test_app(true).await else {
        return;
    };
    use orbit_domain::ExecutionStatus::Succeeded;
    let token = worker_token(&app.store, app.org_id, "outcome-worker").await;
    let team = outcome_workflow(&app).await;
    let run_id = start_run(&app, team).await;

    // The step's execution carries its labels, for the broker's tool.
    let queued = app.store.list_team_steps(run_id).await.unwrap().remove(0);
    let execution = queued.execution_id.unwrap();
    let input = app
        .store
        .get_execution_by_id(execution)
        .await
        .unwrap()
        .input;
    assert_eq!(input["team"]["step"]["outcomes"], json!(["pass", "fail"]));
    assert_eq!(
        orbit_contracts::step_result::step_outcomes(&input),
        ["pass", "fail"]
    );
    // No worker holds it yet: it does not exist for a worker.
    let (status, body) = report_outcome(
        &app,
        &token,
        execution,
        json!({"outcome": "fail", "callId": "c0"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let step = running_workflow_step(&app, run_id, "test").await;
    // Not a label of the step: refused in a way the agent can correct, nothing stored.
    for outcome in ["passed", "Pass", "", "deploy"] {
        let (status, body) = report_outcome(
            &app,
            &token,
            execution,
            json!({"outcome": outcome, "callId": "c0"}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"]["code"], "unknown_outcome", "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("pass, fail"),
            "{body}"
        );
    }
    // Malformed: a body that names its own labels, no label, no call id, a call id
    // that is too long.
    for body in [
        json!({"outcome": "fail", "callId": "c0", "declared": ["fail"]}),
        json!({"callId": "c0"}),
        json!({"outcome": "fail"}),
        json!({"outcome": "fail", "callId": ""}),
        json!({"outcome": "fail", "callId": "c".repeat(129)}),
        json!({"outcome": ["fail"], "callId": "c0"}),
    ] {
        let (status, answer) = report_outcome(&app, &token, execution, body.clone()).await;
        assert!(
            status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {status} {answer}"
        );
        assert!(answer["error"]["code"].is_string(), "{answer}");
    }
    assert_eq!(step_of(&app, run_id, step.id).await.reported_outcome, None);

    // The first report is stored. The same call again is answered alike; another call
    // is refused, also with the same call id and another label.
    let first = json!({"outcome": "fail", "callId": "c1"});
    let (status, body) = report_outcome(&app, &token, execution, first.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"outcome": "fail", "recorded": true}));
    let (status, body) = report_outcome(&app, &token, execution, first).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"outcome": "fail", "recorded": false}));
    for second in [
        json!({"outcome": "pass", "callId": "c2"}),
        json!({"outcome": "pass", "callId": "c1"}),
        json!({"outcome": "fail", "callId": "c2"}),
    ] {
        let (status, body) = report_outcome(&app, &token, execution, second).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "outcome_already_reported");
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("'fail'"));
    }
    let reported = step_of(&app, run_id, step.id).await;
    assert_eq!(reported.reported_outcome.as_deref(), Some("fail"));
    assert!(reported.reported_at.is_some());
    // Nothing routed yet: the step is still running.
    assert_eq!((reported.outcome, reported.reported_via), (None, None));

    // The report wins over what the answer says.
    end_workflow_step(&app, run_id, &step, Succeeded, "all green\n\nOUTCOME: pass").await;
    let settled = step_of(&app, run_id, step.id).await;
    assert_eq!(settled.status, "succeeded");
    assert_eq!(settled.outcome.as_deref(), Some("fail"));
    assert_eq!(settled.reported_via.as_deref(), Some("tool"));
    assert_eq!(workflow_trace(&app, run_id).await, ["test#1", "fix#1"]);
    // A report for a step that is over stores nothing.
    let (status, body) = report_outcome(
        &app,
        &token,
        execution,
        json!({"outcome": "pass", "callId": "c3"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // A step without outcomes has nothing to report.
    let fix = running_workflow_step(&app, run_id, "fix").await;
    let input = app
        .store
        .get_execution_by_id(fix.execution_id.unwrap())
        .await
        .unwrap()
        .input;
    assert!(input["team"]["step"].get("outcomes").is_none(), "{input}");
    // It receives the answer without the line that named another outcome than the
    // one that routed the run. The stored output of the step keeps it.
    assert_eq!(input["payload"]["previous"], json!({"text": "all green"}));
    assert!(!input.to_string().contains("OUTCOME: pass"), "{input}");
    assert_eq!(
        settled.output,
        Some(json!({"text": "all green\n\nOUTCOME: pass"}))
    );
    let (status, body) = report_outcome(
        &app,
        &token,
        fix.execution_id.unwrap(),
        json!({"outcome": "pass", "callId": "c1"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "step_has_no_outcomes");
    end_workflow_step(&app, run_id, &fix, Succeeded, "fixed").await;
    let fixed = step_of(&app, run_id, fix.id).await;
    assert_eq!((fixed.outcome, fixed.reported_via), (None, None));

    // The second run of the step reports nothing through the broker: its answer is
    // read as before, and the step says so.
    let again = running_workflow_step(&app, run_id, "test").await;
    assert_eq!(
        again.reported_outcome, None,
        "a report belongs to one attempt"
    );
    end_workflow_step(&app, run_id, &again, Succeeded, "green\n\nOUTCOME: pass").await;
    let settled = step_of(&app, run_id, again.id).await;
    assert_eq!(settled.outcome.as_deref(), Some("pass"));
    assert_eq!(settled.reported_via.as_deref(), Some("text"));
    assert_eq!(settled.reported_outcome, None);
    assert_eq!(
        workflow_trace(&app, run_id).await,
        ["test#1", "fix#1", "test#2", "deploy#1"]
    );

    // The run view shows how each outcome was obtained.
    let (status, body) = send(&app.router, get(&format!("/api/v1/team-runs/{run_id}"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown: Vec<_> = body["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| (step["outcome"].clone(), step["reportedVia"].clone()))
        .collect();
    assert_eq!(
        shown,
        [
            (json!("fail"), json!("tool")),
            (json!(null), json!(null)),
            (json!("pass"), json!("text")),
            (json!(null), json!(null)),
        ]
    );
}

/// #610: what a report cannot do. It does not rescue a failed execution, it is refused
/// once the step was asked to stop, and only a workflow step of the caller's own
/// organization can report.
#[tokio::test]
async fn a_reported_outcome_does_not_rescue_cancel_or_cross_a_boundary() {
    let Some(app) = test_app(true).await else {
        return;
    };
    use orbit_domain::ExecutionStatus::{Failed, Succeeded};
    let token = worker_token(&app.store, app.org_id, "outcome-worker").await;
    let team = outcome_workflow(&app).await;

    // Reported, then the execution fails: the step is failed and has no outcome. The
    // report stays visible.
    let run_id = start_run(&app, team).await;
    let step = running_workflow_step(&app, run_id, "test").await;
    let execution = step.execution_id.unwrap();
    let (status, body) = report_outcome(
        &app,
        &token,
        execution,
        json!({"outcome": "pass", "callId": "c1"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    end_workflow_step(&app, run_id, &step, Failed, "the harness crashed").await;
    let settled = step_of(&app, run_id, step.id).await;
    assert_eq!(settled.status, "failed");
    assert_eq!((settled.outcome, settled.reported_via), (None, None));
    assert_eq!(settled.reported_outcome.as_deref(), Some("pass"));
    assert_eq!(workflow_trace(&app, run_id).await, ["test#1"], "no deploy");
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "failed");

    // Asked to stop: a report that arrives afterwards stores nothing, and the same
    // step that then ends cleanly is read from its answer.
    let run_id = start_run(&app, team).await;
    let step = running_workflow_step(&app, run_id, "test").await;
    let execution = step.execution_id.unwrap();
    sqlx::query("UPDATE executions SET cancel_requested = true WHERE id = $1")
        .bind(execution)
        .execute(&raw_pool().await)
        .await
        .unwrap();
    let (status, body) = report_outcome(
        &app,
        &token,
        execution,
        json!({"outcome": "pass", "callId": "c1"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "step_not_running");
    assert_eq!(step_of(&app, run_id, step.id).await.reported_outcome, None);

    // A missing outcome is not routed, with the reason as before. No line handles
    // this step's failure, so it waits for a person instead of failing the run.
    let run_id = start_run(&app, team).await;
    let step = running_workflow_step(&app, run_id, "test").await;
    end_workflow_step(&app, run_id, &step, Succeeded, "looks fine to me").await;
    let settled = step_of(&app, run_id, step.id).await;
    assert_eq!(settled.status, "needs_attention");
    assert_eq!(settled.outcome, None);
    assert!(settled
        .error
        .unwrap()
        .contains("finished without reporting an outcome (expected one of: pass, fail)"));

    // Two calls at once: one is stored.
    let run_id = start_run(&app, team).await;
    let step = running_workflow_step(&app, run_id, "test").await;
    let execution = step.execution_id.unwrap();
    let (a, b) = tokio::join!(
        report_outcome(
            &app,
            &token,
            execution,
            json!({"outcome": "pass", "callId": "a"})
        ),
        report_outcome(
            &app,
            &token,
            execution,
            json!({"outcome": "fail", "callId": "b"})
        ),
    );
    let mut statuses = [a.0, b.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    let winner = if a.0 == StatusCode::OK {
        "pass"
    } else {
        "fail"
    };
    assert_eq!(
        step_of(&app, run_id, step.id)
            .await
            .reported_outcome
            .as_deref(),
        Some(winner)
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
    let foreign = worker_token(&app.store, other, "foreign-worker").await;
    let (status, body) = report_outcome(
        &app,
        &foreign,
        execution,
        json!({"outcome": "pass", "callId": "z"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // An execution that is not a step of a workflow: a direct run and a pipeline step.
    // Other agents: this one's runs above are still active and it runs one at a time.
    let owner = app.store.list_users(app.org_id).await.unwrap()[0].id;
    let direct_agent = create_demo_agent(&app.store, app.org_id, owner).await;
    let pipeline_agent = create_demo_agent(&app.store, app.org_id, owner).await;
    let direct = new_execution(&app, direct_agent).await;
    app.store
        .claim_execution(direct, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(direct, None)
        .await
        .unwrap();
    let pipeline = make_team(&app, vec![pipeline_agent], json!({})).await;
    let pipeline_run = start_run(&app, pipeline).await;
    let pipeline_step = app
        .store
        .current_team_step(pipeline_run)
        .await
        .unwrap()
        .unwrap();
    let pipeline_execution = pipeline_step.execution_id.unwrap();
    app.store
        .claim_execution(pipeline_execution, "test-worker")
        .await
        .unwrap();
    app.store
        .mark_execution_running(pipeline_execution, None)
        .await
        .unwrap();
    for execution in [direct, pipeline_execution] {
        let (status, body) = report_outcome(
            &app,
            &token,
            execution,
            json!({"outcome": "pass", "callId": "c1"}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "not_a_workflow_step", "{body}");
    }
}

async fn decide(
    app: &TestApp,
    run: Uuid,
    step: Uuid,
    action: &str,
    body: Value,
) -> (StatusCode, Value) {
    send(
        &app.router,
        post(
            &format!("/api/v1/team-runs/{run}/steps/{step}/{action}"),
            body,
        ),
    )
    .await
}

/// A run of `team` whose `test` step ended cleanly without an outcome.
async fn parked_test_step(app: &TestApp, team: Uuid) -> (Uuid, orbit_store::TeamStep) {
    let run_id = start_run(app, team).await;
    let step = running_workflow_step(app, run_id, "test").await;
    end_workflow_step(
        app,
        run_id,
        &step,
        orbit_domain::ExecutionStatus::Succeeded,
        "All good, I think.",
    )
    .await;
    (run_id, step_of(app, run_id, step.id).await)
}

/// #610: a step that finishes without an outcome waits for a person where that used
/// to fail the run. Choosing the outcome and running the step again are audited
/// decisions, one of two wins, none lands on a run that ended, the wait is bounded,
/// and a step whose failure a line handles is routed by that line as before.
#[tokio::test]
async fn a_step_without_an_outcome_waits_for_a_person() {
    let Some(app) = test_app(true).await else {
        return;
    };
    use orbit_domain::ExecutionStatus::Succeeded;
    let team = outcome_workflow(&app).await;

    // Parked: the run is live, nothing follows, the reason is on the step.
    let (run_id, parked) = parked_test_step(&app, team).await;
    assert_eq!(parked.status, "needs_attention");
    assert!(parked
        .error
        .as_deref()
        .unwrap()
        .contains("without reporting an outcome"));
    assert_eq!(workflow_trace(&app, run_id).await, ["test#1"]);
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "running");
    // Advancing again changes nothing.
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    assert_eq!(workflow_trace(&app, run_id).await, ["test#1"]);

    // Who may decide: someone who may run the team. A caller who cannot see the team
    // learns nothing about the run, one who can only view it is refused, and so is
    // one whose role does not start executions.
    let access = access_team(&app, "na-decide-team").await;
    app.store
        .set_resource_visibility(app.org_id, "agent_teams", team, "team", Some(access))
        .await
        .unwrap();
    let outsider = operator(&app, "na-outsider@test.local").await;
    let viewer = operator(&app, "na-viewer@test.local").await;
    let reader = app
        .store
        .ensure_user(
            app.org_id,
            "na-reader@test.local",
            "Reader",
            UserRole::Viewer,
        )
        .await
        .unwrap();
    for (user, role) in [(viewer.id, "viewer"), (reader.id, "member")] {
        app.store
            .upsert_team_member(access, user, role)
            .await
            .unwrap();
    }
    for (user, name, expected) in [
        (outsider.id, "na-outsider", StatusCode::NOT_FOUND),
        (viewer.id, "na-viewer", StatusCode::FORBIDDEN),
        (reader.id, "na-reader", StatusCode::FORBIDDEN),
    ] {
        let token = token_for(&app.store, app.org_id, user, name).await;
        for (action, body) in [
            ("outcome", json!({ "outcome": "pass" })),
            ("retry", json!({})),
        ] {
            let (status, answer) = send(
                &app.router,
                auth_post(
                    &format!("/api/v1/team-runs/{run_id}/steps/{}/{action}", parked.id),
                    &token,
                    body,
                ),
            )
            .await;
            assert_eq!(status, expected, "{name} {action}: {answer}");
        }
    }
    assert_eq!(
        step_of(&app, run_id, parked.id).await.status,
        "needs_attention"
    );

    // What is refused, with nothing changed: a label the step does not declare, a
    // body with fields of its own, a reason that is too long, a step that is not
    // this run's, a run that does not exist.
    let (status, body) = decide(
        &app,
        run_id,
        parked.id,
        "outcome",
        json!({ "outcome": "deploy" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["code"], "unknown_outcome", "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("pass, fail"),
        "{body}"
    );
    for bad in [
        json!({ "outcome": "pass", "data": {} }),
        json!({ "reason": "no label" }),
        json!({ "outcome": "pass", "reason": "r".repeat(501) }),
    ] {
        let (status, body) = decide(&app, run_id, parked.id, "outcome", bad.clone()).await;
        assert!(status.is_client_error(), "{bad}: {status} {body}");
        assert!(body["error"]["code"].is_string(), "{body}");
    }
    let (status, _) = decide(
        &app,
        run_id,
        Uuid::now_v7(),
        "outcome",
        json!({ "outcome": "pass" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = decide(&app, Uuid::now_v7(), parked.id, "retry", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        step_of(&app, run_id, parked.id).await.status,
        "needs_attention"
    );

    // A person chooses: the step is routed by that choice and says so.
    let (status, body) = decide(
        &app,
        run_id,
        parked.id,
        "outcome",
        json!({ "outcome": "pass", "reason": "the suite is green in CI" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let chosen = step_of(&app, run_id, parked.id).await;
    assert_eq!(chosen.status, "succeeded");
    assert_eq!(chosen.outcome.as_deref(), Some("pass"));
    assert_eq!(chosen.reported_via.as_deref(), Some("operator"));
    assert_eq!(chosen.reported_outcome, None, "not the agent's report");
    assert_eq!(chosen.error, None);
    assert_eq!(workflow_trace(&app, run_id).await, ["test#1", "deploy#1"]);
    assert_eq!(
        body["steps"].as_array().unwrap().len(),
        2,
        "the answer shows the run after the decision: {body}"
    );
    let audited = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("team_run.step.outcome_chosen"))
        .await
        .unwrap()
        .0;
    let row = audited
        .iter()
        .find(|row| row.metadata["stepId"] == json!(parked.id))
        .expect("an audit row for the choice");
    assert_eq!(row.metadata["outcome"], "pass");
    assert_eq!(row.metadata["reason"], "the suite is green in CI");
    assert!(row.metadata["waitedFor"]
        .as_str()
        .unwrap()
        .contains("without reporting"));
    assert!(row.actor_id.is_some(), "the decision has an actor");
    // Decided once.
    for action in ["outcome", "retry"] {
        let (status, body) = decide(
            &app,
            run_id,
            parked.id,
            action,
            json!({ "outcome": "fail" }),
        )
        .await;
        assert!(
            status == StatusCode::CONFLICT || status.is_client_error(),
            "{action}: {status} {body}"
        );
    }
    assert_eq!(
        step_of(&app, run_id, parked.id).await.outcome.as_deref(),
        Some("pass")
    );
    finish_workflow_step(&app, run_id, "deploy", Succeeded, "deployed").await;
    assert_eq!(
        app.store
            .get_team_run(app.org_id, run_id)
            .await
            .unwrap()
            .status,
        "succeeded"
    );

    // Run it again: the parked step is history and the same workflow step runs once
    // more, as its next run. The limit of the step (3 by default) still holds.
    let (run_id, first) = parked_test_step(&app, team).await;
    let (status, body) = decide(
        &app,
        run_id,
        first.id,
        "retry",
        json!({ "reason": "flaky model" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(step_of(&app, run_id, first.id).await.status, "retried");
    assert_eq!(workflow_trace(&app, run_id).await, ["test#1", "test#2"]);
    let audited = app
        .store
        .list_audit_logs(app.org_id, 10, None, Some("team_run.step.retried"))
        .await
        .unwrap()
        .0;
    assert!(
        audited
            .iter()
            .any(|row| row.metadata["stepId"] == json!(first.id)
                && row.metadata["reason"] == "flaky model"),
        "{audited:?}"
    );
    let second = running_workflow_step(&app, run_id, "test").await;
    assert_eq!(second.attempt, 2);
    assert_eq!(second.activated_by, first.activated_by);
    end_workflow_step(&app, run_id, &second, Succeeded, "Still nothing to say.").await;
    let (status, body) = decide(&app, run_id, second.id, "retry", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let third = running_workflow_step(&app, run_id, "test").await;
    assert_eq!(third.attempt, 3);
    end_workflow_step(&app, run_id, &third, Succeeded, "No.").await;
    let (status, body) = decide(&app, run_id, third.id, "retry", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("limit of 3 runs"), "{body}");
    assert_eq!(
        step_of(&app, run_id, third.id).await.status,
        "needs_attention"
    );
    // The other decision is still open, and what it starts gets the answer.
    let (status, body) = decide(
        &app,
        run_id,
        third.id,
        "outcome",
        json!({ "outcome": "fail" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        workflow_trace(&app, run_id).await,
        ["test#1", "test#2", "test#3", "fix#1"]
    );

    // Two decisions at once: one wins.
    let (run_id, parked) = parked_test_step(&app, team).await;
    let (a, b) = tokio::join!(
        decide(
            &app,
            run_id,
            parked.id,
            "outcome",
            json!({ "outcome": "pass" })
        ),
        decide(&app, run_id, parked.id, "retry", json!({})),
    );
    let statuses = [a.0, b.0];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::OK)
            .count(),
        1,
        "{a:?} {b:?}"
    );
    assert!(statuses.contains(&StatusCode::CONFLICT), "{a:?} {b:?}");
    let after = step_of(&app, run_id, parked.id).await;
    assert!(
        ["succeeded", "retried"].contains(&after.status.as_str()),
        "{}",
        after.status
    );
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 2);

    // A run that ended takes no decision. This is also what a control plane from
    // before this state leaves behind: it reads the parked step as failed and fails
    // the run.
    let (run_id, parked) = parked_test_step(&app, team).await;
    app.store
        .finish_team_run(run_id, "failed", None, Some("step 'Step test' failed"))
        .await
        .unwrap()
        .unwrap();
    for (action, body) in [
        ("outcome", json!({ "outcome": "pass" })),
        ("retry", json!({})),
    ] {
        let (status, answer) = decide(&app, run_id, parked.id, action, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {answer}");
    }
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 1);

    // Cancelling a run closes its parked step.
    let (run_id, parked) = parked_test_step(&app, team).await;
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run_id}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(step_of(&app, run_id, parked.id).await.status, "cancelled");

    // Nobody decides: after the wait the step fails with its reason and the run
    // fails, as it did before this state existed.
    let (run_id, parked) = parked_test_step(&app, team).await;
    sqlx::query("UPDATE team_steps SET finished_at = now() - interval '25 hours' WHERE id = $1")
        .bind(parked.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, run)
        .await
        .unwrap();
    let expired = step_of(&app, run_id, parked.id).await;
    assert_eq!(expired.status, "failed");
    let reason = expired.error.unwrap();
    assert!(
        reason.contains("without reporting an outcome") && reason.contains("nobody decided"),
        "{reason}"
    );
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "failed");
    assert!(run.error.unwrap().contains("without reporting an outcome"));

    // A step whose failure a line handles is not parked: the line routes it.
    let agent = app.agent_id;
    let (status, handled) = make_workflow_team(
        &app,
        json!({
            "nodes": [
                workflow_node("test", agent, &["pass", "fail"]),
                workflow_node("deploy", agent, &[]),
                workflow_node("report", agent, &[]),
            ],
            "edges": [
                workflow_edge("start", "test", "always", None),
                workflow_edge("test", "deploy", "outcome", Some("pass")),
                workflow_edge("test", "report", "failure", None),
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{handled}");
    let (run_id, step) =
        parked_test_step(&app, handled["id"].as_str().unwrap().parse().unwrap()).await;
    assert_eq!(step.status, "failed");
    assert_eq!(workflow_trace(&app, run_id).await, ["test#1", "report#1"]);
    let (status, body) = decide(
        &app,
        run_id,
        step.id,
        "outcome",
        json!({ "outcome": "pass" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

#[tokio::test]
async fn a_workflow_runs_branches_in_parallel_and_joins_them() {
    let Some(app) = test_app(true).await else {
        return;
    };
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
    use orbit_domain::ExecutionStatus::Succeeded;
    finish_workflow_step(&app, run_id, "plan", Succeeded, "the plan").await;
    assert_eq!(
        workflow_trace(&app, run_id).await,
        ["plan#1", "api#1", "web#1"]
    );

    // Advancing from several replicas at once starts each step once.
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    advance_concurrently(&app.state, &run, 4).await;
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 3);

    finish_workflow_step(&app, run_id, "web", Succeeded, "web done").await;
    // api is still working, so the join waits.
    assert_eq!(app.store.list_team_steps(run_id).await.unwrap().len(), 3);
    finish_workflow_step(&app, run_id, "api", Succeeded, "api done").await;
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(steps.len(), 4);
    let review = app
        .store
        .get_execution_by_id(steps[3].execution_id.unwrap())
        .await
        .unwrap();
    assert_eq!(
        review.input["payload"]["previous"]["Step web"]["text"],
        "web done"
    );
    assert_eq!(
        review.input["payload"]["previous"]["Step api"]["text"],
        "api done"
    );
    finish_workflow_step(&app, run_id, "review", Succeeded, "approved").await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "succeeded");
}

/// Nothing runs after a step whose worker was lost, not even through the "failed" line of
/// a workflow, also when the team poller sees the failed execution first.
#[tokio::test]
async fn a_workflow_does_not_go_on_after_a_lost_worker() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let graph = json!({
        "nodes": [
            workflow_node("a", app.agent_id, &[]),
            workflow_node("b", app.agent_id, &[]),
        ],
        "edges": [
            workflow_edge("start", "a", "always", None),
            workflow_edge("a", "b", "failure", None),
        ],
    });
    let (status, team) = make_workflow_team(&app, graph).await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let harness_error = json!({ "code": "harness_error", "message": "the agent failed" });
    for (error, ended, trace) in [
        (
            orbit_store::workers::worker_lost_error(),
            "failed",
            vec!["a#1"],
        ),
        // Control: the agent failed, which is what the line is for.
        (harness_error, "running", vec!["a#1", "b#1"]),
    ] {
        let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
        let step = app.store.current_team_step(run_id).await.unwrap().unwrap();
        let execution = step.execution_id.unwrap();
        app.store
            .claim_execution(execution, "test-worker")
            .await
            .unwrap();
        app.store
            .finish_execution(
                execution,
                orbit_domain::ExecutionStatus::Failed,
                None,
                Some(&error),
                None,
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
        orbit_api::team_runs::advance(&app.state, run)
            .await
            .unwrap();
        let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
        assert_eq!(run.status, ended, "{error}");
        assert_eq!(workflow_trace(&app, run_id).await, trace, "{error}");
    }
}

#[tokio::test]
async fn a_failed_workflow_step_fails_the_run_unless_a_line_handles_it() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let graph = |handled: bool| {
        let mut edges = vec![
            workflow_edge("start", "a", "always", None),
            workflow_edge("start", "b", "always", None),
            workflow_edge("a", "c", "success", None),
        ];
        if handled {
            edges.push(workflow_edge("a", "c", "failure", None));
        }
        json!({
            "nodes": [
                workflow_node("a", agent, &["yes", "no"]),
                workflow_node("b", agent, &[]),
                workflow_node("c", agent, &[]),
            ],
            "edges": edges,
        })
    };
    use orbit_domain::ExecutionStatus::{Failed, Succeeded};

    // Not handled: the run fails and the other branch is stopped.
    let (_, team) = make_workflow_team(&app, graph(false)).await;
    let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
    assert_eq!(workflow_trace(&app, run_id).await, ["a#1", "b#1"]);
    finish_workflow_step(&app, run_id, "a", Failed, "boom").await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "failed");
    assert_eq!(
        run.error.as_deref(),
        Some("step 'Step a' finished with boom")
    );
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    let sibling = app
        .store
        .get_execution_by_id(steps[1].execution_id.unwrap())
        .await
        .unwrap();
    assert_eq!(sibling.status, "cancelled");

    // Handled: a step that does not report its outcome counts as failed, and the
    // "failed" line carries on.
    let (_, team) = make_workflow_team(&app, graph(true)).await;
    let run_id = start_run(&app, team["id"].as_str().unwrap().parse().unwrap()).await;
    finish_workflow_step(&app, run_id, "a", Succeeded, "no marker here").await;
    let steps = app.store.list_team_steps(run_id).await.unwrap();
    assert_eq!(steps[0].status, "failed");
    assert!(steps[0]
        .error
        .as_deref()
        .unwrap()
        .contains("without reporting an outcome"));
    // b is still working and cannot reach c, so c starts.
    assert_eq!(workflow_trace(&app, run_id).await, ["a#1", "b#1", "c#1"]);
    finish_workflow_step(&app, run_id, "b", Succeeded, "b").await;
    finish_workflow_step(&app, run_id, "c", Succeeded, "c").await;
    let run = app.store.get_team_run(app.org_id, run_id).await.unwrap();
    assert_eq!(run.status, "succeeded");
    // Two steps ended the run, so the result names both.
    let output = run.output.unwrap();
    assert_eq!(output["Step b"]["text"], "b");
    assert_eq!(output["Step c"]["text"], "c");
}

#[tokio::test]
async fn a_workflow_is_checked_when_the_team_is_saved() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let (status, body) = make_workflow_team(
        &app,
        json!({
            "nodes": [workflow_node("a", agent, &[]), workflow_node("b", agent, &[])],
            "edges": [workflow_edge("start", "a", "always", None)],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("can never run"), "{body}");

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "No graph", "mode": "workflow" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // An agent the caller cannot see is refused like in a pipeline.
    let (status, body) = make_workflow_team(
        &app,
        json!({
            "nodes": [workflow_node("a", Uuid::now_v7(), &[])],
            "edges": [workflow_edge("start", "a", "always", None)],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("unknown agent"), "{body}");
}

/// A workflow run without steps is work for the background loop, so the loop and the
/// request that created the run can both try to start it. Whoever is second must find
/// the first one's steps instead of creating them again.
#[tokio::test]
async fn a_workflow_run_is_started_once_by_whoever_gets_there_first() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let (_, team) = make_workflow_team(
        &app,
        json!({
            "nodes": [workflow_node("a", agent, &[]), workflow_node("b", agent, &[])],
            "edges": [
                workflow_edge("start", "a", "always", None),
                workflow_edge("start", "b", "always", None),
            ],
        }),
    )
    .await;
    let team_id: Uuid = team["id"].as_str().unwrap().parse().unwrap();
    // A run row as `create_run` leaves it just before it starts the first steps.
    let stored = app.store.get_agent_team(app.org_id, team_id).await.unwrap();
    let run = app
        .store
        .create_team_run(
            app.org_id,
            team_id,
            &json!({ "task": "go", "instructions": "", "payload": {}, "definition": stored.definition }),
            None,
        )
        .await
        .unwrap();
    let results = advance_concurrently(&app.state, &run, 4).await;
    assert!(results.iter().all(|result| result.is_ok()), "{results:?}");
    assert_eq!(workflow_trace(&app, run.id).await, ["a#1", "b#1"]);
    // Planning again changes nothing while both steps work.
    orbit_api::team_runs::advance(&app.state, run.clone())
        .await
        .unwrap();
    assert_eq!(app.store.list_team_steps(run.id).await.unwrap().len(), 2);
    let executions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM executions WHERE team_run_id = $1")
            .bind(run.id)
            .fetch_one(&raw_pool().await)
            .await
            .unwrap();
    assert_eq!(executions, 2);
}

/// #425: a team-run start with an idempotency key is safe to retry. The repeat returns
/// the first run (200), a key used for another team is a 409, and the body field works
/// like the header.
#[tokio::test]
async fn team_run_start_is_idempotent() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    let other_team = make_team(&app, vec![app.agent_id], json!({})).await;
    let path = format!("/api/v1/agent-teams/{team_id}/runs");

    let (status, first) = send(
        &app.router,
        post_with_headers(
            &path,
            json!({ "task": "once" }),
            &[("idempotency-key", "mcp-k1")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(first["run"]["idempotencyKey"], "mcp-k1");

    let (status, again) = send(
        &app.router,
        post_with_headers(
            &path,
            json!({ "task": "once" }),
            &[("idempotency-key", "mcp-k1")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["run"]["id"], first["run"]["id"]);
    assert!(!again["steps"].as_array().unwrap().is_empty());

    let (rows, _, _) = app
        .store
        .list_team_runs(app.org_id, None, Some(team_id), None, None, 50, None)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "the retry must not start a second run");

    let (status, body) = send(
        &app.router,
        post_with_headers(
            &format!("/api/v1/agent-teams/{other_team}/runs"),
            json!({ "task": "once" }),
            &[("idempotency-key", "mcp-k1")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let (status, by_body) = send(
        &app.router,
        post(&path, json!({ "task": "two", "idempotencyKey": "mcp-k2" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{by_body}");
    let (status, replay) = send(
        &app.router,
        post(&path, json!({ "task": "two", "idempotencyKey": "mcp-k2" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["run"]["id"], by_body["run"]["id"]);

    // Without a key every start is a new run, as before.
    let (status, plain) = send(&app.router, post(&path, json!({ "task": "three" }))).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(plain["run"].get("idempotencyKey").is_none());
}

/// E14: the team request refuses unknown fields. Posting the GET shape (fields nested
/// under `spec`) names the stray field instead of "at least one step is required"; a
/// PATCH with an unknown field is refused too.
#[tokio::test]
async fn team_requests_refuse_unknown_fields() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "GET shape", "spec": { "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }] } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let message = body["error"]["details"][0]["message"].as_str().unwrap();
    assert!(message.contains("unknown field `spec`"), "{body}");

    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Known fields", "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team_id = team["id"].as_str().unwrap();
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team_id}"),
            json!({ "stepz": [] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agent-teams/{team_id}"),
            json!({ "description": "still patchable" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["description"], "still patchable");
}

/// E16 + S-D29: a team's runs are listed under the team, steps carry the agent name, and
/// a run accepts `harness` like an agent execution (`harnessOverride` stays an alias).
#[tokio::test]
async fn team_runs_are_listed_per_team_and_accept_harness() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (_, agent) = send(
        &app.router,
        get(&format!("/api/v1/agents/{}", app.agent_id)),
    )
    .await;
    let agent_name = agent["name"].as_str().unwrap().to_string();
    let (status, team) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Listed runs", "mode": "pipeline",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team_id = team["id"].as_str().unwrap();

    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "bad harness", "harness": "nope" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "harness");

    let (status, detail) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team_id}/runs"),
            json!({ "task": "listed", "harness": "mock" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{detail}");
    assert_eq!(detail["steps"][0]["agentName"], agent_name.as_str());
    let run_id = detail["run"]["id"].as_str().unwrap();

    let (status, page) = send(
        &app.router,
        get(&format!("/api/v1/agent-teams/{team_id}/runs")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let ids: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&run_id), "{page}");
    assert!(page["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|run| run["teamId"] == team_id));
    let (_, same) = send(
        &app.router,
        get(&format!("/api/v1/team-runs?teamId={team_id}")),
    )
    .await;
    assert_eq!(same["total"], page["total"]);

    let (status, _) = send(
        &app.router,
        get(&format!("/api/v1/agent-teams/{}/runs", Uuid::now_v7())),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, run) = send(&app.router, get(&format!("/api/v1/team-runs/{run_id}"))).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["steps"][0]["agentName"], agent_name.as_str());
}

/// Agents no longer carry a harness, so a native team is judged by its own harness.
#[tokio::test]
async fn native_teams_are_judged_by_the_team_harness() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Native on Pi", "mode": "native", "harness": "pi",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "harness", "{body}");

    let (status, body) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Native on OpenCode", "mode": "native", "harness": "opencode",
                    "steps": [{ "agentId": app.agent_id }] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// Native teams: helper connectors are opt-in, and with the opt-in each helper's
/// bindings and tool prefixes reach the worker context.
#[tokio::test]
async fn native_subagent_connectors_are_opt_in_and_reach_the_worker_context() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let connector = app
        .store
        .get_connector_by_slug(app.org_id, "mock")
        .await
        .unwrap()
        .expect("mock connector");
    let owner: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE org_id = $1 LIMIT 1")
        .bind(app.org_id)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    let scopes = vec!["notes.list".to_string()];
    let first = app
        .store
        .create_connection(
            app.org_id,
            connector.id,
            "Cluster one",
            &json!({}),
            &scopes,
            None,
            Some(owner),
        )
        .await
        .unwrap();
    let second = app
        .store
        .create_connection(
            app.org_id,
            connector.id,
            "Cluster two",
            &json!({}),
            &scopes,
            None,
            Some(owner),
        )
        .await
        .unwrap();

    let mut primary = definition();
    primary["metadata"]["name"] = json!("Native lead");
    primary["spec"]["harness"] = json!({ "type": "opencode" });
    let mut helper_one = definition();
    helper_one["metadata"]["name"] = json!("Cluster one helper");
    helper_one["spec"]["harness"] = json!({ "type": "opencode" });
    helper_one["spec"]["connectors"] = json!([{
        "connector": "mock", "connectionId": first.id, "alias": "one", "capabilities": scopes
    }]);
    let mut helper_two = definition();
    helper_two["metadata"]["name"] = json!("Cluster two helper");
    helper_two["spec"]["harness"] = json!({ "type": "opencode" });
    helper_two["spec"]["connectors"] = json!([{
        "connector": "mock", "connectionId": second.id, "alias": "two", "capabilities": scopes
    }]);
    let mut ids = Vec::new();
    for body in [primary, helper_one, helper_two] {
        let definition: orbit_domain::AgentDefinition = serde_json::from_value(body).unwrap();
        let (agent, _) = app
            .store
            .create_agent(app.org_id, Some(owner), &definition)
            .await
            .unwrap();
        app.store
            .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
            .await
            .unwrap();
        ids.push(agent.id);
    }
    let steps = json!([{ "agentId": ids[0] }, { "agentId": ids[1] }, { "agentId": ids[2] }]);

    // Helper connectors were ignored before; the team is refused instead of silently
    // running without them.
    let (status, refused) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "No opt-in", "mode": "native", "harness": "opencode", "steps": steps }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert!(
        refused["error"]["details"]
            .as_array()
            .unwrap()
            .iter()
            .any(|detail| detail["path"] == "nativeSubagentConnections"),
        "{refused}"
    );

    // Duplicate prefixes across helpers are refused with a clear alias error.
    let (status, duplicate) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Duplicate alias", "mode": "native", "harness": "opencode",
                    "steps": steps, "nativeSubagentConnections": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{duplicate}");
    let duplicate_id = duplicate["id"].as_str().unwrap().to_string();

    // Give the second helper the same alias and verify the save is refused.
    let mut clash = definition();
    clash["metadata"]["name"] = json!("Clashing helper");
    clash["spec"]["harness"] = json!({ "type": "opencode" });
    clash["spec"]["connectors"] = json!([{
        "connector": "mock", "connectionId": second.id, "alias": "one", "capabilities": scopes
    }]);
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(clash).unwrap();
    let (clashing, _) = app
        .store
        .create_agent(app.org_id, Some(owner), &definition)
        .await
        .unwrap();
    let (status, clash_refused) = send(
        &app.router,
        post(
            "/api/v1/agent-teams",
            json!({ "name": "Clash", "mode": "native", "harness": "opencode",
                    "steps": [{ "agentId": ids[0] }, { "agentId": ids[1] }, { "agentId": clashing.id }],
                    "nativeSubagentConnections": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{clash_refused}");

    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            None,
            "native-connector-test",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    let (status, detail) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{duplicate_id}/runs"),
            json!({ "task": "native run" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{detail}");
    let execution_id = detail["steps"][0]["executionId"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    app.store
        .claim_execution(execution_id, "native-worker")
        .await
        .unwrap();
    app.store
        .bind_execution_worker_token(execution_id, token.id)
        .await
        .unwrap();
    let (status, context) = send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{execution_id}/context"),
            &issued.token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{context}");
    let connectors = context["spec"]["connectors"].as_array().unwrap();
    let aliases: Vec<&str> = connectors
        .iter()
        .filter_map(|binding| binding["alias"].as_str())
        .collect();
    assert_eq!(aliases, ["one", "two"], "{context}");
    assert_eq!(
        context["execution"]["input"]["team"]["subagents"][0]["allowedToolPrefixes"],
        json!(["mock_one"])
    );
    assert_eq!(
        context["execution"]["input"]["team"]["subagents"][1]["allowedToolPrefixes"],
        json!(["mock_two"])
    );
    assert_eq!(
        context["execution"]["input"]["team"]["primaryToolPrefixes"],
        json!([])
    );
}

/// #1023: the worker gets each native helper's own autonomy, as this run would apply it to
/// a step agent. It gives a helper the stricter of that and the run's.
#[tokio::test]
async fn the_worker_gets_each_native_helpers_own_autonomy() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let owner: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE org_id = $1 LIMIT 1")
        .bind(app.org_id)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    let mut steps = Vec::new();
    for (name, autonomy) in [
        ("Level lead", json!({ "level": 4, "approvalMode": "auto" })),
        (
            "Level reader",
            json!({ "level": 1, "approvalMode": "auto" }),
        ),
        (
            "Level careful",
            json!({ "level": 3, "approvalMode": "always" }),
        ),
    ] {
        let mut agent = definition();
        agent["metadata"]["name"] = json!(name);
        agent["spec"]["harness"] = json!({ "type": "opencode" });
        agent["spec"]["autonomy"] = autonomy;
        let agent: orbit_domain::AgentDefinition = serde_json::from_value(agent).unwrap();
        let (agent, _) = app
            .store
            .create_agent(app.org_id, Some(owner), &agent)
            .await
            .unwrap();
        steps.push(json!({ "agentId": agent.id }));
    }
    let issued = orbit_security::issue_worker_token();
    let token = app
        .store
        .create_worker_token(
            app.org_id,
            None,
            "helper-autonomy-test",
            &issued.prefix,
            &issued.hash,
            &[],
        )
        .await
        .unwrap();
    // (the team's autonomy, the run's, the reader's, the careful helper's)
    for (team, run, reader, careful) in [
        (
            json!(null),
            json!({ "level": 4, "approvalMode": "auto" }),
            json!({ "level": 1, "approvalMode": "auto" }),
            json!({ "level": 3, "approvalMode": "always" }),
        ),
        // A fixed team level reaches a helper as it reaches a step agent.
        (
            json!({ "mode": "fixed", "level": 1, "approvalMode": "always" }),
            json!({ "level": 1, "approvalMode": "always" }),
            json!({ "level": 1, "approvalMode": "always" }),
            json!({ "level": 1, "approvalMode": "always" }),
        ),
    ] {
        let (status, created) = send(
            &app.router,
            post(
                "/api/v1/agent-teams",
                json!({ "name": format!("Levels {team}"), "mode": "native",
                        "harness": "opencode", "steps": steps, "autonomy": team }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let (status, detail) = send(
            &app.router,
            post(
                &format!(
                    "/api/v1/agent-teams/{}/runs",
                    created["id"].as_str().unwrap()
                ),
                json!({ "task": "native run" }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{detail}");
        let execution_id: Uuid = detail["steps"][0]["executionId"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        app.store
            .claim_execution(execution_id, "native-worker")
            .await
            .unwrap();
        app.store
            .bind_execution_worker_token(execution_id, token.id)
            .await
            .unwrap();
        let (status, context) = send(
            &app.router,
            worker_request(
                "GET",
                &format!("/api/v1/worker/executions/{execution_id}/context"),
                &issued.token,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{context}");
        // The worker applies the run's own values to the first agent the same way.
        let mut first: orbit_domain::AutonomySpec =
            serde_json::from_value(context["spec"]["autonomy"].clone()).unwrap();
        orbit_domain::apply_run_autonomy(&mut first, &context["execution"]["input"]);
        assert_eq!(
            json!(orbit_domain::AutonomyPolicy::of(&first)),
            run,
            "{team}"
        );
        let helpers = &context["execution"]["input"]["team"]["subagents"];
        assert_eq!(helpers[0]["autonomy"], reader, "{team}: {helpers}");
        assert_eq!(helpers[1]["autonomy"], careful, "{team}: {helpers}");
        // Only the worker is told: the stored run input does not carry it.
        let stored = app
            .store
            .get_execution(app.org_id, execution_id)
            .await
            .unwrap();
        assert!(stored.input["team"]["subagents"][0]
            .get("autonomy")
            .is_none());
    }
}

/// The platform names its own runs with these keys. A caller who took one first would be
/// answered as the platform.
#[tokio::test]
async fn a_team_run_cannot_take_a_key_of_the_platform() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let path = format!("/api/v1/agent-teams/{team}/runs");
    for key in ["team:x", "Trigger:x", " runtime:x", "rerun:x", "work:x"] {
        for request in [
            post(&path, json!({ "task": "go", "idempotencyKey": key })),
            post_with_headers(
                &path,
                json!({ "task": "go" }),
                &[("idempotency-key", key.trim())],
            ),
        ] {
            let (status, body) = send(&app.router, request).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{key}: {body}");
            assert_eq!(body["error"]["details"][0]["path"], "idempotencyKey");
        }
    }
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM team_runs WHERE team_id = $1")
        .bind(team)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert_eq!(runs, 0);
}

/// A team names only model providers its author can use, wherever it names them. One that
/// was there before does not block another change.
#[tokio::test]
async fn a_team_names_only_providers_its_author_can_use() {
    let Some(f) = provider_fixture().await else {
        return;
    };
    let app = &f.app;
    let fx = d2_fixture(app).await;
    share_org(app, "agents", app.agent_id).await;
    let hidden = json!({ "provider": f.provider_name, "model": "m" });
    let team = |extra: Value| {
        let mut body = json!({ "name": format!("Team {}", Uuid::now_v7()), "mode": "pipeline",
                               "steps": [{ "agentId": app.agent_id }] });
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };
    let node = json!({ "id": "one", "name": "One", "agentId": app.agent_id, "model": hidden });
    for (extra, path) in [
        (json!({ "model": hidden }), "model.provider"),
        (
            json!({ "steps": [{ "agentId": app.agent_id, "model": hidden }] }),
            "steps[0].model.provider",
        ),
        (
            json!({ "mode": "workflow", "steps": [],
                    "workflow": { "nodes": [node], "edges": [workflow_edge("start", "one", "always", None)] } }),
            "workflow.nodes[0].model.provider",
        ),
    ] {
        let (status, body) = send(
            &app.router,
            auth_post(
                "/api/v1/agent-teams",
                &fx.mallory_token,
                team(extra.clone()),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
        assert_eq!(body["error"]["details"][0]["path"], path, "{body}");
        let (status, body) = send(&app.router, post("/api/v1/agent-teams", team(extra))).await;
        assert_eq!(status, StatusCode::CREATED, "{path}: {body}");
    }

    let (status, own) = send(
        &app.router,
        auth_post("/api/v1/agent-teams", &fx.mallory_token, team(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{own}");
    let path = format!("/api/v1/agent-teams/{}", own["id"].as_str().unwrap());
    let edit = |body: Value| auth_patch(&path, &fx.mallory_token, body);
    let (status, body) = send(&app.router, edit(json!({ "model": hidden }))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = send(&app.router, patch_json(&path, json!({ "model": hidden }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(&app.router, edit(json!({ "description": "new" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
