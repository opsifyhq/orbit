//! Rows read or written directly in PostgreSQL: executions, runtimes, users and sharing.

use crate::*;

pub(crate) async fn make_private(
    store: &Store,
    org_id: Uuid,
    table: &str,
    id: Uuid,
    user_id: Uuid,
) {
    store
        .assign_resource_owner(org_id, table, id, user_id)
        .await
        .unwrap();
    store
        .set_resource_visibility(org_id, table, id, "private", None)
        .await
        .unwrap();
}

pub(crate) async fn raw_pool() -> sqlx::PgPool {
    sqlx::PgPool::connect(&orbit_store::test_database_url().unwrap())
        .await
        .unwrap()
}

pub(crate) async fn runtime_row(
    app: &TestApp,
    agent_id: uuid::Uuid,
) -> orbit_store::agent_runtimes::AgentRuntime {
    sqlx::query_as("SELECT * FROM agent_runtimes WHERE org_id = $1 AND agent_id = $2")
        .bind(app.org_id)
        .bind(agent_id)
        .fetch_one(&raw_pool().await)
        .await
        .unwrap()
}

pub(crate) async fn fail_execution(pool: &sqlx::PgPool, execution_id: uuid::Uuid) {
    end_execution(pool, execution_id, "failed").await;
}

pub(crate) async fn end_execution(pool: &sqlx::PgPool, execution_id: uuid::Uuid, status: &str) {
    sqlx::query("UPDATE executions SET status = $2, error = '\"boom\"'::jsonb, finished_at = now() WHERE id = $1")
        .bind(execution_id)
        .bind(status)
        .execute(pool)
        .await
        .unwrap();
}

pub(crate) async fn new_execution(app: &TestApp, agent_id: Uuid) -> Uuid {
    let (status, execution) = send(
        &app.router,
        post(
            &format!("/api/v1/agents/{agent_id}/executions"),
            json!({ "task": "approval policy test" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{execution}");
    Uuid::parse_str(execution["id"].as_str().unwrap()).unwrap()
}

pub(crate) async fn execution_count(pool: &sqlx::PgPool, agent_id: uuid::Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM executions WHERE agent_id = $1")
        .bind(agent_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(crate) async fn owner_user(app: &TestApp) -> orbit_store::models::User {
    app.store
        .list_users(app.org_id)
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == "owner")
        .unwrap()
}

pub(crate) async fn share_org(app: &TestApp, table: &str, id: Uuid) {
    app.store
        .set_resource_visibility(app.org_id, table, id, "org", None)
        .await
        .unwrap();
}

pub(crate) async fn operator(app: &TestApp, email: &str) -> orbit_store::User {
    app.store
        .ensure_user(app.org_id, email, email, UserRole::Operator)
        .await
        .unwrap()
}

pub(crate) async fn access_team(app: &TestApp, slug: &str) -> Uuid {
    app.store
        .create_access_team(app.org_id, slug, slug, None)
        .await
        .unwrap()
        .id
}

pub(crate) async fn seed_execution(store: &Store, org_id: Uuid, agent_id: Uuid) -> Uuid {
    let agent = store.get_agent(org_id, agent_id).await.unwrap();
    let version = store.get_current_version(org_id, &agent).await.unwrap();
    store
        .create_execution(orbit_store::executions::NewExecution {
            org_id,
            agent_id,
            agent_version_id: version.id,
            agent_name: &agent.name,
            harness_kind: orbit_domain::HarnessKind::Mock,
            trigger_source: orbit_domain::TriggerSource::Manual,
            placement: "auto",
            trigger_id: None,
            input: json!({ "task": "seeded" }),
            session_ref: None,
            skills: &[],
            timeout_seconds: 30,
            requested_by: None,
            idempotency_key: None,
            team_run_id: None,
            team_step_index: None,
        })
        .await
        .unwrap()
        .id
}

pub(crate) async fn execution_events(app: &TestApp, execution_id: &str, query: &str) -> Vec<Value> {
    let (status, body) = send(
        &app.router,
        get(&format!(
            "/api/v1/executions/{execution_id}/events?limit=100{query}"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["items"].as_array().unwrap().clone()
}
