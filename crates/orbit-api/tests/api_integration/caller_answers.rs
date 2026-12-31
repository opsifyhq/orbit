//! What a response says the caller may do, next to what the route then answers: the two
//! must agree for the owner, the roles of the owning team and an administrator. The tests
//! at the end do the same for rows of `docs/security/idor-matrix.md`.

use super::*;

/// A person of the test, by how they stand to what the team owns.
struct Person {
    who: &'static str,
    id: Uuid,
    token: String,
}

/// An access team with its lead, member and viewer, the owner of what the team owns, and
/// an administrator. Everyone but the administrator is an Operator.
struct People {
    team: Uuid,
    all: Vec<Person>,
}

impl People {
    async fn new(app: &TestApp, slug: &str) -> Self {
        let team = access_team(app, slug).await;
        let mut all = Vec::new();
        for who in ["owner", "lead", "member", "viewer", "admin"] {
            let role = if who == "admin" {
                UserRole::Admin
            } else {
                UserRole::Operator
            };
            let user = app
                .store
                .ensure_user(
                    app.org_id,
                    &format!("{slug}-{who}@test.local"),
                    &format!("{slug} {who}"),
                    role,
                )
                .await
                .unwrap();
            if matches!(who, "lead" | "member" | "viewer") {
                app.store
                    .upsert_team_member(team, user.id, who)
                    .await
                    .unwrap();
            }
            all.push(Person {
                who,
                id: user.id,
                token: token_for(&app.store, app.org_id, user.id, who).await,
            });
        }
        Self { team, all }
    }

    fn get(&self, who: &str) -> &Person {
        self.all.iter().find(|person| person.who == who).unwrap()
    }

    /// Hand a resource to the team, owned by `owner`.
    async fn give(&self, app: &TestApp, table: &str, id: Uuid) {
        app.store
            .assign_resource_owner(app.org_id, table, id, self.get("owner").id)
            .await
            .unwrap();
        app.store
            .set_resource_visibility(app.org_id, table, id, "team", Some(self.team))
            .await
            .unwrap();
    }
}

fn item(body: &Value, id: Uuid) -> &Value {
    body["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items: {body}"))
        .iter()
        .find(|item| item["id"] == id.to_string())
        .unwrap_or_else(|| panic!("{id} is not listed: {body}"))
}

/// The Executions page names the agent team runs of the executions it lists. It asks for
/// those runs only, without what makes a run large, and learns nothing about the others.
#[tokio::test]
async fn team_runs_are_listed_by_id_without_the_large_fields() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let people = People::new(&app, "answers-runs").await;
    let mut runs = Vec::new();
    for owned_by_team in [true, true, false] {
        let team = make_team(&app, vec![app.agent_id], json!({})).await;
        if owned_by_team {
            people.give(&app, "agent_teams", team).await;
        } else {
            make_private(
                &app.store,
                app.org_id,
                "agent_teams",
                team,
                owner_user(&app).await.id,
            )
            .await;
        }
        let run = app
            .store
            .create_team_run(
                app.org_id,
                team,
                &json!({ "task": "Tidy up", "definition": { "steps": ["a large plan"] } }),
                None,
            )
            .await
            .unwrap();
        sqlx::query("UPDATE team_runs SET output = '{\"text\":\"a large answer\"}' WHERE id = $1")
            .bind(run.id)
            .execute(app.store.pool())
            .await
            .unwrap();
        runs.push(run.id);
    }
    let [first, second, hidden] = runs[..] else {
        unreachable!()
    };
    let member = &people.get("member").token;

    let url = format!("/api/v1/team-runs?ids={first},{hidden},{first}&details=false");
    let (status, body) = send(&app.router, auth_get(&url, member)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1, "only the asked run they may see: {body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 1, "{body}");
    let run = item(&body, first);
    assert_eq!(run["input"], json!({ "task": "Tidy up" }));
    assert_eq!(run["output"], Value::Null);

    // Without the two parameters the list is as before.
    let (status, body) = send(&app.router, auth_get("/api/v1/team-runs", member)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 2, "{body}");
    assert_eq!(
        item(&body, second)["input"]["definition"]["steps"][0],
        "a large plan"
    );
    assert_eq!(item(&body, second)["output"]["text"], "a large answer");

    let too_many = vec![first.to_string(); 1]
        .into_iter()
        .chain((0..100).map(|_| Uuid::now_v7().to_string()))
        .collect::<Vec<_>>()
        .join(",");
    for ids in ["not-an-id", "", &too_many] {
        let (status, body) = send(
            &app.router,
            auth_get(&format!("/api/v1/team-runs?ids={ids}"), member),
        )
        .await;
        assert_envelope(
            status,
            &body,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
        );
        assert_eq!(body["error"]["details"][0]["path"], "ids", "{body}");
    }
}

/// Pausing and resuming a schedule have different rules, so a schedule carries both
/// answers, and the routes give the same ones.
#[tokio::test]
async fn a_trigger_says_who_may_pause_and_who_may_resume_it() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let people = People::new(&app, "answers-triggers").await;
    let team_id = make_team(&app, vec![app.agent_id], json!({})).await;
    people.give(&app, "agent_teams", team_id).await;
    let agent_id = create_demo_agent(&app.store, app.org_id, people.get("owner").id).await;
    people.give(&app, "agents", agent_id).await;
    let cron = json!({ "cron": "0 5 * * *" });
    let of_agent = app
        .store
        .create_trigger(
            app.org_id,
            None,
            agent_id,
            "schedule",
            None,
            cron.clone(),
            true,
        )
        .await
        .unwrap()
        .id;
    let of_team = app
        .store
        .create_team_trigger(app.org_id, None, team_id, "schedule", cron, true)
        .await
        .unwrap()
        .id;
    // The schedules are the member's own, shared with everyone who sees what they run.
    for id in [of_agent, of_team] {
        app.store
            .assign_resource_owner(app.org_id, "triggers", id, people.get("member").id)
            .await
            .unwrap();
        share_org(&app, "triggers", id).await;
    }

    for (who, can_pause, can_resume) in [
        // Manages what the schedule runs: may stop it, but not run it in the member's name.
        ("owner", true, false),
        ("lead", true, false),
        ("member", true, true),
        ("viewer", false, false),
        ("admin", true, true),
    ] {
        let token = &people.get(who).token;
        let (status, all) = send(&app.router, auth_get("/api/v1/triggers", token)).await;
        assert_eq!(status, StatusCode::OK, "{all}");
        let (status, agent) = send(
            &app.router,
            auth_get(&format!("/api/v1/agents/{agent_id}"), token),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{agent}");
        // The agent's own page, which also has a schedule from the agent's settings. That one
        // belongs to nobody, so whoever manages the agent manages it.
        let listed = json!({ "items": agent["triggers"] });
        let on_agent = item(&listed, of_agent);
        let managed = agent["triggers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|trigger| trigger["ownerUserId"].is_null())
            .unwrap();
        let manages = matches!(who, "owner" | "lead" | "admin");
        assert_eq!(managed["canPause"], manages, "{who}: {managed}");
        assert_eq!(managed["canResume"], manages, "{who}: {managed}");
        for trigger in [item(&all, of_agent), item(&all, of_team), on_agent] {
            assert_eq!(trigger["canPause"], can_pause, "{who}: {trigger}");
            assert_eq!(trigger["canResume"], can_resume, "{who}: {trigger}");
        }
        for id in [of_agent, of_team] {
            for (enabled, allowed) in [(false, can_pause), (true, can_resume)] {
                let (status, body) = send(
                    &app.router,
                    auth_patch(
                        &format!("/api/v1/triggers/{id}"),
                        token,
                        json!({ "enabled": enabled }),
                    ),
                )
                .await;
                let expected = if allowed {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                };
                assert_eq!(status, expected, "{who} enabled={enabled}: {body}");
                if allowed {
                    assert_eq!(body["canPause"], can_pause, "{who}: {body}");
                    assert_eq!(body["canResume"], can_resume, "{who}: {body}");
                }
            }
        }
    }

    // Its owner may always stop a schedule, also once they no longer see what it runs.
    app.store
        .remove_team_member(people.team, people.get("member").id)
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_patch(
            &format!("/api/v1/triggers/{of_agent}"),
            &people.get("member").token,
            json!({ "enabled": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["canPause"], true, "{body}");
    assert_eq!(body["canResume"], false, "{body}");
}

#[tokio::test]
async fn a_new_trigger_says_what_its_creator_may_do() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let people = People::new(&app, "answers-new-trigger").await;
    let agent_id = create_demo_agent(&app.store, app.org_id, people.get("owner").id).await;
    people.give(&app, "agents", agent_id).await;
    let (status, body) = send(
        &app.router,
        auth_post(
            "/api/v1/triggers",
            &people.get("member").token,
            json!({ "agentId": agent_id, "kind": "schedule", "config": { "cron": "0 5 * * *" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        body["ownerUserId"],
        people.get("member").id.to_string(),
        "{body}"
    );
    assert_eq!(body["canPause"], true, "{body}");
    assert_eq!(body["canResume"], true, "{body}");
}

/// Someone with a viewer's role in the owning team sees an agent, an agent team, a run, a
/// connection and a skill, but may not use them. Each of them says so, and the routes that
/// use them agree.
#[tokio::test]
async fn can_use_is_the_answer_of_the_routes_that_use_it() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let people = People::new(&app, "answers-use").await;
    let owner = people.get("owner").id;
    let agent_id = create_demo_agent(&app.store, app.org_id, owner).await;
    people.give(&app, "agents", agent_id).await;
    let team_id = make_team(&app, vec![agent_id], json!({})).await;
    people.give(&app, "agent_teams", team_id).await;
    let connection_id = webhook_connection(&app, "Answers hook", owner).await;
    people.give(&app, "connections", connection_id).await;
    let skill_id = app
        .store
        .create_skill(
            app.org_id,
            "answers-skill",
            "Answers",
            "",
            "text",
            &json!({}),
        )
        .await
        .unwrap()
        .id;
    people.give(&app, "skills", skill_id).await;

    for (who, can_use) in [
        ("owner", true),
        ("lead", true),
        ("member", true),
        ("viewer", false),
        ("admin", true),
    ] {
        let token = &people.get(who).token;
        let run_id = seed_execution(&app.store, app.org_id, agent_id).await;
        let ended_id = seed_execution(&app.store, app.org_id, agent_id).await;
        fail_execution(app.store.pool(), ended_id).await;
        for path in [
            format!("agents/{agent_id}"),
            format!("agent-teams/{team_id}"),
            format!("executions/{run_id}"),
            format!("skills/{skill_id}"),
        ] {
            let (status, body) =
                send(&app.router, auth_get(&format!("/api/v1/{path}"), token)).await;
            assert_eq!(status, StatusCode::OK, "{who} {path}: {body}");
            assert_eq!(body["canUse"], can_use, "{who} {path}: {body}");
        }
        for (path, id) in [
            ("agents?limit=200", agent_id),
            ("agent-teams?limit=200", team_id),
            ("connections?limit=200", connection_id),
        ] {
            let (status, body) =
                send(&app.router, auth_get(&format!("/api/v1/{path}"), token)).await;
            assert_eq!(status, StatusCode::OK, "{who} {path}: {body}");
            assert_eq!(item(&body, id)["canUse"], can_use, "{who} {path}: {body}");
        }

        for (path, body) in [
            (
                format!("agents/{agent_id}/executions"),
                json!({ "task": "go" }),
            ),
            (
                format!("agent-teams/{team_id}/runs"),
                json!({ "task": "go" }),
            ),
            (format!("executions/{run_id}/cancel"), json!({})),
            (format!("executions/{ended_id}/rerun"), json!({})),
            (format!("connections/{connection_id}/test"), json!({})),
            // Refused for its content, once the caller got that far.
            (
                format!("skills/{skill_id}/proposals"),
                json!({ "baseVersion": 1 }),
            ),
        ] {
            let (status, body) = send(
                &app.router,
                auth_post(&format!("/api/v1/{path}"), token, body),
            )
            .await;
            assert_eq!(
                status != StatusCode::FORBIDDEN,
                can_use,
                "{who} {path}: {status} {body}"
            );
        }
    }
}

/// An approval is listed for everyone who sees its agent. Only some of them may decide it.
#[tokio::test]
async fn an_approval_says_whether_the_caller_may_decide_it() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _serial = APPROVAL_SETTINGS_LOCK.write().await;
    reset_approval_policy(&app).await;
    let people = People::new(&app, "answers-approvals").await;
    app.store
        .create_custom_role(
            app.org_id,
            "Answers approver",
            &["agents:read", "executions:read", "approvals:decide"].map(String::from),
        )
        .await
        .unwrap();
    for person in &people.all {
        if person.who != "admin" {
            app.store
                .set_user_role_name(app.org_id, person.id, "Answers approver")
                .await
                .unwrap();
        }
    }
    let agent_id = create_demo_agent(&app.store, app.org_id, people.get("owner").id).await;
    people.give(&app, "agents", agent_id).await;

    for four_eyes in [false, true] {
        app.store
            .set_platform_setting(
                "approvals",
                &json!({ "approvalsRequireDifferentApprover": four_eyes }),
                None,
            )
            .await
            .unwrap();
        for (who, may_use) in [
            ("owner", true),
            ("lead", true),
            // Started the run.
            ("member", true),
            ("viewer", false),
            ("admin", true),
        ] {
            let person = people.get(who);
            let run_id = seed_execution(&app.store, app.org_id, agent_id).await;
            sqlx::query("UPDATE executions SET requested_by = $2 WHERE id = $1")
                .bind(run_id)
                .bind(people.get("member").id)
                .execute(app.store.pool())
                .await
                .unwrap();
            let approval_id = app
                .store
                .create_approval(app.org_id, run_id, json!({ "action": "deploy" }), None)
                .await
                .unwrap()
                .id;
            let own_run = four_eyes && who == "member";
            let (status, body) = send(
                &app.router,
                auth_get(
                    &format!("/api/v1/approvals?executionId={run_id}"),
                    &person.token,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{who}: {body}");
            let approval = item(&body, approval_id);
            let can_decide = may_use && !own_run;
            assert_eq!(approval["canDecide"], can_decide, "{who}: {approval}");
            assert_eq!(approval["needsOtherApprover"], own_run, "{who}: {approval}");
            assert!(approval.get("requestedBy").is_none(), "{approval}");

            for decision in ["reject", "approve"] {
                if can_decide && decision == "approve" {
                    continue;
                }
                let (status, body) = send(
                    &app.router,
                    auth_post(
                        &format!("/api/v1/approvals/{approval_id}/{decision}"),
                        &person.token,
                        json!({}),
                    ),
                )
                .await;
                assert_eq!(
                    status == StatusCode::OK,
                    can_decide,
                    "{who} {decision}: {status} {body}"
                );
            }
        }
    }
    reset_approval_policy(&app).await;
}

/// Give the people of the test one custom role, so that only the item decides.
async fn same_role(app: &TestApp, people: &People, name: &str, permissions: &[&str]) {
    let permissions: Vec<String> = permissions.iter().map(|p| p.to_string()).collect();
    app.store
        .create_custom_role(app.org_id, name, &permissions)
        .await
        .unwrap();
    for person in people.all.iter().filter(|person| person.who != "admin") {
        app.store
            .set_user_role_name(app.org_id, person.id, name)
            .await
            .unwrap();
    }
}

/// Send a request as each person and compare the status.
async fn answers(
    app: &TestApp,
    people: &People,
    what: &str,
    expected: [(&str, StatusCode); 5],
    request: impl Fn(&str) -> Request<Body>,
) {
    for (who, status) in expected {
        let (answered, body) = send(&app.router, request(&people.get(who).token)).await;
        assert_eq!(answered, status, "{what} as {who}: {body}");
    }
}

/// Someone with the same role outside the team. What the team owns does not exist for them.
async fn stranger(app: &TestApp, role: &str) -> String {
    let user = operator(app, &format!("stranger-{}@example.test", Uuid::now_v7())).await;
    app.store
        .set_user_role_name(app.org_id, user.id, role)
        .await
        .unwrap();
    token_for(&app.store, app.org_id, user.id, "stranger").await
}

const OK: StatusCode = StatusCode::OK;
const NO: StatusCode = StatusCode::FORBIDDEN;

/// Publishing an agent or a team as an A2A server changes it; the card shows to who sees it;
/// a message starts a run.
#[tokio::test]
async fn a2a_publishing_needs_manage_and_a_message_needs_use() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let people = People::new(&app, "matrix-a2a").await;
    let role = "Matrix A2A";
    same_role(
        &app,
        &people,
        role,
        &[
            "agents:read",
            "agents:write",
            "executions:read",
            "executions:create",
            "harnesses:read",
            "settings:write",
        ],
    )
    .await;
    let outside = stranger(&app, role).await;
    let agent = create_demo_agent(&app.store, app.org_id, people.get("owner").id).await;
    people.give(&app, "agents", agent).await;
    let team = make_team(&app, vec![agent], json!({})).await;
    people.give(&app, "agent_teams", team).await;

    // A team also needs settings:write, which an administrator does not have.
    for (publish, server, admin) in [
        (
            format!("/api/v1/agents/{agent}/a2a"),
            format!("/a2a/agents/{agent}"),
            OK,
        ),
        (
            format!("/api/v1/agent-teams/{team}/a2a"),
            format!("/a2a/teams/{team}"),
            NO,
        ),
    ] {
        let enable = |token: &str| auth_post(&publish, token, json!({ "enabled": true }));
        let expected = [
            ("viewer", NO),
            ("member", NO),
            ("owner", OK),
            ("lead", OK),
            ("admin", admin),
        ];
        answers(&app, &people, &publish, expected, enable).await;
        let (status, body) = send(&app.router, enable(&outside)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{publish}: {body}");

        let card = |token: &str| auth_get(&format!("{server}/.well-known/agent-card.json"), token);
        let expected = ["viewer", "member", "owner", "lead", "admin"].map(|who| (who, OK));
        answers(&app, &people, &server, expected, card).await;
        let (status, body) = send(&app.router, card(&outside)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{server}: {body}");

        let message = |token: &str| {
            auth_post(
                &server,
                token,
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "message/send",
                    "params": { "message": {
                        "kind": "message", "messageId": Uuid::now_v7(), "role": "user",
                        "parts": [{ "kind": "text", "text": "hello" }]
                    }}
                }),
            )
        };
        let (status, body) = send(&app.router, message(&people.get("viewer").token)).await;
        assert_eq!(status, NO, "{server}: {body}");
        let (status, body) = send(&app.router, message(&people.get("member").token)).await;
        assert_eq!(status, OK, "{server}: {body}");
        let (status, body) = send(&app.router, message(&outside)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{server}: {body}");
    }
}

/// An artifact is read by who sees its run and revoked by who may use the agent that ran.
#[tokio::test]
async fn an_artifact_follows_the_access_of_its_run() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let people = People::new(&app, "matrix-artifacts").await;
    let agent = create_demo_agent(&app.store, app.org_id, people.get("owner").id).await;
    people.give(&app, "agents", agent).await;
    let run = seed_execution(&app.store, app.org_id, agent).await;
    app.store.claim_execution(run, "test-worker").await.unwrap();
    app.store.mark_execution_running(run, None).await.unwrap();
    let worker = worker_token(&app.store, app.org_id, "test-worker").await;
    let (status, stored) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/worker/executions/{run}/artifacts"),
            &worker,
            json!({
                "name": "report", "kind": "report", "version": 1,
                "content": { "title": "Report", "sections": [
                    { "heading": "Part 0", "body": "text" }
                ] }
            }),
        ),
    )
    .await;
    assert_eq!(status, OK, "{stored}");
    let artifact = &stored["artifact"];
    let path = format!("/api/v1/artifacts/{}", artifact["id"].as_str().unwrap());

    let sees = ["viewer", "member", "owner", "lead", "admin"].map(|who| (who, OK));
    answers(&app, &people, &path, sees, |token| auth_get(&path, token)).await;
    let list = format!("/api/v1/executions/{run}/artifacts");
    answers(&app, &people, &list, sees, |token| auth_get(&list, token)).await;
    let uses = [
        ("viewer", NO),
        ("member", OK),
        ("owner", OK),
        ("lead", OK),
        ("admin", OK),
    ];
    let accept = format!("{path}/accept-report");
    let digest = json!({ "digest": artifact["digest"] });
    answers(&app, &people, &accept, uses, |token| {
        auth_post(&accept, token, digest.clone())
    })
    .await;
    let revoke = format!("{path}/revoke");
    answers(&app, &people, &revoke, uses, |token| {
        auth_post(&revoke, token, json!({ "reason": "a test" }))
    })
    .await;
}

/// A self-learning proposal is seen by who sees its agent and decided like the change it
/// holds: by who manages the agent and decides approvals.
#[tokio::test]
async fn a_self_learning_proposal_follows_its_agent_and_its_change() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let people = People::new(&app, "matrix-learning").await;
    let role = "Matrix learning";
    same_role(
        &app,
        &people,
        role,
        &["agents:read", "agents:write", "approvals:decide"],
    )
    .await;
    let outside = stranger(&app, role).await;

    // Analysing a run starts from the agent too. This run has not ended, which only someone
    // who sees the agent is told.
    let agent = create_demo_agent(&app.store, app.org_id, people.get("owner").id).await;
    people.give(&app, "agents", agent).await;
    let run = seed_execution(&app.store, app.org_id, agent).await;
    let analyze = format!("/api/v1/self-learning/analyze/{run}");
    for (token, expected) in [
        (&people.get("viewer").token, StatusCode::CONFLICT),
        (&outside, StatusCode::NOT_FOUND),
    ] {
        let (status, body) = send(&app.router, auth_post(&analyze, token, json!({}))).await;
        assert_eq!(status, expected, "{body}");
    }

    for (decision, decider) in [("approve", "lead"), ("apply", "owner"), ("reject", "admin")] {
        let agent = create_demo_agent(&app.store, app.org_id, people.get("owner").id).await;
        people.give(&app, "agents", agent).await;
        let (_, current) = send(
            &app.router,
            auth_get(
                &format!("/api/v1/agents/{agent}"),
                &people.get("member").token,
            ),
        )
        .await;
        let mut changed = definition();
        changed["metadata"]["name"] = current["name"].clone();
        changed["spec"]["instructions"]["system"] = json!("Answer in one sentence.");
        let change = orbit_store::changes::NewChangeProposal {
            org_id: app.org_id,
            resource_type: "agent",
            resource_id: agent,
            base_version: 1,
            proposed: &changed,
            reason: "shorter",
            kind: "edit",
            restore_from: None,
            author_type: "api_token",
            author_user_id: None,
            author_email: None,
            author_token_id: None,
            client: None,
        };
        let learned = orbit_store::self_learning::NewSelfLearningProposal {
            org_id: app.org_id,
            resource_type: "agent",
            resource_id: agent,
            source_execution_id: None,
            base_version: 1,
            before_text: "before",
            after_text: "after",
            evidence: &json!({}),
            rationale: "test",
            confidence: "medium",
            risk: "low",
            estimated_tool_calls_saved: 0,
            estimated_tokens_saved: 0,
            analyzer_version: 2,
            provider_id: None,
            model: None,
        };
        let (_, proposal) = app
            .store
            .propose_self_learning_change(&change, &learned)
            .await
            .unwrap();
        let path = format!("/api/v1/self-learning/proposals/{}", proposal.id);
        let sees = ["viewer", "member", "owner", "lead", "admin"].map(|who| (who, OK));
        answers(&app, &people, &path, sees, |token| auth_get(&path, token)).await;
        let decide = |token: &str| auth_post(&format!("{path}/{decision}"), token, json!({}));
        for token in [&people.get("viewer").token, &people.get("member").token] {
            let (status, body) = send(&app.router, decide(token)).await;
            assert_eq!(status, NO, "{decision}: {body}");
        }
        for request in [auth_get(&path, &outside), decide(&outside)] {
            let (status, body) = send(&app.router, request).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{decision}: {body}");
        }
        let (status, body) = send(&app.router, decide(&people.get(decider).token)).await;
        assert_eq!(status, OK, "{decision} as {decider}: {body}");
    }
}

/// Incidents belong to the organization: the permission to read the audit log is not enough
/// without the Owner or Admin role.
#[tokio::test]
async fn incidents_are_for_owners_and_admins() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let people = People::new(&app, "matrix-incidents").await;
    same_role(
        &app,
        &people,
        "Matrix incidents",
        &["audit:read", "executions:read", "executions:create"],
    )
    .await;
    let auditor = &people.get("owner").token;
    let admin = &people.get("admin").token;
    let list = "/api/v1/incidents";
    let history = format!("{list}/{}/history", Uuid::now_v7());
    let review = json!({
        "expectedVersion": 1, "observedSequence": 1, "phase": "investigating", "severity": "warning"
    });
    for request in [
        auth_get(list, auditor),
        auth_get(&history, auditor),
        auth_get(&format!("{list}/{}/report", Uuid::now_v7()), auditor),
        auth_post(&history, auditor, review),
    ] {
        let (status, body) = send(&app.router, request).await;
        assert_eq!(status, NO, "{body}");
    }
    let (status, body) = send(&app.router, auth_get(list, admin)).await;
    assert_eq!(status, OK, "{body}");
    let (status, body) = send(&app.router, auth_get(&history, admin)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// Items that everybody may see say who may change them, as the save then does, and a save
/// that started from an older state is refused instead of undoing another person's change.
#[tokio::test]
async fn items_say_who_may_change_them_and_refuse_a_stale_save() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let people = People::new(&app, "answers-items").await;
    let name = format!("item-{}", Uuid::now_v7());
    let owner = people.get("owner");
    let agent = create_demo_agent(&app.store, app.org_id, owner.id).await;
    people.give(&app, "agents", agent).await;
    let created = [
        (
            "agent_teams",
            "agent-teams",
            json!({ "name": name, "mode": "pipeline", "steps": [{ "agentId": agent }] }),
        ),
        (
            "providers",
            "providers",
            json!({ "name": name, "kind": "openai_compatible",
                "config": { "baseUrl": "http://localhost:8000/v1", "model": "m" } }),
        ),
        (
            "env_mappings",
            "env-mappings",
            json!({ "name": name, "mappings": [{ "envVar": "PLAIN", "value": "x" }] }),
        ),
        (
            "worker_profiles",
            "worker-profiles",
            json!({ "name": name, "harnessKind": "mock" }),
        ),
        (
            "connections",
            "connections",
            json!({ "name": name, "connectorSlug": "github", "config": {} }),
        ),
    ];
    let mut items = vec![("agents", "agents", agent.to_string())];
    for (table, path, body) in created {
        let (status, body) = send(&app.router, post(&format!("/api/v1/{path}"), body)).await;
        assert_eq!(status, StatusCode::CREATED, "{path}: {body}");
        let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
        people.give(&app, table, id).await;
        items.push((table, path, id.to_string()));
    }
    for (_, path, id) in &items {
        let url = format!("/api/v1/{path}/{id}");
        // The list of agents does not say it; one agent does.
        let read = |token: String| {
            let one = *path == "agents";
            let url = if one {
                url.clone()
            } else {
                format!("/api/v1/{path}?limit=500")
            };
            let (router, id) = (&app.router, id.parse().unwrap());
            async move {
                let (status, body) = send(router, auth_get(&url, &token)).await;
                assert_eq!(status, StatusCode::OK, "{path}: {body}");
                if one {
                    body.get("agent").unwrap_or(&body).clone()
                } else {
                    item(&body, id).clone()
                }
            }
        };
        for (who, expected) in [("lead", true), ("viewer", false), ("admin", true)] {
            let token = &people.get(who).token;
            let shown = read(token.clone()).await;
            let can = shown["canManage"]
                .as_bool()
                .unwrap_or_else(|| panic!("{path} does not say who may change it: {shown}"));
            let (status, saved) = send(
                &app.router,
                auth_patch(&url, token, json!({ "name": format!("{name} by {who}") })),
            )
            .await;
            assert_eq!(can, expected, "{who} {path}");
            // The answer is about the item. The role must allow this kind of change as well.
            let role_refuses = saved["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("permission"));
            assert!(
                role_refuses || (status == StatusCode::OK) == can,
                "{who} {path}: {saved}"
            );
        }
        let stored = read("orbit-dev-token".into()).await;
        let save = |expected: Value| {
            send(
                &app.router,
                auth_patch(
                    &url,
                    "orbit-dev-token",
                    json!({ "name": format!("{name} again"), "expectedUpdatedAt": expected }),
                ),
            )
        };
        let (status, body) = save(json!("2026-01-01T00:00:00Z")).await;
        assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
        let (status, body) = save(stored["updatedAt"].clone()).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
}

/// A notification refuses a stale save as the other items do.
#[tokio::test]
async fn a_stale_save_of_a_notification_is_refused() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let body = json!({ "name": "stale", "kind": "webhook", "webhookUrl": "http://10.0.0.5/hook" });
    let (status, created) = send(&app.router, post("/api/v1/outputs", body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let url = format!("/api/v1/outputs/{}", created["id"].as_str().unwrap());
    for (loaded, expected) in [
        (created["updatedAt"].clone(), StatusCode::OK),
        (created["updatedAt"].clone(), StatusCode::CONFLICT),
    ] {
        let (status, body) = send(
            &app.router,
            auth_patch(
                &url,
                "orbit-dev-token",
                json!({ "name": "again", "expectedUpdatedAt": loaded }),
            ),
        )
        .await;
        assert_eq!(status, expected, "{body}");
    }
}

/// A change of only the name, description or labels follows the rules of a full save.
#[tokio::test]
async fn an_agents_metadata_is_checked_like_its_definition() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let path = format!("/api/v1/agents/{}", app.agent_id);
    for patch in [
        json!({ "name": "x".repeat(5000) }),
        json!({ "description": "x".repeat(2001) }),
        json!({ "labels": "x" }),
        json!({ "labels": [1] }),
    ] {
        let (status, body) = send(&app.router, auth_patch(&path, "orbit-dev-token", patch)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let (status, body) = send(
        &app.router,
        auth_patch(
            &path,
            "orbit-dev-token",
            json!({ "labels": { "tier": "gold" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The list of setups says which variable sets each one uses.
#[tokio::test]
async fn the_setup_list_names_the_variable_sets_in_use() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let set = json!({ "name": "in use", "mappings": [{ "envVar": "PLAIN", "value": "x" }] });
    let (status, set) = send(&app.router, post("/api/v1/env-mappings", set)).await;
    assert_eq!(status, StatusCode::CREATED, "{set}");
    let mut setups = Vec::new();
    for ids in [json!([set["id"]]), json!([])] {
        let body = json!({ "name": format!("setup-{}", Uuid::now_v7()), "harnessKind": "mock",
            "envMappingIds": ids });
        let (status, body) = send(&app.router, post("/api/v1/worker-profiles", body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        setups.push((body["id"].as_str().unwrap().parse().unwrap(), ids));
    }
    let (_, page) = send(&app.router, get("/api/v1/worker-profiles?limit=500")).await;
    for (id, ids) in setups {
        assert_eq!(item(&page, id)["envMappingIds"], ids);
    }
}
