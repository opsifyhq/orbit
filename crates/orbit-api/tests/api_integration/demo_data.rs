//! Demo data: what is seeded, and removing exactly that in one action (#950).
//!
//!     cargo test -p orbit-api --test api_integration demo_data::

use super::*;

fn delete(path: &str) -> Request<Body> {
    Request::builder()
        .method("DELETE")
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

async fn demo(app: &TestApp) -> Value {
    let (status, body) = send(&app.router, get("/api/v1/settings/demo")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn named<'a>(items: &'a Value, name: &str) -> &'a Value {
    items
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == name)
        .unwrap_or_else(|| panic!("{name} is missing in {items}"))
}

#[tokio::test]
async fn the_seeded_demo_can_run_on_a_fresh_installation() {
    let Some(app) = test_app(true).await else {
        return;
    };
    assert!(orbit_api::demo::seed_rows(&app.store, app.org_id)
        .await
        .unwrap());
    // Seeding is recorded: a second start adds nothing.
    assert!(!orbit_api::demo::seed_rows(&app.store, app.org_id)
        .await
        .unwrap());

    let seeded = demo(&app).await;
    assert_eq!(seeded["present"], true);
    assert_eq!(seeded["agents"].as_array().unwrap().len(), 2);
    assert_eq!(seeded["connections"].as_array().unwrap().len(), 1);
    let connection = named(
        &seeded["connections"],
        orbit_api::demo::NOTES_CONNECTION_NAME,
    );

    // Every demo agent is marked, and none needs something a fresh installation lacks:
    // the only connector in use is the mock one, bound to the seeded connection.
    let mut notes = Value::Null;
    for agent in seeded["agents"].as_array().unwrap() {
        let (status, detail) = send(
            &app.router,
            get(&format!("/api/v1/agents/{}", agent["id"].as_str().unwrap())),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert!(detail.to_string().contains(orbit_api::demo::DEMO_LABEL));
        assert!(agent["name"].as_str().unwrap().starts_with("Demo: "));
        assert!(!detail.to_string().contains("gitlab"));
        assert!(!detail.to_string().contains("telegram"));
        if agent["name"] == orbit_api::demo::NOTES_AGENT_NAME {
            notes = detail;
        }
    }
    let spec = &notes["spec"];
    assert_eq!(spec["connectors"][0]["connector"], "mock");
    assert_eq!(spec["connectors"][0]["connectionId"], connection["id"]);
    assert_eq!(
        spec["connectors"][0]["capabilities"],
        json!(["notes.list", "notes.create"])
    );
    // Prepare with the default approval mode: reads run, a write waits for a person.
    assert_eq!(spec["autonomy"]["level"], 3);
    assert_eq!(spec["harnessConfig"]["mock"]["script"], "notes");
    // Longer than one approval request waits (15 minutes).
    assert!(spec["resources"]["timeoutSeconds"].as_u64().unwrap() > 900);

    // The seed writes the agent without the API's validation. A person who edits it
    // saves through that validation, so the seeded definition must pass it: the
    // `script` setting, the demo label and the binding to a connection nobody owns.
    // The handbook suggests exactly this edit, to level 2.
    let mut edited = spec.clone();
    edited["autonomy"]["level"] = json!(2);
    let (status, saved) = send(
        &app.router,
        patch_json(
            &format!("/api/v1/agents/{}", notes["id"].as_str().unwrap()),
            json!({ "definition": {
                "apiVersion": "orbit.io/v1",
                "kind": "Agent",
                "metadata": {
                    "name": notes["name"],
                    "description": notes["description"],
                    "labels": notes["labels"],
                },
                "spec": edited,
            }}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["spec"]["autonomy"]["level"], 2);
    assert_eq!(saved["spec"]["harnessConfig"]["mock"]["script"], "notes");
    assert_eq!(saved["labels"][orbit_api::demo::DEMO_LABEL], "true");

    // The mock connector is one agents can call through the broker.
    let (status, connectors) = send(&app.router, get("/api/v1/connectors")).await;
    assert_eq!(status, StatusCode::OK);
    let items = connectors.get("items").unwrap_or(&connectors);
    let mock = items
        .as_array()
        .unwrap()
        .iter()
        .find(|connector| connector["slug"] == "mock")
        .unwrap();
    assert_eq!(mock["agentTools"], true);
}

#[tokio::test]
async fn removing_the_demo_removes_exactly_what_was_seeded() {
    let Some(app) = test_app(true).await else {
        return;
    };
    assert!(orbit_api::demo::seed_rows(&app.store, app.org_id)
        .await
        .unwrap());
    let seeded = demo(&app).await;
    let notes_id = named(&seeded["agents"], orbit_api::demo::NOTES_AGENT_NAME)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let connection_id = seeded["connections"][0]["id"].as_str().unwrap().to_string();

    // An agent a person made, with the demo label on it: the label is not what counts.
    let owner = owner_user(&app).await;
    let mut labelled = definition();
    labelled["metadata"]["name"] = json!("Mine, not demo");
    labelled["metadata"]["labels"] = json!({ orbit_api::demo::DEMO_LABEL: "true" });
    let (mine, _) = app
        .store
        .create_agent(
            app.org_id,
            Some(owner.id),
            &serde_json::from_value(labelled).unwrap(),
        )
        .await
        .unwrap();

    // An administrator has no `settings:write`.
    let admin = app
        .store
        .ensure_user(
            app.org_id,
            "demo-admin@test.local",
            "Admin",
            UserRole::Admin,
        )
        .await
        .unwrap();
    let token = token_for(&app.store, app.org_id, admin.id, "demo-admin").await;
    let (status, body) = send(&app.router, auth_delete("/api/v1/settings/demo", &token)).await;
    assert_envelope(status, &body, StatusCode::FORBIDDEN, "forbidden");

    // A demo run that has not finished stops the removal, and nothing is removed.
    let (status, run) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{notes_id}/executions"),
            json!({ "task": "Tidy the notes", "harness": "mock" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    let (status, body) = send(&app.router, delete("/api/v1/settings/demo")).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(orbit_api::demo::NOTES_AGENT_NAME),
        "{message}"
    );
    assert!(message.contains("Nothing was removed"), "{message}");
    assert_eq!(demo(&app).await["agents"].as_array().unwrap().len(), 2);

    let (status, body) = send(
        &app.router,
        post(
            &format!("/api/v1/executions/{}/cancel", run["id"].as_str().unwrap()),
            json!({}),
        ),
    )
    .await;
    assert!(status.is_success(), "{body}");

    let (status, removed) = send(&app.router, delete("/api/v1/settings/demo")).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["removedAgents"].as_array().unwrap().len(), 2);
    assert_eq!(removed["removedConnections"][0]["id"], connection_id);
    assert!(removed["keptConnections"].as_array().unwrap().is_empty());

    let after = demo(&app).await;
    assert_eq!(after["present"], false);
    let (status, _) = send(&app.router, get(&format!("/api/v1/agents/{notes_id}"))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(app
        .store
        .get_connection(app.org_id, Uuid::parse_str(&connection_id).unwrap())
        .await
        .is_err());
    // What a person made is still there: the fixture's agent and the labelled one.
    for kept in [app.agent_id, mine.id] {
        let (status, body) = send(&app.router, get(&format!("/api/v1/agents/{kept}"))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    // Removed stays removed: nothing is seeded again, and a second removal is empty.
    assert!(!orbit_api::demo::seed_rows(&app.store, app.org_id)
        .await
        .unwrap());
    let (status, again) = send(&app.router, delete("/api/v1/settings/demo")).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert!(again["removedAgents"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_demo_connection_somebody_uses_is_kept() {
    let Some(app) = test_app(true).await else {
        return;
    };
    assert!(orbit_api::demo::seed_rows(&app.store, app.org_id)
        .await
        .unwrap());
    let connection_id = demo(&app).await["connections"][0]["id"].clone();
    let owner = owner_user(&app).await;
    let mut bound = definition();
    bound["metadata"]["name"] = json!("Uses the demo notes");
    bound["spec"]["connectors"] = json!([{
        "connector": "mock",
        "connectionId": connection_id,
        "capabilities": ["notes.list"]
    }]);
    let (mine, _) = app
        .store
        .create_agent(
            app.org_id,
            Some(owner.id),
            &serde_json::from_value(bound).unwrap(),
        )
        .await
        .unwrap();

    let (status, removed) = send(&app.router, delete("/api/v1/settings/demo")).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["removedAgents"].as_array().unwrap().len(), 2);
    assert!(removed["removedConnections"].as_array().unwrap().is_empty());
    assert_eq!(removed["keptConnections"][0]["id"], connection_id);
    let after = demo(&app).await;
    assert_eq!(after["present"], true);
    assert!(after["agents"].as_array().unwrap().is_empty());

    // Once nothing uses it, the same action removes it.
    app.store.delete_agent(app.org_id, mine.id).await.unwrap();
    let (status, removed) = send(&app.router, delete("/api/v1/settings/demo")).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["removedConnections"][0]["id"], connection_id);
    assert_eq!(demo(&app).await["present"], false);
}

/// Two API replicas that start on a fresh database at once: one seeds, the other adds
/// nothing.
#[tokio::test]
async fn two_starts_at_once_seed_the_demo_once() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let (first, second) = tokio::join!(
        orbit_api::demo::seed_rows(&app.store, app.org_id),
        orbit_api::demo::seed_rows(&app.store, app.org_id),
    );
    assert_ne!(first.unwrap(), second.unwrap(), "exactly one start seeds");
    let seeded = demo(&app).await;
    assert_eq!(seeded["agents"].as_array().unwrap().len(), 2, "{seeded}");
    assert_eq!(
        seeded["connections"].as_array().unwrap().len(),
        1,
        "{seeded}"
    );
    let (status, agents) = send(&app.router, get("/api/v1/agents?limit=100")).await;
    assert_eq!(status, StatusCode::OK, "{agents}");
    let demo_agents = agents["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|agent| agent["name"].as_str().unwrap().starts_with("Demo: "))
        .count();
    assert_eq!(demo_agents, 2, "{agents}");
}
