//! What a response says the caller may do, next to what the route then answers: the two
//! must agree for the owner, the roles of the owning team and an administrator.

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
