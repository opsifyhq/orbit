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
